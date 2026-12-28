//! SQLite driver on top of the system SQLite (`winsqlite3.dll` on Windows).
use async_trait::async_trait;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use nightdb_core::changes::{RowChange, change_sql};
use nightdb_core::driver::{
    DbDriver, DbError, DbResult, TransactionSession, quote_ident,
};
use nightdb_core::filter::SqlParam;
use nightdb_core::model::{
    CellValue, ColumnInfo, DatabaseSchema, DbKind, ForeignKeyInfo, IndexInfo, QueryResult,
    RoutineInfo, RoutineKind, TableInfo, TableQuery,
};

#[repr(C)]
struct sqlite3 {
    _private: [u8; 0],
}

#[repr(C)]
struct sqlite3_stmt {
    _private: [u8; 0],
}

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_DONE: c_int = 101;

const SQLITE_INTEGER: c_int = 1;
const SQLITE_FLOAT: c_int = 2;
const SQLITE_TEXT: c_int = 3;
const SQLITE_BLOB: c_int = 4;
const SQLITE_NULL: c_int = 5;

const SQLITE_OPEN_READONLY: c_int = 0x0000_0001;
const SQLITE_OPEN_READWRITE: c_int = 0x0000_0002;
const SQLITE_OPEN_CREATE: c_int = 0x0000_0004;

fn sqlite_transient() -> *const c_void {
    (-1isize) as *const c_void
}

#[cfg(target_os = "windows")]
#[link(name = "winsqlite3", kind = "raw-dylib")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        pp_db: *mut *mut sqlite3,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close_v2(db: *mut sqlite3) -> c_int;
    fn sqlite3_interrupt(db: *mut sqlite3);
    fn sqlite3_busy_timeout(db: *mut sqlite3, ms: c_int) -> c_int;
    fn sqlite3_get_autocommit(db: *mut sqlite3) -> c_int;
    fn sqlite3_total_changes(db: *mut sqlite3) -> c_int;
    fn sqlite3_column_decltype(stmt: *mut sqlite3_stmt, n: c_int) -> *const c_char;
    fn sqlite3_errmsg(db: *mut sqlite3) -> *const c_char;
    fn sqlite3_exec(
        db: *mut sqlite3,
        sql: *const c_char,
        callback: *const c_void,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_free(ptr: *mut c_void);
    fn sqlite3_prepare_v2(
        db: *mut sqlite3,
        z_sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut sqlite3_stmt,
        pz_tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut sqlite3_stmt) -> c_int;
    fn sqlite3_finalize(stmt: *mut sqlite3_stmt) -> c_int;
    fn sqlite3_changes(db: *mut sqlite3) -> c_int;
    fn sqlite3_column_count(stmt: *mut sqlite3_stmt) -> c_int;
    fn sqlite3_column_name(stmt: *mut sqlite3_stmt, n: c_int) -> *const c_char;
    fn sqlite3_column_type(stmt: *mut sqlite3_stmt, i_col: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut sqlite3_stmt, i_col: c_int) -> i64;
    fn sqlite3_column_double(stmt: *mut sqlite3_stmt, i_col: c_int) -> f64;
    fn sqlite3_column_text(stmt: *mut sqlite3_stmt, i_col: c_int) -> *const u8;
    fn sqlite3_column_blob(stmt: *mut sqlite3_stmt, i_col: c_int) -> *const c_void;
    fn sqlite3_column_bytes(stmt: *mut sqlite3_stmt, i_col: c_int) -> c_int;
    fn sqlite3_bind_null(stmt: *mut sqlite3_stmt, idx: c_int) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut sqlite3_stmt, idx: c_int, val: i64) -> c_int;
    fn sqlite3_bind_double(stmt: *mut sqlite3_stmt, idx: c_int, val: f64) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut sqlite3_stmt,
        idx: c_int,
        val: *const c_char,
        n: c_int,
        dtor: *const c_void,
    ) -> c_int;
    fn sqlite3_bind_blob(
        stmt: *mut sqlite3_stmt,
        idx: c_int,
        val: *const c_void,
        n: c_int,
        dtor: *const c_void,
    ) -> c_int;
}

