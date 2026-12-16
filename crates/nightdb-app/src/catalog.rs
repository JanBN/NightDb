//! Local SQLite metadata catalog (`%APPDATA%\NightDB\catalog.db`).
//! Stores known connections, databases, tables, views, and columns so users can
//! search and browse schemas even when disconnected.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use nightdb_core::model::{CellValue, ConnectionConfig, DatabaseSchema, TableInfo};
use nightdb_drivers::sqlite::SqliteStore;

use crate::config::config_dir;
use crate::state::SessionKey;

const CATALOG_FILE: &str = "catalog.db";

const SCHEMA_SQL: &str = "
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE IF NOT EXISTS catalog_connections (
    conn_id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    summary TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS catalog_databases (
    conn_id TEXT NOT NULL,
    database_name TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    size_bytes INTEGER,
    PRIMARY KEY (conn_id, database_name)
);

CREATE TABLE IF NOT EXISTS catalog_objects (
    conn_id TEXT NOT NULL,
    database_name TEXT NOT NULL,
    schema_name TEXT NOT NULL,
    object_name TEXT NOT NULL,
    is_view INTEGER NOT NULL,
    table_json TEXT NOT NULL,
    PRIMARY KEY (conn_id, database_name, schema_name, object_name)
);

CREATE TABLE IF NOT EXISTS catalog_columns (
    conn_id TEXT NOT NULL,
    database_name TEXT NOT NULL,
    schema_name TEXT NOT NULL,
    object_name TEXT NOT NULL,
    ordinal INTEGER NOT NULL,
    column_name TEXT NOT NULL,
    data_type TEXT NOT NULL,
    nullable INTEGER NOT NULL,
    is_primary_key INTEGER NOT NULL,
    PRIMARY KEY (conn_id, database_name, schema_name, object_name, ordinal)
);
";

/// In-memory view of the persistent metadata catalog.
#[derive(Default, Clone)]
pub struct CatalogCache {
    /// Known database names per connection ID.
    pub databases: HashMap<String, Vec<String>>,
    /// Cached schemas per `(conn_id, database)`.
    pub schemas: HashMap<SessionKey, Arc<DatabaseSchema>>,
    /// Unix timestamp (seconds) of the last schema sync for `(conn_id, database)`.
    pub synced_at: HashMap<SessionKey, i64>,
    /// Last known database size in bytes per `(conn_id, database)`.
    pub database_sizes: HashMap<SessionKey, u64>,
}

impl CatalogCache {
    pub fn databases_for(&self, conn_id: &str) -> Option<&[String]> {
        self.databases.get(conn_id).map(Vec::as_slice)
    }

    pub fn schema_for(&self, key: &SessionKey) -> Option<&Arc<DatabaseSchema>> {
        self.schemas.get(key)
    }

    pub fn database_size_for(&self, key: &SessionKey) -> Option<u64> {
        self.database_sizes.get(key).copied()
    }

    pub fn remove_connection(&mut self, conn_id: &str) {
        self.databases.remove(conn_id);
        self.schemas.retain(|k, _| k.conn_id != conn_id);
        self.synced_at.retain(|k, _| k.conn_id != conn_id);
        self.database_sizes.retain(|k, _| k.conn_id != conn_id);
    }
}

pub fn catalog_path() -> Option<PathBuf> {
    let dir = config_dir()?;
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join(CATALOG_FILE))
}

fn open_store(path: &str) -> Result<SqliteStore, String> {
    let store = SqliteStore::open(path).map_err(|e| e.to_string())?;
    store.execute_batch(SCHEMA_SQL).map_err(|e| e.to_string())?;
    // Migrate older catalog.db files that lack size_bytes.
    let _ = store.execute_batch("ALTER TABLE catalog_databases ADD COLUMN size_bytes INTEGER;");
    Ok(store)
}

pub fn load_catalog() -> CatalogCache {
    let Some(path) = catalog_path() else {
        return CatalogCache::default();
    };
    load_catalog_from(&path.to_string_lossy()).unwrap_or_default()
}

