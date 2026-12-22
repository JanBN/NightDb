//! MySQL / MariaDB driver.
use async_trait::async_trait;
use mysql_async::consts::{ColumnFlags, ColumnType};
use mysql_async::prelude::Queryable;
use mysql_async::{Column, OptsBuilder, Pool, Row, SslOpts, TxOpts, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use nightdb_core::changes::{RowChange, change_sql};
use nightdb_core::driver::{
    DbDriver, DbError, DbResult, TransactionSession, quote_ident, quote_table,
};
use nightdb_core::filter::{SqlParam, compile_table_where};
use nightdb_core::model::{
    CellValue, ColumnInfo, ConnectionConfig, DatabaseSchema, DbKind, ForeignKeyInfo, IndexInfo,
    QueryResult, RoutineInfo, RoutineKind, TableInfo, TableQuery, TypeClass,
};
use nightdb_core::sql::split_statements;

/// Charset id of raw binary data.
const BINARY_CHARSET: u16 = 63;

fn err(e: mysql_async::Error) -> DbError {
    match e {
        mysql_async::Error::Server(s) => DbError::Query(s.message),
        other => DbError::Query(other.to_string()),
    }
}

pub struct MysqlDriver {
    pool: Pool,
    database: String,
    /// Server thread ids of running statements, for cancellation.
    running: Mutex<Vec<u32>>,
}

impl MysqlDriver {
    pub fn from_config(cfg: &ConnectionConfig) -> Self {
        let database = cfg.database.trim().to_string();
        let mut opts = OptsBuilder::default()
            .ip_or_hostname(cfg.host.clone())
            .tcp_port(if cfg.port == 0 { 3306 } else { cfg.port })
            .user(Some(cfg.username.clone()))
            .pass(Some(cfg.password.clone()))
            .db_name((!database.is_empty()).then(|| database.clone()))
            // Report matched (not only modified) rows, so edits can be verified.
            .client_found_rows(true);
        if cfg.ssl {
            opts = opts.ssl_opts(SslOpts::default());
        }
        Self {
            pool: Pool::new(opts),
            database,
            running: Mutex::new(Vec::new()),
        }
    }

    pub(crate) async fn conn(&self) -> DbResult<mysql_async::Conn> {
        self.pool
            .get_conn()
            .await
            .map_err(|e| DbError::Connection(e.to_string()))
    }

    fn track(&self, id: u32) {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        running.push(id);
        let extra = running.len().saturating_sub(4);
        running.drain(..extra);
    }
}

fn type_name(column: &Column) -> &'static str {
    use ColumnType::*;
    let binary = column.character_set() == BINARY_CHARSET;
    match column.column_type() {
        MYSQL_TYPE_TINY | MYSQL_TYPE_SHORT | MYSQL_TYPE_LONG | MYSQL_TYPE_INT24
        | MYSQL_TYPE_LONGLONG | MYSQL_TYPE_YEAR => "int",
        MYSQL_TYPE_FLOAT | MYSQL_TYPE_DOUBLE => "double",
        MYSQL_TYPE_DECIMAL | MYSQL_TYPE_NEWDECIMAL => "decimal",
        MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE => "date",
        MYSQL_TYPE_DATETIME | MYSQL_TYPE_TIMESTAMP => "datetime",
        MYSQL_TYPE_TIME => "time",
        MYSQL_TYPE_JSON => "json",
        MYSQL_TYPE_BIT => "binary",
        _ if binary && column.flags().contains(ColumnFlags::BINARY_FLAG) => "blob",
        _ => "text",
    }
}

fn to_cell(value: Value, column: &Column) -> CellValue {
    let class = TypeClass::from_type_name(type_name(column));
    match value {
        Value::NULL => CellValue::Null,
        Value::Bytes(b) => {
            if class == TypeClass::Binary {
                CellValue::Bytes(b)
            } else {
                CellValue::from_text(String::from_utf8_lossy(&b).into_owned(), class)
            }
        }
        Value::Int(i) => CellValue::Int(i),
        Value::UInt(u) => i64::try_from(u)
            .map(CellValue::Int)
            .unwrap_or_else(|_| CellValue::Text(u.to_string())),
        // Going through the text form avoids showing 0.1f32 as 0.10000000149.
        Value::Float(f) => CellValue::Float(f.to_string().parse().unwrap_or(f as f64)),
        Value::Double(d) => CellValue::Float(d),
        Value::Date(y, m, d, h, min, s, micro) => {
            let mut out = format!("{y:04}-{m:02}-{d:02}");
            if class != TypeClass::Date {
                out.push_str(&format!(" {h:02}:{min:02}:{s:02}"));
                if micro > 0 {
                    out.push_str(&format!(".{micro:06}"));
                }
            }
            CellValue::Text(out)
        }
        Value::Time(neg, d, h, m, s, _) => {
            let sign = if neg { "-" } else { "" };
            let hours = d * 24 + u32::from(h);
            CellValue::Text(format!("{sign}{hours:02}:{m:02}:{s:02}"))
        }
    }
}

