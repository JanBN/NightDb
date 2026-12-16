//! Streaming MySQL/MariaDB database export (SQL / folder / ZIP) and import.
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Utc;
use mysql_async::Row;
use mysql_async::prelude::Queryable;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use nightdb_core::driver::{DbDriver, DbError, DbResult, quote_ident};
use nightdb_core::dump::{
    DumpOptions, DumpOutputMode, DumpProgress, DumpSummary, mysql_dump_literal,
};
use nightdb_core::model::DbKind;
use nightdb_core::sql::split_statements;

use crate::mysql::{MysqlDriver, row_cells};
use crate::ssh_tunnel::SshTunneledDriver;

fn map_err(e: mysql_async::Error) -> DbError {
    match e {
        mysql_async::Error::Server(s) => DbError::Query(s.message),
        other => DbError::Query(other.to_string()),
    }
}

fn io_err(e: std::io::Error) -> DbError {
    DbError::Query(format!("I/O error: {e}"))
}

fn check_cancelled(cancel: &AtomicBool) -> DbResult<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(DbError::Query("Operation cancelled by user.".into()))
    } else {
        Ok(())
    }
}

pub async fn resolve_mysql_driver<'a>(driver: &'a Arc<dyn DbDriver>) -> DbResult<&'a MysqlDriver> {
    if let Some(m) = driver.as_any().and_then(|a| a.downcast_ref::<MysqlDriver>()) {
        return Ok(m);
    }
    if let Some(ssh) = driver
        .as_any()
        .and_then(|a| a.downcast_ref::<SshTunneledDriver>())
    {
        let inner = ssh.ensure().await?;
        if let Some(m) = inner.as_any().and_then(|a| a.downcast_ref::<MysqlDriver>()) {
            return Ok(m);
        }
    }
    Err(DbError::Unsupported(
        "Database dump/import is currently supported for MySQL / MariaDB connections.".into(),
    ))
}

enum DumpSink {
    SingleFile(BufWriter<File>),
    Folder {
        dir: std::path::PathBuf,
        current: Option<BufWriter<File>>,
    },
    Zip {
        writer: ZipWriter<BufWriter<File>>,
        in_entry: bool,
    },
}

impl DumpSink {
    fn open(mode: DumpOutputMode, target: &Path) -> DbResult<Self> {
        match mode {
            DumpOutputMode::SingleSqlFile => {
                if let Some(parent) = target.parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent).map_err(io_err)?;
                }
                let file = File::create(target).map_err(io_err)?;
                Ok(Self::SingleFile(BufWriter::with_capacity(256 * 1024, file)))
            }
            DumpOutputMode::FolderOfSqlFiles => {
                fs::create_dir_all(target).map_err(io_err)?;
                Ok(Self::Folder {
                    dir: target.to_path_buf(),
                    current: None,
                })
            }
            DumpOutputMode::ZipArchive => {
                if let Some(parent) = target.parent()
                    && !parent.as_os_str().is_empty()
                {
                    fs::create_dir_all(parent).map_err(io_err)?;
                }
                let file = File::create(target).map_err(io_err)?;
                let writer = ZipWriter::new(BufWriter::with_capacity(256 * 1024, file));
                Ok(Self::Zip {
                    writer,
                    in_entry: false,
                })
            }
        }
    }

    fn begin_database(&mut self, db: &str) -> DbResult<()> {
        let safe_name: String = db
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        match self {
            Self::SingleFile(_) => Ok(()),
            Self::Folder { dir, current } => {
                if let Some(mut prev) = current.take() {
                    prev.flush().map_err(io_err)?;
                }
                let file = File::create(dir.join(format!("{safe_name}.sql"))).map_err(io_err)?;
                *current = Some(BufWriter::with_capacity(256 * 1024, file));
                Ok(())
            }
            Self::Zip { writer, in_entry } => {
                let opts = SimpleFileOptions::default()
                    .compression_method(CompressionMethod::Deflated);
                writer
                    .start_file(format!("{safe_name}.sql"), opts)
                    .map_err(|e| DbError::Query(format!("ZIP error: {e}")))?;
                *in_entry = true;
                Ok(())
            }
        }
    }

    fn write_str(&mut self, s: &str, bytes_counter: &mut u64) -> DbResult<()> {
        *bytes_counter += s.len() as u64;
        match self {
            Self::SingleFile(w) => w.write_all(s.as_bytes()).map_err(io_err),
            Self::Folder { current, .. } => {
                let w = current
                    .as_mut()
                    .ok_or_else(|| DbError::Query("No active output file".into()))?;
                w.write_all(s.as_bytes()).map_err(io_err)
            }
            Self::Zip { writer, in_entry } => {
                if !*in_entry {
                    return Err(DbError::Query("No active ZIP entry".into()));
                }
                writer.write_all(s.as_bytes()).map_err(io_err)
            }
        }
    }

    fn finish(self) -> DbResult<()> {
        match self {
            Self::SingleFile(mut w) => w.flush().map_err(io_err),
            Self::Folder { mut current, .. } => {
                if let Some(w) = current.as_mut() {
                    w.flush().map_err(io_err)?;
                }
                Ok(())
            }
            Self::Zip { writer, .. } => {
                writer
                    .finish()
                    .map_err(|e| DbError::Query(format!("ZIP finish error: {e}")))?;
                Ok(())
            }
        }
    }
}

