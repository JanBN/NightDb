//! Engine-aware SQL builders for database, table, column, index, maintenance, and diagnostics management.

use crate::driver::{quote_ident, quote_table};
use crate::model::{DbKind, RoutineInfo, RoutineKind, TableInfo, TypeClass};

/// Escape a single-quoted SQL string literal.
pub fn quote_literal(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Specification for creating a new database.
#[derive(Debug, Clone, Default)]
pub struct CreateDatabaseSpec {
    pub name: String,
    pub charset: String,
    pub collation: String,
    pub owner: String,
    pub template: String,
}

/// Editable database-level settings for the Database Settings dialog.
#[derive(Debug, Clone, Default)]
pub struct DbSettingsUpdate {
    // MySQL
    pub mysql_charset: Option<String>,
    pub mysql_collation: Option<String>,
    // Postgres
    pub pg_owner: Option<String>,
    pub pg_conn_limit: Option<i32>,
    pub pg_comment: Option<String>,
    // MSSQL
    pub mssql_collation: Option<String>,
    pub mssql_recovery_model: Option<String>,
    pub mssql_read_only: Option<bool>,
    // SQLite PRAGMAs
    pub sqlite_journal_mode: Option<String>,
    pub sqlite_synchronous: Option<String>,
    pub sqlite_foreign_keys: Option<bool>,
    pub sqlite_auto_vacuum: Option<String>,
    pub sqlite_cache_size: Option<i64>,
    pub sqlite_temp_store: Option<String>,
    pub sqlite_busy_timeout: Option<i64>,
}

/// Column definition for CREATE TABLE or ALTER TABLE ADD COLUMN.
#[derive(Debug, Clone)]
pub struct ColumnDefSpec {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
    pub auto_increment: bool,
    pub unique: bool,
    pub default_value: String,
}

impl Default for ColumnDefSpec {
    fn default() -> Self {
        Self {
            name: String::new(),
            data_type: "TEXT".to_string(),
            nullable: true,
            primary_key: false,
            auto_increment: false,
            unique: false,
            default_value: String::new(),
        }
    }
}

/// Specification for CREATE TABLE.
#[derive(Debug, Clone, Default)]
pub struct CreateTableSpec {
    pub schema: Option<String>,
    pub name: String,
    pub columns: Vec<ColumnDefSpec>,
    pub if_not_exists: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropObjectKind {
    Table,
    View,
    Procedure,
    Function,
    Trigger,
}

impl DropObjectKind {
    pub fn label(self) -> &'static str {
        match self {
            DropObjectKind::Table => "Table",
            DropObjectKind::View => "View",
            DropObjectKind::Procedure => "Procedure",
            DropObjectKind::Function => "Function",
            DropObjectKind::Trigger => "Trigger",
        }
    }
}

/// A maintenance / health operation supported by an engine.
#[derive(Debug, Clone, Copy)]
pub struct MaintenanceAction {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub table_scoped: bool,
}

// ---------------------------------------------------------------------------
// Database lifecycle
// ---------------------------------------------------------------------------

pub fn build_create_database_sql(kind: DbKind, spec: &CreateDatabaseSpec) -> Result<String, String> {
    let name = spec.name.trim();
    if name.is_empty() {
        return Err("Database name cannot be empty.".into());
    }
    let qname = quote_ident(kind, name);
    match kind {
        DbKind::Postgres => {
            let mut parts = vec![format!("CREATE DATABASE {qname}")];
            if !spec.owner.trim().is_empty() {
                parts.push(format!("OWNER = {}", quote_ident(kind, spec.owner.trim())));
            }
            if !spec.template.trim().is_empty() {
                parts.push(format!(
                    "TEMPLATE = {}",
                    quote_ident(kind, spec.template.trim())
                ));
            }
            if !spec.charset.trim().is_empty() {
                parts.push(format!("ENCODING = {}", quote_literal(spec.charset.trim())));
            }
            if !spec.collation.trim().is_empty() {
                let c = quote_literal(spec.collation.trim());
                parts.push(format!("LC_COLLATE = {c} LC_CTYPE = {c}"));
            }
            Ok(format!("{};", parts.join(" ")))
        }
        DbKind::Mysql => {
            let mut sql = format!("CREATE DATABASE {qname}");
            if !spec.charset.trim().is_empty() {
                sql.push_str(&format!(" CHARACTER SET {}", spec.charset.trim()));
            }
            if !spec.collation.trim().is_empty() {
                sql.push_str(&format!(" COLLATE {}", spec.collation.trim()));
            }
            sql.push(';');
            Ok(sql)
        }
        DbKind::Mssql => {
            let mut sql = format!("CREATE DATABASE {qname}");
            if !spec.collation.trim().is_empty() {
                sql.push_str(&format!(" COLLATE {}", spec.collation.trim()));
            }
            sql.push(';');
            Ok(sql)
        }
        DbKind::Sqlite | DbKind::Mongo => {
            Err(format!("CREATE DATABASE via SQL is not supported for {}.", kind.label()))
        }
    }
}

pub fn build_rename_database_sql(
    kind: DbKind,
    old_name: &str,
    new_name: &str,
) -> Result<String, String> {
    let old_t = old_name.trim();
    let new_t = new_name.trim();
    if old_t.is_empty() || new_t.is_empty() {
        return Err("Both current and new database names are required.".into());
    }
    if old_t == new_t {
        return Err("New database name must be different from the current name.".into());
    }
    match kind {
        DbKind::Postgres => Ok(format!(
            "ALTER DATABASE {} RENAME TO {};",
            quote_ident(kind, old_t),
            quote_ident(kind, new_t)
        )),
        DbKind::Mssql => Ok(format!(
            "ALTER DATABASE {} MODIFY NAME = {};",
            quote_ident(kind, old_t),
            quote_ident(kind, new_t)
        )),
        DbKind::Mysql => Err(
            "MySQL / MariaDB does not support renaming a database directly. Use Export + Import into a new database."
                .into(),
        ),
        DbKind::Sqlite | DbKind::Mongo => {
            Err(format!("SQL database rename is not supported for {}.", kind.label()))
        }
    }
}

pub fn build_drop_database_sql(kind: DbKind, name: &str, force: bool) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Database name cannot be empty.".into());
    }
    let qname = quote_ident(kind, name);
    match kind {
        DbKind::Postgres => {
            if force {
                Ok(format!("DROP DATABASE IF EXISTS {qname} WITH (FORCE);"))
            } else {
                Ok(format!("DROP DATABASE IF EXISTS {qname};"))
            }
        }
        DbKind::Mysql => Ok(format!("DROP DATABASE IF EXISTS {qname};")),
        DbKind::Mssql => {
            if force {
                Ok(format!(
                    "IF DB_ID({lit}) IS NOT NULL BEGIN ALTER DATABASE {qname} SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE {qname}; END;",
                    lit = quote_literal(name)
                ))
            } else {
                Ok(format!("DROP DATABASE IF EXISTS {qname};"))
            }
        }
        DbKind::Sqlite | DbKind::Mongo => {
            Err(format!("DROP DATABASE via SQL is not supported for {}.", kind.label()))
        }
    }
}

