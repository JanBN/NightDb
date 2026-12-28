//! Microsoft SQL Server / Azure SQL driver over TDS (`tiberius`).
use async_trait::async_trait;
use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime};
use futures_util::TryStreamExt;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tiberius::error::Error as TdsError;
use tiberius::{
    AuthMethod, Client, ColumnData, ColumnType, Config, EncryptionLevel, Query, QueryItem,
    SqlBrowser,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

use nightdb_core::changes::{RowChange, change_sql};
use nightdb_core::driver::{
    DbDriver, DbError, DbResult, TransactionSession, quote_ident, quote_table,
};
use nightdb_core::filter::SqlParam;
use nightdb_core::model::{
    CellValue, ColumnInfo, ConnectionConfig, DatabaseSchema, DbKind, ForeignKeyInfo, IndexInfo,
    QueryResult, RoutineInfo, RoutineKind, TableInfo, TableQuery,
};
use nightdb_core::sql::{TokenKind, split_batches, split_statements, tokenize};

const DEFAULT_PORT: u16 = 1433;
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
const IDLE_CONNECTIONS: usize = 4;
/// Column name of the row count appended after data changing batches.
const ROW_COUNT: &str = "__nightdb_rows";

/// The options ODBC and SSMS switch on; `DATEFORMAT ymd` makes `yyyy-mm-dd` text mean
/// the same date on a server with a day-first language.
const SESSION_SETUP: &str = "SET ANSI_NULLS, ANSI_NULL_DFLT_ON, ANSI_PADDING, ANSI_WARNINGS, \
    ARITHABORT, CONCAT_NULL_YIELDS_NULL, QUOTED_IDENTIFIER ON; \
    SET DATEFORMAT ymd; SET TEXTSIZE 2147483647;";

/// TCP, or a named pipe for LocalDB and servers without TCP.
trait Transport: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Transport for T {}

type Conn = Client<Compat<Box<dyn Transport>>>;

#[derive(Debug, Clone)]
enum Param {
    Text(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    Bytes(Vec<u8>),
}

impl Param {
    fn text(value: impl Into<String>) -> Self {
        Param::Text(value.into())
    }
}

/// One result set as it came from the server.
#[derive(Default)]
struct Set {
    columns: Vec<ColumnInfo>,
    rows: Vec<Vec<CellValue>>,
    truncated: bool,
}

fn sql_error(e: TdsError) -> DbError {
    match e {
        TdsError::Server(s) => DbError::Query(s.message().to_string()),
        other => DbError::Query(other.to_string()),
    }
}

fn connection_error(e: impl std::fmt::Display) -> DbError {
    DbError::Connection(e.to_string())
}

fn type_name(kind: ColumnType) -> &'static str {
    use ColumnType as T;
    match kind {
        T::Bit | T::Bitn => "bit",
        T::Int1 => "tinyint",
        T::Int2 => "smallint",
        T::Int4 => "int",
        T::Int8 | T::Intn => "bigint",
        T::Float4 => "real",
        T::Float8 | T::Floatn => "float",
        T::Decimaln | T::Numericn => "decimal",
        T::Money | T::Money4 => "money",
        T::Datetime | T::Datetime4 | T::Datetimen => "datetime",
        T::Daten => "date",
        T::Timen => "time",
        T::Datetime2 => "datetime2",
        T::DatetimeOffsetn => "datetimeoffset",
        T::Guid => "uniqueidentifier",
        T::BigVarBin | T::BigBinary => "varbinary",
        T::Image => "image",
        T::BigVarChar => "varchar",
        T::BigChar => "char",
        T::NVarchar => "nvarchar",
        T::NChar => "nchar",
        T::Text => "text",
        T::NText => "ntext",
        T::Xml => "xml",
        T::Udt => "udt",
        T::SSVariant => "sql_variant",
        T::Null => "",
    }
}

fn date_from(base_year: i32, days: i64) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(base_year, 1, 1)?.checked_add_signed(Duration::try_days(days)?)
}

/// `.1200000` -> `.12`, a whole second -> nothing.
fn fraction(nanos: u32) -> String {
    if nanos == 0 {
        return String::new();
    }
    format!(".{nanos:09}").trim_end_matches('0').to_string()
}

fn format_time(t: NaiveTime) -> String {
    use chrono::Timelike;
    format!("{}{}", t.format("%H:%M:%S"), fraction(t.nanosecond()))
}

fn format_stamp(t: NaiveDateTime) -> String {
    format!("{} {}", t.date().format("%Y-%m-%d"), format_time(t.time()))
}

fn time_of(t: tiberius::time::Time) -> Option<NaiveTime> {
    let nanos = t.increments() * 10u64.pow(9u32.saturating_sub(u32::from(t.scale())));
    NaiveTime::from_num_seconds_from_midnight_opt(
        u32::try_from(nanos / 1_000_000_000).ok()?,
        (nanos % 1_000_000_000) as u32,
    )
}

fn stamp_of(t: tiberius::time::DateTime2) -> Option<NaiveDateTime> {
    Some(date_from(1, i64::from(t.date().days()))?.and_time(time_of(t.time())?))
}

/// Legacy `datetime`: days since 1900 and 1/300 second ticks.
fn datetime_text(days: i32, ticks: u32) -> Option<String> {
    let millis = (i64::from(ticks) * 1000 + 150) / 300;
    let day = date_from(1900, i64::from(days))?.and_time(NaiveTime::MIN);
    Some(format_stamp(day + Duration::milliseconds(millis)))
}

/// `datetimeoffset` travels as UTC plus the offset in minutes; show the local time.
fn offset_text(utc: NaiveDateTime, offset: i16) -> String {
    let local = utc + Duration::minutes(i64::from(offset));
    let sign = if offset < 0 { '-' } else { '+' };
    let minutes = offset.unsigned_abs();
    format!(
        "{} {sign}{:02}:{:02}",
        format_stamp(local),
        minutes / 60,
        minutes % 60
    )
}

fn decimal_text(value: i128, scale: u8) -> String {
    let scale = usize::from(scale);
    let sign = if value < 0 { "-" } else { "" };
    let digits = format!("{:0>width$}", value.unsigned_abs(), width = scale + 1);
    let (whole, part) = digits.split_at(digits.len() - scale);
    if part.is_empty() {
        format!("{sign}{whole}")
    } else {
        format!("{sign}{whole}.{part}")
    }
}

