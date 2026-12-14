pub mod mssql;
pub mod mysql;
pub mod postgres;
pub mod sample;
pub mod sqlite;

use std::sync::Arc;

use rustdb_core::driver::{DbDriver, DbResult};
use rustdb_core::model::{ConnectionConfig, DbKind};

pub fn create_driver(config: &ConnectionConfig) -> DbResult<Arc<dyn DbDriver>> {
    Ok(match config.kind {
        DbKind::Sqlite => Arc::new(sqlite::SqliteDriver::new(&config.file_path)),
        DbKind::Postgres => Arc::new(postgres::PostgresDriver::from_config(config)?),
        DbKind::Mysql => Arc::new(mysql::MysqlDriver::from_config(config)),
        DbKind::Mssql => Arc::new(mssql::MssqlDriver::from_config(config)),
    })
}