/// Query to inspect current database properties & size.
pub fn build_database_settings_query(kind: DbKind, db_name: &str) -> Option<String> {
    match kind {
        DbKind::Postgres => Some(format!(
            "SELECT d.datname AS name, \
             pg_catalog.pg_get_userbyid(d.datdba) AS owner, \
             pg_catalog.pg_encoding_to_char(d.encoding) AS encoding, \
             d.datcollate AS lc_collate, \
             d.datctype AS lc_ctype, \
             d.datconnlimit AS conn_limit, \
             pg_database_size(d.datname) AS size_bytes, \
             COALESCE(pg_catalog.shobj_description(d.oid, 'pg_database'), '') AS comment, \
             version() AS server_version \
             FROM pg_catalog.pg_database d \
             WHERE d.datname = {};",
            quote_literal(db_name)
        )),
        DbKind::Mysql => Some(format!(
            "SELECT s.SCHEMA_NAME AS name, \
             s.DEFAULT_CHARACTER_SET_NAME AS charset, \
             s.DEFAULT_COLLATION_NAME AS collation, \
             COALESCE((SELECT SUM(t.DATA_LENGTH + t.INDEX_LENGTH) FROM information_schema.TABLES t WHERE t.TABLE_SCHEMA = s.SCHEMA_NAME), 0) AS size_bytes, \
             VERSION() AS server_version \
             FROM information_schema.SCHEMATA s \
             WHERE s.SCHEMA_NAME = {};",
            quote_literal(db_name)
        )),
        DbKind::Mssql => Some(format!(
            "SELECT d.name, \
             COALESCE(SUSER_SNAME(d.owner_sid), '') AS owner, \
             d.collation_name AS collation, \
             d.recovery_model_desc AS recovery_model, \
             d.is_read_only AS is_read_only, \
             d.user_access_desc AS user_access, \
             COALESCE((SELECT SUM(CAST(mf.size AS BIGINT)) * 8192 FROM sys.master_files mf WHERE mf.database_id = d.database_id), 0) AS size_bytes, \
             @@VERSION AS server_version \
             FROM sys.databases d \
             WHERE d.name = {};",
            quote_literal(db_name)
        )),
        DbKind::Sqlite => Some(
            "PRAGMA journal_mode; \
             PRAGMA synchronous; \
             PRAGMA foreign_keys; \
             PRAGMA auto_vacuum; \
             PRAGMA cache_size; \
             PRAGMA temp_store; \
             PRAGMA busy_timeout; \
             PRAGMA page_size; \
             PRAGMA page_count; \
             SELECT sqlite_version() AS server_version;"
                .to_string(),
        ),
        DbKind::Mongo => None,
    }
}

pub fn build_update_database_settings_sql(
    kind: DbKind,
    db_name: &str,
    u: &DbSettingsUpdate,
) -> Vec<String> {
    let mut stmts = Vec::new();
    let qname = quote_ident(kind, db_name);
    match kind {
        DbKind::Mysql => {
            let mut clauses = Vec::new();
            if let Some(cs) = &u.mysql_charset {
                if !cs.trim().is_empty() {
                    clauses.push(format!("CHARACTER SET {}", cs.trim()));
                }
            }
            if let Some(col) = &u.mysql_collation {
                if !col.trim().is_empty() {
                    clauses.push(format!("COLLATE {}", col.trim()));
                }
            }
            if !clauses.is_empty() {
                stmts.push(format!("ALTER DATABASE {qname} {};", clauses.join(" ")));
            }
        }
        DbKind::Postgres => {
            if let Some(owner) = &u.pg_owner {
                if !owner.trim().is_empty() {
                    stmts.push(format!(
                        "ALTER DATABASE {qname} OWNER TO {};",
                        quote_ident(kind, owner.trim())
                    ));
                }
            }
            if let Some(limit) = u.pg_conn_limit {
                stmts.push(format!(
                    "ALTER DATABASE {qname} WITH CONNECTION LIMIT {limit};"
                ));
            }
            if let Some(comment) = &u.pg_comment {
                stmts.push(format!(
                    "COMMENT ON DATABASE {qname} IS {};",
                    quote_literal(comment)
                ));
            }
        }
        DbKind::Mssql => {
            if let Some(col) = &u.mssql_collation {
                if !col.trim().is_empty() {
                    stmts.push(format!("ALTER DATABASE {qname} COLLATE {};", col.trim()));
                }
            }
            if let Some(rec) = &u.mssql_recovery_model {
                if !rec.trim().is_empty() {
                    stmts.push(format!(
                        "ALTER DATABASE {qname} SET RECOVERY {};",
                        rec.trim()
                    ));
                }
            }
            if let Some(ro) = u.mssql_read_only {
                let mode = if ro { "READ_ONLY" } else { "READ_WRITE" };
                stmts.push(format!(
                    "ALTER DATABASE {qname} SET {mode} WITH NO_WAIT;"
                ));
            }
        }
        DbKind::Sqlite => {
            if let Some(jm) = &u.sqlite_journal_mode {
                if !jm.trim().is_empty() {
                    stmts.push(format!("PRAGMA journal_mode = {};", jm.trim()));
                }
            }
            if let Some(sync) = &u.sqlite_synchronous {
                if !sync.trim().is_empty() {
                    stmts.push(format!("PRAGMA synchronous = {};", sync.trim()));
                }
            }
            if let Some(fk) = u.sqlite_foreign_keys {
                stmts.push(format!("PRAGMA foreign_keys = {};", if fk { "ON" } else { "OFF" }));
            }
            if let Some(av) = &u.sqlite_auto_vacuum {
                if !av.trim().is_empty() {
                    stmts.push(format!("PRAGMA auto_vacuum = {};", av.trim()));
                }
            }
            if let Some(cs) = u.sqlite_cache_size {
                stmts.push(format!("PRAGMA cache_size = {cs};"));
            }
            if let Some(ts) = &u.sqlite_temp_store {
                if !ts.trim().is_empty() {
                    stmts.push(format!("PRAGMA temp_store = {};", ts.trim()));
                }
            }
            if let Some(bt) = u.sqlite_busy_timeout {
                stmts.push(format!("PRAGMA busy_timeout = {bt};"));
            }
        }
        DbKind::Mongo => {}
    }
    stmts
}