fn to_cell(data: &ColumnData<'_>) -> CellValue {
    use ColumnData as D;
    let cell = match data {
        D::U8(v) => v.map(|v| CellValue::Int(v.into())),
        D::I16(v) => v.map(|v| CellValue::Int(v.into())),
        D::I32(v) => v.map(|v| CellValue::Int(v.into())),
        D::I64(v) => v.map(CellValue::Int),
        // Going through the text form avoids showing 0.1f32 as 0.10000000149.
        D::F32(v) => v.map(|v| CellValue::Float(v.to_string().parse().unwrap_or(v.into()))),
        D::F64(v) => v.map(CellValue::Float),
        D::Bit(v) => v.map(CellValue::Bool),
        D::String(v) => v.as_ref().map(|v| CellValue::Text(v.to_string())),
        D::Guid(v) => v.map(|v| CellValue::Text(v.to_string().to_uppercase())),
        D::Binary(v) => v.as_ref().map(|v| CellValue::Bytes(v.to_vec())),
        D::Numeric(v) => v.map(|v| CellValue::Text(decimal_text(v.value(), v.scale()))),
        D::Xml(v) => v.as_ref().map(|v| CellValue::Text(v.to_string())),
        D::DateTime(v) => v
            .and_then(|v| datetime_text(v.days(), v.seconds_fragments()))
            .map(CellValue::Text),
        D::SmallDateTime(v) => v
            .and_then(|v| {
                datetime_text(v.days().into(), u32::from(v.seconds_fragments()) * 60 * 300)
            })
            .map(CellValue::Text),
        D::Time(v) => v.and_then(time_of).map(|t| CellValue::Text(format_time(t))),
        D::Date(v) => v
            .and_then(|v| date_from(1, v.days().into()))
            .map(|d| CellValue::Text(d.format("%Y-%m-%d").to_string())),
        D::DateTime2(v) => v
            .and_then(stamp_of)
            .map(|t| CellValue::Text(format_stamp(t))),
        D::DateTimeOffset(v) => v
            .and_then(|v| Some(offset_text(stamp_of(v.datetime2())?, v.offset())))
            .map(CellValue::Text),
    };
    cell.unwrap_or(CellValue::Null)
}

