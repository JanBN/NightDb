//! Connection import/export engine supporting:
//! - DbGate `dbgateconfig.zip` (`connections.jsonl` + `config.jsonl`)
//! - NoSQLBooster JSON exports (`nosqlbooster-connections-*.json` & `--jsonArray`)
//! - RustDB passphrase-protected backups (`Argon2id` + `AES-256-GCM`)
//! - MongoDB / SQL connection URI lists

use std::io::{Cursor, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;
use zeroize::Zeroizing;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::conn_crypto::{
    CryptoError, DBGATE_DEFAULT_KEY, RustDbEncryptedEnvelope, dbgate_decrypt_field,
    dbgate_decrypt_str, dbgate_encrypt_field, dbgate_encrypt_str, dbgate_generate_transport_key,
    nosqlbooster_decrypt_field, open_rustdb_envelope, seal_rustdb_envelope,
};
use crate::model::{ConnectionConfig, DbKind, SshAuthMethod, SshTunnelConfig, new_connection_id};

const MAX_ZIP_ENTRY_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum TransferError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("ZIP error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("crypto error: {0}")]
    Crypto(#[from] CryptoError),
    #[error("passphrase required to decrypt this archive")]
    PassphraseRequired,
    #[error("invalid or unsupported archive: {0}")]
    InvalidArchive(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    /// Passphrase-protected Argon2id + AES-256-GCM JSON bundle.
    RustDbEncrypted,
    /// DbGate-compatible `dbgateconfig.zip` (`connections.jsonl` + `config.jsonl`).
    DbGateZip,
    /// NoSQLBooster-compatible JSON (`connections` array + metadata, passwords cleared if requested).
    NoSqlBoosterJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportFormat {
    DbGateZip,
    NoSqlBoosterJson,
    RustDbEncrypted,
    RustDbPlainJson,
    MongoUriList,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConflictStrategy {
    #[default]
    Skip,
    Overwrite,
    Rename,
}

#[derive(Debug, Clone, Default)]
pub struct ExportOptions {
    pub format: Option<ExportFormat>,
    pub clear_passwords: bool,
    pub include_app_config: bool,
    pub include_history: bool,
    pub include_favorites: bool,
    pub passphrase: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RustDbBackupBundle {
    pub format: String,
    pub version: u32,
    pub connections: Vec<ConnectionConfig>,
    pub app_config: Option<Value>,
    pub history: Option<Value>,
}

#[derive(Debug, Clone)]
pub struct ImportedBundle {
    pub source_format: ImportFormat,
    pub connections: Vec<ConnectionConfig>,
    pub app_config: Option<Value>,
    pub history: Option<Value>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct MergeStats {
    pub added: usize,
    pub overwritten: usize,
    pub renamed: usize,
    pub skipped: usize,
}

/// Export selected connections (and optional extras) to bytes in the chosen format.
pub fn export_connections_bytes(
    connections: &[ConnectionConfig],
    format: ExportFormat,
    opts: &ExportOptions,
    app_config: Option<Value>,
    history: Option<Value>,
) -> Result<Vec<u8>, TransferError> {
    let prepared: Vec<ConnectionConfig> = connections
        .iter()
        .map(|c| {
            let mut copy = c.clone();
            if opts.clear_passwords {
                copy.password.clear();
                copy.ssh.password.clear();
                copy.ssh.passphrase.clear();
            }
            copy
        })
        .collect();

    match format {
        ExportFormat::RustDbEncrypted => {
            if opts.passphrase.trim().is_empty() {
                return Err(TransferError::PassphraseRequired);
            }
            let bundle = RustDbBackupBundle {
                format: "rustdb-plain".to_string(),
                version: 1,
                connections: prepared,
                app_config: if opts.include_app_config { app_config } else { None },
                history: if opts.include_history { history } else { None },
            };
            let json_bytes = Zeroizing::new(serde_json::to_vec_pretty(&bundle)?);
            let env = seal_rustdb_envelope(&opts.passphrase, &json_bytes)?;
            Ok(serde_json::to_vec_pretty(&env)?)
        }
        ExportFormat::DbGateZip => export_dbgate_zip(&prepared),
        ExportFormat::NoSqlBoosterJson => {
            let nsb_conns: Vec<Value> = prepared.iter().map(to_nosqlbooster_conn).collect();
            let mut root = serde_json::Map::new();
            root.insert("product".into(), json!("nosqlbooster"));
            root.insert("product_version".into(), json!(9));
            root.insert("export_version".into(), json!(1));
            root.insert("connections".into(), Value::Array(nsb_conns));
            if opts.include_app_config
                && let Some(cfg) = app_config
            {
                root.insert("appConfig".into(), cfg);
            }
            Ok(serde_json::to_vec_pretty(&Value::Object(root))?)
        }
    }
}

/// Export connections into a DbGate-compatible `dbgateconfig.zip` archive.
pub fn export_dbgate_zip(connections: &[ConnectionConfig]) -> Result<Vec<u8>, TransferError> {
    let transport_key = dbgate_generate_transport_key();
    let key_obj = serde_json::to_string(&json!({ "encryptionKey": &*transport_key }))?;
    let wrapped_key = dbgate_encrypt_str(DBGATE_DEFAULT_KEY, &key_obj)?;

    let mut conn_lines = String::new();
    for (idx, conn) in connections.iter().enumerate() {
        let obj = to_dbgate_conn(conn, idx + 1, &transport_key)?;
        conn_lines.push_str(&serde_json::to_string(&obj)?);
        conn_lines.push('\n');
    }

    let config_line = serde_json::to_string(&json!({
        "group": "admin",
        "key": "encryptionKey",
        "value": wrapped_key,
    }))? + "\n";

    let buf = Vec::new();
    let cursor = Cursor::new(buf);
    let mut zip = ZipWriter::new(cursor);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    zip.start_file("connections.jsonl", options)?;
    zip.write_all(conn_lines.as_bytes())?;

    zip.start_file("config.jsonl", options)?;
    zip.write_all(config_line.as_bytes())?;

    let cursor = zip.finish()?;
    Ok(cursor.into_inner())
}

/// Import connections from raw bytes, auto-detecting DbGate ZIP, NoSQLBooster JSON,
/// RustDB encrypted/plain backup, or MongoDB URI lists.
pub fn import_connections_bytes(
    bytes: &[u8],
    passphrase: Option<&str>,
) -> Result<ImportedBundle, TransferError> {
    if bytes.starts_with(b"PK\x03\x04") {
        return import_dbgate_zip(bytes);
    }

    let text = std::str::from_utf8(bytes)
        .map_err(|_| TransferError::InvalidArchive("file is neither a ZIP nor UTF-8 text".into()))?;
    let trimmed = text.trim();

    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let val: Value = serde_json::from_str(trimmed)?;
        return import_json_value(val, passphrase);
    }

    // Fallback: scan lines for mongodb:// or mongodb+srv:// URIs.
    let mut connections = Vec::new();
    let mut pending_name: Option<String> = None;
    for line in trimmed.lines() {
        let l = line.trim();
        if let Some(comment) = l.strip_prefix("//") {
            pending_name = Some(comment.trim().to_string());
            continue;
        }
        let lower = l.to_ascii_lowercase();
        if lower.starts_with("mongodb://") || lower.starts_with("mongodb+srv://") {
            let mut conn = parse_mongo_uri_basic(l);
            if let Some(name) = pending_name.take()
                && !name.is_empty()
            {
                conn.name = name;
            }
            connections.push(conn);
        } else {
            pending_name = None;
        }
    }

    if connections.is_empty() {
        return Err(TransferError::InvalidArchive(
            "unrecognized file format".into(),
        ));
    }

    Ok(ImportedBundle {
        source_format: ImportFormat::MongoUriList,
        connections,
        app_config: None,
        history: None,
        warnings: Vec::new(),
    })
}

/// Import connections from a file path on disk.
pub fn import_connections_file(
    path: &Path,
    passphrase: Option<&str>,
) -> Result<ImportedBundle, TransferError> {
    let bytes = std::fs::read(path)?;
    import_connections_bytes(&bytes, passphrase)
}

fn import_json_value(val: Value, passphrase: Option<&str>) -> Result<ImportedBundle, TransferError> {
    // 1. RustDB encrypted envelope
    if val.get("format").and_then(|v| v.as_str()) == Some("rustdb-backup") {
        let env: RustDbEncryptedEnvelope = serde_json::from_value(val)?;
        let Some(pass) = passphrase.filter(|p| !p.is_empty()) else {
            return Err(TransferError::PassphraseRequired);
        };
        let plain = open_rustdb_envelope(pass, &env)?;
        let bundle: RustDbBackupBundle = serde_json::from_slice(&plain)?;
        return Ok(ImportedBundle {
            source_format: ImportFormat::RustDbEncrypted,
            connections: bundle.connections,
            app_config: bundle.app_config,
            history: bundle.history,
            warnings: Vec::new(),
        });
    }

    // 2. RustDB plain bundle
    if val.get("format").and_then(|v| v.as_str()) == Some("rustdb-plain") {
        let bundle: RustDbBackupBundle = serde_json::from_value(val)?;
        return Ok(ImportedBundle {
            source_format: ImportFormat::RustDbPlainJson,
            connections: bundle.connections,
            app_config: bundle.app_config,
            history: bundle.history,
            warnings: Vec::new(),
        });
    }

    // 3. NoSQLBooster object export
    if let Some(arr) = val.get("connections").and_then(|v| v.as_array()) {
        let mut warnings = Vec::new();
        let connections = parse_nosqlbooster_array(arr, &mut warnings);
        return Ok(ImportedBundle {
            source_format: ImportFormat::NoSqlBoosterJson,
            connections,
            app_config: val.get("appConfig").cloned(),
            history: None,
            warnings,
        });
    }

    // 4. Array: either NoSQLBooster `--jsonArray` or raw `Vec<ConnectionConfig>`
    if let Some(arr) = val.as_array() {
        let is_nsb = arr
            .first()
            .is_some_and(|item| item.get("uri").is_some() || item.get("connectionType").is_some());
        if is_nsb {
            let mut warnings = Vec::new();
            let connections = parse_nosqlbooster_array(arr, &mut warnings);
            return Ok(ImportedBundle {
                source_format: ImportFormat::NoSqlBoosterJson,
                connections,
                app_config: None,
                history: None,
                warnings,
            });
        }
        let connections: Vec<ConnectionConfig> = serde_json::from_value(val)?;
        return Ok(ImportedBundle {
            source_format: ImportFormat::RustDbPlainJson,
            connections,
            app_config: None,
            history: None,
            warnings: Vec::new(),
        });
    }

    Err(TransferError::InvalidArchive(
        "JSON does not contain connections".into(),
    ))
}

fn read_zip_entry_safe(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    target_name: &str,
) -> Result<Option<String>, TransferError> {
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let Some(safe_path) = entry.enclosed_name() else {
            return Err(TransferError::InvalidArchive(
                "unsafe path in ZIP archive".into(),
            ));
        };
        if safe_path.file_name().and_then(|s| s.to_str()) == Some(target_name)
            && safe_path.components().count() == 1
        {
            if entry.size() > MAX_ZIP_ENTRY_BYTES {
                return Err(TransferError::InvalidArchive(format!(
                    "entry {target_name} exceeds size limit"
                )));
            }
            let mut buf = String::new();
            entry.take(MAX_ZIP_ENTRY_BYTES).read_to_string(&mut buf)?;
            return Ok(Some(buf));
        }
    }
    Ok(None)
}

/// Import connections from a DbGate `dbgateconfig.zip` archive.
pub fn import_dbgate_zip(bytes: &[u8]) -> Result<ImportedBundle, TransferError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;

    let config_text = read_zip_entry_safe(&mut archive, "config.jsonl")?;
    let conn_text = read_zip_entry_safe(&mut archive, "connections.jsonl")?.ok_or_else(|| {
        TransferError::InvalidArchive("missing connections.jsonl in ZIP archive".into())
    })?;

    // Extract transport encryptionKey from config.jsonl (if any encrypted passwords exist).
    let mut transport_key: Option<Zeroizing<String>> = None;
    if let Some(cfg) = config_text {
        for line in cfg.lines().filter(|l| !l.trim().is_empty()) {
            let row: Value = serde_json::from_str(line)?;
            if row.get("group").and_then(|v| v.as_str()) == Some("admin")
                && row.get("key").and_then(|v| v.as_str()) == Some("encryptionKey")
                && let Some(enc_val) = row.get("value").and_then(|v| v.as_str())
            {
                let decrypted_json = dbgate_decrypt_str(DBGATE_DEFAULT_KEY, enc_val)?;
                let parsed: Value = serde_json::from_str(&decrypted_json)?;
                if let Some(k) = parsed.get("encryptionKey").and_then(|v| v.as_str()) {
                    transport_key = Some(Zeroizing::new(k.to_string()));
                }
            }
        }
    }

    let mut connections = Vec::new();
    let mut warnings = Vec::new();

    for (idx, line) in conn_text.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        let raw: Value = serde_json::from_str(line)?;
        match from_dbgate_conn(&raw, transport_key.as_deref().map(|s| s.as_str())) {
            Ok(conn) => connections.push(conn),
            Err(err) => warnings.push(format!("Row {}: {err}", idx + 1)),
        }
    }

    Ok(ImportedBundle {
        source_format: ImportFormat::DbGateZip,
        connections,
        app_config: None,
        history: None,
        warnings,
    })
}

fn map_dbgate_engine(engine: &str) -> Option<DbKind> {
    let prefix = engine.split('@').next().unwrap_or(engine).to_ascii_lowercase();
    match prefix.as_str() {
        "sqlite" => Some(DbKind::Sqlite),
        "postgres" | "postgresql" | "cockroach" | "redshift" => Some(DbKind::Postgres),
        "mysql" | "mariadb" => Some(DbKind::Mysql),
        "mssql" => Some(DbKind::Mssql),
        "mongo" | "mongodb" => Some(DbKind::Mongo),
        _ => None,
    }
}

fn dbgate_engine_name(kind: DbKind) -> &'static str {
    match kind {
        DbKind::Sqlite => "sqlite@dbgate-plugin-sqlite",
        DbKind::Postgres => "postgres@dbgate-plugin-postgres",
        DbKind::Mysql => "mysql@dbgate-plugin-mysql",
        DbKind::Mssql => "mssql@dbgate-plugin-mssql",
        DbKind::Mongo => "mongo@dbgate-plugin-mongo",
    }
}

fn map_color_name_to_index(color: Option<&str>) -> u8 {
    match color.unwrap_or("").trim().to_ascii_lowercase().as_str() {
        "blue" => 1,
        "green" => 2,
        "amber" | "yellow" | "orange" | "gold" => 3,
        "red" => 4,
        "purple" | "magenta" | "violet" => 5,
        "teal" | "cyan" => 6,
        _ => 0,
    }
}

fn color_index_to_name(idx: u8) -> Option<&'static str> {
    match idx {
        1 => Some("blue"),
        2 => Some("green"),
        3 => Some("yellow"),
        4 => Some("red"),
        5 => Some("purple"),
        6 => Some("teal"),
        _ => None,
    }
}

fn json_u16(val: Option<&Value>) -> u16 {
    let Some(v) = val else {
        return 0;
    };
    if let Some(n) = v.as_u64() {
        return n.min(u16::MAX as u64) as u16;
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<u16>().unwrap_or(0);
    }
    0
}

fn decrypt_optional_dbgate(
    raw: &Value,
    field: &str,
    transport_key: Option<&str>,
) -> Result<String, TransferError> {
    let Some(val) = raw.get(field).and_then(|v| v.as_str()) else {
        return Ok(String::new());
    };
    if val.is_empty() {
        return Ok(String::new());
    }
    if val.starts_with("crypt:") {
        let Some(key) = transport_key else {
            return Err(TransferError::InvalidArchive(
                "encrypted password found but config.jsonl encryptionKey is missing".into(),
            ));
        };
        let dec = dbgate_decrypt_field(key, val)?;
        Ok((*dec).clone())
    } else {
        Ok(val.to_string())
    }
}

fn from_dbgate_conn(raw: &Value, transport_key: Option<&str>) -> Result<ConnectionConfig, TransferError> {
    let engine = raw
        .get("engine")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let kind = map_dbgate_engine(engine)
        .ok_or_else(|| TransferError::InvalidArchive(format!("unsupported engine: {engine}")))?;

    let id = raw
        .get("conid")
        .or_else(|| raw.get("_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(new_connection_id);

    let file_path = raw
        .get("databaseFile")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let mut host = raw
        .get("server")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mut port = json_u16(raw.get("port"));
    let mut database = raw
        .get("defaultDatabase")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mut username = raw
        .get("user")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let mut password = decrypt_optional_dbgate(raw, "password", transport_key)?;

    // Handle `useDatabaseUrl` / `databaseUrl` if host is not populated directly.
    if host.is_empty()
        && let Some(db_url) = raw.get("databaseUrl").and_then(|v| v.as_str())
        && !db_url.is_empty()
    {
        let parsed = parse_mongo_uri_basic(db_url);
        host = parsed.host;
        if port == 0 {
            port = parsed.port;
        }
        if database.is_empty() {
            database = parsed.database;
        }
        if username.is_empty() {
            username = parsed.username;
        }
        if password.is_empty() {
            password = parsed.password;
        }
    }

    let name = raw
        .get("displayName")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            if !host.is_empty() {
                Some(host.clone())
            } else if !file_path.is_empty() {
                Path::new(&file_path)
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
            } else {
                None
            }
        })
        .unwrap_or_else(|| format!("{} connection", kind.short_label()));

    let ssh_host = raw
        .get("sshHost")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();
    let ssh_mode = raw
        .get("sshMode")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let ssh_enabled = !ssh_host.is_empty() && ssh_mode != "none";
    let ssh_key_path = raw
        .get("sshKeyFile")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let ssh = SshTunnelConfig {
        enabled: ssh_enabled,
        host: ssh_host,
        port: json_u16(raw.get("sshPort")),
        username: raw
            .get("sshLogin")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        auth_method: if ssh_key_path.is_empty() && ssh_mode != "keyFile" {
            SshAuthMethod::Password
        } else {
            SshAuthMethod::PrivateKey
        },
        password: decrypt_optional_dbgate(raw, "sshPassword", transport_key)?,
        private_key_path: ssh_key_path,
        passphrase: decrypt_optional_dbgate(raw, "sshKeyfilePassword", transport_key)?,
    };

    let ssl = raw
        .get("useSsl")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || raw
            .get("trustServerCertificate")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

    Ok(ConnectionConfig {
        id,
        name,
        kind,
        host,
        port,
        database,
        username,
        password,
        file_path,
        ssl,
        read_only: raw
            .get("isReadOnly")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        color: map_color_name_to_index(raw.get("connectionColor").and_then(|v| v.as_str())),
        group: raw
            .get("parent")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        ssh,
        ..ConnectionConfig::default()
    })
}

fn to_dbgate_conn(
    conn: &ConnectionConfig,
    row_id: usize,
    transport_key: &str,
) -> Result<Value, TransferError> {
    let mut map = serde_json::Map::new();
    map.insert("id".into(), json!(row_id));
    map.insert("conid".into(), json!(conn.id));
    map.insert("displayName".into(), json!(conn.name));
    map.insert("engine".into(), json!(dbgate_engine_name(conn.kind)));
    map.insert("unsaved".into(), json!(false));

    if !conn.group.is_empty() {
        map.insert("parent".into(), json!(conn.group));
    }
    if let Some(color_name) = color_index_to_name(conn.color) {
        map.insert("connectionColor".into(), json!(color_name));
    }
    if conn.kind == DbKind::Sqlite {
        map.insert("databaseFile".into(), json!(conn.file_path));
        map.insert("singleDatabase".into(), json!(true));
    } else {
        map.insert("server".into(), json!(conn.host));
        if conn.port > 0 {
            map.insert("port".into(), json!(conn.port));
        }
        if !conn.database.is_empty() {
            map.insert("defaultDatabase".into(), json!(conn.database));
        }
        if !conn.username.is_empty() {
            map.insert("user".into(), json!(conn.username));
        }
        if !conn.password.is_empty() {
            let enc = dbgate_encrypt_field(transport_key, &conn.password)?;
            map.insert("password".into(), json!(enc));
        }
        if conn.ssl {
            map.insert("useSsl".into(), json!(true));
        }
    }
    if conn.read_only {
        map.insert("isReadOnly".into(), json!(true));
    }
    if conn.ssh.enabled {
        map.insert("sshHost".into(), json!(conn.ssh.host));
        if conn.ssh.port > 0 {
            map.insert("sshPort".into(), json!(conn.ssh.port));
        }
        map.insert("sshLogin".into(), json!(conn.ssh.username));
        map.insert(
            "sshMode".into(),
            json!(match conn.ssh.auth_method {
                SshAuthMethod::Password => "userPassword",
                SshAuthMethod::PrivateKey => "keyFile",
            }),
        );
        if !conn.ssh.password.is_empty() {
            map.insert(
                "sshPassword".into(),
                json!(dbgate_encrypt_field(transport_key, &conn.ssh.password)?),
            );
        }
        if !conn.ssh.private_key_path.is_empty() {
            map.insert("sshKeyFile".into(), json!(conn.ssh.private_key_path));
        }
        if !conn.ssh.passphrase.is_empty() {
            map.insert(
                "sshKeyfilePassword".into(),
                json!(dbgate_encrypt_field(transport_key, &conn.ssh.passphrase)?),
            );
        }
    }

    Ok(Value::Object(map))
}

fn parse_nosqlbooster_array(arr: &[Value], _warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for item in arr {
        let uri = item.get("uri");
        let host = uri
            .and_then(|u| u.get("hosts"))
            .and_then(|h| h.as_array())
            .and_then(|h| h.first())
            .and_then(|h| h.get("host"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let port = uri
            .and_then(|u| u.get("hosts"))
            .and_then(|h| h.as_array())
            .and_then(|h| h.first())
            .and_then(|h| h.get("port"))
            .map(|v| json_u16(Some(v)))
            .unwrap_or(27017);
        let database = uri
            .and_then(|u| u.get("database"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = uri
            .and_then(|u| u.get("username"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let raw_pw = uri
            .and_then(|u| u.get("password"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let password = nosqlbooster_decrypt_field(raw_pw, "ConnectionKey")
            .map(|p| (*p).clone())
            .unwrap_or_else(|_| raw_pw.to_string());

        let ssh_val = item.get("ssh");
        let ssh_host = ssh_val
            .and_then(|s| s.get("server"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let ssh_pw_raw = ssh_val
            .and_then(|s| s.get("password"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let ssh_pp_raw = ssh_val
            .and_then(|s| s.get("passphrase"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let ssh = SshTunnelConfig {
            enabled: !ssh_host.is_empty(),
            host: ssh_host,
            port: json_u16(ssh_val.and_then(|s| s.get("port"))),
            username: ssh_val
                .and_then(|s| s.get("username"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            auth_method: if ssh_val
                .and_then(|s| s.get("keyPath"))
                .and_then(|v| v.as_str())
                .is_some_and(|p| !p.is_empty())
            {
                SshAuthMethod::PrivateKey
            } else {
                SshAuthMethod::Password
            },
            password: nosqlbooster_decrypt_field(ssh_pw_raw, "SSHPassword")
                .map(|p| (*p).clone())
                .unwrap_or_default(),
            private_key_path: ssh_val
                .and_then(|s| s.get("keyPath"))
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            passphrase: nosqlbooster_decrypt_field(ssh_pp_raw, "SSHPassphrase")
                .map(|p| (*p).clone())
                .unwrap_or_default(),
        };

        let id = item
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(new_connection_id);
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| host.clone());
        let last_connected_at = item
            .get("lastestConnectTime")
            .and_then(|v| v.as_i64())
            .map(|ms| ms / 1000);

        let read_only = item
            .get("mbReadonly")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
            || item.get("editable").and_then(|v| v.as_bool()) == Some(false);

        let color = item
            .get("colorFlag")
            .and_then(|v| {
                v.as_str()
                    .map(|s| map_color_name_to_index(Some(s)))
                    .or_else(|| v.as_u64().map(|n| n.min(6) as u8))
            })
            .unwrap_or(0);

        out.push(ConnectionConfig {
            id,
            name,
            kind: DbKind::Mongo,
            host,
            port,
            database,
            username,
            password,
            ssl: uri
                .and_then(|u| u.get("options"))
                .and_then(|o| o.get("ssl").or_else(|| o.get("tls")))
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            read_only,
            color,
            last_connected_at,
            ssh,
            ..ConnectionConfig::default()
        });
    }
    out
}

fn to_nosqlbooster_conn(conn: &ConnectionConfig) -> Value {
    let port = if conn.port == 0 {
        conn.kind.default_port()
    } else {
        conn.port
    };
    let mut uri = serde_json::Map::new();
    uri.insert(
        "scheme".into(),
        json!(match conn.kind {
            DbKind::Mongo => "mongodb",
            DbKind::Postgres => "postgresql",
            DbKind::Mysql => "mysql",
            DbKind::Mssql => "mssql",
            DbKind::Sqlite => "sqlite",
        }),
    );
    uri.insert(
        "hosts".into(),
        json!([{ "host": conn.host, "port": port }]),
    );
    if !conn.database.is_empty() {
        uri.insert("database".into(), json!(conn.database));
    }
    if !conn.username.is_empty() {
        uri.insert("username".into(), json!(conn.username));
    }
    // Never export plaintext passwords using weak MD5 cipher; either cleared or omitted.
    let mut obj = serde_json::Map::new();
    obj.insert("id".into(), json!(conn.id));
    obj.insert("name".into(), json!(conn.name));
    obj.insert("editable".into(), json!(!conn.read_only));
    obj.insert("connectionType".into(), json!("Direct"));
    obj.insert("uri".into(), Value::Object(uri));
    if let Some(color_name) = color_index_to_name(conn.color) {
        obj.insert("colorFlag".into(), json!(color_name));
    }
    if conn.read_only {
        obj.insert("mbReadonly".into(), json!(true));
    }
    if let Some(ts) = conn.last_connected_at {
        obj.insert("lastestConnectTime".into(), json!(ts * 1000));
    }
    Value::Object(obj)
}

fn parse_mongo_uri_basic(uri: &str) -> ConnectionConfig {
    let mut conn = ConnectionConfig {
        id: new_connection_id(),
        kind: DbKind::Mongo,
        ..ConnectionConfig::default()
    };
    let rest = if let Some(r) = uri.strip_prefix("mongodb+srv://") {
        conn.ssl = true;
        r
    } else if let Some(r) = uri.strip_prefix("mongodb://") {
        r
    } else if let Some((_, r)) = uri.split_once("://") {
        r
    } else {
        uri
    };

    let (authority_and_path, _query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority, db) = authority_and_path
        .split_once('/')
        .unwrap_or((authority_and_path, ""));
    conn.database = db.to_string();

    let host_part = if let Some((creds, hosts)) = authority.rsplit_once('@') {
        if let Some((u, p)) = creds.split_once(':') {
            conn.username = u.to_string();
            conn.password = p.to_string();
        } else {
            conn.username = creds.to_string();
        }
        hosts
    } else {
        authority
    };

    let first_host = host_part.split(',').next().unwrap_or(host_part);
    if let Some((h, p)) = first_host.rsplit_once(':') {
        conn.host = h.to_string();
        conn.port = p.parse::<u16>().unwrap_or(27017);
    } else {
        conn.host = first_host.to_string();
        conn.port = 27017;
    }
    conn.name = conn.host.clone();
    conn
}

/// Format a `ConnectionConfig` into a standard connection URI (for "To URI" / clipboard copy).
pub fn connection_to_uri(conn: &ConnectionConfig, include_password: bool) -> String {
    if conn.kind == DbKind::Sqlite {
        return format!("sqlite://{}", conn.file_path);
    }
    let scheme = match conn.kind {
        DbKind::Postgres => "postgresql",
        DbKind::Mysql => "mysql",
        DbKind::Mssql => "sqlserver",
        DbKind::Mongo => "mongodb",
        DbKind::Sqlite => "sqlite",
    };
    let auth = if !conn.username.is_empty() {
        if include_password && !conn.password.is_empty() {
            format!("{}:{}@", conn.username, conn.password)
        } else {
            format!("{}@", conn.username)
        }
    } else {
        String::new()
    };
    let port = if conn.port == 0 {
        conn.kind.default_port()
    } else {
        conn.port
    };
    let db = if conn.database.is_empty() {
        String::new()
    } else {
        format!("/{}", conn.database)
    };
    format!("{scheme}://{auth}{}:{port}{db}", conn.host)
}

fn unique_name(base: &str, existing: &[ConnectionConfig]) -> String {
    if !existing.iter().any(|c| c.name == base) {
        return base.to_string();
    }
    for i in 1..10_000 {
        let candidate = format!("{base}_{i}");
        if !existing.iter().any(|c| c.name == candidate) {
            return candidate;
        }
    }
    format!("{base}_{}", new_connection_id())
}

/// Merge imported connections into `existing` using the chosen conflict resolution strategy.
pub fn merge_connections(
    existing: &mut Vec<ConnectionConfig>,
    incoming: Vec<ConnectionConfig>,
    strategy: ConflictStrategy,
) -> MergeStats {
    let mut stats = MergeStats::default();
    for mut item in incoming {
        if item.id.is_empty() {
            item.id = new_connection_id();
        }
        let conflict_idx = existing
            .iter()
            .position(|c| c.id == item.id || (!item.name.is_empty() && c.name == item.name));

        match conflict_idx {
            None => {
                existing.push(item);
                stats.added += 1;
            }
            Some(idx) => match strategy {
                ConflictStrategy::Skip => {
                    stats.skipped += 1;
                }
                ConflictStrategy::Overwrite => {
                    existing[idx] = item;
                    stats.overwritten += 1;
                }
                ConflictStrategy::Rename => {
                    item.id = new_connection_id();
                    item.name = unique_name(&item.name, existing);
                    existing.push(item);
                    stats.renamed += 1;
                }
            },
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbgate_zip_roundtrip() {
        let c1 = ConnectionConfig {
            id: new_connection_id(),
            name: "Prod PG".into(),
            kind: DbKind::Postgres,
            host: "db.example.com".into(),
            port: 5432,
            username: "postgres".into(),
            password: "s3cret!pw".into(),
            group: "Prod".into(),
            color: 1,
            ssh: SshTunnelConfig {
                enabled: true,
                host: "bastion.example.com".into(),
                port: 22,
                username: "ops".into(),
                auth_method: SshAuthMethod::Password,
                password: "ssh-pw".into(),
                private_key_path: String::new(),
                passphrase: String::new(),
            },
            ..ConnectionConfig::default()
        };

        let c2 = ConnectionConfig::new_sqlite("Local SQLite", "/tmp/test.db");

        let zip_bytes = export_dbgate_zip(&[c1.clone(), c2.clone()]).unwrap();
        let imported = import_connections_bytes(&zip_bytes, None).unwrap();
        assert_eq!(imported.source_format, ImportFormat::DbGateZip);
        assert_eq!(imported.connections.len(), 2);
        assert_eq!(imported.connections[0].password, "s3cret!pw");
        assert_eq!(imported.connections[0].ssh.password, "ssh-pw");
        assert_eq!(imported.connections[0].group, "Prod");
        assert_eq!(imported.connections[1].file_path, "/tmp/test.db");
    }

    #[test]
    fn rustdb_encrypted_backup_roundtrip() {
        let c = ConnectionConfig {
            id: new_connection_id(),
            name: "Mongo".into(),
            kind: DbKind::Mongo,
            host: "127.0.0.1".into(),
            port: 27017,
            username: "root".into(),
            password: "mongo-pw".into(),
            ..ConnectionConfig::default()
        };

        let opts = ExportOptions {
            clear_passwords: false,
            passphrase: "my-strong-passphrase".into(),
            ..Default::default()
        };
        let bytes = export_connections_bytes(
            &[c],
            ExportFormat::RustDbEncrypted,
            &opts,
            None,
            None,
        )
        .unwrap();

        assert!(matches!(
            import_connections_bytes(&bytes, None),
            Err(TransferError::PassphraseRequired)
        ));
        let imported = import_connections_bytes(&bytes, Some("my-strong-passphrase")).unwrap();
        assert_eq!(imported.connections[0].password, "mongo-pw");
    }

    #[test]
    fn merge_conflict_strategies() {
        let a = ConnectionConfig::new_sqlite("DB1", "/a.db");
        let b = ConnectionConfig::new_sqlite("DB1", "/b.db");

        let mut list = vec![a.clone()];
        let stats = merge_connections(&mut list, vec![b.clone()], ConflictStrategy::Skip);
        assert_eq!(stats.skipped, 1);
        assert_eq!(list.len(), 1);

        let stats = merge_connections(&mut list, vec![b.clone()], ConflictStrategy::Rename);
        assert_eq!(stats.renamed, 1);
        assert_eq!(list.len(), 2);
        assert_eq!(list[1].name, "DB1_1");

        let stats = merge_connections(&mut list, vec![b], ConflictStrategy::Overwrite);
        assert_eq!(stats.overwritten, 1);
        assert_eq!(list[0].file_path, "/b.db");
    }

    #[test]
    fn imports_workspace_dbgateconfig_zip_if_present() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dbgateconfig.zip");
        if !path.exists() {
            return;
        }
        let bundle = import_connections_file(&path, None).expect("should import dbgateconfig.zip");
        assert_eq!(bundle.source_format, ImportFormat::DbGateZip);
        assert_eq!(bundle.connections.len(), 38);
        assert!(bundle.warnings.is_empty());
        // Passwords must be decrypted in memory (not left as "crypt:...")
        assert!(
            bundle
                .connections
                .iter()
                .all(|c| !c.password.starts_with("crypt:"))
        );
    }

    #[test]
    fn imports_real_nosqlbooster_json_if_present() {
        let path = Path::new(
            r"C:\temp\projects\AI\AZURKO\DBConnections\Mongo\nosqlbooster-connections-20261107.json",
        );
        if !path.exists() {
            return;
        }
        let bundle =
            import_connections_file(path, None).expect("should import nosqlbooster json");
        assert_eq!(bundle.source_format, ImportFormat::NoSqlBoosterJson);
        assert_eq!(bundle.connections.len(), 40);
        assert!(bundle.warnings.is_empty());
        // Verify colorFlag mapping: red(4)=9, green(2)=12, yellow(3)=2, none(0)=17
        let reds = bundle.connections.iter().filter(|c| c.color == 4).count();
        let greens = bundle.connections.iter().filter(|c| c.color == 2).count();
        let yellows = bundle.connections.iter().filter(|c| c.color == 3).count();
        assert_eq!(reds, 9);
        assert_eq!(greens, 12);
        assert_eq!(yellows, 2);
    }
}
