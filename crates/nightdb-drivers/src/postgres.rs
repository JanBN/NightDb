//! PostgreSQL driver. Values are read and bound in text format, so every server type
//! (numeric, uuid, arrays, ranges, ...) displays and edits correctly.
use async_trait::async_trait;
use bytes::{BufMut, BytesMut};
use futures_util::TryStreamExt;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio_postgres::config::SslMode;
use tokio_postgres::types::{Format, IsNull, ToSql, Type, to_sql_checked};
use tokio_postgres::{CancelToken, Client, Config, NoTls, SimpleQueryMessage};

use nightdb_core::changes::{RowChange, change_sql};
use nightdb_core::driver::{
    DbDriver, DbError, DbResult, TransactionSession, quote_ident, quote_table,
};
use nightdb_core::filter::SqlParam;
use nightdb_core::model::{
    CellValue, ColumnInfo, ConnectionConfig, DatabaseSchema, DbKind, ForeignKeyInfo, IndexInfo,
    QueryResult, RoutineInfo, RoutineKind, TableInfo, TableQuery, TypeClass,
};
use nightdb_core::sql::split_statements;

/// A parameter sent as text; the server parses it as whatever type the context needs.
#[derive(Debug)]
struct TextParam(Option<String>);

impl ToSql for TextParam {
    fn to_sql(
        &self,
        _ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match &self.0 {
            Some(s) => {
                out.put_slice(s.as_bytes());
                Ok(IsNull::No)
            }
            None => Ok(IsNull::Yes),
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    fn encode_format(&self, _ty: &Type) -> Format {
        Format::Text
    }

    to_sql_checked!();
}

fn refs(params: &[TextParam]) -> Vec<&(dyn ToSql + Sync)> {
    params.iter().map(|p| p as &(dyn ToSql + Sync)).collect()
}

fn filter_param(p: &SqlParam) -> TextParam {
    TextParam(Some(match p {
        SqlParam::Text(s) => s.clone(),
        SqlParam::Int(i) => i.to_string(),
        SqlParam::Float(f) => f.to_string(),
        SqlParam::Bool(b) => b.to_string(),
    }))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    let digits = text.strip_prefix("\\x")?;
    (0..digits.len() / 2)
        .map(|i| u8::from_str_radix(digits.get(i * 2..i * 2 + 2)?, 16).ok())
        .collect()
}

fn value_param(v: &CellValue) -> TextParam {
    TextParam(match v {
        CellValue::Null => None,
        CellValue::Bytes(b) => Some(format!("\\x{}", hex(b))),
        other => Some(other.as_display_string()),
    })
}

fn cell(text: Option<&str>, class: TypeClass) -> CellValue {
    match text {
        None => CellValue::Null,
        Some(s) if class == TypeClass::Binary => unhex(s)
            .map(CellValue::Bytes)
            .unwrap_or_else(|| CellValue::Text(s.to_string())),
        Some(s) => CellValue::from_text(s.to_string(), class),
    }
}

/// Server errors carry their real message (and hint) in the source chain.
fn pg_error(e: tokio_postgres::Error) -> DbError {
    match e.as_db_error() {
        Some(db) => {
            let mut msg = db.message().to_string();
            if let Some(detail) = db.detail() {
                msg.push_str(&format!("\n{detail}"));
            }
            if let Some(hint) = db.hint() {
                msg.push_str(&format!("\nHint: {hint}"));
            }
            DbError::Query(msg)
        }
        None => {
            let source = std::error::Error::source(&e).map(|s| format!(": {s}"));
            DbError::Query(format!("{e}{}", source.unwrap_or_default()))
        }
    }
}

pub struct PostgresDriver {
    config: Config,
    tls: Option<postgres_native_tls::MakeTlsConnector>,
    browse: tokio::sync::Mutex<Option<Arc<Client>>>,
    running: Mutex<Vec<CancelToken>>,
}

impl PostgresDriver {
    pub fn from_config(cfg: &ConnectionConfig) -> DbResult<Self> {
        let mut config = Config::new();
        config
            .host(&cfg.host)
            .port(if cfg.port == 0 { 5432 } else { cfg.port })
            .user(&cfg.username)
            .password(&cfg.password)
            .application_name("NightDB")
            .connect_timeout(std::time::Duration::from_secs(15))
            .ssl_mode(if cfg.ssl {
                SslMode::Require
            } else {
                SslMode::Disable
            });
        if !cfg.database.trim().is_empty() {
            config.dbname(cfg.database.trim());
        }
        let tls = if cfg.ssl {
            let connector = native_tls::TlsConnector::new()
                .map_err(|e| DbError::Connection(e.to_string()))?;
            Some(postgres_native_tls::MakeTlsConnector::new(connector))
        } else {
            None
        };
        Ok(Self {
            config,
            tls,
            browse: tokio::sync::Mutex::new(None),
            running: Mutex::new(Vec::new()),
        })
    }

    async fn connect(&self) -> DbResult<Client> {
        let client = match &self.tls {
            Some(tls) => {
                let (client, connection) =
                    self.config.connect(tls.clone()).await.map_err(pg_error)?;
                tokio::spawn(connection);
                client
            }
            None => {
                let (client, connection) = self.config.connect(NoTls).await.map_err(pg_error)?;
                tokio::spawn(connection);
                client
            }
        };
        Ok(client)
    }

    /// Shared connection used for browsing; reconnects after the server dropped it.
    async fn client(&self) -> DbResult<Arc<Client>> {
        let mut slot = self.browse.lock().await;
        if let Some(c) = slot.as_ref().filter(|c| !c.is_closed()) {
            return Ok(c.clone());
        }
        let client = Arc::new(self.connect().await?);
        *slot = Some(client.clone());
        Ok(client)
    }

    fn track(&self, client: &Client) {
        let mut running = self.running.lock().unwrap_or_else(|e| e.into_inner());
        running.push(client.cancel_token());
        let extra = running.len().saturating_sub(4);
        running.drain(..extra);
    }

    async fn script(
        &self,
        client: &Client,
        sql: &str,
        max_rows: usize,
    ) -> DbResult<Vec<QueryResult>> {
        run_pg_script(client, sql, max_rows).await
    }
}

async fn run_pg_script(
    client: &Client,
    sql: &str,
    max_rows: usize,
) -> DbResult<Vec<QueryResult>> {
        let ranges = split_statements(sql, DbKind::Postgres);
        let statements: Vec<&str> = if ranges.is_empty() {
            vec![sql]
        } else {
            ranges.into_iter().map(|r| &sql[r]).collect()
        };

        let mut results = Vec::new();
        for statement in statements {
            let types: Vec<String> = client
                .prepare(statement)
                .await
                .map(|s| {
                    s.columns()
                        .iter()
                        .map(|c| c.type_().name().to_string())
                        .collect()
                })
                .unwrap_or_default();

            let mut start = Instant::now();
            let stream = client
                .simple_query_raw(statement)
                .await
                .map_err(pg_error)?;
            futures_util::pin_mut!(stream);
            let mut current: Option<QueryResult> = None;
            while let Some(message) = stream.try_next().await.map_err(pg_error)? {
                match message {
                    SimpleQueryMessage::RowDescription(columns) => {
                        current = Some(QueryResult {
                            columns: columns
                                .iter()
                                .enumerate()
                                .map(|(i, c)| {
                                    ColumnInfo::named(
                                        c.name(),
                                        types.get(i).cloned().unwrap_or_default(),
                                    )
                                })
                                .collect(),
                            ..Default::default()
                        });
                    }
                    SimpleQueryMessage::Row(row) => {
                        if let Some(result) = current.as_mut() {
                            if result.rows.len() >= max_rows {
                                result.truncated = true;
                            } else {
                                let cells = (0..row.len())
                                    .map(|i| {
                                        let class = result
                                            .columns
                                            .get(i)
                                            .map_or(TypeClass::Other, |c| c.class());
                                        cell(row.get(i), class)
                                    })
                                    .collect();
                                result.rows.push(cells);
                            }
                        }
                    }
                    SimpleQueryMessage::CommandComplete(n) => {
                        let mut result = current.take().unwrap_or_else(|| QueryResult {
                            affected_rows: Some(n),
                            ..Default::default()
                        });
                        result.elapsed_ms = start.elapsed().as_millis();
                        result.executed_sql = Some(statement.to_string());
                        start = Instant::now();
                        results.push(result);
                    }
                    _ => {}
                }
            }
        }
        Ok(results)
    }

const SYSTEM_SCHEMAS: &str =
    "n.nspname NOT IN ('pg_catalog', 'information_schema') AND n.nspname !~ '^pg_(toast|temp)'";

#[async_trait]
impl DbDriver for PostgresDriver {
    fn kind(&self) -> DbKind {
        DbKind::Postgres
    }

    async fn list_databases(&self) -> DbResult<Vec<String>> {
        let rows = self
            .client()
            .await?
            .query(
                "SELECT datname::text FROM pg_database WHERE datallowconn AND NOT datistemplate ORDER BY 1",
                &[],
            )
            .await
            .map_err(pg_error)?;
        Ok(rows.iter().map(|r| r.get(0)).collect())
    }

    async fn list_database_sizes(&self) -> DbResult<std::collections::HashMap<String, u64>> {
        let rows = self
            .client()
            .await?
            .query(
                "SELECT datname::text, \
                        CASE WHEN has_database_privilege(datname, 'CONNECT') \
                             THEN pg_database_size(datname)::bigint \
                             ELSE NULL \
                        END \
                 FROM pg_database \
                 WHERE datallowconn AND NOT datistemplate",
                &[],
            )
            .await
            .map_err(pg_error)?;
        let mut sizes = std::collections::HashMap::with_capacity(rows.len());
        for r in rows {
            let name: String = r.get(0);
            let bytes: Option<i64> = r.get(1);
            if let Some(b) = bytes
                && b >= 0
            {
                sizes.insert(name, b as u64);
            }
        }
        Ok(sizes)
    }

    async fn list_schema(&self) -> DbResult<DatabaseSchema> {
        let client = self.client().await?;
        type Key = (String, String);
        let mut tables: BTreeMap<Key, TableInfo> = BTreeMap::new();

        let sql = format!(
            "SELECT n.nspname::text, c.relname::text, c.relkind::text, a.attname::text, \
                    format_type(a.atttypid, a.atttypmod), NOT a.attnotnull, \
                    pg_get_expr(d.adbin, d.adrelid) \
             FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             LEFT JOIN pg_attribute a ON a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped \
             LEFT JOIN pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum \
             WHERE c.relkind IN ('r', 'p', 'v', 'm', 'f') AND {SYSTEM_SCHEMAS} \
             ORDER BY 1, 2, a.attnum"
        );
        for r in client.query(&sql, &[]).await.map_err(pg_error)? {
            let schema: String = r.get(0);
            let name: String = r.get(1);
            let kind: String = r.get(2);
            let table = tables
                .entry((schema.clone(), name.clone()))
                .or_insert_with(|| TableInfo {
                    schema: Some(schema),
                    name,
                    is_view: kind == "v" || kind == "m",
                    ..Default::default()
                });
            if let Some(column) = r.get::<_, Option<String>>(3) {
                table.columns.push(ColumnInfo {
                    name: column,
                    data_type: r.get::<_, Option<String>>(4).unwrap_or_default(),
                    nullable: r.get::<_, Option<bool>>(5).unwrap_or(true),
                    is_primary_key: false,
                    default_value: r.get(6),
                });
            }
        }

        let sql = format!(
            "SELECT n.nspname::text, t.relname::text, i.relname::text, \
                    x.indisunique AND x.indpred IS NULL, x.indisprimary, \
                    pg_get_indexdef(x.indexrelid, k.ord, true) \
             FROM pg_index x \
             JOIN pg_class t ON t.oid = x.indrelid \
             JOIN pg_class i ON i.oid = x.indexrelid \
             JOIN pg_namespace n ON n.oid = t.relnamespace \
             CROSS JOIN LATERAL generate_series(1, x.indnkeyatts::int) AS k(ord) \
             WHERE {SYSTEM_SCHEMAS} ORDER BY 1, 2, 3, k.ord"
        );
        for r in client.query(&sql, &[]).await.map_err(pg_error)? {
            let Some(table) = tables.get_mut(&(r.get(0), r.get(1))) else {
                continue;
            };
            let name: String = r.get(2);
            let column: String = r.get::<_, String>(5).trim_matches('"').to_string();
            let primary: bool = r.get(4);
            if primary {
                for c in table.columns.iter_mut().filter(|c| c.name == column) {
                    c.is_primary_key = true;
                }
            }
            match table.indexes.last_mut().filter(|i| i.name == name) {
                Some(index) => index.columns.push(column),
                None => table.indexes.push(IndexInfo {
                    name,
                    columns: vec![column],
                    unique: r.get(3),
                    primary,
                }),
            }
        }

        let sql = format!(
            "SELECT n.nspname::text, t.relname::text, a.attname::text, fn.nspname::text, \
                    ft.relname::text, fa.attname::text, c.conname::text \
             FROM pg_constraint c \
             JOIN pg_class t ON t.oid = c.conrelid \
             JOIN pg_namespace n ON n.oid = t.relnamespace \
             JOIN pg_class ft ON ft.oid = c.confrelid \
             JOIN pg_namespace fn ON fn.oid = ft.relnamespace \
             CROSS JOIN LATERAL unnest(c.conkey, c.confkey) AS k(att, fatt) \
             JOIN pg_attribute a ON a.attrelid = c.conrelid AND a.attnum = k.att \
             JOIN pg_attribute fa ON fa.attrelid = c.confrelid AND fa.attnum = k.fatt \
             WHERE c.contype = 'f' AND {SYSTEM_SCHEMAS}"
        );
        for r in client.query(&sql, &[]).await.map_err(pg_error)? {
            if let Some(table) = tables.get_mut(&(r.get(0), r.get(1))) {
                table.foreign_keys.push(ForeignKeyInfo {
                    name: r.get(6),
                    from_column: r.get(2),
                    to_schema: Some(r.get(3)),
                    to_table: r.get(4),
                    to_column: r.get(5),
                });
            }
        }

        let mut routines = Vec::new();
        let sql = format!(
            "SELECT n.nspname::text, p.proname::text, p.prokind::text, pg_get_functiondef(p.oid) \
             FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
             WHERE p.prokind IN ('f', 'p') AND {SYSTEM_SCHEMAS} \
               AND NOT EXISTS (SELECT 1 FROM pg_depend d WHERE d.objid = p.oid AND d.deptype = 'e') \
             ORDER BY 1, 2"
        );
        // Servers older than PostgreSQL 11 have no prokind; browsing still works without routines.
        for r in client.query(&sql, &[]).await.unwrap_or_default() {
            let kind: String = r.get(2);
            routines.push(RoutineInfo {
                schema: Some(r.get(0)),
                name: r.get(1),
                kind: if kind == "p" {
                    RoutineKind::Procedure
                } else {
                    RoutineKind::Function
                },
                table: None,
                definition: r.get::<_, Option<String>>(3).unwrap_or_default(),
            });
        }
        let sql = format!(
            "SELECT n.nspname::text, tg.tgname::text, t.relname::text, pg_get_triggerdef(tg.oid, true) \
             FROM pg_trigger tg \
             JOIN pg_class t ON t.oid = tg.tgrelid \
             JOIN pg_namespace n ON n.oid = t.relnamespace \
             WHERE NOT tg.tgisinternal AND {SYSTEM_SCHEMAS} ORDER BY 1, 2"
        );
        for r in client.query(&sql, &[]).await.map_err(pg_error)? {
            routines.push(RoutineInfo {
                schema: Some(r.get(0)),
                name: r.get(1),
                kind: RoutineKind::Trigger,
                table: Some(r.get(2)),
                definition: r.get(3),
            });
        }

        Ok(DatabaseSchema {
            tables: tables.into_values().collect(),
            routines,
        })
    }

    async fn fetch_table(&self, query: &TableQuery) -> DbResult<QueryResult> {
        let start = Instant::now();
        let client = self.client().await?;
        self.track(&client);

        let mut params = Vec::new();
        let where_clause = query
            .compile_where(DbKind::Postgres, &mut params)
            .map_err(|e| DbError::Filter(e.to_string()))?;
        let params: Vec<TextParam> = params.iter().map(filter_param).collect();

        let q = |name: &str| quote_ident(DbKind::Postgres, name);
        let select = if query.joined() {
            query.select_sql(DbKind::Postgres, |column, source| {
                format!(
                    "{source}::text AS {}",
                    quote_ident(DbKind::Postgres, &column.name)
                )
            })
        } else if query.columns.is_empty() {
            "*".to_string()
        } else {
            query
                .columns
                .iter()
                .map(|c| format!("{}::text", q(&c.name)))
                .collect::<Vec<_>>()
                .join(", ")
        };
        // Qualified with the alias: a bare name would sort by the `::text` output column.
        let order_key = |name: &str| {
            let json = query
                .filter_columns()
                .iter()
                .any(|c| c.name == name && c.class() == TypeClass::Json);
            let source = if query.joined() {
                query.col_sql(DbKind::Postgres, name)
            } else {
                format!("_t.{}", q(name))
            };
            format!("{source}{}", if json { "::text" } else { "" })
        };
        let mut order: Vec<String> = query
            .sorts
            .iter()
            .map(|s| format!("{} {}", order_key(&s.column), s.dir.sql_keyword()))
            .collect();
        for key in &query.key_columns {
            if !query.sorts.iter().any(|s| &s.column == key) {
                order.push(order_key(key));
            }
        }
        let order = if order.is_empty() {
            String::new()
        } else {
            format!(" ORDER BY {}", order.join(", "))
        };
        let from = if query.joined() {
            query.from_sql(DbKind::Postgres)
        } else {
            format!(
                "{} AS _t",
                quote_table(DbKind::Postgres, query.schema.as_deref(), &query.table)
            )
        };
        let sql = format!(
            "SELECT {select} FROM {from}{where_clause}{order} LIMIT {} OFFSET {}",
            query.limit,
            query.offset
        );

        let pg_rows = client.query(&sql, &refs(&params)).await.map_err(pg_error)?;
        let rows = pg_rows
            .iter()
            .map(|row| {
                (0..row.len())
                    .map(|i| {
                        let class = query
                            .filter_columns()
                            .get(i)
                            .map_or(TypeClass::Other, |c| c.class());
                        cell(row.get::<_, Option<&str>>(i), class)
                    })
                    .collect()
            })
            .collect();
        Ok(QueryResult {
            columns: query.filter_columns(),
            rows,
            elapsed_ms: start.elapsed().as_millis(),
            executed_sql: Some(sql),
            ..Default::default()
        })
    }

    async fn count_table(&self, query: &TableQuery) -> DbResult<u64> {
        let client = self.client().await?;
        let mut params = Vec::new();
        let where_clause = query
            .compile_where(DbKind::Postgres, &mut params)
            .map_err(|e| DbError::Filter(e.to_string()))?;
        let params: Vec<TextParam> = params.iter().map(filter_param).collect();
        let from = if query.joined() {
            query.from_sql(DbKind::Postgres)
        } else {
            quote_table(DbKind::Postgres, query.schema.as_deref(), &query.table)
        };
        let sql = format!("SELECT COUNT(*) FROM {from}{where_clause}");
        let row = client
            .query_one(&sql, &refs(&params))
            .await
            .map_err(pg_error)?;
        Ok(row.get::<_, i64>(0).max(0) as u64)
    }

    async fn execute_script(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        self.execute_script_with_tx(sql, max_rows, false).await
    }

    async fn execute_read_only(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        let client = self.connect().await?;
        self.track(&client);
        // The first query fixes the mode, so the script cannot switch it back to read-write.
        client
            .batch_execute("BEGIN READ ONLY; SELECT 1")
            .await
            .map_err(pg_error)?;
        let results = self.script(&client, sql, max_rows).await;
        let _ = client.batch_execute("ROLLBACK").await;
        results
    }

    async fn execute_script_with_tx(
        &self,
        sql: &str,
        max_rows: usize,
        use_transaction: bool,
    ) -> DbResult<Vec<QueryResult>> {
        // A private session: an unfinished transaction cannot leak into browsing.
        let client = self.connect().await?;
        self.track(&client);
        if use_transaction {
            client.batch_execute("BEGIN").await.map_err(pg_error)?;
            match self.script(&client, sql, max_rows).await {
                Ok(results) => {
                    client.batch_execute("COMMIT").await.map_err(pg_error)?;
                    Ok(results)
                }
                Err(e) => {
                    let _ = client.batch_execute("ROLLBACK").await;
                    Err(e)
                }
            }
        } else {
            self.script(&client, sql, max_rows).await
        }
    }

    async fn begin_transaction(&self) -> DbResult<Arc<dyn TransactionSession>> {
        let client = self.connect().await?;
        let cancel_token = client.cancel_token();
        client.batch_execute("BEGIN").await.map_err(pg_error)?;
        Ok(Arc::new(PostgresTxSession {
            client: tokio::sync::Mutex::new(Some(client)),
            cancel_token,
            tls: self.tls.is_some(),
        }))
    }

    async fn apply_changes(
        &self,
        schema: Option<&str>,
        table: &str,
        changes: &[RowChange],
    ) -> DbResult<u64> {
        // Dropping the client on an error path rolls the transaction back.
        let client = self.connect().await?;
        client.batch_execute("BEGIN").await.map_err(pg_error)?;
        let mut total = 0;
        for change in changes {
            let mut values = Vec::new();
            let sql = change_sql(DbKind::Postgres, schema, table, change, &mut |v| {
                values.push(value_param(v));
                format!("${}", values.len())
            });
            let affected = client
                .execute(&sql, &refs(&values))
                .await
                .map_err(pg_error)?;
            if change.expects_one_row() && affected != 1 {
                return Err(DbError::Query(format!(
                    "Expected to change exactly one row, but {affected} matched. Nothing was saved; refresh and try again."
                )));
            }
            total += affected;
        }
        client.batch_execute("COMMIT").await.map_err(pg_error)?;
        Ok(total)
    }

    async fn table_ddl(&self, table: &TableInfo) -> DbResult<String> {
        let client = self.client().await?;
        let target = quote_table(DbKind::Postgres, table.schema.as_deref(), &table.name);
        let q = |name: &str| quote_ident(DbKind::Postgres, name);
        if table.is_view {
            let params = [TextParam(Some(target.clone()))];
            let row = client
                .query_one(
                    "SELECT pg_get_viewdef($1::text::regclass, true)",
                    &refs(&params),
                )
                .await
                .map_err(pg_error)?;
            let body: String = row.get(0);
            return Ok(format!("CREATE OR REPLACE VIEW {target} AS\n{body}"));
        }
        let mut lines: Vec<String> = table
            .columns
            .iter()
            .map(|c| {
                let mut line = format!("    {} {}", q(&c.name), c.data_type);
                if !c.nullable {
                    line.push_str(" NOT NULL");
                }
                if let Some(d) = &c.default_value {
                    line.push_str(&format!(" DEFAULT {d}"));
                }
                line
            })
            .collect();
        let params = [TextParam(Some(target.clone()))];
        let constraints = client
            .query(
                "SELECT conname::text, pg_get_constraintdef(oid, true) FROM pg_constraint \
                 WHERE conrelid = $1::text::regclass ORDER BY contype DESC, conname",
                &refs(&params),
            )
            .await
            .map_err(pg_error)?;
        for r in &constraints {
            let name: String = r.get(0);
            let def: String = r.get(1);
            lines.push(format!("    CONSTRAINT {} {def}", q(&name)));
        }
        let mut ddl = format!("CREATE TABLE {target} (\n{}\n);", lines.join(",\n"));
        let indexes = client
            .query(
                "SELECT pg_get_indexdef(indexrelid) FROM pg_index x WHERE indrelid = $1::text::regclass \
                 AND NOT EXISTS (SELECT 1 FROM pg_constraint c WHERE c.conindid = x.indexrelid)",
                &refs(&params),
            )
            .await
            .map_err(pg_error)?;
        for r in &indexes {
            ddl.push_str(&format!("\n\n{};", r.get::<_, String>(0)));
        }
        Ok(ddl)
    }

    async fn cancel(&self) {
        let tokens: Vec<CancelToken> = self
            .running
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        for token in tokens {
            let _ = match &self.tls {
                Some(tls) => token.cancel_query(tls.clone()).await,
                None => token.cancel_query(NoTls).await,
            };
        }
    }

    async fn close(&self) {
        self.cancel().await;
        let client = self.browse.lock().await.take();
        drop(client);
    }
}

struct PostgresTxSession {
    client: tokio::sync::Mutex<Option<Client>>,
    cancel_token: CancelToken,
    tls: bool,
}

#[async_trait]
impl TransactionSession for PostgresTxSession {
    async fn execute(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        let guard = self.client.lock().await;
        let client = guard
            .as_ref()
            .ok_or_else(|| DbError::Query("Transaction is already closed.".into()))?;
        run_pg_script(client, sql, max_rows).await
    }

    async fn commit(&self) -> DbResult<()> {
        let client = self
            .client
            .lock()
            .await
            .take()
            .ok_or_else(|| DbError::Query("Transaction is already closed.".into()))?;
        client.batch_execute("COMMIT").await.map_err(pg_error)
    }

    async fn rollback(&self) -> DbResult<()> {
        let Some(client) = self.client.lock().await.take() else {
            return Ok(());
        };
        client.batch_execute("ROLLBACK").await.map_err(pg_error)
    }

    async fn cancel(&self) {
        if self.tls {
            if let Ok(connector) = native_tls::TlsConnector::builder()
                .danger_accept_invalid_certs(true)
                .build()
            {
                let _ = self
                    .cancel_token
                    .cancel_query(postgres_native_tls::MakeTlsConnector::new(connector))
                    .await;
            }
        } else {
            let _ = self.cancel_token.cancel_query(NoTls).await;
        }
    }
}