#[cfg(not(target_os = "windows"))]
#[link(name = "sqlite3")]
unsafe extern "C" {
    fn sqlite3_open_v2(
        filename: *const c_char,
        pp_db: *mut *mut sqlite3,
        flags: c_int,
        z_vfs: *const c_char,
    ) -> c_int;
    fn sqlite3_close_v2(db: *mut sqlite3) -> c_int;
    fn sqlite3_interrupt(db: *mut sqlite3);
    fn sqlite3_busy_timeout(db: *mut sqlite3, ms: c_int) -> c_int;
    fn sqlite3_get_autocommit(db: *mut sqlite3) -> c_int;
    fn sqlite3_total_changes(db: *mut sqlite3) -> c_int;
    fn sqlite3_column_decltype(stmt: *mut sqlite3_stmt, n: c_int) -> *const c_char;
    fn sqlite3_errmsg(db: *mut sqlite3) -> *const c_char;
    fn sqlite3_exec(
        db: *mut sqlite3,
        sql: *const c_char,
        callback: *const c_void,
        arg: *mut c_void,
        errmsg: *mut *mut c_char,
    ) -> c_int;
    fn sqlite3_free(ptr: *mut c_void);
    fn sqlite3_prepare_v2(
        db: *mut sqlite3,
        z_sql: *const c_char,
        n_byte: c_int,
        pp_stmt: *mut *mut sqlite3_stmt,
        pz_tail: *mut *const c_char,
    ) -> c_int;
    fn sqlite3_step(stmt: *mut sqlite3_stmt) -> c_int;
    fn sqlite3_finalize(stmt: *mut sqlite3_stmt) -> c_int;
    fn sqlite3_changes(db: *mut sqlite3) -> c_int;
    fn sqlite3_column_count(stmt: *mut sqlite3_stmt) -> c_int;
    fn sqlite3_column_name(stmt: *mut sqlite3_stmt, n: c_int) -> *const c_char;
    fn sqlite3_column_type(stmt: *mut sqlite3_stmt, i_col: c_int) -> c_int;
    fn sqlite3_column_int64(stmt: *mut sqlite3_stmt, i_col: c_int) -> i64;
    fn sqlite3_column_double(stmt: *mut sqlite3_stmt, i_col: c_int) -> f64;
    fn sqlite3_column_text(stmt: *mut sqlite3_stmt, i_col: c_int) -> *const u8;
    fn sqlite3_column_blob(stmt: *mut sqlite3_stmt, i_col: c_int) -> *const c_void;
    fn sqlite3_column_bytes(stmt: *mut sqlite3_stmt, i_col: c_int) -> c_int;
    fn sqlite3_bind_null(stmt: *mut sqlite3_stmt, idx: c_int) -> c_int;
    fn sqlite3_bind_int64(stmt: *mut sqlite3_stmt, idx: c_int, val: i64) -> c_int;
    fn sqlite3_bind_double(stmt: *mut sqlite3_stmt, idx: c_int, val: f64) -> c_int;
    fn sqlite3_bind_text(
        stmt: *mut sqlite3_stmt,
        idx: c_int,
        val: *const c_char,
        n: c_int,
        dtor: *const c_void,
    ) -> c_int;
    fn sqlite3_bind_blob(
        stmt: *mut sqlite3_stmt,
        idx: c_int,
        val: *const c_void,
        n: c_int,
        dtor: *const c_void,
    ) -> c_int;
}

struct SqliteConn {
    db: *mut sqlite3,
}

// The handle is only ever used by one thread at a time (guarded by a mutex).
unsafe impl Send for SqliteConn {}

impl Drop for SqliteConn {
    fn drop(&mut self) {
        unsafe {
            sqlite3_close_v2(self.db);
        }
    }
}

struct Stmt {
    stmt: *mut sqlite3_stmt,
}

impl Drop for Stmt {
    fn drop(&mut self) {
        unsafe {
            sqlite3_finalize(self.stmt);
        }
    }
}

impl SqliteConn {
    fn open_with(path: &str, flags: c_int) -> DbResult<Self> {
        let c_path = CString::new(path).map_err(|e| DbError::Connection(e.to_string()))?;
        let mut db: *mut sqlite3 = ptr::null_mut();
        let rc = unsafe { sqlite3_open_v2(c_path.as_ptr(), &mut db, flags, ptr::null()) };
        if db.is_null() {
            return Err(DbError::Connection(format!("cannot open database (code {rc})")));
        }
        let conn = Self { db };
        if rc != SQLITE_OK {
            return Err(DbError::Connection(format!("{}: {path}", conn.last_error())));
        }
        unsafe { sqlite3_busy_timeout(db, 5000) };
        Ok(conn)
    }

    /// Opens an existing database, falling back to read-only access.
    fn open(path: &str) -> DbResult<Self> {
        if path.trim().is_empty() {
            return Err(DbError::Connection("No database file given".into()));
        }
        if path != ":memory:" && !std::path::Path::new(path).is_file() {
            return Err(DbError::Connection(format!("Database file not found: {path}")));
        }
        Self::open_with(path, SQLITE_OPEN_READWRITE)
            .or_else(|_| Self::open_with(path, SQLITE_OPEN_READONLY))
    }

    fn last_error(&self) -> String {
        unsafe { CStr::from_ptr(sqlite3_errmsg(self.db)) }
            .to_string_lossy()
            .into_owned()
    }

    fn execute_batch(&self, sql: &str) -> DbResult<()> {
        let c_sql = CString::new(sql).map_err(|e| DbError::Query(e.to_string()))?;
        let mut errmsg: *mut c_char = ptr::null_mut();
        let rc = unsafe {
            sqlite3_exec(self.db, c_sql.as_ptr(), ptr::null(), ptr::null_mut(), &mut errmsg)
        };
        if !errmsg.is_null() {
            unsafe { sqlite3_free(errmsg as *mut c_void) };
        }
        if rc != SQLITE_OK {
            return Err(DbError::Query(self.last_error()));
        }
        Ok(())
    }

    /// Prepare the first statement of `sql`; returns it (if any) and the number of bytes consumed.
    fn prepare_first(&self, sql: &str) -> DbResult<(Option<Stmt>, usize)> {
        let mut stmt: *mut sqlite3_stmt = ptr::null_mut();
        let mut tail: *const c_char = ptr::null();
        let start = sql.as_ptr() as *const c_char;
        let rc = unsafe {
            sqlite3_prepare_v2(self.db, start, sql.len() as c_int, &mut stmt, &mut tail)
        };
        if rc != SQLITE_OK {
            return Err(DbError::Query(self.last_error()));
        }
        let used = if tail.is_null() {
            sql.len()
        } else {
            (tail as usize - start as usize).min(sql.len())
        };
        Ok(((!stmt.is_null()).then(|| Stmt { stmt }), used))
    }