/// The exact width behind the nullable `Intn`/`Floatn` wire types.
fn refined_type(data: &ColumnData<'_>) -> Option<&'static str> {
    match data {
        ColumnData::U8(_) => Some("tinyint"),
        ColumnData::I16(_) => Some("smallint"),
        ColumnData::I32(_) => Some("int"),
        ColumnData::F32(_) => Some("real"),
        _ => None,
    }
}

/// Runs a batch and reads every result set, keeping at most `max_rows` rows of each.
async fn query(
    conn: &mut Conn,
    sql: &str,
    params: &[Param],
    max_rows: usize,
) -> Result<Vec<Set>, TdsError> {
    let mut stream = if params.is_empty() {
        // A plain batch, so that temporary tables and `SET` options outlive it.
        conn.simple_query(sql).await?
    } else {
        let mut request = Query::new(sql);
        for param in params {
            match param.clone() {
                Param::Text(v) => request.bind(v),
                Param::Int(v) => request.bind(v),
                Param::Float(v) => request.bind(v),
                Param::Bool(v) => request.bind(v),
                Param::Bytes(v) => request.bind(v),
            }
        }
        request.query(conn).await?
    };
    let mut sets: Vec<Set> = Vec::new();
    while let Some(item) = stream.try_next().await? {
        match item {
            QueryItem::Metadata(meta) => sets.push(Set {
                columns: meta
                    .columns()
                    .iter()
                    .map(|c| ColumnInfo::named(c.name(), type_name(c.column_type())))
                    .collect(),
                ..Default::default()
            }),
            QueryItem::Row(row) => {
                let Some(set) = sets.last_mut() else {
                    continue;
                };
                if set.rows.len() >= max_rows {
                    set.truncated = true;
                    continue;
                }
                let mut cells = Vec::with_capacity(set.columns.len());
                for (i, (column, data)) in row.cells().enumerate() {
                    if set.rows.is_empty()
                        && matches!(column.column_type(), ColumnType::Intn | ColumnType::Floatn)
                        && let Some(name) = refined_type(data)
                        && let Some(info) = set.columns.get_mut(i)
                    {
                        info.data_type = name.to_string();
                    }
                    cells.push(to_cell(data));
                }
                set.rows.push(cells);
            }
        }
    }
    Ok(sets)
}

fn text(row: &[CellValue], i: usize) -> String {
    match row.get(i) {
        None | Some(CellValue::Null) => String::new(),
        Some(v) => v.as_display_string(),
    }
}

fn opt_text(row: &[CellValue], i: usize) -> Option<String> {
    row.get(i).filter(|v| !v.is_null()).map(|_| text(row, i))
}

fn int(row: &[CellValue], i: usize) -> i64 {
    match row.get(i) {
        Some(CellValue::Int(v)) => *v,
        Some(CellValue::Bool(b)) => i64::from(*b),
        _ => 0,
    }
}

fn flag(row: &[CellValue], i: usize) -> bool {
    int(row, i) != 0
}

/// Type as written in DDL, from the values in `sys.columns`.
fn type_string(name: &str, max_length: i64, precision: i64, scale: i64) -> String {
    let length = |bytes_per_char: i64| {
        if max_length < 0 {
            "max".to_string()
        } else {
            (max_length / bytes_per_char).to_string()
        }
    };
    match name {
        "nvarchar" | "nchar" => format!("{name}({})", length(2)),
        "varchar" | "char" | "varbinary" | "binary" => format!("{name}({})", length(1)),
        "decimal" | "numeric" => format!("{name}({precision},{scale})"),
        "datetime2" | "time" | "datetimeoffset" => format!("{name}({scale})"),
        // Its historical name suggests a date; it is an 8 byte row version.
        "timestamp" => "rowversion".to_string(),
        _ => name.to_string(),
    }
}

/// Alias types show their base type; CLR types keep their own name.
const TYPE_NAME: &str = "CASE WHEN ty.is_user_defined = 1 AND ty.is_assembly_type = 0 \
    THEN TYPE_NAME(c.system_type_id) ELSE ty.name END";

fn base_type(data_type: &str) -> &str {
    data_type.split(['(', ' ']).next().unwrap_or("")
}

/// How a column is read in a table grid.
fn select_expression(column: &ColumnInfo) -> String {
    let name = quote_ident(DbKind::Mssql, &column.name);
    let source = format!("_t.{name}");
    match base_type(&column.data_type) {
        "bit" | "tinyint" | "smallint" | "int" | "bigint" | "decimal" | "numeric" | "float"
        | "real" | "date" | "time" | "datetime" | "datetime2" | "smalldatetime"
        | "datetimeoffset" | "char" | "varchar" | "text" | "nchar" | "nvarchar" | "ntext"
        | "binary" | "varbinary" | "image" | "uniqueidentifier" | "xml" | "rowversion"
        | "sysname" | "" => source,
        // The wire format is a binary float; this keeps all four decimals.
        "money" | "smallmoney" => format!("CONVERT(NVARCHAR(40), {source}, 2) AS {name}"),
        "sql_variant" => format!("CONVERT(NVARCHAR(4000), {source}) AS {name}"),
        "json" | "vector" => format!("CONVERT(NVARCHAR(MAX), {source}) AS {name}"),
        // hierarchyid, geometry, geography and other CLR types.
        _ => format!("{source}.ToString() AS {name}"),
    }
}

/// `ORDER BY` term; qualified so that it sorts the column, not the converted output.
fn order_expression(query: &TableQuery, columns: &[ColumnInfo], name: &str) -> String {
    let source = if query.joined() {
        query.col_sql(DbKind::Mssql, name)
    } else {
        format!("_t.{}", quote_ident(DbKind::Mssql, name))
    };
    let data_type = columns
        .iter()
        .find(|c| c.name == name)
        .map_or("", |c| base_type(&c.data_type));
    match data_type {
        "text" | "ntext" | "xml" | "json" | "vector" | "geometry" | "geography" => {
            format!("CONVERT(NVARCHAR(MAX), {source})")
        }
        "image" => format!("CONVERT(VARBINARY(MAX), {source})"),
        _ => source,
    }
}

fn where_clause(query: &TableQuery) -> DbResult<(String, Vec<Param>)> {
    let mut params = Vec::new();
    let sql = query
        .compile_where(DbKind::Mssql, &mut params)
        .map_err(|e| DbError::Filter(e.to_string()))?;
    let params = params
        .into_iter()
        .map(|p| match p {
            SqlParam::Text(v) => Param::Text(v),
            SqlParam::Int(v) => Param::Int(v),
            SqlParam::Float(v) => Param::Float(v),
            SqlParam::Bool(v) => Param::Bool(v),
        })
        .collect();
    Ok((sql, params))
}

fn page_sql(query: &TableQuery, where_sql: &str) -> String {
    let select = if query.joined() {
        query.select_sql(DbKind::Mssql, |column, source| {
            select_from(column, source)
        })
    } else if query.columns.is_empty() {
        "*".to_string()
    } else {
        query
            .columns
            .iter()
            .map(select_expression)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let columns = query.filter_columns();
    let mut order: Vec<String> = query
        .sorts
        .iter()
        .map(|s| {
            format!(
                "{} {}",
                order_expression(query, &columns, &s.column),
                s.dir.sql_keyword()
            )
        })
        .collect();
    for key in &query.key_columns {
        if !query.sorts.iter().any(|s| &s.column == key) {
            order.push(order_expression(query, &columns, key));
        }
    }
    // OFFSET is only allowed after ORDER BY.
    if order.is_empty() {
        order.push("(SELECT NULL)".to_string());
    }
    let from = if query.joined() {
        query.from_sql(DbKind::Mssql)
    } else {
        format!(
            "{} AS _t",
            quote_table(DbKind::Mssql, query.schema.as_deref(), &query.table)
        )
    };
    format!(
        "SELECT {select} FROM {from}{where_sql} ORDER BY {} OFFSET {} ROWS FETCH NEXT {} ROWS ONLY",
        order.join(", "),
        query.offset,
        query.limit.max(1)
    )
}

/// Converted read of `source`, without an alias. `select_sql` adds the alias when needed.
fn select_from(column: &ColumnInfo, source: &str) -> String {
    let name = quote_ident(DbKind::Mssql, &column.name);
    match base_type(&column.data_type) {
        "bit" | "tinyint" | "smallint" | "int" | "bigint" | "decimal" | "numeric" | "float"
        | "real" | "date" | "time" | "datetime" | "datetime2" | "smalldatetime"
        | "datetimeoffset" | "char" | "varchar" | "text" | "nchar" | "nvarchar" | "ntext"
        | "binary" | "varbinary" | "image" | "uniqueidentifier" | "xml" | "rowversion"
        | "sysname" | "" => source.to_string(),
        "money" | "smallmoney" => format!("CONVERT(NVARCHAR(40), {source}, 2) AS {name}"),
        "sql_variant" => format!("CONVERT(NVARCHAR(4000), {source}) AS {name}"),
        "json" | "vector" => format!("CONVERT(NVARCHAR(MAX), {source}) AS {name}"),
        _ => format!("{source}.ToString() AS {name}"),
    }
}

/// Statement and values for one staged change. `types` maps columns to their base type.
fn change_statement(
    schema: Option<&str>,
    table: &str,
    change: &RowChange,
    types: &HashMap<String, String>,
) -> (String, Vec<Param>) {
    // Column names in the order `change_sql` asks for their values.
    let keys = |key: &'_ [(String, CellValue)]| {
        key.iter()
            .filter(|(_, v)| !v.is_null())
            .map(|(c, _)| (c.clone(), true))
            .collect::<Vec<_>>()
    };
    let sets = |values: &'_ [(String, CellValue)]| {
        values
            .iter()
            .map(|(c, _)| (c.clone(), false))
            .collect::<Vec<_>>()
    };
    let order = match change {
        RowChange::Update { key, set } => [sets(set), keys(key)].concat(),
        RowChange::Insert { values } => sets(values),
        RowChange::Delete { key } | RowChange::Cascade { key, .. } => keys(key),
    };
    let mut order = order.into_iter();
    let mut params = Vec::new();
    let sql = change_sql(DbKind::Mssql, schema, table, change, &mut |value| {
        let (column, is_key) = order.next().unwrap_or_default();
        let param = match value {
            // A typed NULL parameter would not convert to every column type.
            CellValue::Null => return "NULL".to_string(),
            CellValue::Bool(v) => Param::Bool(*v),
            CellValue::Int(v) => Param::Int(*v),
            CellValue::Float(v) => Param::Float(*v),
            CellValue::Text(v) => Param::Text(v.clone()),
            CellValue::Bytes(v) => Param::Bytes(v.clone()),
        };
        params.push(param);
        let placeholder = format!("@P{}", params.len());
        match types.get(&column).map(String::as_str) {
            Some("money" | "smallmoney") => format!("CONVERT(MONEY, {placeholder})"),
            // An nvarchar key would turn the index seek on a varchar column into a scan.
            Some("varchar" | "char") if is_key => {
                format!("CONVERT(VARCHAR(8000), {placeholder})")
            }
            _ => placeholder,
        }
    });
    (sql, params)
}

/// First word of a statement, upper case.
fn first_word(sql: &str) -> String {
    tokenize(sql, DbKind::Mssql)
        .into_iter()
        .find(|(t, _)| !matches!(t, TokenKind::Space | TokenKind::Comment))
        .map_or(String::new(), |(_, r)| sql[r].to_ascii_uppercase())
}

/// The server reports row counts only alongside result sets we cannot see, so ask for the
/// count of a batch ending in a data change.
fn wants_row_count(batch: &str) -> bool {
    // A routine body reaches to the end of the batch; nothing may be appended to it.
    !matches!(first_word(batch).as_str(), "CREATE" | "ALTER")
        && split_statements(batch, DbKind::Mssql).last().is_some_and(|r| {
            matches!(
                first_word(&batch[r.clone()]).as_str(),
                "INSERT" | "UPDATE" | "DELETE" | "MERGE"
            )
        })
}

pub struct MssqlDriver {
    host: String,
    port: u16,
    instance: Option<String>,
    database: String,
    username: String,
    password: String,
    ssl: bool,
    /// Connections ready for browsing, so a slow count does not hold up the next page.
    idle: Mutex<Vec<Conn>>,
    cancel: watch::Sender<()>,
}