// ---------------------------------------------------------------------------
// Table & Schema object lifecycle
// ---------------------------------------------------------------------------

pub fn common_data_types(kind: DbKind) -> &'static [&'static str] {
    match kind {
        DbKind::Postgres => &[
            "BIGINT",
            "INTEGER",
            "SMALLINT",
            "TEXT",
            "VARCHAR(255)",
            "BOOLEAN",
            "NUMERIC(12,2)",
            "DOUBLE PRECISION",
            "TIMESTAMP WITH TIME ZONE",
            "TIMESTAMP",
            "DATE",
            "UUID",
            "JSONB",
            "BYTEA",
        ],
        DbKind::Mysql => &[
            "BIGINT",
            "INT",
            "TINYINT(1)",
            "VARCHAR(255)",
            "TEXT",
            "LONGTEXT",
            "DECIMAL(12,2)",
            "DOUBLE",
            "DATETIME",
            "TIMESTAMP",
            "DATE",
            "JSON",
            "BLOB",
        ],
        DbKind::Mssql => &[
            "BIGINT",
            "INT",
            "BIT",
            "NVARCHAR(255)",
            "NVARCHAR(MAX)",
            "DECIMAL(12,2)",
            "FLOAT",
            "DATETIME2",
            "DATE",
            "UNIQUEIDENTIFIER",
            "VARBINARY(MAX)",
        ],
        DbKind::Sqlite => &[
            "INTEGER",
            "TEXT",
            "REAL",
            "BLOB",
            "NUMERIC",
            "BOOLEAN",
            "DATETIME",
        ],
        DbKind::Mongo => &[],
    }
}

fn format_column_def(kind: DbKind, col: &ColumnDefSpec, inline_pk: bool) -> String {
    let qcol = quote_ident(kind, col.name.trim());
    let mut dtype = col.data_type.trim().to_string();
    if col.auto_increment {
        match kind {
            DbKind::Postgres => {
                if dtype.eq_ignore_ascii_case("BIGINT") {
                    dtype = "BIGSERIAL".to_string();
                } else if dtype.to_ascii_uppercase().starts_with("INT") {
                    dtype = "SERIAL".to_string();
                }
            }
            DbKind::Mssql => {
                dtype = format!("{dtype} IDENTITY(1,1)");
            }
            _ => {}
        }
    }

    let mut parts = vec![qcol, dtype];
    if !col.nullable && !(inline_pk && col.primary_key) {
        parts.push("NOT NULL".to_string());
    }
    if inline_pk && col.primary_key {
        parts.push("PRIMARY KEY".to_string());
    }
    if col.auto_increment {
        match kind {
            DbKind::Mysql => parts.push("AUTO_INCREMENT".to_string()),
            DbKind::Sqlite if inline_pk && col.primary_key => {
                parts.push("AUTOINCREMENT".to_string());
            }
            _ => {}
        }
    }
    if col.unique && !col.primary_key {
        parts.push("UNIQUE".to_string());
    }
    if !col.default_value.trim().is_empty() {
        parts.push(format!("DEFAULT {}", col.default_value.trim()));
    }
    parts.join(" ")
}

pub fn build_create_table_sql(kind: DbKind, spec: &CreateTableSpec) -> Result<String, String> {
    let name = spec.name.trim();
    if name.is_empty() {
        return Err("Table name cannot be empty.".into());
    }
    let valid_cols: Vec<&ColumnDefSpec> = spec
        .columns
        .iter()
        .filter(|c| !c.name.trim().is_empty())
        .collect();
    if valid_cols.is_empty() {
        return Err("At least one column with a name is required.".into());
    }

    let pk_cols: Vec<String> = valid_cols
        .iter()
        .filter(|c| c.primary_key)
        .map(|c| quote_ident(kind, c.name.trim()))
        .collect();
    let inline_pk = pk_cols.len() == 1;

    let mut defs: Vec<String> = valid_cols
        .iter()
        .map(|c| format!("    {}", format_column_def(kind, c, inline_pk)))
        .collect();

    if pk_cols.len() > 1 {
        defs.push(format!("    PRIMARY KEY ({})", pk_cols.join(", ")));
    }

    let target = quote_table(kind, spec.schema.as_deref(), name);
    let header = if spec.if_not_exists && kind != DbKind::Mssql {
        format!("CREATE TABLE IF NOT EXISTS {target}")
    } else {
        format!("CREATE TABLE {target}")
    };
    Ok(format!("{header} (\n{}\n);", defs.join(",\n")))
}

pub fn build_rename_table_sql(
    kind: DbKind,
    schema: Option<&str>,
    old_name: &str,
    new_name: &str,
    is_view: bool,
) -> Result<String, String> {
    let new_t = new_name.trim();
    if new_t.is_empty() {
        return Err("New name cannot be empty.".into());
    }
    if new_t == old_name {
        return Err("New name must be different from the current name.".into());
    }
    let old_full = quote_table(kind, schema, old_name);
    let new_q = quote_ident(kind, new_t);
    match kind {
        DbKind::Postgres => {
            let obj = if is_view { "VIEW" } else { "TABLE" };
            Ok(format!("ALTER {obj} {old_full} RENAME TO {new_q};"))
        }
        DbKind::Mysql => {
            let new_full = quote_table(kind, schema, new_t);
            Ok(format!("RENAME TABLE {old_full} TO {new_full};"))
        }
        DbKind::Mssql => {
            let src = match schema {
                Some(s) if !s.is_empty() => format!("{s}.{old_name}"),
                _ => old_name.to_string(),
            };
            Ok(format!(
                "EXEC sp_rename {}, {};",
                quote_literal(&src),
                quote_literal(new_t)
            ))
        }
        DbKind::Sqlite => {
            if is_view {
                Err("SQLite does not support ALTER VIEW RENAME. Recreate the view instead.".into())
            } else {
                Ok(format!("ALTER TABLE {old_full} RENAME TO {new_q};"))
            }
        }
        DbKind::Mongo => Err("Use MongoDB collection rename.".into()),
    }
}

/// Default name for a dated backup copy: `name_backup_yyyy_mm_dd`.
pub fn backup_name(name: &str, date: chrono::NaiveDate) -> String {
    format!("{name}_backup_{}", date.format("%Y_%m_%d"))
}