    fn prepare(&self, sql: &str) -> DbResult<Stmt> {
        self.prepare_first(sql)?
            .0
            .ok_or_else(|| DbError::Query("Empty statement".into()))
    }

    fn rows(&self, sql: &str) -> DbResult<Vec<Vec<CellValue>>> {
        let stmt = self.prepare(sql)?;
        Ok(stmt.collect(self, usize::MAX)?.0)
    }

    fn changes(&self) -> u64 {
        unsafe { sqlite3_changes(self.db).max(0) as u64 }
    }

    fn total_changes(&self) -> u64 {
        unsafe { sqlite3_total_changes(self.db).max(0) as u64 }
    }
}

impl Stmt {
    fn check_bind(rc: c_int) -> DbResult<()> {
        if rc != SQLITE_OK {
            return Err(DbError::Query(format!("sqlite3_bind failed (code {rc})")));
        }
        Ok(())
    }

    fn bind_text(&self, idx: c_int, s: &str) -> DbResult<()> {
        Self::check_bind(unsafe {
            sqlite3_bind_text(
                self.stmt,
                idx,
                s.as_ptr() as *const c_char,
                s.len() as c_int,
                sqlite_transient(),
            )
        })
    }

    fn bind_cell(&self, idx: c_int, val: &CellValue) -> DbResult<()> {
        let rc = match val {
            CellValue::Null => unsafe { sqlite3_bind_null(self.stmt, idx) },
            CellValue::Bool(b) => unsafe { sqlite3_bind_int64(self.stmt, idx, i64::from(*b)) },
            CellValue::Int(i) => unsafe { sqlite3_bind_int64(self.stmt, idx, *i) },
            CellValue::Float(f) => unsafe { sqlite3_bind_double(self.stmt, idx, *f) },
            CellValue::Text(s) => return self.bind_text(idx, s),
            CellValue::Bytes(b) => unsafe {
                sqlite3_bind_blob(
                    self.stmt,
                    idx,
                    b.as_ptr() as *const c_void,
                    b.len() as c_int,
                    sqlite_transient(),
                )
            },
        };
        Self::check_bind(rc)
    }

    fn bind_params(&self, params: &[SqlParam]) -> DbResult<()> {
        for (i, p) in params.iter().enumerate() {
            let idx = (i + 1) as c_int;
            match p {
                SqlParam::Text(s) => self.bind_text(idx, s)?,
                SqlParam::Int(v) => self.bind_cell(idx, &CellValue::Int(*v))?,
                SqlParam::Float(v) => self.bind_cell(idx, &CellValue::Float(*v))?,
                SqlParam::Bool(v) => self.bind_cell(idx, &CellValue::Bool(*v))?,
            }
        }
        Ok(())
    }

    fn column_count(&self) -> usize {
        unsafe { sqlite3_column_count(self.stmt).max(0) as usize }
    }

    fn columns(&self) -> Vec<ColumnInfo> {
        (0..self.column_count())
            .map(|i| {
                let text = |ptr: *const c_char| {
                    (!ptr.is_null())
                        .then(|| unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
                };
                let name = text(unsafe { sqlite3_column_name(self.stmt, i as c_int) });
                let ty = text(unsafe { sqlite3_column_decltype(self.stmt, i as c_int) });
                ColumnInfo::named(name.unwrap_or_else(|| "col".into()), ty.unwrap_or_default())
            })
            .collect()
    }

    fn read_bytes(&self, col: c_int, ptr: *const u8) -> &[u8] {
        let len = unsafe { sqlite3_column_bytes(self.stmt, col) }.max(0) as usize;
        if ptr.is_null() || len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(ptr, len) }
        }
    }

    fn read_cell(&self, idx: usize) -> CellValue {
        let col = idx as c_int;
        match unsafe { sqlite3_column_type(self.stmt, col) } {
            SQLITE_INTEGER => CellValue::Int(unsafe { sqlite3_column_int64(self.stmt, col) }),
            SQLITE_FLOAT => CellValue::Float(unsafe { sqlite3_column_double(self.stmt, col) }),
            SQLITE_TEXT => {
                let ptr = unsafe { sqlite3_column_text(self.stmt, col) };
                CellValue::Text(String::from_utf8_lossy(self.read_bytes(col, ptr)).into_owned())
            }
            SQLITE_BLOB => {
                let ptr = unsafe { sqlite3_column_blob(self.stmt, col) } as *const u8;
                CellValue::Bytes(self.read_bytes(col, ptr).to_vec())
            }
            SQLITE_NULL => CellValue::Null,
            _ => CellValue::Null,
        }
    }

    /// Step through at most `max` rows; the flag says whether more rows were left.
    fn collect(&self, conn: &SqliteConn, max: usize) -> DbResult<(Vec<Vec<CellValue>>, bool)> {
        let col_count = self.column_count();
        let mut rows = Vec::new();
        loop {
            match unsafe { sqlite3_step(self.stmt) } {
                SQLITE_ROW => {
                    if rows.len() >= max {
                        return Ok((rows, true));
                    }
                    rows.push((0..col_count).map(|i| self.read_cell(i)).collect());
                }
                SQLITE_DONE => return Ok((rows, false)),
                _ => return Err(DbError::Query(conn.last_error())),
            }
        }
    }
}