fn column_info(column: &Column) -> ColumnInfo {
    ColumnInfo::named(column.name_str().into_owned(), type_name(column))
}

pub(crate) fn row_cells(row: Row) -> Vec<CellValue> {
    let columns = row.columns();
    row.unwrap()
        .into_iter()
        .zip(columns.iter())
        .map(|(v, c)| to_cell(v, c))
        .collect()
}

fn filter_value(p: &SqlParam) -> Value {
    match p {
        SqlParam::Text(s) => Value::Bytes(s.as_bytes().to_vec()),
        SqlParam::Int(i) => Value::Int(*i),
        SqlParam::Float(f) => Value::Double(*f),
        SqlParam::Bool(b) => Value::Int(i64::from(*b)),
    }
}

fn cell_value(v: &CellValue) -> Value {
    match v {
        CellValue::Null => Value::NULL,
        CellValue::Bool(b) => Value::Int(i64::from(*b)),
        CellValue::Int(i) => Value::Int(*i),
        CellValue::Float(f) => Value::Double(*f),
        CellValue::Text(s) => Value::Bytes(s.as_bytes().to_vec()),
        CellValue::Bytes(b) => Value::Bytes(b.clone()),
    }
}

fn where_clause(query: &TableQuery) -> DbResult<(String, Vec<Value>)> {
    let mut params = Vec::new();
    let sql = compile_table_where(
        &query.filters,
        query.search_text.as_deref(),
        &query.columns,
        DbKind::Mysql,
        &mut params,
    )
    .map_err(|e| DbError::Filter(e.to_string()))?;
    Ok((sql, params.iter().map(filter_value).collect()))
}

impl MysqlDriver {
    /// Runs the statements, inside a transaction when `tx` gives its opening and closing command.
    async fn run_statements(
        &self,
        sql: &str,
        max_rows: usize,
        tx: Option<(&str, &str)>,
    ) -> DbResult<Vec<QueryResult>> {
        let mut conn = self.conn().await?;
        self.track(conn.id());
        let use_transaction = tx.is_some();
        if let Some((begin, _)) = tx {
            conn.query_drop(begin).await.map_err(err)?;
        }
        let mut results = Vec::new();
        for range in split_statements(sql, DbKind::Mysql) {
            let statement = &sql[range];
            let start = Instant::now();
            let mut set = match conn.query_iter(statement).await {
                Ok(s) => s,
                Err(e) => {
                    if use_transaction {
                        let _ = conn.query_drop("ROLLBACK").await;
                    }
                    return Err(err(e));
                }
            };
            let columns: Vec<ColumnInfo> = set
                .columns()
                .map(|c| c.iter().map(column_info).collect())
                .unwrap_or_default();
            let mut rows = Vec::new();
            let mut truncated = false;
            loop {
                match set.next().await {
                    Ok(Some(row)) => {
                        if rows.len() >= max_rows {
                            truncated = true;
                            break;
                        }
                        rows.push(row_cells(row));
                    }
                    Ok(None) => break,
                    Err(e) => {
                        if use_transaction {
                            let _ = conn.query_drop("ROLLBACK").await;
                        }
                        return Err(err(e));
                    }
                }
            }
            let affected_rows = columns.is_empty().then(|| set.affected_rows());
            if let Err(e) = set.drop_result().await {
                if use_transaction {
                    let _ = conn.query_drop("ROLLBACK").await;
                }
                return Err(err(e));
            }
            results.push(QueryResult {
                columns,
                rows,
                truncated,
                affected_rows,
                elapsed_ms: start.elapsed().as_millis(),
                executed_sql: Some(statement.to_string()),
                console_logs: Vec::new(),
                mongo: None,
            });
        }
        if let Some((_, end)) = tx {
            conn.query_drop(end).await.map_err(err)?;
        }
        Ok(results)
    }
}

