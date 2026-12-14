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
}

pub type DbResult<T> = Result<T, DbError>;

#[async_trait]
pub trait DbDriver: Send + Sync {
    fn kind(&self) -> DbKind;

    /// Databases on the server; empty for file databases.
    async fn list_databases(&self) -> DbResult<Vec<String>>;

    /// Connects and reads tables, views, routines and triggers of the current database.
    async fn list_schema(&self) -> DbResult<DatabaseSchema>;

    /// One page of table data. `limit`/`offset` page through the filtered, sorted set.
    async fn fetch_table(&self, query: &TableQuery) -> DbResult<QueryResult>;

    /// Total number of rows matching the filters of `query`.
    async fn count_table(&self, query: &TableQuery) -> DbResult<u64>;

    /// Runs every statement in `sql`, returning one result per statement.
    /// Each result keeps at most `max_rows` rows.
    async fn execute_script(&self, sql: &str, max_rows: usize) -> DbResult<Vec<QueryResult>>;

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

    /// Downcast helper for driver-specific extensions (e.g., MongoDB collection copy).
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }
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