fn text(c: &CellValue) -> String {
    match c {
        CellValue::Null | CellValue::Bytes(_) => String::new(),
        other => other.as_display_string(),
    }
}

fn int(c: &CellValue) -> i64 {
    match c {
        CellValue::Int(i) => *i,
        CellValue::Bool(b) => i64::from(*b),
        CellValue::Text(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn pragma(name: &str, arg: &str) -> String {
    format!("PRAGMA {name}({})", quote_ident(DbKind::Sqlite, arg))
}

fn read_table(
    conn: &SqliteConn,
    name: &str,
) -> (Vec<ColumnInfo>, Vec<ForeignKeyInfo>, Vec<IndexInfo>) {
    // A broken view must not take the whole schema down, hence `unwrap_or_default`.
    // table_xinfo: cid, name, type, notnull, dflt_value, pk, hidden
    let info = conn.rows(&pragma("table_xinfo", name)).unwrap_or_default();
    let columns: Vec<ColumnInfo> = info
        .iter()
        .filter(|r| int(&r[6]) != 1)
        .map(|r| {
            let ty = text(&r[2]);
            ColumnInfo {
                name: text(&r[1]),
                data_type: if ty.is_empty() { "ANY".into() } else { ty },
                nullable: int(&r[3]) == 0 && int(&r[5]) == 0,
                is_primary_key: int(&r[5]) > 0,
                default_value: (!r[4].is_null()).then(|| text(&r[4])),
            }
        })
        .collect();

    // foreign_key_list: id, seq, table, from, to, ...
    let foreign_keys = conn
        .rows(&pragma("foreign_key_list", name))
        .unwrap_or_default()
        .iter()
        .map(|r| {
            let to_table = text(&r[2]);
            let mut to_column = text(&r[4]);
            if to_column.is_empty() {
                // `REFERENCES t` without a column means the target's primary key.
                let seq = int(&r[1]) + 1;
                to_column = conn
                    .rows(&pragma("table_info", &to_table))
                    .unwrap_or_default()
                    .iter()
                    .find(|c| int(&c[5]) == seq)
                    .map(|c| text(&c[1]))
                    .unwrap_or_default();
            }
            ForeignKeyInfo {
                name: text(&r[0]),
                from_column: text(&r[3]),
                to_schema: Some("main".into()),
                to_table,
                to_column,
            }
        })
        .collect();

    // index_list: seq, name, unique, origin, partial
    let indexes = conn
        .rows(&pragma("index_list", name))
        .unwrap_or_default()
        .iter()
        .map(|r| {
            let index = text(&r[1]);
            let columns = conn
                .rows(&pragma("index_info", &index))
                .unwrap_or_default()
                .iter()
                .map(|c| text(&c[2]))
                .collect();
            IndexInfo {
                columns,
                unique: int(&r[2]) != 0 && int(&r[4]) == 0,
                primary: text(&r[3]) == "pk",
                name: index,
            }
        })
        .collect();

    (columns, foreign_keys, indexes)
}

fn read_schema(conn: &SqliteConn) -> DbResult<DatabaseSchema> {
    let objects = conn.rows(
        "SELECT name, type, tbl_name, sql FROM sqlite_master \
         WHERE name NOT LIKE 'sqlite\\_%' ESCAPE '\\' ORDER BY name COLLATE NOCASE",
    )?;
    let mut schema = DatabaseSchema::default();
    for row in &objects {
        let name = text(&row[0]);
        match text(&row[1]).as_str() {
            kind @ ("table" | "view") => {
                let (columns, foreign_keys, indexes) = read_table(conn, &name);
                schema.tables.push(TableInfo {
                    schema: Some("main".into()),
                    name,
                    is_view: kind == "view",
                    columns,
                    foreign_keys,
                    indexes,
                });
            }
            "trigger" => schema.routines.push(RoutineInfo {
                schema: Some("main".into()),
                name,
                kind: RoutineKind::Trigger,
                table: Some(text(&row[2])),
                definition: text(&row[3]),
            }),
            _ => {}
        }
    }
    Ok(schema)
}

fn where_clause(query: &TableQuery, params: &mut Vec<SqlParam>) -> DbResult<String> {
    query
        .compile_where(DbKind::Sqlite, params)
        .map_err(|e| DbError::Filter(e.to_string()))
}

/// `ORDER BY` of the user's sorts plus the unique key, so that paging is deterministic.
fn order_clause(query: &TableQuery) -> String {
    let expr = |name: &str| query.col_sql(DbKind::Sqlite, name);
    let mut parts: Vec<String> = query
        .sorts
        .iter()
        .map(|s| format!("{} {}", expr(&s.column), s.dir.sql_keyword()))
        .collect();
    if !parts.is_empty() {
        for key in &query.key_columns {
            if !query.sorts.iter().any(|s| &s.column == key) {
                parts.push(expr(key));
            }
        }
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" ORDER BY {}", parts.join(", "))
    }
}

fn run_script(conn: &SqliteConn, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
    let mut results: Vec<QueryResult> = Vec::new();
    let mut rest = sql;
    while !rest.trim().is_empty() {
        let start = Instant::now();
        let number = results.len() + 1;
        let fail = |e: DbError| {
            if number > 1 {
                DbError::Query(format!("Statement {number}: {e}"))
            } else {
                e
            }
        };
        let (stmt, used) = conn.prepare_first(rest).map_err(fail)?;
        let executed = rest[..used].trim().to_string();
        rest = &rest[used..];
        let Some(stmt) = stmt else {
            if used == 0 {
                break;
            }
            continue;
        };
        let mut result = QueryResult {
            columns: stmt.columns(),
            executed_sql: Some(executed),
            ..Default::default()
        };
        let before = conn.total_changes();
        let (rows, truncated) = stmt.collect(conn, max_rows).map_err(fail)?;
        if result.columns.is_empty() {
            result.affected_rows = Some(if conn.total_changes() == before {
                0
            } else {
                conn.changes()
            });
        }
        result.rows = rows;
        result.truncated = truncated;
        result.elapsed_ms = start.elapsed().as_millis();
        results.push(result);
    }
    Ok(results)
}

fn apply(
    conn: &SqliteConn,
    schema: Option<&str>,
    table: &str,
    changes: &[RowChange],
) -> DbResult<u64> {
    let mut total = 0;
    for change in changes {
        let mut values = Vec::new();
        let sql = change_sql(DbKind::Sqlite, schema, table, change, &mut |v| {
            values.push(v.clone());
            "?".to_string()
        });
        let stmt = conn.prepare(&sql)?;
        for (i, value) in values.iter().enumerate() {
            stmt.bind_cell((i + 1) as c_int, value)?;
        }
        stmt.collect(conn, usize::MAX)?;
        let affected = conn.changes();
        if change.expects_one_row() && affected != 1 {
            return Err(DbError::Query(format!(
                "Expected to change exactly one row, but {affected} matched. Nothing was saved; refresh and try again."
            )));
        }
        total += affected;
    }
    Ok(total)
}

/// Create or open a database and run a setup script on it.
pub fn run_setup(path: &str, sql: &str) -> DbResult<()> {
    let conn = SqliteConn::open_with(path, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE)?;
    conn.execute_batch(sql)
}

/// Create an empty database file (no-op for an existing one).
pub fn create_database(path: &str) -> DbResult<()> {
    // Writing the header makes the file a real database.
    run_setup(path, "PRAGMA user_version = 0;")
}

/// Lightweight synchronous SQLite handle for local application metadata.
pub struct SqliteStore {
    conn: SqliteConn,
}

impl SqliteStore {
    /// Opens or creates a SQLite database at `path` (supports `:memory:` in tests).
    pub fn open(path: &str) -> DbResult<Self> {
        let conn = SqliteConn::open_with(path, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE)?;
        Ok(Self { conn })
    }

    pub fn execute_batch(&self, sql: &str) -> DbResult<()> {
        self.conn.execute_batch(sql)
    }

    pub fn execute(&self, sql: &str, params: &[CellValue]) -> DbResult<()> {
        let stmt = self.conn.prepare(sql)?;
        for (i, val) in params.iter().enumerate() {
            stmt.bind_cell((i + 1) as c_int, val)?;
        }
        stmt.collect(&self.conn, 0)?;
        Ok(())
    }

    pub fn query(&self, sql: &str, params: &[CellValue]) -> DbResult<Vec<Vec<CellValue>>> {
        let stmt = self.conn.prepare(sql)?;
        for (i, val) in params.iter().enumerate() {
            stmt.bind_cell((i + 1) as c_int, val)?;
        }
        Ok(stmt.collect(&self.conn, usize::MAX)?.0)
    }
}

pub struct SqliteDriver {
    file_path: String,
    conn: Arc<Mutex<Option<SqliteConn>>>,
    /// Handle of the open connection, used only to interrupt it.
    handle: Arc<AtomicPtr<sqlite3>>,
}

impl SqliteDriver {
    pub fn new(file_path: impl Into<String>) -> Self {
        Self {
            file_path: file_path.into(),
            conn: Arc::new(Mutex::new(None)),
            handle: Arc::new(AtomicPtr::new(ptr::null_mut())),
        }
    }

    /// Run `f` on the persistent connection on a blocking thread.
    async fn with_conn<T: Send + 'static>(
        &self,
        f: impl FnOnce(&SqliteConn) -> DbResult<T> + Send + 'static,
    ) -> DbResult<T> {
        let path = self.file_path.clone();
        let slot = self.conn.clone();
        let handle = self.handle.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                let conn = SqliteConn::open(&path)?;
                handle.store(conn.db, Ordering::SeqCst);
                *guard = Some(conn);
            }
            match guard.as_ref() {
                Some(conn) => f(conn),
                None => Err(DbError::Connection("not connected".into())),
            }
        })
        .await
        .map_err(|e| DbError::Query(e.to_string()))?
    }
}