#[async_trait]
impl DbDriver for MysqlDriver {
    fn kind(&self) -> DbKind {
        DbKind::Mysql
    }

    async fn list_databases(&self) -> DbResult<Vec<String>> {
        self.conn().await?.query("SHOW DATABASES").await.map_err(err)
    }

    async fn list_database_sizes(&self) -> DbResult<std::collections::HashMap<String, u64>> {
        let rows: Vec<(String, u64)> = self
            .conn()
            .await?
            .query(
                "SELECT TABLE_SCHEMA, CAST(COALESCE(SUM(DATA_LENGTH + INDEX_LENGTH), 0) AS UNSIGNED) \
                 FROM information_schema.TABLES \
                 GROUP BY TABLE_SCHEMA",
            )
            .await
            .map_err(err)?;
        Ok(rows.into_iter().collect())
    }

    async fn list_schema(&self) -> DbResult<DatabaseSchema> {
        let mut conn = self.conn().await?;
        if self.database.is_empty() {
            return Ok(DatabaseSchema::default());
        }
        let db = (&self.database,);
        let mut tables: BTreeMap<String, TableInfo> = BTreeMap::new();

        type ColumnRow = (
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let rows: Vec<ColumnRow> = conn
            .exec(
                "SELECT t.TABLE_NAME, t.TABLE_TYPE, c.COLUMN_NAME, c.COLUMN_TYPE, c.IS_NULLABLE, \
                        c.COLUMN_KEY, c.COLUMN_DEFAULT \
                 FROM information_schema.TABLES t \
                 LEFT JOIN information_schema.COLUMNS c \
                   ON t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
                 WHERE t.TABLE_SCHEMA = ? \
                 ORDER BY t.TABLE_NAME, c.ORDINAL_POSITION",
                db,
            )
            .await
            .map_err(err)?;
        for (name, kind, column, data_type, nullable, key, default_value) in rows {
            let table = tables.entry(name.clone()).or_insert_with(|| TableInfo {
                name,
                is_view: kind.eq_ignore_ascii_case("VIEW"),
                ..Default::default()
            });
            if let Some(column) = column {
                table.columns.push(ColumnInfo {
                    name: column,
                    data_type: data_type.unwrap_or_default(),
                    nullable: nullable.unwrap_or_default().eq_ignore_ascii_case("YES"),
                    is_primary_key: key.as_deref() == Some("PRI"),
                    default_value,
                });
            }
        }

        let rows: Vec<(String, String, i64, Option<String>)> = conn
            .exec(
                "SELECT TABLE_NAME, INDEX_NAME, NON_UNIQUE, COLUMN_NAME \
                 FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ? \
                 ORDER BY TABLE_NAME, INDEX_NAME, SEQ_IN_INDEX",
                db,
            )
            .await
            .map_err(err)?;
        for (table, name, non_unique, column) in rows {
            let Some(table) = tables.get_mut(&table) else {
                continue;
            };
            let column = column.unwrap_or_default();
            match table.indexes.last_mut().filter(|i| i.name == name) {
                Some(index) => index.columns.push(column),
                None => table.indexes.push(IndexInfo {
                    primary: name == "PRIMARY",
                    unique: non_unique == 0,
                    columns: vec![column],
                    name,
                }),
            }
        }

        let rows: Vec<(String, String, String, String, String)> = conn
            .exec(
                "SELECT TABLE_NAME, COLUMN_NAME, REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME, \
                        CONSTRAINT_NAME \
                 FROM information_schema.KEY_COLUMN_USAGE \
                 WHERE TABLE_SCHEMA = ? AND REFERENCED_TABLE_NAME IS NOT NULL \
                 ORDER BY TABLE_NAME, ORDINAL_POSITION",
                db,
            )
            .await
            .map_err(err)?;
        for (table, from_column, to_table, to_column, name) in rows {
            if let Some(table) = tables.get_mut(&table) {
                table.foreign_keys.push(ForeignKeyInfo {
                    name,
                    from_column,
                    to_schema: None,
                    to_table,
                    to_column,
                });
            }
        }

        let mut routines = Vec::new();
        let rows: Vec<(String, String, Option<String>)> = conn
            .exec(
                "SELECT ROUTINE_NAME, ROUTINE_TYPE, ROUTINE_DEFINITION \
                 FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = ? ORDER BY ROUTINE_NAME",
                db,
            )
            .await
            .map_err(err)?;
        for (name, kind, definition) in rows {
            routines.push(RoutineInfo {
                schema: None,
                name,
                kind: if kind.eq_ignore_ascii_case("PROCEDURE") {
                    RoutineKind::Procedure
                } else {
                    RoutineKind::Function
                },
                table: None,
                definition: definition.unwrap_or_default(),
            });
        }
        let rows: Vec<(String, String, String, String, String)> = conn
            .exec(
                "SELECT TRIGGER_NAME, EVENT_OBJECT_TABLE, ACTION_TIMING, EVENT_MANIPULATION, ACTION_STATEMENT \
                 FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = ? ORDER BY TRIGGER_NAME",
                db,
            )
            .await
            .map_err(err)?;
        for (name, table, timing, event, body) in rows {
            routines.push(RoutineInfo {
                schema: None,
                definition: format!(
                    "CREATE TRIGGER {} {timing} {event} ON {}\nFOR EACH ROW\n{body}",
                    quote_ident(DbKind::Mysql, &name),
                    quote_ident(DbKind::Mysql, &table),
                ),
                name,
                kind: RoutineKind::Trigger,
                table: Some(table),
            });
        }

        Ok(DatabaseSchema {
            tables: tables.into_values().collect(),
            routines,
        })
    }

    async fn fetch_table(&self, query: &TableQuery) -> DbResult<QueryResult> {
        let start = Instant::now();
        let mut conn = self.conn().await?;
        self.track(conn.id());
        let (where_sql, params) = where_clause(query)?;
        let q = |name: &str| quote_ident(DbKind::Mysql, name);
        let mut order: Vec<String> = query
            .sorts
            .iter()
            .map(|s| format!("{} {}", q(&s.column), s.dir.sql_keyword()))
            .collect();
        if !order.is_empty() {
            for key in &query.key_columns {
                if !query.sorts.iter().any(|s| &s.column == key) {
                    order.push(q(key));
                }
            }
        }
        let order = if order.is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {}", order.join(", "))
        };
        let sql = format!(
            "SELECT * FROM {}{where_sql}{order} LIMIT {} OFFSET {}",
            quote_table(DbKind::Mysql, query.schema.as_deref(), &query.table),
            query.limit,
            query.offset
        );
        let result: Vec<Row> = conn.exec(&sql, params).await.map_err(err)?;
        // The schema supplies the header, so an empty page still has columns.
        let columns = match result.first() {
            Some(row) => row.columns_ref().iter().map(column_info).collect(),
            None => query.columns.clone(),
        };
        Ok(QueryResult {
            columns,
            rows: result.into_iter().map(row_cells).collect(),
            elapsed_ms: start.elapsed().as_millis(),
            executed_sql: Some(sql),
            ..Default::default()
        })
    }