pub async fn export_mysql_databases(
    driver: &Arc<dyn DbDriver>,
    databases: &[String],
    options: &DumpOptions,
    target: &Path,
    cancel: &AtomicBool,
    on_progress: impl Fn(DumpProgress) + Send + Sync,
) -> DbResult<DumpSummary> {
    if databases.is_empty() {
        return Err(DbError::Query("No databases selected for export.".into()));
    }
    let mysql = resolve_mysql_driver(driver).await?;
    let mut conn = mysql.conn().await?;
    let mut sink = DumpSink::open(options.output_mode, target)?;

    let q = |ident: &str| quote_ident(DbKind::Mysql, ident);
    let mut total_tables = 0usize;
    let mut total_rows = 0u64;
    let mut total_bytes = 0u64;
    let db_total = databases.len();

    for (db_idx, db) in databases.iter().enumerate() {
        check_cancelled(cancel)?;
        sink.begin_database(db)?;
        conn.query_drop(format!("USE {}", q(db))).await.map_err(map_err)?;

        let started_tx = options.single_transaction && options.content.includes_data();
        if started_tx {
            conn.query_drop("SET SESSION TRANSACTION ISOLATION LEVEL REPEATABLE READ")
                .await
                .map_err(map_err)?;
            conn.query_drop("START TRANSACTION WITH CONSISTENT SNAPSHOT")
                .await
                .map_err(map_err)?;
        }

        let header = format!(
            "-- NightDB MySQL Dump\n\
             -- Database: {db}\n\
             -- Generated: {}\n\n\
             SET NAMES utf8mb4;\n\
             SET SQL_MODE = 'NO_AUTO_VALUE_ON_ZERO';\n",
            Utc::now().to_rfc3339()
        );
        sink.write_str(&header, &mut total_bytes)?;
        if options.disable_foreign_keys {
            sink.write_str(
                "SET @OLD_FOREIGN_KEY_CHECKS=@@FOREIGN_KEY_CHECKS, FOREIGN_KEY_CHECKS=0;\n\
                 SET @OLD_UNIQUE_CHECKS=@@UNIQUE_CHECKS, UNIQUE_CHECKS=0;\n\
                 SET AUTOCOMMIT = 0;\n\n",
                &mut total_bytes,
            )?;
        }

        if options.create_database_if_not_exists {
            let row: Option<Row> = conn
                .query_first(format!("SHOW CREATE DATABASE {}", q(db)))
                .await
                .map_err(map_err)?;
            let create_db = row
                .and_then(|r| r.get::<String, _>(1))
                .map(|ddl| {
                    if let Some(rest) = ddl.strip_prefix("CREATE DATABASE ") {
                        format!("CREATE DATABASE IF NOT EXISTS {rest};")
                    } else {
                        format!("{ddl};")
                    }
                })
                .unwrap_or_else(|| {
                    format!("CREATE DATABASE IF NOT EXISTS {} DEFAULT CHARACTER SET utf8mb4;", q(db))
                });
            sink.write_str(&format!("{create_db}\n"), &mut total_bytes)?;
        }
        if options.use_database {
            sink.write_str(&format!("USE {};\n\n", q(db)), &mut total_bytes)?;
        }

        let schema_rows: Vec<(String, String)> = conn
            .exec(
                "SELECT TABLE_NAME, TABLE_TYPE FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME",
                (db,),
            )
            .await
            .map_err(map_err)?;

        let mut base_tables = Vec::new();
        let mut views = Vec::new();
        for (name, ttype) in schema_rows {
            if ttype.eq_ignore_ascii_case("VIEW") {
                views.push(name);
            } else {
                base_tables.push(name);
            }
        }

        let obj_total = if options.include_tables {
            base_tables.len()
        } else {
            0
        } + if options.include_views {
            views.len()
        } else {
            0
        };
        let mut obj_idx = 0usize;

        if options.include_tables {
            for table in &base_tables {
                check_cancelled(cancel)?;
                obj_idx += 1;
                total_tables += 1;
                on_progress(DumpProgress {
                    phase: "Exporting".into(),
                    database: db.clone(),
                    db_index: db_idx + 1,
                    db_total,
                    object: table.clone(),
                    object_index: obj_idx,
                    object_total: obj_total.max(1),
                    rows_processed: total_rows,
                    bytes_processed: total_bytes,
                });

                let fq_table = format!("{}.{}", q(db), q(table));
                if options.content.includes_structure() {
                    sink.write_str(&format!("-- Table `{table}`\n"), &mut total_bytes)?;
                    if options.drop_table_if_exists {
                        sink.write_str(
                            &format!("DROP TABLE IF EXISTS {};\n", q(table)),
                            &mut total_bytes,
                        )?;
                    }
                    let row: Option<Row> = conn
                        .query_first(format!("SHOW CREATE TABLE {fq_table}"))
                        .await
                        .map_err(map_err)?;
                    if let Some(ddl) = row.and_then(|r| r.get::<String, _>(1)) {
                        sink.write_str(&format!("{ddl};\n\n"), &mut total_bytes)?;
                    }
                }

                if options.content.includes_data() {
                    let mut set = conn
                        .query_iter(format!("SELECT * FROM {fq_table}"))
                        .await
                        .map_err(map_err)?;
                    let col_names: Vec<String> = set
                        .columns()
                        .map(|cols| cols.iter().map(|c| q(&c.name_str())).collect())
                        .unwrap_or_default();
                    let insert_prefix = if col_names.is_empty() {
                        format!("INSERT INTO {} VALUES ", q(table))
                    } else {
                        format!("INSERT INTO {} ({}) VALUES ", q(table), col_names.join(", "))
                    };

                    let batch_limit = options.batch_rows.max(1);
                    let pkt_limit = options.max_packet_bytes.max(16 * 1024);
                    let mut buf = String::new();
                    let mut batch_count = 0usize;

                    while let Some(row) = set.next().await.map_err(map_err)? {
                        check_cancelled(cancel)?;
                        let cells = row_cells(row);
                        if batch_count == 0 {
                            buf.push_str(&insert_prefix);
                        } else {
                            buf.push_str(",\n  ");
                        }
                        buf.push('(');
                        for (ci, cell) in cells.iter().enumerate() {
                            if ci > 0 {
                                buf.push_str(", ");
                            }
                            mysql_dump_literal(cell, &mut buf);
                        }
                        buf.push(')');
                        batch_count += 1;
                        total_rows += 1;

                        if batch_count >= batch_limit || buf.len() >= pkt_limit {
                            buf.push_str(";\n");
                            sink.write_str(&buf, &mut total_bytes)?;
                            buf.clear();
                            batch_count = 0;
                            on_progress(DumpProgress {
                                phase: "Exporting".into(),
                                database: db.clone(),
                                db_index: db_idx + 1,
                                db_total,
                                object: table.clone(),
                                object_index: obj_idx,
                                object_total: obj_total.max(1),
                                rows_processed: total_rows,
                                bytes_processed: total_bytes,
                            });
                        }
                    }
                    set.drop_result().await.map_err(map_err)?;
                    if batch_count > 0 {
                        buf.push_str(";\n");
                        sink.write_str(&buf, &mut total_bytes)?;
                    }
                    sink.write_str("\n", &mut total_bytes)?;
                }
            }
        }

        if options.include_views && options.content.includes_structure() {
            for view in &views {
                check_cancelled(cancel)?;
                obj_idx += 1;
                on_progress(DumpProgress {
                    phase: "Exporting".into(),
                    database: db.clone(),
                    db_index: db_idx + 1,
                    db_total,
                    object: view.clone(),
                    object_index: obj_idx,
                    object_total: obj_total.max(1),
                    rows_processed: total_rows,
                    bytes_processed: total_bytes,
                });
                if options.drop_table_if_exists {
                    sink.write_str(
                        &format!("DROP VIEW IF EXISTS {};\n", q(view)),
                        &mut total_bytes,
                    )?;
                }
                let row: Option<Row> = conn
                    .query_first(format!("SHOW CREATE VIEW {}.{}", q(db), q(view)))
                    .await
                    .map_err(map_err)?;
                if let Some(ddl) = row.and_then(|r| r.get::<String, _>(1)) {
                    sink.write_str(&format!("{ddl};\n\n"), &mut total_bytes)?;
                }
            }
        }

        if options.include_routines && options.content.includes_structure() {
            let routines: Vec<(String, String)> = conn
                .exec(
                    "SELECT ROUTINE_NAME, ROUTINE_TYPE FROM information_schema.ROUTINES \
                     WHERE ROUTINE_SCHEMA = ? ORDER BY ROUTINE_NAME",
                    (db,),
                )
                .await
                .map_err(map_err)?;
            for (name, rtype) in routines {
                check_cancelled(cancel)?;
                let kw = if rtype.eq_ignore_ascii_case("PROCEDURE") {
                    "PROCEDURE"
                } else {
                    "FUNCTION"
                };
                let row: Option<Row> = conn
                    .query_first(format!("SHOW CREATE {kw} {}.{}", q(db), q(&name)))
                    .await
                    .map_err(map_err)?;
                if let Some(ddl) = row.and_then(|r| r.get::<String, _>(2)) {
                    let block = format!(
                        "DROP {kw} IF EXISTS {};\nDELIMITER ;;\n{ddl};;\nDELIMITER ;\n\n",
                        q(&name)
                    );
                    sink.write_str(&block, &mut total_bytes)?;
                }
            }
        }

        if options.include_triggers && options.content.includes_structure() {
            let triggers: Vec<String> = conn
                .exec(
                    "SELECT TRIGGER_NAME FROM information_schema.TRIGGERS \
                     WHERE TRIGGER_SCHEMA = ? ORDER BY TRIGGER_NAME",
                    (db,),
                )
                .await
                .map_err(map_err)?;
            for name in triggers {
                check_cancelled(cancel)?;
                let row: Option<Row> = conn
                    .query_first(format!("SHOW CREATE TRIGGER {}.{}", q(db), q(&name)))
                    .await
                    .map_err(map_err)?;
                if let Some(ddl) = row.and_then(|r| r.get::<String, _>(2)) {
                    let block = format!(
                        "DROP TRIGGER IF EXISTS {};\nDELIMITER ;;\n{ddl};;\nDELIMITER ;\n\n",
                        q(&name)
                    );
                    sink.write_str(&block, &mut total_bytes)?;
                }
            }
        }

        if options.include_events && options.content.includes_structure() {
            let events: Vec<String> = conn
                .exec(
                    "SELECT EVENT_NAME FROM information_schema.EVENTS \
                     WHERE EVENT_SCHEMA = ? ORDER BY EVENT_NAME",
                    (db,),
                )
                .await
                .map_err(map_err)?;
            for name in events {
                check_cancelled(cancel)?;
                let row: Option<Row> = conn
                    .query_first(format!("SHOW CREATE EVENT {}.{}", q(db), q(&name)))
                    .await
                    .map_err(map_err)?;
                if let Some(ddl) = row.and_then(|r| r.get::<String, _>(3)) {
                    let block = format!(
                        "DROP EVENT IF EXISTS {};\nDELIMITER ;;\n{ddl};;\nDELIMITER ;\n\n",
                        q(&name)
                    );
                    sink.write_str(&block, &mut total_bytes)?;
                }
            }
        }

        if options.disable_foreign_keys {
            sink.write_str(
                "COMMIT;\n\
                 SET FOREIGN_KEY_CHECKS=@OLD_FOREIGN_KEY_CHECKS;\n\
                 SET UNIQUE_CHECKS=@OLD_UNIQUE_CHECKS;\n",
                &mut total_bytes,
            )?;
        }

        if started_tx {
            let _ = conn.query_drop("COMMIT").await;
        }
    }

    sink.finish()?;

    Ok(DumpSummary {
        is_import: false,
        databases: db_total,
        tables: total_tables,
        rows: total_rows,
        statements: 0,
        bytes: total_bytes,
        path: target.display().to_string(),
    })
}