pub fn build_duplicate_table_sql(
    kind: DbKind,
    schema: Option<&str>,
    src_name: &str,
    dst_name: &str,
    copy_data: bool,
) -> Result<Vec<String>, String> {
    let dst = dst_name.trim();
    if dst.is_empty() {
        return Err("Target table name cannot be empty.".into());
    }
    if dst == src_name {
        return Err("Target table name must be different from the source table.".into());
    }
    let src_full = quote_table(kind, schema, src_name);
    let dst_full = quote_table(kind, schema, dst);
    match kind {
        DbKind::Postgres | DbKind::Sqlite => {
            if copy_data {
                Ok(vec![format!(
                    "CREATE TABLE {dst_full} AS SELECT * FROM {src_full};"
                )])
            } else {
                Ok(vec![format!(
                    "CREATE TABLE {dst_full} AS SELECT * FROM {src_full} WHERE 1 = 0;"
                )])
            }
        }
        DbKind::Mysql => {
            let mut stmts = vec![format!("CREATE TABLE {dst_full} LIKE {src_full};")];
            if copy_data {
                stmts.push(format!("INSERT INTO {dst_full} SELECT * FROM {src_full};"));
            }
            Ok(stmts)
        }
        DbKind::Mssql => {
            if copy_data {
                Ok(vec![format!("SELECT * INTO {dst_full} FROM {src_full};")])
            } else {
                Ok(vec![format!(
                    "SELECT * INTO {dst_full} FROM {src_full} WHERE 1 = 0;"
                )])
            }
        }
        DbKind::Mongo => Err("Use MongoDB collection copy.".into()),
    }
}

pub fn build_truncate_table_sql(kind: DbKind, schema: Option<&str>, table: &str) -> String {
    let target = quote_table(kind, schema, table);
    match kind {
        DbKind::Sqlite => format!("DELETE FROM {target};"),
        _ => format!("TRUNCATE TABLE {target};"),
    }
}

/// Orders a multi-object drop so it does not trip over its own dependencies:
/// views first, then tables with the referencing side before the referenced one.
pub fn order_for_drop(tables: Vec<TableInfo>) -> Vec<TableInfo> {
    let (mut ordered, mut rest): (Vec<_>, Vec<_>) = tables.into_iter().partition(|t| t.is_view);
    while !rest.is_empty() {
        let free = rest
            .iter()
            .position(|target| {
                !rest.iter().any(|other| {
                    (other.schema != target.schema || other.name != target.name)
                        && other.foreign_keys.iter().any(|fk| {
                            fk.to_table == target.name
                                && fk.to_schema.as_ref().or(other.schema.as_ref())
                                    == target.schema.as_ref()
                        })
                })
            })
            // A reference cycle has no valid order; the server reports it.
            .unwrap_or(0);
        ordered.push(rest.remove(free));
    }
    ordered
}

pub fn build_drop_object_sql(
    kind: DbKind,
    obj_kind: DropObjectKind,
    schema: Option<&str>,
    name: &str,
    cascade: bool,
) -> String {
    let target = quote_table(kind, schema, name);
    let kw = match obj_kind {
        DropObjectKind::Table => "TABLE",
        DropObjectKind::View => "VIEW",
        DropObjectKind::Procedure => "PROCEDURE",
        DropObjectKind::Function => "FUNCTION",
        DropObjectKind::Trigger => "TRIGGER",
    };
    let cascade_suffix = if cascade && matches!(kind, DbKind::Postgres | DbKind::Mysql) {
        " CASCADE"
    } else {
        ""
    };
    if obj_kind == DropObjectKind::Trigger && kind == DbKind::Postgres {
        // Postgres DROP TRIGGER requires ON table, handled separately if table is known;
        // fallback if table is unknown.
        return format!("DROP TRIGGER IF EXISTS {target}{cascade_suffix};");
    }
    format!("DROP {kw} IF EXISTS {target}{cascade_suffix};")
}

pub fn build_drop_routine_sql(kind: DbKind, routine: &RoutineInfo, cascade: bool) -> String {
    match routine.kind {
        RoutineKind::Trigger if kind == DbKind::Postgres => {
            let trig = quote_ident(kind, &routine.name);
            let tbl = routine
                .table
                .as_deref()
                .map(|t| quote_table(kind, routine.schema.as_deref(), t))
                .unwrap_or_else(|| quote_ident(kind, ""));
            let cas = if cascade { " CASCADE" } else { "" };
            format!("DROP TRIGGER IF EXISTS {trig} ON {tbl}{cas};")
        }
        RoutineKind::Procedure => build_drop_object_sql(
            kind,
            DropObjectKind::Procedure,
            routine.schema.as_deref(),
            &routine.name,
            cascade,
        ),
        RoutineKind::Function => build_drop_object_sql(
            kind,
            DropObjectKind::Function,
            routine.schema.as_deref(),
            &routine.name,
            cascade,
        ),
        RoutineKind::Trigger => build_drop_object_sql(
            kind,
            DropObjectKind::Trigger,
            routine.schema.as_deref(),
            &routine.name,
            cascade,
        ),
    }
}

pub fn build_add_column_sql(
    kind: DbKind,
    schema: Option<&str>,
    table: &str,
    col: &ColumnDefSpec,
) -> Result<String, String> {
    if col.name.trim().is_empty() {
        return Err("Column name cannot be empty.".into());
    }
    if col.data_type.trim().is_empty() {
        return Err("Data type cannot be empty.".into());
    }
    let target = quote_table(kind, schema, table);
    let col_def = format_column_def(kind, col, false);
    match kind {
        DbKind::Mssql => Ok(format!("ALTER TABLE {target} ADD {col_def};")),
        _ => Ok(format!("ALTER TABLE {target} ADD COLUMN {col_def};")),
    }
}

pub fn build_drop_column_sql(
    kind: DbKind,
    schema: Option<&str>,
    table: &str,
    col_name: &str,
) -> String {
    let target = quote_table(kind, schema, table);
    let qcol = quote_ident(kind, col_name);
    format!("ALTER TABLE {target} DROP COLUMN {qcol};")
}

pub fn build_rename_column_sql(
    kind: DbKind,
    schema: Option<&str>,
    table: &str,
    old_col: &str,
    new_col: &str,
) -> Result<String, String> {
    let new_t = new_col.trim();
    if new_t.is_empty() {
        return Err("New column name cannot be empty.".into());
    }
    if new_t == old_col {
        return Err("New column name must be different.".into());
    }
    let target = quote_table(kind, schema, table);
    match kind {
        DbKind::Mssql => {
            let full = match schema {
                Some(s) if !s.is_empty() => format!("{s}.{table}.{old_col}"),
                _ => format!("{table}.{old_col}"),
            };
            Ok(format!(
                "EXEC sp_rename {}, {}, 'COLUMN';",
                quote_literal(&full),
                quote_literal(new_t)
            ))
        }
        _ => Ok(format!(
            "ALTER TABLE {target} RENAME COLUMN {} TO {};",
            quote_ident(kind, old_col),
            quote_ident(kind, new_t)
        )),
    }
}