    async fn count_table(&self, query: &TableQuery) -> DbResult<u64> {
        let mut conn = self.conn().await?;
        let (where_sql, params) = where_clause(query)?;
        let sql = format!(
            "SELECT COUNT(*) FROM {}{where_sql}",
            quote_table(DbKind::Mysql, query.schema.as_deref(), &query.table)
        );
        let total: Option<u64> = conn.exec_first(&sql, params).await.map_err(err)?;
        Ok(total.unwrap_or(0))
    }

    async fn execute_script(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        self.execute_script_with_tx(sql, max_rows, false).await
    }

    async fn execute_read_only(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        let tx = Some(("START TRANSACTION READ ONLY", "ROLLBACK"));
        self.run_statements(sql, max_rows, tx).await
    }

    async fn execute_script_with_tx(
        &self,
        sql: &str,
        max_rows: usize,
        use_transaction: bool,
    ) -> DbResult<Vec<QueryResult>> {
        let tx = use_transaction.then_some(("START TRANSACTION", "COMMIT"));
        self.run_statements(sql, max_rows, tx).await
    }

    async fn begin_transaction(&self) -> DbResult<Arc<dyn TransactionSession>> {
        let mut conn = self.conn().await?;
        let conn_id = conn.id();
        conn.query_drop("START TRANSACTION").await.map_err(err)?;
        Ok(Arc::new(MysqlTxSession {
            conn: tokio::sync::Mutex::new(Some(conn)),
            pool: self.pool.clone(),
            conn_id,
        }))
    }

