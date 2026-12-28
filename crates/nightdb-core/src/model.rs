use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DbKind {
    Sqlite,
    Postgres,
    Mysql,
    Mssql,
    Mongo,
}

impl DbKind {
    pub fn label(&self) -> &'static str {
        match self {
            DbKind::Sqlite => "SQLite",
            DbKind::Postgres => "PostgreSQL",
            DbKind::Mysql => "MySQL / MariaDB",
            DbKind::Mssql => "Microsoft SQL Server",
            DbKind::Mongo => "MongoDB",
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            DbKind::Sqlite => "SQLite",
            DbKind::Postgres => "PG",
            DbKind::Mysql => "MySQL",
            DbKind::Mssql => "MSSQL",
            DbKind::Mongo => "Mongo",
        }
    }

    pub fn default_port(&self) -> u16 {
        match self {
            DbKind::Sqlite => 0,
            DbKind::Postgres => 5432,
            DbKind::Mysql => 3306,
            DbKind::Mssql => 1433,
            DbKind::Mongo => 27017,
        }
    }

    pub fn is_sql(&self) -> bool {
        matches!(
            self,
            DbKind::Sqlite | DbKind::Postgres | DbKind::Mysql | DbKind::Mssql
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionConfig {
    pub id: String,
    pub name: String,
    pub kind: DbKind,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub password: String,
    /// Ask for the password when connecting instead of saving it.
    pub prompt_password: bool,
    pub file_path: String,
    /// Require TLS for server connections.
    pub ssl: bool,
    /// Refuse inline editing on this connection.
    pub read_only: bool,
    /// Accent color index shown next to the connection (0 = none).
    pub color: u8,
    /// Optional group/folder name (empty = ungrouped).
    pub group: String,
    /// Optional environment label (e.g. Prod, Staging, Test, Dev, Local; empty = auto-detect).
    pub environment: String,
    /// Pin to top / mark as favorite.
    pub pinned: bool,
    /// Free-form tags for categorization and filtering.
    pub tags: Vec<String>,
    /// Optional notes / description shown in tooltips.
    pub notes: String,
    /// Unix timestamp (seconds) of the last connection attempt.
    pub last_connected_at: Option<i64>,
    /// Number of times this connection has been opened.
    pub connect_count: u32,
    /// Manual ordering index.
    pub sort_order: i32,
    /// Optional SSH tunnel (bastion) configuration for server connections.
    pub ssh: SshTunnelConfig,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SshAuthMethod {
    #[default]
    Password,
    PrivateKey,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SshTunnelConfig {
    pub enabled: bool,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth_method: SshAuthMethod,
    pub password: String,
    pub private_key_path: String,
    pub passphrase: String,
}

impl SshTunnelConfig {
    pub fn effective_port(&self) -> u16 {
        if self.port == 0 { 22 } else { self.port }
    }
}

#[allow(clippy::derivable_impls)]
impl Default for DbKind {
    fn default() -> Self {
        DbKind::Sqlite
    }
}

impl ConnectionConfig {
    pub fn effective_environment(&self) -> &str {
        let trimmed = self.environment.trim();
        if trimmed.is_empty() {
            self.detect_environment()
        } else {
            trimmed
        }
    }

    pub fn detect_environment(&self) -> &'static str {
        let mut haystack = format!(
            "{} {} {}",
            self.name.to_ascii_lowercase(),
            self.group.to_ascii_lowercase(),
            self.tags.join(" ").to_ascii_lowercase()
        );
        if !self.host.is_empty() {
            haystack.push(' ');
            haystack.push_str(&self.host.to_ascii_lowercase());
        }
        // Check explicit environment tokens in priority order.
        if contains_any(
            &haystack,
            &[
                "prod",
                "produkce",
                "produkcia",
                "produkční",
                "produkčná",
                "ostra",
                "ostrá",
                "production",
                "live",
            ],
        ) {
            "Prod"
        } else if contains_any(&haystack, &["staging", "stage", "stg", "uat", "preprod"]) {
            "Staging"
        } else if contains_any(&haystack, &["test", "testing", "qa"]) {
            "Test"
        } else if contains_any(&haystack, &["dev", "devel", "development"]) {
            "Dev"
        } else if contains_any(&haystack, &["local", "localhost", "127.0.0.1"]) {
            "Local"
        } else {
            "Other"
        }
    }

    pub fn new_sqlite(name: impl Into<String>, file_path: impl Into<String>) -> Self {
        Self {
            id: new_connection_id(),
            name: name.into(),
            kind: DbKind::Sqlite,
            file_path: file_path.into(),
            ..Default::default()
        }
    }

    /// Short human description: file name for SQLite, `user@host:port` otherwise.
    pub fn summary(&self) -> String {
        let base = match self.kind {
            DbKind::Sqlite => return self.file_path.clone(),
            // No user name means Windows authentication (MSSQL) or unauthenticated (Mongo).
            DbKind::Mssql | DbKind::Mongo if self.username.is_empty() => {
                if self.port == 0 {
                    self.host.clone()
                } else {
                    format!("{}:{}", self.host, self.port)
                }
            }
            _ => format!("{}@{}:{}", self.username, self.host, self.port),
        };
        if self.ssh.enabled && !self.ssh.host.is_empty() {
            format!("{base} (via SSH {})", self.ssh.host)
        } else {
            base
        }
    }

    /// Connection URI without password (safe to copy to clipboard).
    pub fn connection_uri(&self) -> String {
        match self.kind {
            DbKind::Sqlite => format!("sqlite://{}", self.file_path),
            DbKind::Mongo => {
                let auth = if self.username.is_empty() {
                    String::new()
                } else {
                    format!("{}@", self.username)
                };
                let db = if self.database.is_empty() {
                    String::new()
                } else {
                    format!("/{}", self.database)
                };
                if self.ssl && self.port == 0 {
                    format!("mongodb+srv://{auth}{}{db}", self.host)
                } else {
                    let port = if self.port == 0 {
                        self.kind.default_port()
                    } else {
                        self.port
                    };
                    let qs = if self.ssl { "?ssl=true" } else { "" };
                    format!("mongodb://{auth}{}:{port}{db}{qs}", self.host)
                }
            }
            DbKind::Postgres | DbKind::Mysql | DbKind::Mssql => {
                let scheme = match self.kind {
                    DbKind::Postgres => "postgres",
                    DbKind::Mysql => "mysql",
                    DbKind::Mssql => "mssql",
                    DbKind::Sqlite | DbKind::Mongo => unreachable!(),
                };
                let port = if self.port == 0 {
                    self.kind.default_port()
                } else {
                    self.port
                };
                let auth = if self.username.is_empty() {
                    String::new()
                } else {
                    format!("{}@", self.username)
                };
                let db = if self.database.is_empty() {
                    String::new()
                } else {
                    format!("/{}", self.database)
                };
                format!("{scheme}://{auth}{}:{port}{db}", self.host)
            }
        }
    }

    /// Parse a standard database URI (`postgres://`, `mysql://`, `mssql://`, `sqlite://`, `mongodb://`, `mongodb+srv://`).
    pub fn from_uri(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        let (scheme, rest) = trimmed
            .split_once("://")
            .ok_or_else(|| "URI must start with scheme:// (e.g. postgres://, mysql://, sqlite://, mongodb://)".to_string())?;
        let scheme_lower = scheme.to_ascii_lowercase();
        let is_srv = scheme_lower == "mongodb+srv";
        let kind = match scheme_lower.as_str() {
            "postgres" | "postgresql" => DbKind::Postgres,
            "mysql" | "mariadb" => DbKind::Mysql,
            "mssql" | "sqlserver" => DbKind::Mssql,
            "sqlite" | "sqlite3" | "file" => DbKind::Sqlite,
            "mongodb" | "mongodb+srv" => DbKind::Mongo,
            other => return Err(format!("Unsupported URI scheme: {other}")),
        };
        if kind == DbKind::Sqlite {
            let path = rest.strip_prefix('/').filter(|p| {
                // Keep leading slash on Unix paths, strip extra slash before Windows drive like /C:/...
                p.as_bytes().get(1) == Some(&b':')
            }).unwrap_or(rest);
            let name = std::path::Path::new(path)
                .file_stem()
                .map_or("SQLite".into(), |s| s.to_string_lossy().into_owned());
            return Ok(Self::new_sqlite(name, path));
        }

        let (authority_and_path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let (authority, db_part) = authority_and_path
            .split_once('/')
            .unwrap_or((authority_and_path, ""));
        let (auth, host_port) = match authority.rsplit_once('@') {
            Some((a, h)) => (Some(a), h),
            None => (None, authority),
        };
        let (username, password) = match auth {
            Some(a) => match a.split_once(':') {
                Some((u, p)) => (u.to_string(), p.to_string()),
                None => (a.to_string(), String::new()),
            },
            None => (String::new(), String::new()),
        };
        let default_port = if is_srv { 0 } else { kind.default_port() };
        let (host, port) = if let Some(bracketed) = host_port.strip_prefix('[') {
            // IPv6 [::1]:5432
            if let Some((h, p)) = bracketed.split_once("]:") {
                let port = p.parse::<u16>().map_err(|_| "Invalid port in URI".to_string())?;
                (h.to_string(), port)
            } else {
                (bracketed.trim_end_matches(']').to_string(), default_port)
            }
        } else if let Some((h, p)) = host_port.rsplit_once(':') {
            let port = p.parse::<u16>().map_err(|_| "Invalid port in URI".to_string())?;
            (h.to_string(), port)
        } else {
            (host_port.to_string(), default_port)
        };
        if host.is_empty() {
            return Err("Host is missing in URI".to_string());
        }
        let ssl = is_srv
            || query.split('&').any(|kv| {
                let kv = kv.to_ascii_lowercase();
                kv == "ssl=true"
                    || kv == "tls=true"
                    || kv == "sslmode=require"
                    || kv == "sslmode=verify-full"
                    || kv == "sslmode=verify-ca"
                    || kv == "encrypt=true"
            });
        let database = db_part.to_string();
        let name = if database.is_empty() {
            host.clone()
        } else {
            format!("{database} @ {host}")
        };
        Ok(Self {
            id: new_connection_id(),
            name,
            kind,
            host,
            port,
            database,
            username,
            password,
            ssl,
            ..Default::default()
        })
    }

    pub fn tags_csv(&self) -> String {
        self.tags.join(", ")
    }

    pub fn set_tags_csv(&mut self, csv: &str) {
        self.tags = csv
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect();
    }

    /// True when the query matches any connection metadata (case-insensitive).
    pub fn matches_filter(&self, query: &str) -> bool {
        let q = query.trim().to_ascii_lowercase();
        if q.is_empty() {
            return true;
        }
        for term in q.split_whitespace() {
            let hit = self.name.to_ascii_lowercase().contains(term)
                || self.group.to_ascii_lowercase().contains(term)
                || self.host.to_ascii_lowercase().contains(term)
                || self.database.to_ascii_lowercase().contains(term)
                || self.file_path.to_ascii_lowercase().contains(term)
                || self.notes.to_ascii_lowercase().contains(term)
                || self.kind.label().to_ascii_lowercase().contains(term)
                || self.kind.short_label().to_ascii_lowercase().contains(term)
                || self
                    .tags
                    .iter()
                    .any(|t| t.to_ascii_lowercase().contains(term));
            if !hit {
                return false;
            }
        }
        true
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    haystack
        .split(|c: char| !c.is_alphanumeric() && c != '.')
        .any(|token| !token.is_empty() && needles.contains(&token))
}

pub fn new_connection_id() -> String {
    format!(
        "conn_{}",
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    )
}

/// Coarse type family used for alignment, filtering and value conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeClass {
    Int,
    Float,
    Decimal,
    Bool,
    Date,
    Time,
    DateTime,
    Text,
    Json,
    Binary,
    Other,
}

impl TypeClass {
    pub fn from_type_name(name: &str) -> Self {
        let n = name.trim().to_ascii_lowercase();
        if n.is_empty() || n == "any" || n.ends_with("[]") {
            return TypeClass::Other;
        }
        // A bare `bit` is SQL Server's boolean; `bit(n)` is a bit string.
        if n == "bit" {
            return TypeClass::Bool;
        }
        let base = n.split(['(', ' ']).next().unwrap_or("");
        match base {
            "bool" | "boolean" => TypeClass::Bool,
            "int" | "int2" | "int4" | "int8" | "integer" | "smallint" | "bigint" | "tinyint"
            | "mediumint" | "serial" | "bigserial" | "smallserial" | "oid" | "year" => {
                TypeClass::Int
            }
            "float" | "float4" | "float8" | "double" | "real" => TypeClass::Float,
            "decimal" | "numeric" | "money" | "smallmoney" => TypeClass::Decimal,
            "date" => TypeClass::Date,
            "time" | "timetz" => TypeClass::Time,
            "datetime" | "datetime2" | "smalldatetime" | "datetimeoffset" | "timestamp"
            | "timestamptz" => TypeClass::DateTime,
            "json" | "jsonb" => TypeClass::Json,
            "blob" | "bytea" | "binary" | "varbinary" | "longblob" | "mediumblob" | "tinyblob"
            | "bit" | "image" | "rowversion" => TypeClass::Binary,
            "text" | "varchar" | "char" | "character" | "nvarchar" | "nchar" | "clob"
            | "longtext" | "mediumtext" | "tinytext" | "enum" | "set" | "uuid" | "citext"
            | "bpchar" | "name" | "ntext" | "xml" | "uniqueidentifier" | "sysname" => TypeClass::Text,
            _ => TypeClass::Other,
        }
    }

    pub fn is_numeric(self) -> bool {
        matches!(self, TypeClass::Int | TypeClass::Float | TypeClass::Decimal)
    }

    pub fn is_temporal(self) -> bool {
        matches!(self, TypeClass::Date | TypeClass::DateTime)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub is_primary_key: bool,
    pub default_value: Option<String>,
}

impl ColumnInfo {
    pub fn named(name: impl Into<String>, data_type: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            data_type: data_type.into(),
            nullable: true,
            is_primary_key: false,
            default_value: None,
        }
    }

    pub fn class(&self) -> TypeClass {
        TypeClass::from_type_name(&self.data_type)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForeignKeyInfo {
    /// Constraint name; columns of one composite key share it.
    #[serde(default)]
    pub name: String,
    pub from_column: String,
    pub to_schema: Option<String>,
    pub to_table: String,
    pub to_column: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TableInfo {
    pub schema: Option<String>,
    pub name: String,
    pub is_view: bool,
    pub columns: Vec<ColumnInfo>,
    pub foreign_keys: Vec<ForeignKeyInfo>,
    pub indexes: Vec<IndexInfo>,
}

impl TableInfo {
    pub fn display_name(&self) -> String {
        match &self.schema {
            Some(s) if !s.is_empty() && s != "main" && s != "public" && s != "dbo" => {
                format!("{}.{}", s, self.name)
            }
            _ => self.name.clone(),
        }
    }

    /// Columns that identify a row: the primary key, else the first unique index on NOT NULL columns.
    pub fn key_columns(&self) -> Vec<String> {
        let pk: Vec<String> = self
            .columns
            .iter()
            .filter(|c| c.is_primary_key)
            .map(|c| c.name.clone())
            .collect();
        if !pk.is_empty() {
            return pk;
        }
        self.indexes
            .iter()
            .find(|i| {
                i.unique
                    && !i.columns.is_empty()
                    && i.columns
                        .iter()
                        .all(|n| self.columns.iter().any(|c| &c.name == n && !c.nullable))
            })
            .map(|i| i.columns.clone())
            .unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RoutineKind {
    Procedure,
    Function,
    Trigger,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoutineInfo {
    pub schema: Option<String>,
    pub name: String,
    pub kind: RoutineKind,
    /// Table a trigger belongs to.
    pub table: Option<String>,
    pub definition: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DatabaseSchema {
    pub tables: Vec<TableInfo>,
    pub routines: Vec<RoutineInfo>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum CellValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Text(String),
    Bytes(Vec<u8>),
}

impl CellValue {
    pub fn is_null(&self) -> bool {
        matches!(self, CellValue::Null)
    }

    pub fn is_numeric(&self) -> bool {
        matches!(self, CellValue::Int(_) | CellValue::Float(_))
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            CellValue::Int(i) => Some(*i as f64),
            CellValue::Float(f) => Some(*f),
            CellValue::Text(s) => s.trim().parse::<f64>().ok(),
            CellValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            _ => None,
        }
    }

    pub fn as_display_string(&self) -> String {
        match self {
            CellValue::Null => "NULL".to_string(),
            CellValue::Bool(b) => if *b { "true" } else { "false" }.to_string(),
            CellValue::Int(i) => i.to_string(),
            CellValue::Float(f) => f.to_string(),
            CellValue::Text(s) => s.clone(),
            CellValue::Bytes(b) => format!("<{} bytes>", b.len()),
        }
    }

    /// Convert a server text value into the variant matching the column type.
    pub fn from_text(text: String, class: TypeClass) -> CellValue {
        match class {
            TypeClass::Int => match text.parse::<i64>() {
                Ok(i) => CellValue::Int(i),
                Err(_) => CellValue::Text(text),
            },
            // Only convert floats that round-trip, so no digit is ever lost on screen.
            TypeClass::Float => match text.parse::<f64>() {
                Ok(f) if f.to_string() == text => CellValue::Float(f),
                _ => CellValue::Text(text),
            },
            TypeClass::Bool => match text.as_str() {
                "t" | "true" => CellValue::Bool(true),
                "f" | "false" => CellValue::Bool(false),
                _ => CellValue::Text(text),
            },
            _ => CellValue::Text(text),
        }
    }
}

impl fmt::Display for CellValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_display_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortDir {
    Asc,
    Desc,
}

impl SortDir {
    pub fn sql_keyword(&self) -> &'static str {
        match self {
            SortDir::Asc => "ASC",
            SortDir::Desc => "DESC",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub column: String,
    pub dir: SortDir,
}

#[derive(Debug, Clone, Default)]
pub struct TableQuery {
    pub schema: Option<String>,
    pub table: String,
    /// Table columns with their types; drives value conversion and typed filtering.
    pub columns: Vec<ColumnInfo>,
    /// Pairs of (column_name, raw_filter_text)
    pub filters: Vec<(String, String)>,
    /// Multi-column global search text (OR across all columns)
    pub search_text: Option<String>,
    pub sorts: Vec<SortSpec>,
    /// Unique key appended to ORDER BY so that paging is deterministic.
    pub key_columns: Vec<String>,
    pub limit: u64,
    pub offset: u64,
    /// Lookups added from foreign keys. Empty keeps the plain `SELECT` of this table.
    pub joins: Vec<crate::table_join::TableJoin>,
    pub added: Vec<crate::table_join::AddedColumn>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QueryResult {
    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<Vec<CellValue>>,
    pub elapsed_ms: u128,
    pub affected_rows: Option<u64>,
    pub executed_sql: Option<String>,
    /// More rows existed than the caller asked for.
    pub truncated: bool,
    #[serde(default)]
    pub console_logs: Vec<String>,
    #[serde(skip)]
    pub mongo: Option<crate::mongo::MongoResult>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_connection_uris_and_formats_safe_uri() {
        let pg = ConnectionConfig::from_uri("postgres://alice:s3cret@db.example.com:5433/app?sslmode=require").unwrap();
        assert_eq!(pg.kind, DbKind::Postgres);
        assert_eq!(pg.username, "alice");
        assert_eq!(pg.password, "s3cret");
        assert_eq!(pg.host, "db.example.com");
        assert_eq!(pg.port, 5433);
        assert_eq!(pg.database, "app");
        assert!(pg.ssl);
        assert_eq!(pg.connection_uri(), "postgres://alice@db.example.com:5433/app");

        let sq = ConnectionConfig::from_uri("sqlite:///C:/data/test.db").unwrap();
        assert_eq!(sq.kind, DbKind::Sqlite);
        assert_eq!(sq.file_path, "C:/data/test.db");

        let mg = ConnectionConfig::from_uri("mongodb://localhost/mydb").unwrap();
        assert_eq!(mg.kind, DbKind::Mongo);
        assert_eq!(mg.host, "localhost");
        assert_eq!(mg.port, 27017);
        assert_eq!(mg.database, "mydb");
        assert!(!mg.ssl);
        assert_eq!(mg.connection_uri(), "mongodb://localhost:27017/mydb");

        let srv = ConnectionConfig::from_uri("mongodb+srv://alice:pw@cluster0.example.net/app?retryWrites=true").unwrap();
        assert_eq!(srv.kind, DbKind::Mongo);
        assert_eq!(srv.username, "alice");
        assert_eq!(srv.password, "pw");
        assert_eq!(srv.host, "cluster0.example.net");
        assert_eq!(srv.port, 0);
        assert_eq!(srv.database, "app");
        assert!(srv.ssl);
        assert_eq!(srv.connection_uri(), "mongodb+srv://alice@cluster0.example.net/app");
    }

    #[test]
    fn matches_filter_checks_name_group_tags_and_engine() {
        let mut c = ConnectionConfig::new_sqlite("Analytics DB", "/tmp/a.db");
        c.group = "Production".into();
        c.set_tags_csv("bi, read-replica");
        assert!(c.matches_filter("prod analytics"));
        assert!(c.matches_filter("replica sqlite"));
        assert!(!c.matches_filter("staging"));
    }
}