pub fn load_catalog_from(path: &str) -> Result<CatalogCache, String> {
    let store = open_store(path)?;
    let mut cache = CatalogCache::default();

    let db_rows = store
        .query(
            "SELECT conn_id, database_name, updated_at, size_bytes FROM catalog_databases ORDER BY conn_id, database_name",
            &[],
        )
        .map_err(|e| e.to_string())?;
    for row in db_rows {
        let conn_id = cell_text(row.first());
        let db_name = cell_text(row.get(1));
        let updated_at = cell_int(row.get(2));
        let size_bytes = match row.get(3) {
            Some(CellValue::Int(n)) if *n >= 0 => Some(*n as u64),
            _ => None,
        };
        if !conn_id.is_empty() && !db_name.is_empty() {
            cache
                .databases
                .entry(conn_id.clone())
                .or_default()
                .push(db_name.clone());
            let key = SessionKey {
                conn_id,
                database: db_name,
            };
            if updated_at > 0 {
                cache.synced_at.insert(key.clone(), updated_at);
            }
            if let Some(bytes) = size_bytes {
                cache.database_sizes.insert(key, bytes);
            }
        }
    }

    let obj_rows = store
        .query(
            "SELECT conn_id, database_name, table_json FROM catalog_objects ORDER BY conn_id, database_name, schema_name, object_name",
            &[],
        )
        .map_err(|e| e.to_string())?;
    let mut grouped: HashMap<SessionKey, Vec<TableInfo>> = HashMap::new();
    for row in obj_rows {
        let conn_id = cell_text(row.first());
        let db_name = cell_text(row.get(1));
        let json = cell_text(row.get(2));
        if let Ok(table) = serde_json::from_str::<TableInfo>(&json) {
            grouped
                .entry(SessionKey {
                    conn_id,
                    database: db_name,
                })
                .or_default()
                .push(table);
        }
    }
    for (key, tables) in grouped {
        cache.schemas.insert(
            key,
            Arc::new(DatabaseSchema {
                tables,
                routines: Vec::new(),
            }),
        );
    }

    Ok(cache)
}

pub fn save_connection_meta(config: &ConnectionConfig) {
    let Some(path) = catalog_path() else {
        return;
    };
    let _ = save_connection_meta_to(&path.to_string_lossy(), config);
}

pub fn save_connection_meta_to(path: &str, config: &ConnectionConfig) -> Result<(), String> {
    let store = open_store(path)?;
    let now = chrono::Utc::now().timestamp();
    store
        .execute(
            "INSERT INTO catalog_connections (conn_id, name, kind, summary, updated_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(conn_id) DO UPDATE SET
                 name = excluded.name,
                 kind = excluded.kind,
                 summary = excluded.summary,
                 updated_at = excluded.updated_at",
            &[
                CellValue::Text(config.id.clone()),
                CellValue::Text(config.name.clone()),
                CellValue::Text(config.kind.short_label().to_string()),
                CellValue::Text(config.summary()),
                CellValue::Int(now),
            ],
        )
        .map_err(|e| e.to_string())
}

pub fn save_databases(conn_id: &str, databases: &[String]) {
    let Some(path) = catalog_path() else {
        return;
    };
    let _ = save_databases_to(&path.to_string_lossy(), conn_id, databases);
}

