use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use thiserror::Error;

use crate::changes::RowChange;
use crate::model::{DatabaseSchema, DbKind, QueryResult, TableInfo, TableQuery};

#[derive(Debug, Error)]
pub enum DbError {
    #[error("Connection error: {0}")]
    Connection(String),
    #[error("{0}")]
    Query(String),
    #[error("Filter syntax error: {0}")]
    Filter(String),
    #[error("Unsupported operation: {0}")]
    Unsupported(String),
    /// A script failed part way; `results` holds what ran before the failure.
    #[error("{message}")]
    Script {
        message: String,
        results: Vec<QueryResult>,
    },
}

pub type DbResult<T> = Result<T, DbError>;

/// Output of a running script, reported while it runs instead of after it ends.
#[derive(Debug, Clone)]
pub enum ScriptProgress {
    /// One console line (`print`, `console.log`, ...).
    Log(String),
    /// Result of a top-level statement that has finished.
    Result(QueryResult),
}

/// Receives [`ScriptProgress`] from the thread that runs the script.
pub type ScriptProgressSink = Arc<dyn Fn(ScriptProgress) + Send + Sync>;

#[async_trait]
pub trait DbDriver: Send + Sync {
    fn kind(&self) -> DbKind;

    /// Databases on the server; empty for file databases.
    async fn list_databases(&self) -> DbResult<Vec<String>>;

    /// Sizes in bytes for databases on the server, keyed by database name.
    async fn list_database_sizes(&self) -> DbResult<HashMap<String, u64>> {
        Ok(HashMap::new())
    }

    /// Connects and reads tables, views, routines and triggers of the current database.
    async fn list_schema(&self) -> DbResult<DatabaseSchema>;

    /// One page of table data. `limit`/`offset` page through the filtered, sorted set.
    async fn fetch_table(&self, query: &TableQuery) -> DbResult<QueryResult>;

    /// Total number of rows matching the filters of `query`.
    async fn count_table(&self, query: &TableQuery) -> DbResult<u64>;

    /// Runs every statement in `sql`, returning one result per statement.
    /// Each result keeps at most `max_rows` rows.
    async fn execute_script(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>>;

    /// Like `execute_script`, but reports console output and finished statement results
    /// through `progress` while the script runs. Drivers without incremental output just run it.
    async fn execute_script_streaming(
        &self,
        sql: &str,
        max_rows: usize,
        progress: ScriptProgressSink,
    ) -> DbResult<Vec<QueryResult>> {
        let _ = progress;
        self.execute_script(sql, max_rows).await
    }

    /// Runs every statement in `sql`, optionally wrapped in a single transaction.
    async fn execute_script_with_tx(
        &self,
        sql: &str,
        max_rows: usize,
        use_transaction: bool,
    ) -> DbResult<Vec<QueryResult>> {
        let _ = use_transaction;
        self.execute_script(sql, max_rows).await
    }

    /// Runs a script known to be a read, with the database itself refusing or undoing
    /// writes where the engine can.
    async fn execute_read_only(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>> {
        self.execute_script(sql, max_rows).await
    }

    /// Begins an interactive transaction session that stays open until `commit` or `rollback`.
    async fn begin_transaction(&self) -> DbResult<Arc<dyn TransactionSession>> {
        Err(DbError::Unsupported(
            "Interactive transactions are not supported for this database.".into(),
        ))
    }

    /// Applies all row changes in one transaction and returns the number of affected rows.
    async fn apply_changes(
        &self,
        schema: Option<&str>,
        table: &str,
        changes: &[RowChange],
    ) -> DbResult<u64>;

    /// `CREATE ...` statement of a table or view.
    async fn table_ddl(&self, table: &TableInfo) -> DbResult<String>;

    /// Interrupt whatever is currently running.
    async fn cancel(&self);

    /// Close any cached/idle connections held by this driver.
    async fn close(&self) {}

    /// Downcast helper for driver-specific extensions (e.g., MongoDB collection copy).
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }
}

/// An open interactive database transaction bound to a single query tab.
#[async_trait]
pub trait TransactionSession: Send + Sync {
    /// Runs every statement in `sql` inside this open transaction.
    async fn execute(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>>;

    /// Commits the open transaction and closes the session.
    async fn commit(&self) -> DbResult<()>;

    /// Rolls back the open transaction and closes the session.
    async fn rollback(&self) -> DbResult<()>;

    /// Interrupts whatever is currently running in this transaction.
    async fn cancel(&self);
}

pub fn quote_ident(kind: DbKind, ident: &str) -> String {
    match kind {
        DbKind::Sqlite | DbKind::Postgres => {
            format!("\"{}\"", ident.replace('"', "\"\""))
        }
        DbKind::Mysql => {
            format!("`{}`", ident.replace('`', "``"))
        }
        DbKind::Mssql => {
            format!("[{}]", ident.replace(']', "]]"))
        }
        DbKind::Mongo => ident.to_string(),
    }
}

pub fn quote_table(kind: DbKind, schema: Option<&str>, table: &str) -> String {
    match schema {
        Some(s) if !s.is_empty() => format!("{}.{}", quote_ident(kind, s), quote_ident(kind, table)),
        _ => quote_ident(kind, table),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_server_identifiers_use_brackets() {
        assert_eq!(
            quote_table(DbKind::Mssql, Some("dbo"), "od]d name"),
            "[dbo].[od]]d name]"
        );
    }
}