impl MssqlDriver {
    pub fn from_config(cfg: &ConnectionConfig) -> Self {
        let mut host = cfg.host.trim();
        let mut instance = None;
        // `\\.\pipe\...` is a pipe path, `server\instance` a named instance.
        if !host.starts_with(r"\\")
            && let Some((server, name)) = host.split_once('\\')
        {
            host = server;
            instance = Some(name.to_string());
        }
        let host = match host {
            "." | "(local)" | "" => "localhost",
            other => other,
        };
        Self {
            host: host.to_string(),
            port: if cfg.port == 0 { DEFAULT_PORT } else { cfg.port },
            instance,
            database: cfg.database.trim().to_string(),
            username: cfg.username.trim().to_string(),
            password: cfg.password.clone(),
            ssl: cfg.ssl,
            idle: Mutex::new(Vec::new()),
            cancel: watch::Sender::new(()),
        }
    }

    fn config(&self, host: &str, port: u16) -> DbResult<Config> {
        let mut config = Config::new();
        config.host(host);
        config.application_name("NightDB");
        if !self.database.is_empty() {
            config.database(&self.database);
        }
        // With the default port a named instance is looked up through SQL Browser.
        match &self.instance {
            Some(name) if port == DEFAULT_PORT => config.instance_name(name),
            _ => config.port(port),
        }
        config.authentication(if !self.username.is_empty() {
            if self.username.contains('\\') {
                windows_login(&self.username, &self.password)?
            } else {
                AuthMethod::sql_server(&self.username, &self.password)
            }
        } else {
            integrated_login()?
        });
        if self.ssl {
            config.encryption(EncryptionLevel::Required);
        } else if host.starts_with(r"\\.\pipe\") {
            // Nothing leaves the machine, and LocalDB drops the TLS handshake on its pipe.
            config.encryption(EncryptionLevel::NotSupported);
        } else {
            // Encrypt the login only and accept the self signed certificate most servers have.
            config.encryption(EncryptionLevel::Off);
            config.trust_cert();
        }
        // Long queries are stopped with Cancel, not by a timer.
        config.command_timeout(None);
        config.lossy_utf16_decoding(true);
        Ok(config)
    }

    async fn handshake(&self, host: &str, port: u16) -> Result<DbResult<Conn>, (String, u16)> {
        let config = match self.config(host, port) {
            Ok(c) => c,
            Err(e) => return Ok(Err(e)),
        };
        let transport: DbResult<Box<dyn Transport>> = if host.starts_with(r"\\") {
            open_pipe(host)
        } else {
            let tcp = if self.instance.is_some() && port == DEFAULT_PORT {
                TcpStream::connect_named(&config)
                    .await
                    .map_err(connection_error)
            } else {
                TcpStream::connect(config.get_addr())
                    .await
                    .map_err(connection_error)
            };
            tcp.map(|tcp| {
                let _ = tcp.set_nodelay(true);
                Box::new(tcp) as Box<dyn Transport>
            })
        };
        let transport = match transport {
            Ok(t) => t,
            Err(e) => return Ok(Err(e)),
        };
        match Client::connect(config, transport.compat_write()).await {
            Ok(client) => Ok(Ok(client)),
            // Azure SQL sends the client on to the node that holds the database.
            Err(TdsError::Routing { host, port }) => Err((host, port)),
            Err(TdsError::Server(s)) => Ok(Err(connection_error(s.message()))),
            Err(e) => Ok(Err(connection_error(e))),
        }
    }

    async fn open(&self) -> DbResult<Conn> {
        let connect = async {
            let mut conn = match self.handshake(&self.host, self.port).await {
                Ok(Ok(conn)) => conn,
                Ok(Err(err)) => {
                    match local_pipe_path(&self.host, self.instance.as_deref(), self.port, self.ssl)
                    {
                        Some(pipe) => match self.handshake(&pipe, self.port).await {
                            Ok(Ok(conn)) => conn,
                            _ => return Err(err),
                        },
                        None => return Err(err),
                    }
                }
                Err((host, port)) => self
                    .handshake(&host, port)
                    .await
                    .map_err(|_| connection_error("The server redirected twice"))??,
            };
            query(&mut conn, SESSION_SETUP, &[], 0)
                .await
                .map_err(sql_error)?;
            Ok(conn)
        };
        tokio::time::timeout(CONNECT_TIMEOUT, connect)
            .await
            .map_err(|_| connection_error("Timed out connecting to the server"))?
    }

    fn put_back(&self, conn: Conn) {
        let mut idle = self.idle.lock().unwrap_or_else(|e| e.into_inner());
        if idle.len() < IDLE_CONNECTIONS {
            idle.push(conn);
        }
    }

    /// Runs a read on a pooled connection; reconnects if the server had dropped it.
    async fn read(&self, sql: &str, params: &[Param]) -> DbResult<Vec<Set>> {
        loop {
            let pooled = self.idle.lock().unwrap_or_else(|e| e.into_inner()).pop();
            let reused = pooled.is_some();
            let mut conn = match pooled {
                Some(c) => c,
                None => self.open().await?,
            };
            match query(&mut conn, sql, params, usize::MAX).await {
                Ok(sets) => {
                    self.put_back(conn);
                    return Ok(sets);
                }
                Err(TdsError::Io { .. }) if reused => {}
                Err(e) => return Err(sql_error(e)),
            }
        }
    }

    async fn rows(&self, sql: &str, params: &[Param]) -> DbResult<Vec<Vec<CellValue>>> {
        let sets = self.read(sql, params).await?;
        Ok(sets.into_iter().next().map(|s| s.rows).unwrap_or_default())
    }

    /// Cancel drops the work together with its connection, which makes the server abort it.
    async fn cancellable<T>(&self, work: impl Future<Output = DbResult<T>> + Send) -> DbResult<T> {
        let mut cancelled = self.cancel.subscribe();
        tokio::select! {
            result = work => result,
            _ = cancelled.changed() => Err(DbError::Query("Query cancelled".to_string())),
        }
    }

    async fn script(
        &self,
        sql: &str,
        max_rows: usize,
        use_transaction: bool,
    ) -> DbResult<Vec<QueryResult>> {
        // A private session: an unfinished transaction cannot leak into browsing.
        let mut conn = self.open().await?;
        if use_transaction {
            query(&mut conn, "BEGIN TRANSACTION", &[], 0)
                .await
                .map_err(sql_error)?;
        }
        let res = run_mssql_batches(&mut conn, sql, max_rows, use_transaction).await;
        if use_transaction {
            match &res {
                Ok(_) => {
                    query(&mut conn, "COMMIT TRANSACTION", &[], 0)
                        .await
                        .map_err(sql_error)?;
                }
                Err(_) => {
                    let _ = query(&mut conn, "ROLLBACK TRANSACTION", &[], 0).await;
                }
            }
        }
        res
    }

    /// SQL Server has no read-only transaction, so whatever the script did is undone.
    async fn rolled_back_script(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        let mut conn = self.open().await?;
        query(&mut conn, "BEGIN TRANSACTION", &[], 0)
            .await
            .map_err(sql_error)?;
        let res = run_mssql_batches(&mut conn, sql, max_rows, true).await;
        let _ = query(&mut conn, "IF @@TRANCOUNT > 0 ROLLBACK TRANSACTION", &[], 0).await;
        res
    }