fn is_db_switch_stmt(stmt: &str) -> bool {
    let trimmed = stmt.trim_start();
    let upper: String = trimmed.chars().take(24).collect::<String>().to_ascii_uppercase();
    upper.starts_with("USE ")
        || upper.starts_with("USE\t")
        || upper.starts_with("CREATE DATABASE")
        || upper.starts_with("CREATE SCHEMA")
        || upper.starts_with("DROP DATABASE")
}

pub async fn import_mysql_path(
    driver: &Arc<dyn DbDriver>,
    path: &Path,
    target_database: Option<&str>,
    cancel: &AtomicBool,
    on_progress: impl Fn(DumpProgress) + Send + Sync,
) -> DbResult<DumpSummary> {
    let mysql = resolve_mysql_driver(driver).await?;
    let mut conn = mysql.conn().await?;

    let target_db_trimmed = target_database.map(str::trim).filter(|s| !s.is_empty());
    if let Some(db) = target_db_trimmed {
        let qdb = quote_ident(DbKind::Mysql, db);
        conn.query_drop(format!("CREATE DATABASE IF NOT EXISTS {qdb} DEFAULT CHARACTER SET utf8mb4"))
            .await
            .map_err(map_err)?;
        conn.query_drop(format!("USE {qdb}")).await.map_err(map_err)?;
    }

    let is_zip = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"));

    let mut scripts: Vec<(String, String)> = Vec::new();
    if is_zip {
        let file = File::open(path).map_err(io_err)?;
        let mut archive =
            ZipArchive::new(file).map_err(|e| DbError::Query(format!("Invalid ZIP archive: {e}")))?;
        let mut names: Vec<String> = (0..archive.len())
            .filter_map(|i| {
                let entry = archive.by_index(i).ok()?;
                if entry.is_file() && entry.name().to_ascii_lowercase().ends_with(".sql") {
                    Some(entry.name().to_string())
                } else {
                    None
                }
            })
            .collect();
        names.sort();
        for name in names {
            let mut entry = archive
                .by_name(&name)
                .map_err(|e| DbError::Query(format!("ZIP read error: {e}")))?;
            let mut sql = String::new();
            entry.read_to_string(&mut sql).map_err(io_err)?;
            scripts.push((name, sql));
        }
        if scripts.is_empty() {
            return Err(DbError::Query(
                "No .sql files found inside the selected ZIP archive.".into(),
            ));
        }
    } else {
        let sql = fs::read_to_string(path).map_err(io_err)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("import.sql")
            .to_string();
        scripts.push((name, sql));
    }

    let mut total_statements = 0u64;
    let mut total_bytes = 0u64;
    let total_files = scripts.len();

    for (file_idx, (file_name, sql)) in scripts.iter().enumerate() {
        check_cancelled(cancel)?;
        total_bytes += sql.len() as u64;
        let ranges = split_statements(sql, DbKind::Mysql);
        let stmt_total = ranges.len();

        for (stmt_idx, range) in ranges.into_iter().enumerate() {
            check_cancelled(cancel)?;
            let stmt = sql[range].trim();
            if stmt.is_empty() {
                continue;
            }
            if target_db_trimmed.is_some() && is_db_switch_stmt(stmt) {
                continue;
            }
            conn.query_drop(stmt).await.map_err(map_err)?;
            total_statements += 1;

            if stmt_idx % 25 == 0 || stmt_idx + 1 == stmt_total {
                on_progress(DumpProgress {
                    phase: "Importing".into(),
                    database: target_db_trimmed.unwrap_or(file_name).to_string(),
                    db_index: file_idx + 1,
                    db_total: total_files,
                    object: file_name.clone(),
                    object_index: stmt_idx + 1,
                    object_total: stmt_total.max(1),
                    rows_processed: total_statements,
                    bytes_processed: total_bytes,
                });
            }
        }
    }

    Ok(DumpSummary {
        is_import: true,
        databases: total_files,
        tables: 0,
        rows: 0,
        statements: total_statements,
        bytes: total_bytes,
        path: path.display().to_string(),
    })
}