#[async_trait]
impl DbDriver for SqliteDriver {
    fn kind(&self) -> DbKind {
        DbKind::Sqlite
    }

    async fn list_databases(&self) -> DbResult<Vec<String>> {
        Ok(Vec::new())
    }

    async fn list_schema(&self) -> DbResult<DatabaseSchema> {
        self.with_conn(read_schema).await
    }

    async fn fetch_table(&self, query: &TableQuery) -> DbResult<QueryResult> {
        let query = query.clone();
        self.with_conn(move |conn| {
            let start = Instant::now();
            let mut params = Vec::new();
            let select = if query.joined() {
                query.select_sql(DbKind::Sqlite, |_, source| source.to_string())
            } else {
                "*".to_string()
            };
            let sql = format!(
                "SELECT {select} FROM {}{}{} LIMIT {} OFFSET {}",
                query.from_sql(DbKind::Sqlite),
                where_clause(&query, &mut params)?,
                order_clause(&query),
                query.limit,
                query.offset
            );
            let stmt = conn.prepare(&sql)?;
            stmt.bind_params(&params)?;
            let columns = stmt.columns();
            let (rows, _) = stmt.collect(conn, usize::MAX)?;
            Ok(QueryResult {
                columns,
                rows,
                elapsed_ms: start.elapsed().as_millis(),
                executed_sql: Some(sql),
                ..Default::default()
            })
        })
        .await
    }