    async fn view_or_table_columns(&self, target: &str) -> DbResult<Vec<Vec<CellValue>>> {
        let sql = format!(
            "SELECT c.name, {TYPE_NAME}, c.max_length, c.precision, c.scale, c.is_nullable, \
                    dc.definition, ic.seed_value, ic.increment_value, cc.definition, cc.is_persisted, \
                    dc.name \
             FROM sys.columns c \
             JOIN sys.types ty ON ty.user_type_id = c.user_type_id \
             LEFT JOIN sys.default_constraints dc ON dc.object_id = c.default_object_id \
             LEFT JOIN (SELECT object_id, column_id, CONVERT(NVARCHAR(40), seed_value) AS seed_value, \
                               CONVERT(NVARCHAR(40), increment_value) AS increment_value \
                        FROM sys.identity_columns) ic \
               ON ic.object_id = c.object_id AND ic.column_id = c.column_id \
             LEFT JOIN sys.computed_columns cc \
               ON cc.object_id = c.object_id AND cc.column_id = c.column_id \
             WHERE c.object_id = OBJECT_ID(@P1) ORDER BY c.column_id"
        );
        self.rows(&sql, &[Param::text(target)]).await
    }
}

#[cfg(windows)]
fn integrated_login() -> DbResult<AuthMethod> {
    Ok(AuthMethod::Integrated)
}

#[cfg(not(windows))]
fn integrated_login() -> DbResult<AuthMethod> {
    Err(connection_error("Enter a user name and password"))
}

#[cfg(windows)]
fn windows_login(user: &str, password: &str) -> DbResult<AuthMethod> {
    Ok(AuthMethod::windows(user, password))
}

#[cfg(not(windows))]
fn windows_login(_user: &str, _password: &str) -> DbResult<AuthMethod> {
    Err(connection_error(
        "Windows domain logins work only on Windows; use a SQL Server login",
    ))
}

#[cfg(windows)]
fn open_pipe(path: &str) -> DbResult<Box<dyn Transport>> {
    let pipe = tokio::net::windows::named_pipe::ClientOptions::new()
        .open(path)
        .map_err(connection_error)?;
    Ok(Box::new(pipe))
}

#[cfg(not(windows))]
fn open_pipe(_path: &str) -> DbResult<Box<dyn Transport>> {
    Err(connection_error("Named pipes are only available on Windows"))
}

/// Named pipe path for a local SQL Server instance when TCP/SQL Browser is disabled.
#[cfg(windows)]
fn local_pipe_path(host: &str, instance: Option<&str>, port: u16, ssl: bool) -> Option<String> {
    if ssl || port != DEFAULT_PORT {
        return None;
    }
    let is_local = host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1";
    if !is_local {
        return None;
    }
    match instance {
        Some(name) if !name.is_empty() && !name.eq_ignore_ascii_case("MSSQLSERVER") => {
            Some(format!(r"\\.\pipe\MSSQL${name}\sql\query"))
        }
        _ => Some(r"\\.\pipe\sql\query".to_string()),
    }
}

#[cfg(not(windows))]
fn local_pipe_path(_host: &str, _instance: Option<&str>, _port: u16, _ssl: bool) -> Option<String> {
    None
}

#[async_trait]
impl DbDriver for MssqlDriver {
    fn kind(&self) -> DbKind {
        DbKind::Mssql
    }

    async fn list_databases(&self) -> DbResult<Vec<String>> {
        let rows = self
            .rows(
                "SELECT name FROM sys.databases WHERE state = 0 AND HAS_DBACCESS(name) = 1 ORDER BY name",
                &[],
            )
            .await?;
        Ok(rows.iter().map(|r| text(r, 0)).collect())
    }

    async fn list_database_sizes(&self) -> DbResult<std::collections::HashMap<String, u64>> {
        let rows = self
            .rows(
                "SELECT d.name, CAST(SUM(CAST(mf.size AS BIGINT)) * 8192 AS BIGINT) \
                 FROM sys.databases d \
                 JOIN sys.master_files mf ON mf.database_id = d.database_id \
                 WHERE d.state = 0 AND HAS_DBACCESS(d.name) = 1 \
                 GROUP BY d.name",
                &[],
            )
            .await?;
        let mut sizes = std::collections::HashMap::with_capacity(rows.len());
        for r in rows {
            let name = text(&r, 0);
            let bytes = match r.get(1) {
                Some(CellValue::Int(n)) if *n >= 0 => Some(*n as u64),
                Some(CellValue::Float(f)) if *f >= 0.0 => Some(*f as u64),
                _ => None,
            };
            if !name.is_empty()
                && let Some(b) = bytes
            {
                sizes.insert(name, b);
            }
        }
        Ok(sizes)
    }