pub fn build_create_index_sql(
    kind: DbKind,
    schema: Option<&str>,
    table: &str,
    idx_name: &str,
    columns: &[String],
    unique: bool,
) -> Result<String, String> {
    let idx = idx_name.trim();
    if idx.is_empty() {
        return Err("Index name cannot be empty.".into());
    }
    if columns.is_empty() {
        return Err("Select at least one column for the index.".into());
    }
    let uniq = if unique { "UNIQUE " } else { "" };
    let qidx = quote_ident(kind, idx);
    let qtbl = quote_table(kind, schema, table);
    let qcols: Vec<String> = columns.iter().map(|c| quote_ident(kind, c)).collect();
    Ok(format!(
        "CREATE {uniq}INDEX {qidx} ON {qtbl} ({});",
        qcols.join(", ")
    ))
}

pub fn build_drop_index_sql(
    kind: DbKind,
    schema: Option<&str>,
    table: &str,
    idx_name: &str,
) -> String {
    let qidx = quote_ident(kind, idx_name);
    let qtbl = quote_table(kind, schema, table);
    match kind {
        DbKind::Mysql => format!("DROP INDEX {qidx} ON {qtbl};"),
        DbKind::Mssql => format!("DROP INDEX {qidx} ON {qtbl};"),
        DbKind::Postgres | DbKind::Sqlite => {
            let idx_full = quote_table(kind, schema, idx_name);
            format!("DROP INDEX IF EXISTS {idx_full};")
        }
        DbKind::Mongo => String::new(),
    }
}

// ---------------------------------------------------------------------------
// Quick SQL Generators & Sample Data
// ---------------------------------------------------------------------------

pub fn build_select_template(kind: DbKind, table: &TableInfo) -> String {
    let target = quote_table(kind, table.schema.as_deref(), &table.name);
    let cols = if table.columns.is_empty() {
        "*".to_string()
    } else {
        table
            .columns
            .iter()
            .map(|c| quote_ident(kind, &c.name))
            .collect::<Vec<_>>()
            .join(",\n    ")
    };
    if kind == DbKind::Mssql {
        format!("SELECT TOP 100\n    {cols}\nFROM {target};")
    } else {
        format!("SELECT\n    {cols}\nFROM {target}\nLIMIT 100;")
    }
}

pub fn build_insert_template(kind: DbKind, table: &TableInfo) -> String {
    let target = quote_table(kind, table.schema.as_deref(), &table.name);
    let cols: Vec<&crate::model::ColumnInfo> = table.columns.iter().collect();
    if cols.is_empty() {
        return format!("INSERT INTO {target} () VALUES ();");
    }
    let names: Vec<String> = cols.iter().map(|c| quote_ident(kind, &c.name)).collect();
    let vals: Vec<String> = cols
        .iter()
        .map(|c| placeholder_for_column(kind, c, 1))
        .collect();
    format!(
        "INSERT INTO {target} ({})\nVALUES ({});",
        names.join(", "),
        vals.join(", ")
    )
}

pub fn build_update_template(kind: DbKind, table: &TableInfo) -> String {
    let target = quote_table(kind, table.schema.as_deref(), &table.name);
    let pks = table.key_columns();
    let set_cols: Vec<String> = table
        .columns
        .iter()
        .filter(|c| !pks.contains(&c.name))
        .map(|c| {
            format!(
                "{} = {}",
                quote_ident(kind, &c.name),
                placeholder_for_column(kind, c, 1)
            )
        })
        .collect();
    let set_clause = if set_cols.is_empty() {
        "/* columns */".to_string()
    } else {
        set_cols.join(",\n    ")
    };
    let where_clause = if pks.is_empty() {
        "1 = 0 /* specify condition */".to_string()
    } else {
        pks.iter()
            .map(|k| format!("{} = /* value */", quote_ident(kind, k)))
            .collect::<Vec<_>>()
            .join(" AND ")
    };
    format!("UPDATE {target}\nSET {set_clause}\nWHERE {where_clause};")
}

pub fn build_delete_template(kind: DbKind, table: &TableInfo) -> String {
    let target = quote_table(kind, table.schema.as_deref(), &table.name);
    let pks = table.key_columns();
    let where_clause = if pks.is_empty() {
        "1 = 0 /* specify condition */".to_string()
    } else {
        pks.iter()
            .map(|k| format!("{} = /* value */", quote_ident(kind, k)))
            .collect::<Vec<_>>()
            .join(" AND ")
    };
    format!("DELETE FROM {target}\nWHERE {where_clause};")
}

fn placeholder_for_column(_kind: DbKind, col: &crate::model::ColumnInfo, idx: usize) -> String {
    let name_l = col.name.to_ascii_lowercase();
    let class = TypeClass::from_type_name(&col.data_type);
    match class {
        TypeClass::Bool => {
            if idx % 2 == 0 {
                "false".to_string()
            } else {
                "true".to_string()
            }
        }
        TypeClass::Int => {
            if name_l.contains("year") {
                (2020 + (idx % 7)).to_string()
            } else if name_l.contains("age") {
                (20 + (idx % 45)).to_string()
            } else if name_l.contains("port") {
                (8000 + idx).to_string()
            } else {
                (idx * 10).to_string()
            }
        }
        TypeClass::Float | TypeClass::Decimal => format!("{:.2}", idx as f64 * 19.95),
        TypeClass::Date => format!("'2026-01-{:02}'", (idx % 28) + 1),
        TypeClass::Time => format!("'10:{:02}:00'", idx % 60),
        TypeClass::DateTime => format!("'2026-01-{:02} 10:{:02}:00'", (idx % 28) + 1, idx % 60),
        TypeClass::Json => format!("'{{\"sample\": {idx}}}'"),
        TypeClass::Binary => "X'DEADBEEF'".to_string(),
        TypeClass::Text | TypeClass::Other => {
            if name_l.contains("email") {
                format!("'user{idx}@example.com'")
            } else if name_l.contains("phone") || name_l.contains("tel") {
                format!("'+1-555-01{:02}'", idx % 100)
            } else if name_l.contains("url") || name_l.contains("link") {
                format!("'https://example.com/item/{idx}'")
            } else if name_l.contains("uuid") || name_l.contains("guid") {
                format!("'00000000-0000-4000-8000-{idx:012}'")
            } else if name_l.contains("status") {
                let statuses = ["active", "pending", "archived"];
                format!("'{}'", statuses[idx % statuses.len()])
            } else if name_l.contains("first_name") {
                let names = ["Alice", "Bob", "Charlie", "Diana", "Elena", "Frank"];
                format!("'{}'", names[idx % names.len()])
            } else if name_l.contains("last_name") {
                let names = ["Smith", "Johnson", "Novak", "Kovac", "Horvath", "Miller"];
                format!("'{}'", names[idx % names.len()])
            } else if name_l.contains("name") || name_l.contains("title") {
                format!("'Sample {} {idx}'", col.name)
            } else {
                format!("'sample_{idx}'")
            }
        }
    }
}