    async fn count_table(&self, query: &TableQuery) -> DbResult<u64> {
        let query = query.clone();
        self.with_conn(move |conn| {
            let mut params = Vec::new();
            let sql = format!(
                "SELECT COUNT(*) FROM {}{}",
                query.from_sql(DbKind::Sqlite),
                where_clause(&query, &mut params)?
            );
            let stmt = conn.prepare(&sql)?;
            stmt.bind_params(&params)?;
            let (rows, _) = stmt.collect(conn, 1)?;
            Ok(rows.first().map_or(0, |r| int(&r[0]).max(0) as u64))
        })
        .await
    }

    async fn execute_script(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        self.execute_script_with_tx(sql, max_rows, false).await
    }

    async fn execute_read_only(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        let sql = sql.to_string();
        self.with_conn(move |conn| {
            conn.execute_batch("PRAGMA query_only = ON;")?;
            let results = run_script(conn, &sql, max_rows);
            if unsafe { sqlite3_get_autocommit(conn.db) } == 0 {
                let _ = conn.execute_batch("ROLLBACK;");
            }
            conn.execute_batch("PRAGMA query_only = OFF;")?;
            results
        })
        .await
    }

    async fn execute_script_with_tx(
        &self,
        sql: &str,
        max_rows: usize,
        use_transaction: bool,
    ) -> DbResult<Vec<QueryResult>> {
        let sql = sql.to_string();
        self.with_conn(move |conn| {
            if use_transaction {
                conn.execute_batch("BEGIN IMMEDIATE;")?;
            }
            let results = run_script(conn, &sql, max_rows);
            if use_transaction {
                match results {
                    Ok(res) => {
                        if unsafe { sqlite3_get_autocommit(conn.db) } == 0 {
                            conn.execute_batch("COMMIT;")?;
                        }
                        Ok(res)
                    }
                    Err(e) => {
                        if unsafe { sqlite3_get_autocommit(conn.db) } == 0 {
                            let _ = conn.execute_batch("ROLLBACK;");
                        }
                        Err(e)
                    }
                }
            } else {
                if unsafe { sqlite3_get_autocommit(conn.db) } == 0 {
                    let _ = conn.execute_batch("ROLLBACK;");
                    results?;
                    return Err(DbError::Query(
                        "The script left a transaction open; it was rolled back. End it with COMMIT."
                            .into(),
                    ));
                }
                results
            }
        })
        .await
    }

    async fn begin_transaction(&self) -> DbResult<Arc<dyn TransactionSession>> {
        let path = self.file_path.clone();
        let conn = tokio::task::spawn_blocking(move || {
            let conn = SqliteConn::open(&path)?;
            conn.execute_batch("BEGIN IMMEDIATE;")?;
            Ok::<_, DbError>(conn)
        })
        .await
        .map_err(|e| DbError::Query(e.to_string()))??;
        let handle = conn.db as usize;
        Ok(Arc::new(SqliteTxSession {
            conn: Arc::new(Mutex::new(Some(conn))),
            handle: Arc::new(std::sync::atomic::AtomicUsize::new(handle)),
        }))
    }

    async fn apply_changes(
        &self,
        schema: Option<&str>,
        table: &str,
        changes: &[RowChange],
    ) -> DbResult<u64> {
        let schema = schema.map(str::to_string);
        let table = table.to_string();
        let changes = changes.to_vec();
        self.with_conn(move |conn| {
            // SQLite ignores foreign keys unless asked; restore the session's choice afterwards.
            let enforced = conn
                .rows("PRAGMA foreign_keys")?
                .first()
                .is_some_and(|r| int(&r[0]) != 0);
            conn.execute_batch("PRAGMA foreign_keys = ON; BEGIN IMMEDIATE;")?;
            let result = apply(conn, schema.as_deref(), &table, &changes)
                .and_then(|n| conn.execute_batch("COMMIT;").map(|()| n));
            if result.is_err() {
                let _ = conn.execute_batch("ROLLBACK;");
            }
            if !enforced {
                let _ = conn.execute_batch("PRAGMA foreign_keys = OFF;");
            }
            result
        })
        .await
    }

    async fn table_ddl(&self, table: &TableInfo) -> DbResult<String> {
        let name = table.name.clone();
        self.with_conn(move |conn| {
            let stmt = conn.prepare(
                "SELECT sql FROM sqlite_master WHERE tbl_name = ? AND sql IS NOT NULL \
                 ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'view' THEN 0 WHEN 'index' THEN 1 ELSE 2 END, name",
            )?;
            stmt.bind_text(1, &name)?;
            let (rows, _) = stmt.collect(conn, usize::MAX)?;
            Ok(rows
                .iter()
                .map(|r| format!("{};", text(&r[0])))
                .collect::<Vec<_>>()
                .join("\n\n"))
        })
        .await
    }