    async fn apply_changes(
        &self,
        schema: Option<&str>,
        table: &str,
        changes: &[RowChange],
    ) -> DbResult<u64> {
        let mut conn = self.conn().await?;
        // Dropping the transaction on an error path rolls it back.
        let mut tx = conn
            .start_transaction(TxOpts::default())
            .await
            .map_err(err)?;
        let mut total = 0;
        for change in changes {
            let mut values = Vec::new();
            let sql = change_sql(DbKind::Mysql, schema, table, change, &mut |v| {
                values.push(cell_value(v));
                "?".to_string()
            });
            tx.exec_drop(&sql, values).await.map_err(err)?;
            let affected = tx.affected_rows();
            if change.expects_one_row() && affected != 1 {
                return Err(DbError::Query(format!(
                    "Expected to change exactly one row, but {affected} matched. Nothing was saved; refresh and try again."
                )));
            }
            total += affected;
        }
        tx.commit().await.map_err(err)?;
        Ok(total)
    }

    async fn table_ddl(&self, table: &TableInfo) -> DbResult<String> {
        let mut conn = self.conn().await?;
        let kind = if table.is_view { "VIEW" } else { "TABLE" };
        let sql = format!(
            "SHOW CREATE {kind} {}",
            quote_table(DbKind::Mysql, table.schema.as_deref(), &table.name)
        );
        let row: Option<Row> = conn.query_first(sql).await.map_err(err)?;
        let ddl: Option<String> = row.and_then(|r| r.get(1));
        Ok(ddl.map(|d| format!("{d};")).unwrap_or_default())
    }

    async fn cancel(&self) {
        let ids = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Ok(mut conn) = self.conn().await {
            let own = conn.id();
            for id in ids.into_iter().filter(|id| *id != own) {
                let _ = conn.query_drop(format!("KILL QUERY {id}")).await;
            }
        }
    }

    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
}

struct MysqlTxSession {
    conn: tokio::sync::Mutex<Option<mysql_async::Conn>>,
    pool: Pool,
    conn_id: u32,
}

#[async_trait]
impl TransactionSession for MysqlTxSession {
    async fn execute(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        let mut guard = self.conn.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| DbError::Query("Transaction is already closed.".into()))?;
        let mut results = Vec::new();
        for range in split_statements(sql, DbKind::Mysql) {
            let statement = &sql[range];
            let start = Instant::now();
            let mut set = conn.query_iter(statement).await.map_err(err)?;
            let columns: Vec<ColumnInfo> = set
                .columns()
                .map(|c| c.iter().map(column_info).collect())
                .unwrap_or_default();
            let mut rows = Vec::new();
            let mut truncated = false;
            while let Some(row) = set.next().await.map_err(err)? {
                if rows.len() >= max_rows {
                    truncated = true;
                    break;
                }
                rows.push(row_cells(row));
            }
            let affected_rows = columns.is_empty().then(|| set.affected_rows());
            set.drop_result().await.map_err(err)?;
            results.push(QueryResult {
                columns,
                rows,
                truncated,
                affected_rows,
                elapsed_ms: start.elapsed().as_millis(),
                executed_sql: Some(statement.to_string()),
                console_logs: Vec::new(),
                mongo: None,
            });
        }
        Ok(results)
    }

    async fn commit(&self) -> DbResult<()> {
        let mut conn = self
            .conn
            .lock()
            .await
            .take()
            .ok_or_else(|| DbError::Query("Transaction is already closed.".into()))?;
        conn.query_drop("COMMIT").await.map_err(err)
    }

    async fn rollback(&self) -> DbResult<()> {
        let Some(mut conn) = self.conn.lock().await.take() else {
            return Ok(());
        };
        conn.query_drop("ROLLBACK").await.map_err(err)
    }

    async fn cancel(&self) {
        if let Ok(mut conn) = self.pool.get_conn().await {
            if conn.id() != self.conn_id {
                let _ = conn.query_drop(format!("KILL QUERY {}", self.conn_id)).await;
            }
        }
    }
}