/// Generate `row_count` realistic INSERT statements for `table`.
/// Skips auto-increment-looking integer primary keys when appropriate? No, we include non-PK or all if needed,
/// actually skipping single integer PK named `id` makes inserts succeed on SERIAL/IDENTITY/AUTOINCREMENT!
pub fn build_sample_inserts(kind: DbKind, table: &TableInfo, row_count: usize) -> String {
    let target = quote_table(kind, table.schema.as_deref(), &table.name);
    let insert_cols: Vec<&crate::model::ColumnInfo> = table
        .columns
        .iter()
        .filter(|c| {
            let skip_auto = c.is_primary_key
                && TypeClass::from_type_name(&c.data_type) == TypeClass::Int
                && (c.name.eq_ignore_ascii_case("id")
                    || c.default_value
                        .as_deref()
                        .is_some_and(|d| d.to_ascii_lowercase().contains("nextval")));
            !skip_auto
        })
        .collect();

    let cols_to_use = if insert_cols.is_empty() {
        table.columns.iter().collect::<Vec<_>>()
    } else {
        insert_cols
    };

    if cols_to_use.is_empty() {
        return format!("-- Table {} has no columns.", table.name);
    }

    let col_names: Vec<String> = cols_to_use
        .iter()
        .map(|c| quote_ident(kind, &c.name))
        .collect();
    let col_list = col_names.join(", ");

    let mut out = String::new();
    for i in 1..=row_count.max(1) {
        let vals: Vec<String> = cols_to_use
            .iter()
            .map(|c| placeholder_for_column(kind, c, i))
            .collect();
        out.push_str(&format!(
            "INSERT INTO {target} ({col_list}) VALUES ({});\n",
            vals.join(", ")
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// Maintenance & Diagnostics
// ---------------------------------------------------------------------------

pub fn maintenance_actions_for(kind: DbKind) -> Vec<MaintenanceAction> {
    match kind {
        DbKind::Sqlite => vec![
            MaintenanceAction {
                id: "vacuum",
                label: "VACUUM",
                description: "Rebuild the database file to reclaim unused space and defragment.",
                table_scoped: false,
            },
            MaintenanceAction {
                id: "analyze",
                label: "ANALYZE",
                description: "Gather statistics about tables and indexes for the query planner.",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "reindex",
                label: "REINDEX",
                description: "Rebuild all indexes in the database or on the selected table.",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "integrity_check",
                label: "Integrity Check",
                description: "Run PRAGMA integrity_check to verify database file consistency.",
                table_scoped: false,
            },
            MaintenanceAction {
                id: "wal_checkpoint",
                label: "WAL Checkpoint (TRUNCATE)",
                description: "Flush WAL frames into the main database file and truncate the WAL.",
                table_scoped: false,
            },
        ],
        DbKind::Postgres => vec![
            MaintenanceAction {
                id: "vacuum",
                label: "VACUUM",
                description: "Reclaim storage occupied by dead tuples.",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "vacuum_analyze",
                label: "VACUUM ANALYZE",
                description: "Reclaim dead tuples and update planner statistics.",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "vacuum_full",
                label: "VACUUM FULL",
                description: "Rewrite table/database to compact disk space (acquires exclusive lock).",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "analyze",
                label: "ANALYZE",
                description: "Update planner statistics without vacuuming.",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "reindex",
                label: "REINDEX",
                description: "Rebuild indexes on the database or selected table.",
                table_scoped: true,
            },
        ],
        DbKind::Mysql => vec![
            MaintenanceAction {
                id: "optimize",
                label: "OPTIMIZE TABLE",
                description: "Reorganize physical storage of table data and associated index data.",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "analyze",
                label: "ANALYZE TABLE",
                description: "Analyze and store the key distribution for the table.",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "check",
                label: "CHECK TABLE",
                description: "Check a table or tables for errors.",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "repair",
                label: "REPAIR TABLE",
                description: "Repair a possibly corrupted table.",
                table_scoped: true,
            },
        ],
        DbKind::Mssql => vec![
            MaintenanceAction {
                id: "checkdb",
                label: "DBCC CHECKDB",
                description: "Check logical and physical integrity of all objects in the database.",
                table_scoped: false,
            },
            MaintenanceAction {
                id: "update_stats",
                label: "UPDATE STATISTICS",
                description: "Update query optimization statistics on a table or database.",
                table_scoped: true,
            },
            MaintenanceAction {
                id: "rebuild_indexes",
                label: "REBUILD INDEXES",
                description: "Rebuild all indexes on the selected table.",
                table_scoped: true,
            },
        ],
        DbKind::Mongo => Vec::new(),
    }
}

pub fn build_maintenance_sql(
    kind: DbKind,
    action_id: &str,
    db_name: &str,
    schema: Option<&str>,
    table: Option<&str>,
) -> Result<String, String> {
    let qtbl = table.map(|t| quote_table(kind, schema, t));
    match (kind, action_id) {
        (DbKind::Sqlite, "vacuum") => Ok("VACUUM;".into()),
        (DbKind::Sqlite, "analyze") => Ok(match qtbl {
            Some(t) => format!("ANALYZE {t};"),
            None => "ANALYZE;".into(),
        }),
        (DbKind::Sqlite, "reindex") => Ok(match qtbl {
            Some(t) => format!("REINDEX {t};"),
            None => "REINDEX;".into(),
        }),
        (DbKind::Sqlite, "integrity_check") => Ok("PRAGMA integrity_check;".into()),
        (DbKind::Sqlite, "wal_checkpoint") => Ok("PRAGMA wal_checkpoint(TRUNCATE);".into()),

        (DbKind::Postgres, "vacuum") => Ok(match qtbl {
            Some(t) => format!("VACUUM {t};"),
            None => "VACUUM;".into(),
        }),
        (DbKind::Postgres, "vacuum_analyze") => Ok(match qtbl {
            Some(t) => format!("VACUUM ANALYZE {t};"),
            None => "VACUUM ANALYZE;".into(),
        }),
        (DbKind::Postgres, "vacuum_full") => Ok(match qtbl {
            Some(t) => format!("VACUUM FULL {t};"),
            None => "VACUUM FULL;".into(),
        }),
        (DbKind::Postgres, "analyze") => Ok(match qtbl {
            Some(t) => format!("ANALYZE {t};"),
            None => "ANALYZE;".into(),
        }),
        (DbKind::Postgres, "reindex") => Ok(match qtbl {
            Some(t) => format!("REINDEX TABLE {t};"),
            None => format!("REINDEX DATABASE {};", quote_ident(kind, db_name)),
        }),

        (DbKind::Mysql, "optimize") => qtbl
            .map(|t| format!("OPTIMIZE TABLE {t};"))
            .ok_or_else(|| "Select a table to run OPTIMIZE TABLE.".into()),
        (DbKind::Mysql, "analyze") => qtbl
            .map(|t| format!("ANALYZE TABLE {t};"))
            .ok_or_else(|| "Select a table to run ANALYZE TABLE.".into()),
        (DbKind::Mysql, "check") => qtbl
            .map(|t| format!("CHECK TABLE {t};"))
            .ok_or_else(|| "Select a table to run CHECK TABLE.".into()),
        (DbKind::Mysql, "repair") => qtbl
            .map(|t| format!("REPAIR TABLE {t};"))
            .ok_or_else(|| "Select a table to run REPAIR TABLE.".into()),

        (DbKind::Mssql, "checkdb") => Ok(format!(
            "DBCC CHECKDB ({}) WITH NO_INFOMSGS;",
            quote_ident(kind, db_name)
        )),
        (DbKind::Mssql, "update_stats") => Ok(match qtbl {
            Some(t) => format!("UPDATE STATISTICS {t};"),
            None => "EXEC sp_updatestats;".into(),
        }),
        (DbKind::Mssql, "rebuild_indexes") => qtbl
            .map(|t| format!("ALTER INDEX ALL ON {t} REBUILD;"))
            .ok_or_else(|| "Select a table to rebuild indexes.".into()),

        _ => Err(format!("Unsupported maintenance action '{action_id}' for {}", kind.label())),
    }
}

/// Query returning per-table storage breakdown: `(schema_name, table_name, row_estimate, data_bytes, index_bytes, total_bytes)`.
pub fn build_storage_breakdown_query(kind: DbKind, db_name: &str) -> Option<String> {
    match kind {
        DbKind::Postgres => Some(
            "SELECT \
             n.nspname AS schema_name, \
             c.relname AS table_name, \
             GREATEST(c.reltuples::bigint, 0) AS row_estimate, \
             pg_relation_size(c.oid) AS data_bytes, \
             pg_indexes_size(c.oid) AS index_bytes, \
             pg_total_relation_size(c.oid) AS total_bytes \
             FROM pg_class c \
             JOIN pg_namespace n ON n.oid = c.relnamespace \
             WHERE c.relkind IN ('r', 'p') \
               AND n.nspname NOT IN ('pg_catalog', 'information_schema') \
             ORDER BY total_bytes DESC;"
                .to_string(),
        ),
        DbKind::Mysql => Some(format!(
            "SELECT \
             TABLE_SCHEMA AS schema_name, \
             TABLE_NAME AS table_name, \
             COALESCE(TABLE_ROWS, 0) AS row_estimate, \
             COALESCE(DATA_LENGTH, 0) AS data_bytes, \
             COALESCE(INDEX_LENGTH, 0) AS index_bytes, \
             COALESCE(DATA_LENGTH, 0) + COALESCE(INDEX_LENGTH, 0) AS total_bytes \
             FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = {} AND TABLE_TYPE = 'BASE TABLE' \
             ORDER BY total_bytes DESC;",
            quote_literal(db_name)
        )),
        DbKind::Mssql => Some(
            "SELECT \
             s.name AS schema_name, \
             t.name AS table_name, \
             SUM(CASE WHEN i.index_id IN (0, 1) THEN p.rows ELSE 0 END) AS row_estimate, \
             SUM(CASE WHEN i.index_id IN (0, 1) THEN a.used_pages ELSE 0 END) * 8192 AS data_bytes, \
             SUM(CASE WHEN i.index_id > 1 THEN a.used_pages ELSE 0 END) * 8192 AS index_bytes, \
             SUM(a.total_pages) * 8192 AS total_bytes \
             FROM sys.tables t \
             JOIN sys.schemas s ON t.schema_id = s.schema_id \
             JOIN sys.indexes i ON t.object_id = i.object_id \
             JOIN sys.partitions p ON i.object_id = p.object_id AND i.index_id = p.index_id \
             JOIN sys.allocation_units a ON p.partition_id = a.container_id \
             WHERE t.is_ms_shipped = 0 \
             GROUP BY s.name, t.name \
             ORDER BY total_bytes DESC;"
                .to_string(),
        ),
        DbKind::Sqlite => Some(
            "SELECT 'main' AS schema_name, name AS table_name, 0 AS row_estimate, 0 AS data_bytes, 0 AS index_bytes, 0 AS total_bytes \
             FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name;"
                .to_string(),
        ),
        DbKind::Mongo => None,
    }
}

/// Query returning active sessions/processes: `(pid, username, database_name, state, duration_sec, query_text)`.
pub fn build_process_list_query(kind: DbKind) -> Option<String> {
    match kind {
        DbKind::Postgres => Some(
            "SELECT \
             pid::text AS pid, \
             COALESCE(usename, '') AS username, \
             COALESCE(datname, '') AS database_name, \
             COALESCE(state, '') AS state, \
             COALESCE(EXTRACT(EPOCH FROM (clock_timestamp() - query_start))::bigint, 0) AS duration_sec, \
             COALESCE(query, '') AS query_text \
             FROM pg_stat_activity \
             WHERE pid <> pg_backend_pid() \
             ORDER BY query_start DESC NULLS LAST;"
                .to_string(),
        ),
        DbKind::Mysql => Some(
            "SELECT \
             CAST(ID AS CHAR) AS pid, \
             COALESCE(USER, '') AS username, \
             COALESCE(DB, '') AS database_name, \
             COALESCE(STATE, COMMAND, '') AS state, \
             COALESCE(TIME, 0) AS duration_sec, \
             COALESCE(INFO, '') AS query_text \
             FROM information_schema.PROCESSLIST \
             WHERE ID <> CONNECTION_ID() \
             ORDER BY TIME DESC;"
                .to_string(),
        ),
        DbKind::Mssql => Some(
            "SELECT \
             CAST(s.session_id AS VARCHAR(20)) AS pid, \
             COALESCE(s.login_name, '') AS username, \
             COALESCE(DB_NAME(s.database_id), '') AS database_name, \
             COALESCE(r.status, s.status, '') AS state, \
             COALESCE(r.total_elapsed_time / 1000, 0) AS duration_sec, \
             COALESCE(t.text, '') AS query_text \
             FROM sys.dm_exec_sessions s \
             LEFT JOIN sys.dm_exec_requests r ON s.session_id = r.session_id \
             OUTER APPLY sys.dm_exec_sql_text(r.sql_handle) t \
             WHERE s.is_user_process = 1 AND s.session_id <> @@SPID \
             ORDER BY duration_sec DESC;"
                .to_string(),
        ),
        DbKind::Sqlite | DbKind::Mongo => None,
    }
}

pub fn build_kill_process_sql(kind: DbKind, pid: &str) -> Result<String, String> {
    let pid_num: i64 = pid
        .trim()
        .parse()
        .map_err(|_| format!("Invalid process ID: '{pid}'"))?;
    match kind {
        DbKind::Postgres => Ok(format!("SELECT pg_terminate_backend({pid_num});")),
        DbKind::Mysql => Ok(format!("KILL {pid_num};")),
        DbKind::Mssql => Ok(format!("KILL {pid_num};")),
        DbKind::Sqlite | DbKind::Mongo => {
            Err(format!("Process kill is not supported for {}.", kind.label()))
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn backup_name_appends_date() {
        let date = chrono::NaiveDate::from_ymd_opt(2026, 3, 5).unwrap();
        assert_eq!(super::backup_name("orders", date), "orders_backup_2026_03_05");
    }

    use super::*;
    use crate::model::ColumnInfo;

    #[test]
    fn drop_order_puts_views_and_referencing_tables_first() {
        let table = |name: &str, is_view: bool, refs: &[&str]| TableInfo {
            schema: Some("dbo".into()),
            name: name.into(),
            is_view,
            columns: Vec::new(),
            foreign_keys: refs
                .iter()
                .map(|to| crate::model::ForeignKeyInfo {
                    name: String::new(),
                    from_column: "id".into(),
                    to_schema: None,
                    to_table: (*to).into(),
                    to_column: "id".into(),
                })
                .collect(),
            indexes: Vec::new(),
        };
        let ordered = order_for_drop(vec![
            table("report", false, &[]),
            table("item", false, &["report", "item"]),
            table("v", true, &[]),
        ]);
        let names: Vec<&str> = ordered.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["v", "item", "report"]);
    }

    #[test]
    fn create_database_postgres_and_mysql() {
        let spec = CreateDatabaseSpec {
            name: "analytics_db".into(),
            charset: "UTF8".into(),
            collation: "en_US.UTF-8".into(),
            owner: "admin".into(),
            template: "template0".into(),
        };
        let pg = build_create_database_sql(DbKind::Postgres, &spec).unwrap();
        assert!(pg.contains("CREATE DATABASE \"analytics_db\""));
        assert!(pg.contains("OWNER = \"admin\""));
        assert!(pg.contains("TEMPLATE = \"template0\""));
        assert!(pg.contains("ENCODING = 'UTF8'"));

        let my = build_create_database_sql(DbKind::Mysql, &spec).unwrap();
        assert_eq!(
            my,
            "CREATE DATABASE `analytics_db` CHARACTER SET UTF8 COLLATE en_US.UTF-8;"
        );
    }

    #[test]
    fn rename_and_drop_database_sql() {
        assert_eq!(
            build_rename_database_sql(DbKind::Postgres, "old_db", "new_db").unwrap(),
            "ALTER DATABASE \"old_db\" RENAME TO \"new_db\";"
        );
        assert_eq!(
            build_rename_database_sql(DbKind::Mssql, "old_db", "new_db").unwrap(),
            "ALTER DATABASE [old_db] MODIFY NAME = [new_db];"
        );
        assert!(build_rename_database_sql(DbKind::Mysql, "a", "b").is_err());

        assert_eq!(
            build_drop_database_sql(DbKind::Postgres, "old_db", true).unwrap(),
            "DROP DATABASE IF EXISTS \"old_db\" WITH (FORCE);"
        );
    }

    #[test]
    fn create_table_sql_multi_pk_and_auto_inc() {
        let spec = CreateTableSpec {
            schema: Some("public".into()),
            name: "users".into(),
            if_not_exists: true,
            columns: vec![
                ColumnDefSpec {
                    name: "id".into(),
                    data_type: "BIGINT".into(),
                    nullable: false,
                    primary_key: true,
                    auto_increment: true,
                    unique: false,
                    default_value: String::new(),
                },
                ColumnDefSpec {
                    name: "email".into(),
                    data_type: "VARCHAR(255)".into(),
                    nullable: false,
                    primary_key: false,
                    auto_increment: false,
                    unique: true,
                    default_value: String::new(),
                },
            ],
        };
        let pg = build_create_table_sql(DbKind::Postgres, &spec).unwrap();
        assert!(pg.contains("CREATE TABLE IF NOT EXISTS \"public\".\"users\""));
        assert!(pg.contains("\"id\" BIGSERIAL PRIMARY KEY"));
        assert!(pg.contains("\"email\" VARCHAR(255) NOT NULL UNIQUE"));
    }

    #[test]
    fn sample_inserts_skips_auto_id() {
        let tbl = TableInfo {
            schema: None,
            name: "users".into(),
            is_view: false,
            columns: vec![
                ColumnInfo {
                    name: "id".into(),
                    data_type: "INTEGER".into(),
                    nullable: false,
                    is_primary_key: true,
                    default_value: None,
                },
                ColumnInfo {
                    name: "email".into(),
                    data_type: "TEXT".into(),
                    nullable: false,
                    is_primary_key: false,
                    default_value: None,
                },
            ],
            foreign_keys: vec![],
            indexes: vec![],
        };
        let sql = build_sample_inserts(DbKind::Sqlite, &tbl, 2);
        assert!(sql.contains("INSERT INTO \"users\" (\"email\") VALUES ('user1@example.com');"));
        assert!(sql.contains("INSERT INTO \"users\" (\"email\") VALUES ('user2@example.com');"));
    }
}