    async fn list_schema(&self) -> DbResult<DatabaseSchema> {
        type Key = (String, String);
        let mut tables: BTreeMap<Key, TableInfo> = BTreeMap::new();

        let sql = format!(
            "SELECT s.name, o.name, o.type, c.name, {TYPE_NAME}, c.max_length, c.precision, c.scale, \
                    c.is_nullable, dc.definition \
             FROM sys.objects o \
             JOIN sys.schemas s ON s.schema_id = o.schema_id \
             LEFT JOIN sys.columns c ON c.object_id = o.object_id \
             LEFT JOIN sys.types ty ON ty.user_type_id = c.user_type_id \
             LEFT JOIN sys.default_constraints dc ON dc.object_id = c.default_object_id \
             WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0 \
             ORDER BY s.name, o.name, c.column_id"
        );
        for r in self.rows(&sql, &[]).await? {
            let (schema, name) = (text(&r, 0), text(&r, 1));
            let table = tables
                .entry((schema.clone(), name.clone()))
                .or_insert_with(|| TableInfo {
                    schema: Some(schema),
                    name,
                    is_view: text(&r, 2).trim() == "V",
                    ..Default::default()
                });
            if let Some(column) = opt_text(&r, 3) {
                table.columns.push(ColumnInfo {
                    name: column,
                    data_type: type_string(&text(&r, 4), int(&r, 5), int(&r, 6), int(&r, 7)),
                    nullable: flag(&r, 8),
                    is_primary_key: false,
                    default_value: opt_text(&r, 9),
                });
            }
        }

        let rows = self
            .rows(
                "SELECT s.name, t.name, i.name, \
                        CONVERT(BIT, CASE WHEN i.has_filter = 0 THEN i.is_unique ELSE 0 END), \
                        i.is_primary_key, c.name \
                 FROM sys.indexes i \
                 JOIN sys.objects t ON t.object_id = i.object_id AND t.is_ms_shipped = 0 \
                 JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
                 JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
                 WHERE i.type > 0 AND i.name IS NOT NULL AND ic.is_included_column = 0 \
                 ORDER BY s.name, t.name, i.name, ic.key_ordinal, ic.index_column_id",
                &[],
            )
            .await?;
        for r in rows {
            let Some(table) = tables.get_mut(&(text(&r, 0), text(&r, 1))) else {
                continue;
            };
            let (name, column, primary) = (text(&r, 2), text(&r, 5), flag(&r, 4));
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
                    unique: flag(&r, 3),
                    primary,
                }),
            }
        }

        let rows = self
            .rows(
                "SELECT s.name, t.name, c.name, rs.name, rt.name, rc.name, \
                        OBJECT_NAME(k.constraint_object_id) \
                 FROM sys.foreign_key_columns k \
                 JOIN sys.objects t ON t.object_id = k.parent_object_id \
                 JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 JOIN sys.columns c ON c.object_id = k.parent_object_id AND c.column_id = k.parent_column_id \
                 JOIN sys.objects rt ON rt.object_id = k.referenced_object_id \
                 JOIN sys.schemas rs ON rs.schema_id = rt.schema_id \
                 JOIN sys.columns rc ON rc.object_id = k.referenced_object_id \
                                    AND rc.column_id = k.referenced_column_id \
                 ORDER BY s.name, t.name, k.constraint_object_id, k.constraint_column_id",
                &[],
            )
            .await?;
        for r in rows {
            if let Some(table) = tables.get_mut(&(text(&r, 0), text(&r, 1))) {
                table.foreign_keys.push(ForeignKeyInfo {
                    name: text(&r, 6),
                    from_column: text(&r, 2),
                    to_schema: Some(text(&r, 3)),
                    to_table: text(&r, 4),
                    to_column: text(&r, 5),
                });
            }
        }

        let mut routines = Vec::new();
        // The definition is NULL for encrypted modules and without VIEW DEFINITION.
        let rows = self
            .rows(
                "SELECT s.name, o.name, o.type, m.definition \
                 FROM sys.objects o \
                 JOIN sys.schemas s ON s.schema_id = o.schema_id \
                 LEFT JOIN sys.sql_modules m ON m.object_id = o.object_id \
                 WHERE o.type IN ('P', 'PC', 'FN', 'IF', 'TF', 'FS', 'FT') AND o.is_ms_shipped = 0 \
                 ORDER BY s.name, o.name",
                &[],
            )
            .await?;
        for r in rows {
            routines.push(RoutineInfo {
                schema: Some(text(&r, 0)),
                name: text(&r, 1),
                kind: if text(&r, 2).starts_with('P') {
                    RoutineKind::Procedure
                } else {
                    RoutineKind::Function
                },
                table: None,
                definition: text(&r, 3),
            });
        }
        let rows = self
            .rows(
                "SELECT s.name, tr.name, t.name, m.definition \
                 FROM sys.triggers tr \
                 JOIN sys.objects t ON t.object_id = tr.parent_id \
                 JOIN sys.schemas s ON s.schema_id = t.schema_id \
                 LEFT JOIN sys.sql_modules m ON m.object_id = tr.object_id \
                 WHERE tr.parent_class = 1 AND tr.is_ms_shipped = 0 \
                 ORDER BY s.name, tr.name",
                &[],
            )
            .await?;
        for r in rows {
            routines.push(RoutineInfo {
                schema: Some(text(&r, 0)),
                name: text(&r, 1),
                kind: RoutineKind::Trigger,
                table: Some(text(&r, 2)),
                definition: text(&r, 3),
            });
        }

        Ok(DatabaseSchema {
            tables: tables.into_values().collect(),
            routines,
        })
    }

    async fn fetch_table(&self, query: &TableQuery) -> DbResult<QueryResult> {
        let start = Instant::now();
        let (where_sql, params) = where_clause(query)?;
        let sql = page_sql(query, &where_sql);
        let set = self
            .cancellable(self.read(&sql, &params))
            .await?
            .into_iter()
            .next()
            .unwrap_or_default();
        Ok(QueryResult {
            // The schema supplies the header, so converted columns keep their real type.
            columns: if query.columns.is_empty() && !query.joined() {
                set.columns
            } else {
                query.filter_columns()
            },
            rows: set.rows,
            elapsed_ms: start.elapsed().as_millis(),
            executed_sql: Some(sql),
            ..Default::default()
        })
    }

    async fn count_table(&self, query: &TableQuery) -> DbResult<u64> {
        let (where_sql, params) = where_clause(query)?;
        let from = if query.joined() {
            query.from_sql(DbKind::Mssql)
        } else {
            quote_table(DbKind::Mssql, query.schema.as_deref(), &query.table)
        };
        let sql = format!("SELECT COUNT_BIG(*) FROM {from}{where_sql}");
        let rows = self.cancellable(self.rows(&sql, &params)).await?;
        Ok(rows.first().map_or(0, |r| int(r, 0).max(0) as u64))
    }

    async fn execute_script(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        self.cancellable(self.script(sql, max_rows, false)).await
    }

    async fn execute_read_only(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        self.cancellable(self.rolled_back_script(sql, max_rows))
            .await
    }

    async fn execute_script_with_tx(
        &self,
        sql: &str,
        max_rows: usize,
        use_transaction: bool,
    ) -> DbResult<Vec<QueryResult>> {
        self.cancellable(self.script(sql, max_rows, use_transaction))
            .await
    }

    async fn begin_transaction(&self) -> DbResult<Arc<dyn TransactionSession>> {
        let mut conn = self.open().await?;
        query(&mut conn, "BEGIN TRANSACTION", &[], 0)
            .await
            .map_err(sql_error)?;
        Ok(Arc::new(MssqlTxSession {
            conn: tokio::sync::Mutex::new(Some(conn)),
        }))
    }

    async fn apply_changes(
        &self,
        schema: Option<&str>,
        table: &str,
        changes: &[RowChange],
    ) -> DbResult<u64> {
        let target = quote_table(DbKind::Mssql, schema, table);
        let types: HashMap<String, String> = self
            .view_or_table_columns(&target)
            .await?
            .iter()
            .map(|r| (text(r, 0), text(r, 1)))
            .collect();
        // Dropping the connection on an error path rolls the transaction back.
        let mut conn = self.open().await?;
        query(&mut conn, "SET XACT_ABORT ON; BEGIN TRANSACTION", &[], 0)
            .await
            .map_err(sql_error)?;
        let mut total = 0;
        for change in changes {
            let (statement, params) = change_statement(schema, table, change, &types);
            // @@ROWCOUNT counts this statement alone, not what its triggers changed.
            let sql = format!("{statement};\nSELECT @@ROWCOUNT");
            let sets = query(&mut conn, &sql, &params, usize::MAX)
                .await
                .map_err(sql_error)?;
            let affected = sets
                .last()
                .and_then(|s| s.rows.first())
                .map_or(0, |r| int(r, 0).max(0) as u64);
            if change.expects_one_row() && affected != 1 {
                return Err(DbError::Query(format!(
                    "Expected to change exactly one row, but {affected} matched. Nothing was saved; refresh and try again."
                )));
            }
            total += affected;
        }
        query(&mut conn, "COMMIT TRANSACTION", &[], 0)
            .await
            .map_err(sql_error)?;
        Ok(total)
    }

    async fn table_ddl(&self, table: &TableInfo) -> DbResult<String> {
        let target = quote_table(DbKind::Mssql, table.schema.as_deref(), &table.name);
        let q = |name: &str| quote_ident(DbKind::Mssql, name);
        let params = [Param::text(&target)];
        if table.is_view {
            let rows = self
                .rows("SELECT OBJECT_DEFINITION(OBJECT_ID(@P1))", &params)
                .await?;
            return Ok(rows.first().map(|r| text(r, 0)).unwrap_or_default());
        }
        let mut lines: Vec<String> = self
            .view_or_table_columns(&target)
            .await?
            .iter()
            .map(|r| {
                let mut line = format!("    {}", q(&text(r, 0)));
                if let Some(expression) = opt_text(r, 9) {
                    line.push_str(&format!(" AS {expression}"));
                    if flag(r, 10) {
                        line.push_str(" PERSISTED");
                    }
                    return line;
                }
                line.push(' ');
                line.push_str(&type_string(&text(r, 1), int(r, 2), int(r, 3), int(r, 4)));
                if let (Some(seed), Some(step)) = (opt_text(r, 7), opt_text(r, 8)) {
                    line.push_str(&format!(" IDENTITY({seed},{step})"));
                }
                line.push_str(if flag(r, 5) { " NULL" } else { " NOT NULL" });
                if let (Some(definition), Some(name)) = (opt_text(r, 6), opt_text(r, 11)) {
                    line.push_str(&format!(" CONSTRAINT {} DEFAULT {definition}", q(&name)));
                }
                line
            })
            .collect();

        let index_rows = self
            .rows(
                "SELECT i.name, i.is_primary_key, i.is_unique_constraint, i.is_unique, i.type_desc, \
                        c.name, ic.is_descending_key, ic.is_included_column, i.filter_definition \
                 FROM sys.indexes i \
                 JOIN sys.index_columns ic ON ic.object_id = i.object_id AND ic.index_id = i.index_id \
                 JOIN sys.columns c ON c.object_id = ic.object_id AND c.column_id = ic.column_id \
                 WHERE i.object_id = OBJECT_ID(@P1) AND i.type IN (1, 2) \
                 ORDER BY i.is_primary_key DESC, i.name, ic.key_ordinal, ic.index_column_id",
                &params,
            )
            .await?;
        let mut indexes = Vec::new();
        for group in index_rows.chunk_by(|a, b| text(a, 0) == text(b, 0)) {
            let first = &group[0];
            let name = q(&text(first, 0));
            let keys = group
                .iter()
                .filter(|r| !flag(r, 7))
                .map(|r| format!("{}{}", q(&text(r, 5)), if flag(r, 6) { " DESC" } else { "" }))
                .collect::<Vec<_>>()
                .join(", ");
            if flag(first, 1) || flag(first, 2) {
                let kind = if flag(first, 1) { "PRIMARY KEY" } else { "UNIQUE" };
                lines.push(format!(
                    "    CONSTRAINT {name} {kind} {} ({keys})",
                    text(first, 4)
                ));
                continue;
            }
            let unique = if flag(first, 3) { "UNIQUE " } else { "" };
            let mut index = format!(
                "CREATE {unique}{} INDEX {name} ON {target} ({keys})",
                text(first, 4)
            );
            let included: Vec<String> = group
                .iter()
                .filter(|r| flag(r, 7))
                .map(|r| q(&text(r, 5)))
                .collect();
            if !included.is_empty() {
                index.push_str(&format!(" INCLUDE ({})", included.join(", ")));
            }
            if let Some(filter) = opt_text(first, 8) {
                index.push_str(&format!(" WHERE {filter}"));
            }
            indexes.push(format!("{index};"));
        }

        let foreign_keys = self
            .rows(
                "SELECT f.name, c.name, rs.name, rt.name, rc.name, \
                        f.delete_referential_action_desc, f.update_referential_action_desc \
                 FROM sys.foreign_keys f \
                 JOIN sys.foreign_key_columns k ON k.constraint_object_id = f.object_id \
                 JOIN sys.columns c ON c.object_id = k.parent_object_id AND c.column_id = k.parent_column_id \
                 JOIN sys.objects rt ON rt.object_id = k.referenced_object_id \
                 JOIN sys.schemas rs ON rs.schema_id = rt.schema_id \
                 JOIN sys.columns rc ON rc.object_id = k.referenced_object_id \
                                    AND rc.column_id = k.referenced_column_id \
                 WHERE f.parent_object_id = OBJECT_ID(@P1) \
                 ORDER BY f.name, k.constraint_column_id",
                &params,
            )
            .await?;
        for group in foreign_keys.chunk_by(|a, b| text(a, 0) == text(b, 0)) {
            let first = &group[0];
            let list = |i: usize| {
                group
                    .iter()
                    .map(|r| q(&text(r, i)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let mut line = format!(
                "    CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {} ({})",
                q(&text(first, 0)),
                list(1),
                quote_table(DbKind::Mssql, Some(&text(first, 2)), &text(first, 3)),
                list(4)
            );
            for (i, event) in [(5, "DELETE"), (6, "UPDATE")] {
                let action = text(first, i);
                if action != "NO_ACTION" {
                    line.push_str(&format!(" ON {event} {}", action.replace('_', " ")));
                }
            }
            lines.push(line);
        }

        let checks = self
            .rows(
                "SELECT name, definition FROM sys.check_constraints \
                 WHERE parent_object_id = OBJECT_ID(@P1) ORDER BY name",
                &params,
            )
            .await?;
        for r in &checks {
            lines.push(format!("    CONSTRAINT {} CHECK {}", q(&text(r, 0)), text(r, 1)));
        }

        let mut ddl = format!("CREATE TABLE {target} (\n{}\n);", lines.join(",\n"));
        for index in indexes {
            ddl.push_str("\n\n");
            ddl.push_str(&index);
        }
        Ok(ddl)
    }

    async fn cancel(&self) {
        self.cancel.send_replace(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightdb_core::model::{SortDir, SortSpec};

    #[test]
    fn formats_server_values() {
        assert_eq!(decimal_text(-5, 2), "-0.05");
        assert_eq!(decimal_text(123_450, 3), "123.450");
        assert_eq!(decimal_text(7, 0), "7");
        assert_eq!(
            datetime_text(0, 300 * 3600 + 2).as_deref(),
            Some("1900-01-01 01:00:00.007")
        );
        assert_eq!(
            datetime_text(-1, 0).as_deref(),
            Some("1899-12-31 00:00:00")
        );
        let time = tiberius::time::Time::new(372_345_000_000, 7);
        assert_eq!(time_of(time).map(format_time).as_deref(), Some("10:20:34.5"));
        let utc = date_from(1900, 0).unwrap().and_time(NaiveTime::MIN);
        assert_eq!(offset_text(utc, -90), "1899-12-31 22:30:00 -01:30");
        assert_eq!(type_string("nvarchar", -1, 0, 0), "nvarchar(max)");
        assert_eq!(type_string("nchar", 20, 0, 0), "nchar(10)");
        assert_eq!(type_string("decimal", 9, 18, 2), "decimal(18,2)");
        assert_eq!(type_string("timestamp", 8, 0, 0), "rowversion");
    }

    #[test]
    fn pages_with_offset_fetch() {
        let mut query = TableQuery {
            schema: Some("dbo".into()),
            table: "t".into(),
            columns: vec![
                ColumnInfo::named("id", "int"),
                ColumnInfo::named("price", "money"),
                ColumnInfo::named("shape", "geometry"),
            ],
            limit: 100,
            offset: 200,
            ..Default::default()
        };
        assert_eq!(
            page_sql(&query, ""),
            "SELECT _t.[id], CONVERT(NVARCHAR(40), _t.[price], 2) AS [price], \
             _t.[shape].ToString() AS [shape] FROM [dbo].[t] AS _t ORDER BY (SELECT NULL) \
             OFFSET 200 ROWS FETCH NEXT 100 ROWS ONLY"
        );
        query.sorts = vec![SortSpec {
            column: "price".into(),
            dir: SortDir::Desc,
        }];
        query.key_columns = vec!["id".into()];
        assert!(page_sql(&query, "").contains("ORDER BY _t.[price] DESC, _t.[id] OFFSET"));
    }

    #[test]
    fn change_values_follow_their_columns() {
        let types = HashMap::from([
            ("code".to_string(), "varchar".to_string()),
            ("price".to_string(), "money".to_string()),
        ]);
        let change = RowChange::Update {
            key: vec![
                ("gone".into(), CellValue::Null),
                ("code".into(), CellValue::Text("a".into())),
            ],
            set: vec![
                ("note".into(), CellValue::Null),
                ("price".into(), CellValue::Text("1.5".into())),
            ],
        };
        let (sql, params) = change_statement(Some("dbo"), "t", &change, &types);
        assert_eq!(
            sql,
            "UPDATE [dbo].[t] SET [note] = NULL, [price] = CONVERT(MONEY, @P1) \
             WHERE [gone] IS NULL AND [code] = CONVERT(VARCHAR(8000), @P2)"
        );
        assert_eq!(params.len(), 2);
    }

    #[test]
    fn counts_rows_only_where_it_is_safe() {
        assert!(wants_row_count("update t set a = 1"));
        assert!(wants_row_count("declare @x int = 1;\ndelete t where a = @x;"));
        assert!(!wants_row_count("select 1"));
        assert!(!wants_row_count("create proc p as update t set a = 1"));
    }

    #[test]
    fn reads_server_and_instance_from_the_host() {
        let driver = MssqlDriver::from_config(&ConnectionConfig {
            host: r".\SQLEXPRESS".into(),
            ..Default::default()
        });
        assert_eq!(driver.host, "localhost");
        assert_eq!(driver.instance.as_deref(), Some("SQLEXPRESS"));
        assert_eq!(driver.port, DEFAULT_PORT);
    }

    #[cfg(windows)]
    #[test]
    fn builds_local_pipe_fallback_only_for_local_unencrypted_default_port() {
        assert_eq!(
            local_pipe_path("localhost", Some("SQLEXPRESS"), DEFAULT_PORT, false).as_deref(),
            Some(r"\\.\pipe\MSSQL$SQLEXPRESS\sql\query")
        );
        assert_eq!(
            local_pipe_path("127.0.0.1", None, DEFAULT_PORT, false).as_deref(),
            Some(r"\\.\pipe\sql\query")
        );
        assert_eq!(
            local_pipe_path("localhost", Some("MSSQLSERVER"), DEFAULT_PORT, false).as_deref(),
            Some(r"\\.\pipe\sql\query")
        );
        assert_eq!(local_pipe_path("db.example.com", Some("SQLEXPRESS"), DEFAULT_PORT, false), None);
        assert_eq!(local_pipe_path("localhost", Some("SQLEXPRESS"), 1434, false), None);
        assert_eq!(local_pipe_path("localhost", Some("SQLEXPRESS"), DEFAULT_PORT, true), None);
        assert_eq!(
            local_pipe_path(r"\\.\pipe\MSSQL$SQLEXPRESS\sql\query", None, DEFAULT_PORT, false),
            None
        );
    }
}

struct MssqlTxSession {
    conn: tokio::sync::Mutex<Option<Conn>>,
}

async fn run_mssql_batches(
    conn: &mut Conn,
    sql: &str,
    max_rows: usize,
    rollback_on_error: bool,
) -> DbResult<Vec<QueryResult>> {
    let _ = rollback_on_error;
    let mut results = Vec::new();
    for (range, repeat) in split_batches(sql) {
        let raw = &sql[range.clone()];
        let batch = raw.trim();
        let first_line = sql[..range.start].matches('\n').count()
            + raw[..raw.len() - raw.trim_start().len()].matches('\n').count();
        let count_rows = wants_row_count(batch);
        let request = if count_rows {
            format!("{batch}\n;SELECT @@ROWCOUNT AS {ROW_COUNT}")
        } else {
            batch.to_string()
        };
        for _ in 0..repeat {
            let start = Instant::now();
            let mut sets = query(conn, &request, &[], max_rows.max(1))
                .await
                .map_err(|e| match e {
                    TdsError::Server(s) => DbError::Query(format!(
                        "Line {}: {}",
                        first_line + s.line().max(1) as usize,
                        s.message()
                    )),
                    other => sql_error(other),
                })?;
            let affected = sets
                .pop_if(|s| count_rows && s.columns.iter().any(|c| c.name == ROW_COUNT))
                .and_then(|s| s.rows.first().map(|r| int(r, 0).max(0) as u64));
            let elapsed_ms = start.elapsed().as_millis();
            let result = |set: Set, affected_rows| QueryResult {
                columns: set.columns,
                rows: set.rows,
                truncated: set.truncated,
                affected_rows,
                elapsed_ms,
                executed_sql: Some(batch.to_string()),
                console_logs: Vec::new(),
                mongo: None,
            };
            let none = sets.is_empty();
            results.extend(sets.into_iter().map(|s| result(s, None)));
            if none || affected.is_some() {
                results.push(result(Set::default(), affected));
            }
        }
    }
    Ok(results)
}

#[async_trait]
impl TransactionSession for MssqlTxSession {
    async fn execute(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        let mut guard = self.conn.lock().await;
        let conn = guard
            .as_mut()
            .ok_or_else(|| DbError::Query("Transaction is already closed.".into()))?;
        run_mssql_batches(conn, sql, max_rows, false).await
    }

    async fn commit(&self) -> DbResult<()> {
        let mut conn = self
            .conn
            .lock()
            .await
            .take()
            .ok_or_else(|| DbError::Query("Transaction is already closed.".into()))?;
        query(&mut conn, "COMMIT TRANSACTION", &[], 0)
            .await
            .map(|_| ())
            .map_err(sql_error)
    }

    async fn rollback(&self) -> DbResult<()> {
        let Some(mut conn) = self.conn.lock().await.take() else {
            return Ok(());
        };
        query(&mut conn, "ROLLBACK TRANSACTION", &[], 0)
            .await
            .map(|_| ())
            .map_err(sql_error)
    }

    async fn cancel(&self) {}
}