    async fn cancel(&self) {
        let db = self.handle.load(Ordering::SeqCst);
        if !db.is_null() {
            // Safe: the connection lives as long as `self`, and interrupt is thread-safe.
            unsafe { sqlite3_interrupt(db) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightdb_core::changes::{cascade_paths, with_cascade};

    #[tokio::test]
    async fn delete_respects_foreign_keys_and_cascades_on_request() {
        let path = temp_db("cascade");
        run_setup(
            &path,
            "CREATE TABLE a (id INTEGER PRIMARY KEY);
             CREATE TABLE b (id INTEGER PRIMARY KEY, a_id INTEGER REFERENCES a);
             CREATE TABLE c (id INTEGER PRIMARY KEY, b_id INTEGER REFERENCES b(id));
             INSERT INTO a VALUES (1), (2);
             INSERT INTO b VALUES (10, 1), (20, 2);
             INSERT INTO c VALUES (100, 10), (200, 20);",
        )
        .unwrap();
        let drv = SqliteDriver::new(&path);
        let tables = drv.list_schema().await.unwrap().tables;
        let delete = [RowChange::Delete {
            key: vec![("id".into(), CellValue::Int(1))],
        }];

        assert!(drv.apply_changes(Some("main"), "a", &delete).await.is_err());

        let paths = cascade_paths(DbKind::Sqlite, &tables, Some("main"), "a");
        let changes = with_cascade(&delete, &paths);
        assert_eq!(drv.apply_changes(Some("main"), "a", &changes).await.unwrap(), 3);
        let left = drv
            .execute_script("SELECT id FROM a UNION ALL SELECT id FROM b UNION ALL SELECT id FROM c", 10)
            .await
            .unwrap();
        let ids: Vec<_> = left[0].rows.iter().map(|r| r[0].clone()).collect();
        assert_eq!(ids, [2, 20, 200].map(CellValue::Int));
        let _ = std::fs::remove_file(&path);
    }
    use nightdb_core::model::{SortDir, SortSpec};

    fn temp_db(tag: &str) -> String {
        let path = std::env::temp_dir().join(format!("nightdb_{tag}_{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        path.to_string_lossy().into_owned()
    }

    fn query(columns: Vec<ColumnInfo>) -> TableQuery {
        TableQuery {
            schema: Some("main".into()),
            table: "items".into(),
            columns,
            key_columns: vec!["id".into()],
            limit: 50,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn sqlite_roundtrip() {
        let path = temp_db("roundtrip");
        run_setup(
            &path,
            "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL, qty INTEGER NOT NULL);
             CREATE INDEX items_qty ON items(qty);
             CREATE TABLE child (id INTEGER PRIMARY KEY, item INTEGER REFERENCES items);
             CREATE VIEW v AS SELECT name FROM items;
             INSERT INTO items VALUES (1, 'Alpha', 10), (2, 'Be_ta', 25);",
        )
        .expect("seed");

        let drv = SqliteDriver::new(&path);
        let schema = drv.list_schema().await.expect("schema");
        assert_eq!(schema.tables.len(), 3);
        let items = schema.tables.iter().find(|t| t.name == "items").expect("items");
        assert_eq!(items.key_columns(), vec!["id".to_string()]);
        assert_eq!(items.indexes.len(), 1);
        let child = schema.tables.iter().find(|t| t.name == "child").expect("child");
        assert_eq!(child.foreign_keys[0].to_column, "id");
        assert!(drv.table_ddl(items).await.expect("ddl").contains("CREATE INDEX"));

        let mut q = query(items.columns.clone());
        q.filters = vec![("qty".into(), ">15".into())];
        q.sorts = vec![SortSpec {
            column: "id".into(),
            dir: SortDir::Desc,
        }];
        assert_eq!(drv.count_table(&q).await.expect("count"), 1);
        let res = drv.fetch_table(&q).await.expect("fetch");
        assert_eq!(res.rows[0][1], CellValue::Text("Be_ta".into()));

        // `_` must be searched literally (needs ESCAPE on SQLite).
        q.filters = vec![("name".into(), "e_t".into())];
        assert_eq!(drv.count_table(&q).await.expect("count"), 1);
        q.filters = vec![("name".into(), "l_h".into())];
        assert_eq!(drv.count_table(&q).await.expect("count"), 0);

        let changes = [
            RowChange::Update {
                key: vec![("id".into(), CellValue::Int(2))],
                set: vec![("qty".into(), CellValue::Int(99))],
            },
            RowChange::Insert {
                values: vec![
                    ("name".into(), CellValue::Text("G".into())),
                    ("qty".into(), CellValue::Int(1)),
                ],
            },
            RowChange::Delete {
                key: vec![("id".into(), CellValue::Int(1))],
            },
        ];
        let applied = drv.apply_changes(Some("main"), "items", &changes).await;
        assert_eq!(applied.expect("apply"), 3);

        // A failing change rolls the whole batch back.
        let bad = [
            RowChange::Delete {
                key: vec![("id".into(), CellValue::Int(2))],
            },
            RowChange::Delete {
                key: vec![("id".into(), CellValue::Int(12345))],
            },
        ];
        assert!(drv.apply_changes(Some("main"), "items", &bad).await.is_err());

        let results = drv
            .execute_script(
                "SELECT qty FROM items WHERE id = 2; -- c\nUPDATE items SET qty = qty; SELECT * FROM items;",
                1,
            )
            .await
            .expect("script");
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].rows[0][0], CellValue::Int(99));
        assert_eq!(results[1].affected_rows, Some(2));
        assert!(results[2].truncated);

        assert!(drv.execute_script("BEGIN; DELETE FROM items;", 10).await.is_err());
        let count = drv.count_table(&query(items.columns.clone())).await;
        assert_eq!(count.expect("count"), 2);

        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn missing_file_is_not_created() {
        let path = temp_db("missing");
        assert!(SqliteDriver::new(&path).list_schema().await.is_err());
        assert!(!std::path::Path::new(&path).exists());
    }

    #[tokio::test]
    async fn demo_database_builds() {
        let path = temp_db("demo");
        crate::sample::ensure_sample_sqlite(&path).expect("sample");
        let drv = SqliteDriver::new(&path);
        let schema = drv.list_schema().await.expect("schema");
        let events = schema.tables.iter().find(|t| t.name == "events").expect("events");
        let query = TableQuery {
            table: "events".into(),
            columns: events.columns.clone(),
            limit: 1000,
            offset: 49_500,
            ..Default::default()
        };
        assert_eq!(drv.fetch_table(&query).await.expect("page").rows.len(), 500);
        let _ = std::fs::remove_file(&path);
    }

    #[tokio::test]
    async fn related_columns_filter_and_sort() {
        let path = temp_db("related");
        run_setup(
            &path,
            "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
             CREATE TABLE orders (
                id INTEGER PRIMARY KEY,
                customer_id INTEGER NOT NULL REFERENCES customers(id)
             );
             INSERT INTO customers VALUES (1, 'Ada'), (2, 'Bob');
             INSERT INTO orders VALUES (10, 2), (11, 1);",
        )
        .expect("seed");
        let drv = SqliteDriver::new(&path);
        let schema = drv.list_schema().await.expect("schema");
        let orders = schema
            .tables
            .iter()
            .find(|t| t.name == "orders")
            .expect("orders")
            .clone();
        let (joins, added) = nightdb_core::table_join::plan_joins(
            &orders,
            &schema.tables,
            &["customer_id.name".into()],
        );
        let mut q = TableQuery {
            schema: Some("main".into()),
            table: "orders".into(),
            columns: orders.columns.clone(),
            key_columns: vec!["id".into()],
            limit: 50,
            joins,
            added,
            ..Default::default()
        };
        q.filters = vec![("customer_id.name".into(), "Ada".into())];
        q.sorts = vec![SortSpec {
            column: "customer_id.name".into(),
            dir: SortDir::Asc,
        }];
        assert_eq!(drv.count_table(&q).await.expect("count"), 1);
        let res = drv.fetch_table(&q).await.expect("fetch");
        let name_at = res
            .columns
            .iter()
            .position(|c| c.name == "customer_id.name")
            .expect("joined column");
        assert_eq!(res.rows.len(), 1);
        assert_eq!(res.rows[0][name_at], CellValue::Text("Ada".into()));

        q.filters.clear();
        let res = drv.fetch_table(&q).await.expect("sorted");
        assert_eq!(res.rows[0][name_at], CellValue::Text("Ada".into()));
        assert_eq!(res.rows[1][name_at], CellValue::Text("Bob".into()));
        let _ = std::fs::remove_file(&path);
    }
}

struct SqliteTxSession {
    conn: Arc<Mutex<Option<SqliteConn>>>,
    handle: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl TransactionSession for SqliteTxSession {
    async fn execute(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        let slot = self.conn.clone();
        let sql = sql.to_string();
        tokio::task::spawn_blocking(move || {
            let guard = slot.lock().unwrap_or_else(|e| e.into_inner());
            let conn = guard
                .as_ref()
                .ok_or_else(|| DbError::Query("Transaction is already closed.".into()))?;
            run_script(conn, &sql, max_rows)
        })
        .await
        .map_err(|e| DbError::Query(e.to_string()))?
    }

    async fn commit(&self) -> DbResult<()> {
        let slot = self.conn.clone();
        let handle = self.handle.clone();
        tokio::task::spawn_blocking(move || {
            handle.store(0, Ordering::Relaxed);
            let conn = slot
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
                .ok_or_else(|| DbError::Query("Transaction is already closed.".into()))?;
            if unsafe { sqlite3_get_autocommit(conn.db) } == 0 {
                conn.execute_batch("COMMIT;")?;
            }
            Ok(())
        })
        .await
        .map_err(|e| DbError::Query(e.to_string()))?
    }

    async fn rollback(&self) -> DbResult<()> {
        let slot = self.conn.clone();
        let handle = self.handle.clone();
        tokio::task::spawn_blocking(move || {
            handle.store(0, Ordering::Relaxed);
            let Some(conn) = slot.lock().unwrap_or_else(|e| e.into_inner()).take() else {
                return Ok(());
            };
            if unsafe { sqlite3_get_autocommit(conn.db) } == 0 {
                conn.execute_batch("ROLLBACK;")?;
            }
            Ok(())
        })
        .await
        .map_err(|e| DbError::Query(e.to_string()))?
    }

    async fn cancel(&self) {
        let ptr = self.handle.load(Ordering::Relaxed) as *mut sqlite3;
        if !ptr.is_null() {
            unsafe { sqlite3_interrupt(ptr) };
        }
    }
}