pub fn save_databases_to(path: &str, conn_id: &str, databases: &[String]) -> Result<(), String> {
    let store = open_store(path)?;
    store.execute_batch("BEGIN IMMEDIATE;").map_err(|e| e.to_string())?;
    let res = (|| -> Result<(), String> {
        // Keep previously synced timestamps and sizes for databases that still exist, remove stale ones.
        let existing = store
            .query(
                "SELECT database_name, updated_at, size_bytes FROM catalog_databases WHERE conn_id = ?",
                &[CellValue::Text(conn_id.to_string())],
            )
            .map_err(|e| e.to_string())?;
        let mut prev_ts: HashMap<String, i64> = HashMap::new();
        let mut prev_sizes: HashMap<String, Option<i64>> = HashMap::new();
        for row in existing {
            let name = cell_text(row.first());
            prev_ts.insert(name.clone(), cell_int(row.get(1)));
            let size = match row.get(2) {
                Some(CellValue::Int(n)) if *n >= 0 => Some(*n),
                _ => None,
            };
            prev_sizes.insert(name, size);
        }

        store
            .execute(
                "DELETE FROM catalog_databases WHERE conn_id = ?",
                &[CellValue::Text(conn_id.to_string())],
            )
            .map_err(|e| e.to_string())?;

        for db in databases {
            let ts = prev_ts.get(db).copied().unwrap_or(0);
            let size_cell = match prev_sizes.get(db).copied().flatten() {
                Some(n) => CellValue::Int(n),
                None => CellValue::Null,
            };
            store
                .execute(
                    "INSERT INTO catalog_databases (conn_id, database_name, updated_at, size_bytes) VALUES (?, ?, ?, ?)",
                    &[
                        CellValue::Text(conn_id.to_string()),
                        CellValue::Text(db.clone()),
                        CellValue::Int(ts),
                        size_cell,
                    ],
                )
                .map_err(|e| e.to_string())?;
        }

        // Remove cached objects/columns for databases no longer on the server.
        for old_db in prev_ts.keys() {
            if !databases.iter().any(|d| d == old_db) {
                store
                    .execute(
                        "DELETE FROM catalog_objects WHERE conn_id = ? AND database_name = ?",
                        &[
                            CellValue::Text(conn_id.to_string()),
                            CellValue::Text(old_db.clone()),
                        ],
                    )
                    .map_err(|e| e.to_string())?;
                store
                    .execute(
                        "DELETE FROM catalog_columns WHERE conn_id = ? AND database_name = ?",
                        &[
                            CellValue::Text(conn_id.to_string()),
                            CellValue::Text(old_db.clone()),
                        ],
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    })();

    if res.is_ok() {
        store.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
    } else {
        let _ = store.execute_batch("ROLLBACK;");
    }
    res
}

pub fn save_database_sizes(conn_id: &str, sizes: &HashMap<String, u64>) {
    if sizes.is_empty() {
        return;
    }
    let Some(path) = catalog_path() else {
        return;
    };
    let _ = save_database_sizes_to(&path.to_string_lossy(), conn_id, sizes);
}

pub fn save_database_sizes_to(
    path: &str,
    conn_id: &str,
    sizes: &HashMap<String, u64>,
) -> Result<(), String> {
    if sizes.is_empty() {
        return Ok(());
    }
    let store = open_store(path)?;
    store.execute_batch("BEGIN IMMEDIATE;").map_err(|e| e.to_string())?;
    let res = (|| -> Result<(), String> {
        for (db, &bytes) in sizes {
            let bytes_i64 = i64::try_from(bytes).unwrap_or(i64::MAX);
            store
                .execute(
                    "INSERT INTO catalog_databases (conn_id, database_name, updated_at, size_bytes) \
                     VALUES (?, ?, 0, ?) \
                     ON CONFLICT(conn_id, database_name) DO UPDATE SET size_bytes = excluded.size_bytes",
                    &[
                        CellValue::Text(conn_id.to_string()),
                        CellValue::Text(db.clone()),
                        CellValue::Int(bytes_i64),
                    ],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    })();
    if res.is_ok() {
        store.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
    } else {
        let _ = store.execute_batch("ROLLBACK;");
    }
    res
}

pub fn save_schema(key: &SessionKey, schema: &DatabaseSchema) {
    let Some(path) = catalog_path() else {
        return;
    };
    let _ = save_schema_to(&path.to_string_lossy(), key, schema);
}

pub fn save_schema_to(
    path: &str,
    key: &SessionKey,
    schema: &DatabaseSchema,
) -> Result<(), String> {
    let store = open_store(path)?;
    let now = chrono::Utc::now().timestamp();
    store.execute_batch("BEGIN IMMEDIATE;").map_err(|e| e.to_string())?;
    let res = (|| -> Result<(), String> {
        if !key.database.is_empty() {
            store
                .execute(
                    "INSERT INTO catalog_databases (conn_id, database_name, updated_at)
                     VALUES (?, ?, ?)
                     ON CONFLICT(conn_id, database_name) DO UPDATE SET updated_at = excluded.updated_at",
                    &[
                        CellValue::Text(key.conn_id.clone()),
                        CellValue::Text(key.database.clone()),
                        CellValue::Int(now),
                    ],
                )
                .map_err(|e| e.to_string())?;
        }

        store
            .execute(
                "DELETE FROM catalog_objects WHERE conn_id = ? AND database_name = ?",
                &[
                    CellValue::Text(key.conn_id.clone()),
                    CellValue::Text(key.database.clone()),
                ],
            )
            .map_err(|e| e.to_string())?;
        store
            .execute(
                "DELETE FROM catalog_columns WHERE conn_id = ? AND database_name = ?",
                &[
                    CellValue::Text(key.conn_id.clone()),
                    CellValue::Text(key.database.clone()),
                ],
            )
            .map_err(|e| e.to_string())?;

        for table in &schema.tables {
            let table_json = serde_json::to_string(table).map_err(|e| e.to_string())?;
            store
                .execute(
                    "INSERT INTO catalog_objects (conn_id, database_name, schema_name, object_name, is_view, table_json)
                     VALUES (?, ?, ?, ?, ?, ?)",
                    &[
                        CellValue::Text(key.conn_id.clone()),
                        CellValue::Text(key.database.clone()),
                        CellValue::Text(table.schema.clone().unwrap_or_default()),
                        CellValue::Text(table.name.clone()),
                        CellValue::Int(i64::from(table.is_view)),
                        CellValue::Text(table_json),
                    ],
                )
                .map_err(|e| e.to_string())?;

            for (ordinal, col) in table.columns.iter().enumerate() {
                store
                    .execute(
                        "INSERT INTO catalog_columns (
                             conn_id, database_name, schema_name, object_name,
                             ordinal, column_name, data_type, nullable, is_primary_key
                         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
                        &[
                            CellValue::Text(key.conn_id.clone()),
                            CellValue::Text(key.database.clone()),
                            CellValue::Text(table.schema.clone().unwrap_or_default()),
                            CellValue::Text(table.name.clone()),
                            CellValue::Int(ordinal as i64),
                            CellValue::Text(col.name.clone()),
                            CellValue::Text(col.data_type.clone()),
                            CellValue::Int(i64::from(col.nullable)),
                            CellValue::Int(i64::from(col.is_primary_key)),
                        ],
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    })();

    if res.is_ok() {
        store.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
    } else {
        let _ = store.execute_batch("ROLLBACK;");
    }
    res
}

pub fn delete_connection(conn_id: &str) {
    let Some(path) = catalog_path() else {
        return;
    };
    let _ = delete_connection_from(&path.to_string_lossy(), conn_id);
}

pub fn delete_connection_from(path: &str, conn_id: &str) -> Result<(), String> {
    let store = open_store(path)?;
    store.execute_batch("BEGIN IMMEDIATE;").map_err(|e| e.to_string())?;
    let res = (|| -> Result<(), String> {
        let p = [CellValue::Text(conn_id.to_string())];
        store
            .execute("DELETE FROM catalog_columns WHERE conn_id = ?", &p)
            .map_err(|e| e.to_string())?;
        store
            .execute("DELETE FROM catalog_objects WHERE conn_id = ?", &p)
            .map_err(|e| e.to_string())?;
        store
            .execute("DELETE FROM catalog_databases WHERE conn_id = ?", &p)
            .map_err(|e| e.to_string())?;
        store
            .execute("DELETE FROM catalog_connections WHERE conn_id = ?", &p)
            .map_err(|e| e.to_string())?;
        Ok(())
    })();
    if res.is_ok() {
        store.execute_batch("COMMIT;").map_err(|e| e.to_string())?;
    } else {
        let _ = store.execute_batch("ROLLBACK;");
    }
    res
}

fn cell_text(cell: Option<&CellValue>) -> String {
    match cell {
        Some(CellValue::Text(s)) => s.clone(),
        Some(CellValue::Int(i)) => i.to_string(),
        _ => String::new(),
    }
}

fn cell_int(cell: Option<&CellValue>) -> i64 {
    match cell {
        Some(CellValue::Int(i)) => *i,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nightdb_core::model::{ColumnInfo, DbKind};

    #[test]
    fn roundtrip_connections_databases_and_schemas() {
        let dir = std::env::temp_dir().join(format!(
            "nightdb_catalog_test_{}",
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("catalog.db");
        let path = db_path.to_string_lossy().to_string();

        let cfg = ConnectionConfig {
            id: "conn-1".into(),
            name: "LOCALHOST".into(),
            kind: DbKind::Mssql,
            host: "localhost".into(),
            port: 1433,
            ..Default::default()
        };
        save_connection_meta_to(&path, &cfg).unwrap();
        save_databases_to(&path, "conn-1", &["master".into(), "PD3".into()]).unwrap();

        let key = SessionKey {
            conn_id: "conn-1".into(),
            database: "PD3".into(),
        };
        let mut id_col = ColumnInfo::named("id", "int");
        id_col.is_primary_key = true;
        let table = TableInfo {
            schema: Some("dbo".into()),
            name: "orders".into(),
            columns: vec![id_col, ColumnInfo::named("customer", "nvarchar(100)")],
            ..Default::default()
        };
        let view = TableInfo {
            schema: Some("dbo".into()),
            name: "v_open_orders".into(),
            is_view: true,
            columns: vec![ColumnInfo::named("id", "int")],
            ..Default::default()
        };

        save_schema_to(
            &path,
            &key,
            &DatabaseSchema {
                tables: vec![table, view],
                routines: Vec::new(),
            },
        )
        .unwrap();

        let loaded = load_catalog_from(&path).unwrap();
        assert_eq!(
            loaded.databases_for("conn-1"),
            Some(&["PD3".to_string(), "master".to_string()][..])
        );
        let schema = loaded.schema_for(&key).unwrap();
        assert_eq!(schema.tables.len(), 2);
        assert_eq!(schema.tables[0].name, "orders");
        assert_eq!(schema.tables[0].columns.len(), 2);
        assert!(schema.tables[1].is_view);

        delete_connection_from(&path, "conn-1").unwrap();
        let after_delete = load_catalog_from(&path).unwrap();
        assert!(after_delete.databases_for("conn-1").is_none());
        assert!(after_delete.schema_for(&key).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
