use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DbKind {
    Sqlite,
    Postgres,
    Mysql,
    Mssql,
}

impl DbKind {
    pub fn label(&self) -> &'static str {
        match self {
            DbKind::Sqlite => "SQLite",
            DbKind::Postgres => "PostgreSQL",
            DbKind::Mysql => "MySQL / MariaDB",
            DbKind::Mssql => "Microsoft SQL Server",
        }
    }

    pub fn short_label(&self) -> &'static str {
        match self {
            DbKind::Sqlite => "SQLite",
            DbKind::Postgres => "PG",
            DbKind::Mysql => "MySQL",
            DbKind::Mssql => "MSSQL",
        }
    }

    pub fn default_port(&self) -> u16 {
        match self {
            DbKind::Sqlite => 0,
            DbKind::Postgres => 5432,
            DbKind::Mysql => 3306,
            DbKind::Mssql => 1433,
        }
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
    pub file_path: String,
    /// Require TLS for server connections.
    pub ssl: bool,
    /// Refuse inline editing on this connection.
    pub read_only: bool,
    /// Accent color index shown next to the connection (0 = none).
    pub color: u8,
}

#[allow(clippy::derivable_impls)]
impl Default for DbKind {
    fn default() -> Self {
        DbKind::Sqlite
    }
}

impl ConnectionConfig {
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
        match self.kind {
            DbKind::Sqlite => self.file_path.clone(),
            // No user name means Windows authentication.
            DbKind::Mssql if self.username.is_empty() => format!("{}:{}", self.host, self.port),
            _ => format!("{}@{}:{}", self.username, self.host, self.port),
        }
    }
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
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
}

#[derive(Debug, Clone, Default)]
pub struct QueryResult {
    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<Vec<CellValue>>,
    pub elapsed_ms: u128,
    pub affected_rows: Option<u64>,
    pub executed_sql: Option<String>,
    /// More rows existed than the caller asked for.
    pub truncated: bool,
}
