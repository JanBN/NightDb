pub mod mongo;
mod mongo_statements;
pub mod mongo_v8;
pub mod mssql;
pub mod mysql;
pub mod mysql_dump;
pub mod postgres;
pub mod sample;
pub mod sqlite;
pub mod ssh_tunnel;

use std::sync::Arc;

use nightdb_core::driver::{DbDriver, DbResult};
use nightdb_core::model::{ConnectionConfig, DbKind};

pub fn create_driver(config: &ConnectionConfig) -> DbResult<Arc<dyn DbDriver>> {
    if config.ssh.enabled && config.kind != DbKind::Sqlite {
        return Ok(Arc::new(ssh_tunnel::SshTunneledDriver::new(config.clone())));
    }
    create_direct_driver(config)
}

pub(crate) fn create_direct_driver(config: &ConnectionConfig) -> DbResult<Arc<dyn DbDriver>> {
    Ok(match config.kind {
        DbKind::Sqlite => Arc::new(sqlite::SqliteDriver::new(&config.file_path)),
        DbKind::Postgres => Arc::new(postgres::PostgresDriver::from_config(config)?),
        DbKind::Mysql => Arc::new(mysql::MysqlDriver::from_config(config)),
        DbKind::Mssql => Arc::new(mssql::MssqlDriver::from_config(config)),
        DbKind::Mongo => Arc::new(mongo::MongoDriver::from_config(config)?),
    })
}
