//! Importers for popular database tools and developer config formats:
//! - DBeaver (`data-sources.json` & `.dbp` ZIP)
//! - JetBrains DataGrip / IntelliJ (`dataSources.xml`)
//! - pgAdmin 4 (`servers.json`)
//! - MongoDB Compass (`Connections` JSON)
//! - Beekeeper Studio (JSON export)
//! - TablePlus (`Connections.plist` XML & JSON)
//! - Azure Data Studio / VS Code DB extensions (`settings.json`)
//! - HeidiSQL (`Export settings` `.txt`)
//! - Navicat (`.ncx` XML)
//! - MySQL Workbench (`connections.xml`)
//! - SQL Server Management Studio (`.regsrvr` XML)
//! - `.env` / `docker-compose.yml` & generic SQL/Mongo URI lists

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read};

use aes::cipher::{BlockDecryptMut, KeyIvInit, block_padding::Pkcs7};
use serde_json::Value;
use zip::ZipArchive;

use crate::conn_transfer::{ImportFormat, ImportedBundle, TransferError};
use crate::model::{ConnectionConfig, DbKind, SshAuthMethod, SshTunnelConfig, new_connection_id};

const MAX_ZIP_ENTRY_BYTES: u64 = 16 * 1024 * 1024;
const DBEAVER_AES_KEY: [u8; 16] = [
    0xba, 0xbb, 0x4a, 0x9f, 0x77, 0x4a, 0xb8, 0x53, 0xc9, 0x6c, 0x2d, 0x65, 0x3d, 0xfe, 0x54, 0x4a,
];

// ---------------------------------------------------------------------------
// Public dispatch helpers called from conn_transfer.rs
// ---------------------------------------------------------------------------

pub(crate) fn try_import_zip_other(bytes: &[u8]) -> Result<Option<ImportedBundle>, TransferError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes))?;
    let mut data_sources: Option<String> = None;
    let mut creds_bytes: Option<Vec<u8>> = None;

    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        let Some(safe_path) = entry.enclosed_name() else {
            return Err(TransferError::InvalidArchive(
                "unsafe path in ZIP archive".into(),
            ));
        };
        let fname = safe_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if fname == "data-sources.json" {
            if entry.size() > MAX_ZIP_ENTRY_BYTES {
                return Err(TransferError::InvalidArchive(
                    "data-sources.json exceeds size limit".into(),
                ));
            }
            let mut s = String::new();
            entry.take(MAX_ZIP_ENTRY_BYTES).read_to_string(&mut s)?;
            data_sources = Some(s);
        } else if fname == "credentials-config.json" && entry.size() <= MAX_ZIP_ENTRY_BYTES {
            let mut buf = Vec::new();
            entry.take(MAX_ZIP_ENTRY_BYTES).read_to_end(&mut buf)?;
            creds_bytes = Some(buf);
        }
    }

    let Some(ds_str) = data_sources else {
        return Ok(None);
    };
    let val: Value = serde_json::from_str(&ds_str)?;
    let creds_map = creds_bytes
        .as_deref()
        .and_then(decrypt_dbeaver_credentials)
        .unwrap_or_default();

    let mut warnings = Vec::new();
    let connections = parse_dbeaver_json(&val, &creds_map, &mut warnings);
    Ok(Some(ImportedBundle {
        source_format: ImportFormat::DBeaverJson,
        connections,
        app_config: None,
        history: None,
        warnings,
    }))
}

pub(crate) fn try_import_json_other(val: &Value) -> Result<Option<ImportedBundle>, TransferError> {
    // 1. pgAdmin 4 (`servers.json`)
    if let Some(servers) = val.get("Servers").and_then(|v| v.as_object()) {
        let mut warnings = Vec::new();
        let connections = parse_pgadmin_servers(servers, &mut warnings);
        return Ok(Some(ImportedBundle {
            source_format: ImportFormat::PgAdminJson,
            connections,
            app_config: None,
            history: None,
            warnings,
        }));
    }

    // 2. DBeaver `data-sources.json` (connections is an object keyed by id)
    if let Some(conns_obj) = val.get("connections").and_then(|v| v.as_object()) {
        let mut warnings = Vec::new();
        let connections = parse_dbeaver_connections_obj(conns_obj, &HashMap::new(), &mut warnings);
        return Ok(Some(ImportedBundle {
            source_format: ImportFormat::DBeaverJson,
            connections,
            app_config: None,
            history: None,
            warnings,
        }));
    }

    // 3. MongoDB Compass JSON (`{ "type": "Compass Connections", "connections": [...] }` or array with `connectionInfo`)
    if val.get("type").and_then(|v| v.as_str()) == Some("Compass Connections") {
        if let Some(arr) = val.get("connections").and_then(|v| v.as_array()) {
            let mut warnings = Vec::new();
            let connections = parse_compass_array(arr, &mut warnings);
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::MongoCompassJson,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }
    }
    if let Some(arr) = val.get("connections").and_then(|v| v.as_array())
        && arr
            .first()
            .is_some_and(|item| item.get("connectionInfo").is_some() || item.get("connectionOptions").is_some())
    {
        let mut warnings = Vec::new();
        let connections = parse_compass_array(arr, &mut warnings);
        return Ok(Some(ImportedBundle {
            source_format: ImportFormat::MongoCompassJson,
            connections,
            app_config: None,
            history: None,
            warnings,
        }));
    }

    // 3.5 Beekeeper Studio wrapped in `{ "connections": [...] }`
    if let Some(arr) = val.get("connections").and_then(|v| v.as_array())
        && arr.first().is_some_and(is_beekeeper_item)
    {
        let mut warnings = Vec::new();
        let connections = parse_beekeeper_array(arr, &mut warnings);
        return Ok(Some(ImportedBundle {
            source_format: ImportFormat::BeekeeperJson,
            connections,
            app_config: None,
            history: None,
            warnings,
        }));
    }

    // 4. Azure Data Studio / VS Code `settings.json`
    if val.get("datasource.connections").is_some()
        || val.get("sqltools.connections").is_some()
        || val.get("database-client.connections").is_some()
    {
        let mut warnings = Vec::new();
        let connections = parse_vscode_settings(val, &mut warnings);
        return Ok(Some(ImportedBundle {
            source_format: ImportFormat::VsCodeSettingsJson,
            connections,
            app_config: None,
            history: None,
            warnings,
        }));
    }

    // 5. Array formats: Compass, Beekeeper Studio, TablePlus JSON, VS Code SQLTools array
    if let Some(arr) = val.as_array() {
        if arr
            .first()
            .is_some_and(|item| item.get("connectionInfo").is_some() || item.get("connectionOptions").is_some())
        {
            let mut warnings = Vec::new();
            let connections = parse_compass_array(arr, &mut warnings);
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::MongoCompassJson,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }

        if arr
            .first()
            .is_some_and(|item| item.get("ConnectionName").is_some() || item.get("ServerAddress").is_some())
        {
            let mut warnings = Vec::new();
            let connections = parse_tableplus_json_array(arr, &mut warnings);
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::TablePlusPlist,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }

        if arr.first().is_some_and(is_beekeeper_item) {
            let mut warnings = Vec::new();
            let connections = parse_beekeeper_array(arr, &mut warnings);
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::BeekeeperJson,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }

        if arr
            .first()
            .is_some_and(|item| item.get("driver").is_some() && item.get("server").is_some())
        {
            let mut warnings = Vec::new();
            let connections = parse_sqltools_array(arr, &mut warnings);
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::VsCodeSettingsJson,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }
    }

    Ok(None)
}

pub(crate) fn try_import_text_other(trimmed: &str) -> Result<Option<ImportedBundle>, TransferError> {
    // 1. XML formats (DataGrip, TablePlus plist, Navicat .ncx, MySQL Workbench, SSMS .regsrvr)
    if trimmed.starts_with('<') {
        return try_import_xml(trimmed);
    }

    // 2. HeidiSQL export (`Servers\<name>\<key><|||><type><|||><val>` or `[Servers\...]`)
    if trimmed.contains("<|||>") && trimmed.contains("Servers\\") {
        let mut warnings = Vec::new();
        let connections = parse_heidisql_txt(trimmed, &mut warnings);
        if !connections.is_empty() {
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::HeidiSqlTxt,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }
    }

    // 3. docker-compose.yml / compose.yaml
    if trimmed.lines().any(|l| l.trim_start() == "services:") {
        let mut warnings = Vec::new();
        let connections = parse_docker_compose(trimmed, &mut warnings);
        if !connections.is_empty() {
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::EnvOrComposeFile,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }
    }

    // 4. `.env` key=value or generic SQL/Mongo URI list
    let (connections, is_env) = parse_env_or_uri_list(trimmed);
    if !connections.is_empty() {
        let has_only_mongo = connections.iter().all(|c| c.kind == DbKind::Mongo);
        let fmt = if is_env {
            ImportFormat::EnvOrComposeFile
        } else if has_only_mongo {
            ImportFormat::MongoUriList
        } else {
            ImportFormat::SqlUriList
        };
        return Ok(Some(ImportedBundle {
            source_format: fmt,
            connections,
            app_config: None,
            history: None,
            warnings: Vec::new(),
        }));
    }

    Ok(None)
}

// ---------------------------------------------------------------------------
// 1. DBeaver (`data-sources.json` + optional `credentials-config.json`)
// ---------------------------------------------------------------------------

fn decrypt_dbeaver_credentials(bytes: &[u8]) -> Option<HashMap<String, (String, String)>> {
    if bytes.len() <= 16 {
        return None;
    }
    let iv = &bytes[..16];
    let mut buf = bytes[16..].to_vec();
    type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;
    let dec = Aes128CbcDec::new_from_slices(&DBEAVER_AES_KEY, iv).ok()?;
    let plain = dec.decrypt_padded_mut::<Pkcs7>(&mut buf).ok()?;
    let val: Value = serde_json::from_slice(plain).ok()?;
    let obj = val.as_object()?;
    let mut map = HashMap::new();
    for (id, entry) in obj {
        let creds = entry.get("#connection").unwrap_or(entry);
        let user = creds
            .get("user")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let pass = creds
            .get("password")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        map.insert(id.clone(), (user, pass));
    }
    Some(map)
}

fn parse_dbeaver_json(
    val: &Value,
    creds: &HashMap<String, (String, String)>,
    warnings: &mut Vec<String>,
) -> Vec<ConnectionConfig> {
    if let Some(obj) = val.get("connections").and_then(|v| v.as_object()) {
        return parse_dbeaver_connections_obj(obj, creds, warnings);
    }
    Vec::new()
}

fn parse_dbeaver_connections_obj(
    obj: &serde_json::Map<String, Value>,
    creds: &HashMap<String, (String, String)>,
    warnings: &mut Vec<String>,
) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    let mut missing_pw = 0usize;

    for (id, item) in obj {
        let provider = item
            .get("provider")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let driver = item
            .get("driver")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let cfg = item.get("configuration").unwrap_or(item);
        let url = cfg.get("url").and_then(|v| v.as_str()).unwrap_or_default();

        let Some(kind) = map_db_kind(provider)
            .or_else(|| map_db_kind(driver))
            .or_else(|| parse_db_uri(url).map(|c| c.kind))
        else {
            warnings.push(format!("DBeaver: skipped unsupported driver '{driver}' ({provider})"));
            continue;
        };

        let mut conn = if !url.is_empty() {
            parse_db_uri(url).unwrap_or_else(|| ConnectionConfig {
                id: new_connection_id(),
                kind,
                ..ConnectionConfig::default()
            })
        } else {
            ConnectionConfig {
                id: new_connection_id(),
                kind,
                ..ConnectionConfig::default()
            }
        };
        conn.kind = kind;

        if let Some(host) = cfg.get("host").and_then(|v| v.as_str())
            && !host.is_empty()
        {
            conn.host = host.to_string();
        }
        if let Some(port) = cfg.get("port").and_then(|v| {
            v.as_u64()
                .map(|n| n as u16)
                .or_else(|| v.as_str().and_then(|s| s.parse::<u16>().ok()))
        }) && port > 0
        {
            conn.port = port;
        } else if conn.port == 0 && kind != DbKind::Sqlite {
            conn.port = kind.default_port();
        }

        if let Some(db) = cfg.get("database").and_then(|v| v.as_str())
            && !db.is_empty()
        {
            if kind == DbKind::Sqlite {
                conn.file_path = db.to_string();
            } else {
                conn.database = db.to_string();
            }
        }
        if let Some(user) = cfg.get("user").and_then(|v| v.as_str())
            && !user.is_empty()
        {
            conn.username = user.to_string();
        }
        if let Some((cu, cp)) = creds.get(id) {
            if conn.username.is_empty() && !cu.is_empty() {
                conn.username = cu.clone();
            }
            if !cp.is_empty() {
                conn.password = cp.clone();
            }
        }
        if conn.password.is_empty() && kind != DbKind::Sqlite {
            missing_pw += 1;
        }

        if let Some(ssh) = cfg
            .get("handlers")
            .and_then(|h| h.get("ssh_tunnel"))
            .filter(|s| s.get("enabled").and_then(|v| v.as_bool()) == Some(true))
        {
            let props = ssh.get("properties").unwrap_or(ssh);
            let ssh_host = props
                .get("host")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            if !ssh_host.is_empty() {
                let key_path = props
                    .get("keyPath")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let auth_method = if !key_path.is_empty() {
                    SshAuthMethod::PrivateKey
                } else {
                    SshAuthMethod::Password
                };
                conn.ssh = SshTunnelConfig {
                    enabled: true,
                    host: ssh_host,
                    port: props
                        .get("port")
                        .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                        .map(|n| n as u16)
                        .unwrap_or(22),
                    username: props
                        .get("user")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string(),
                    auth_method,
                    private_key_path: key_path,
                    ..SshTunnelConfig::default()
                };
            }
        }

        conn.name = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| fallback_conn_name(&conn));
        conn.group = item
            .get("folder")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        conn.read_only = item
            .get("read-only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        out.push(conn);
    }

    if missing_pw > 0 {
        warnings.push(format!(
            "DBeaver: {missing_pw} connection(s) imported without password (include credentials-config.json in .dbp or enter password manually)"
        ));
    }
    out
}

// ---------------------------------------------------------------------------
// 2. pgAdmin 4 (`servers.json`)
// ---------------------------------------------------------------------------

fn parse_pgadmin_servers(
    servers: &serde_json::Map<String, Value>,
    warnings: &mut Vec<String>,
) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for (_key, item) in servers {
        let host = item
            .get("Host")
            .or_else(|| item.get("HostAddress"))
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        if host.is_empty() {
            continue;
        }
        let port = item
            .get("Port")
            .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .map(|n| n as u16)
            .unwrap_or(5432);
        let database = item
            .get("MaintenanceDB")
            .and_then(|v| v.as_str())
            .unwrap_or("postgres")
            .to_string();
        let username = item
            .get("Username")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let ssl = item
            .get("SSLMode")
            .and_then(|v| v.as_str())
            .is_some_and(|m| !m.eq_ignore_ascii_case("disable") && !m.eq_ignore_ascii_case("allow"));

        let use_ssh = item
            .get("UseSSHTunnel")
            .and_then(|v| v.as_i64().or_else(|| v.as_bool().map(i64::from)))
            .unwrap_or(0)
            != 0;
        let ssh_host = item
            .get("TunnelHost")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let ssh = if use_ssh && !ssh_host.is_empty() {
            let key_path = item
                .get("TunnelIdentityFile")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            SshTunnelConfig {
                enabled: true,
                host: ssh_host,
                port: item
                    .get("TunnelPort")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u16)
                    .unwrap_or(22),
                username: item
                    .get("TunnelUsername")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                auth_method: if !key_path.is_empty() {
                    SshAuthMethod::PrivateKey
                } else {
                    SshAuthMethod::Password
                },
                private_key_path: key_path,
                ..SshTunnelConfig::default()
            }
        } else {
            SshTunnelConfig::default()
        };

        let name = item
            .get("Name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| host.clone());
        let group = item
            .get("Group")
            .and_then(|v| v.as_str())
            .filter(|s| *s != "Servers")
            .unwrap_or_default()
            .to_string();

        out.push(ConnectionConfig {
            id: new_connection_id(),
            name,
            kind: DbKind::Postgres,
            host,
            port,
            database,
            username,
            ssl,
            group,
            ssh,
            ..ConnectionConfig::default()
        });
    }
    if !out.is_empty() {
        warnings.push("pgAdmin 4 exports do not include passwords; enter passwords after import".into());
    }
    out
}

// ---------------------------------------------------------------------------
// 3. MongoDB Compass JSON
// ---------------------------------------------------------------------------

fn parse_compass_array(arr: &[Value], warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for item in arr {
        let info = item
            .get("connectionInfo")
            .or_else(|| item.get("connectionOptions"))
            .unwrap_or(item);
        let uri = info
            .get("connectionString")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if uri.is_empty() {
            continue;
        }
        let Some(mut conn) = parse_db_uri(uri) else {
            warnings.push("Compass: skipped invalid connectionString".into());
            continue;
        };
        let fav_name = info
            .get("favorite")
            .and_then(|f| f.get("name"))
            .and_then(|v| v.as_str())
            .or_else(|| item.get("name").and_then(|v| v.as_str()));
        if let Some(name) = fav_name.filter(|s| !s.is_empty()) {
            conn.name = name.to_string();
        }
        out.push(conn);
    }
    out
}

// ---------------------------------------------------------------------------
// 4. Beekeeper Studio JSON
// ---------------------------------------------------------------------------

fn parse_beekeeper_array(arr: &[Value], warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for item in arr {
        let ctype = item
            .get("connectionType")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let Some(kind) = map_db_kind(ctype) else {
            warnings.push(format!("Beekeeper: skipped unsupported type '{ctype}'"));
            continue;
        };
        let host = item
            .get("host")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let port = item
            .get("port")
            .and_then(|v| v.as_u64())
            .map(|n| n as u16)
            .unwrap_or_else(|| kind.default_port());
        let default_db = item
            .get("defaultDatabase")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let username = item
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let password = item
            .get("password")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let ssl = item.get("ssl").and_then(|v| v.as_bool()).unwrap_or(false);
        let ssh_enabled = item
            .get("sshEnabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let ssh_host = item
            .get("sshHost")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let ssh_key = item
            .get("sshKeyfile")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let ssh = if ssh_enabled && !ssh_host.is_empty() {
            SshTunnelConfig {
                enabled: true,
                host: ssh_host,
                port: item
                    .get("sshPort")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u16)
                    .unwrap_or(22),
                username: item
                    .get("sshUsername")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                auth_method: if !ssh_key.is_empty() {
                    SshAuthMethod::PrivateKey
                } else {
                    SshAuthMethod::Password
                },
                password: item
                    .get("sshPassword")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                private_key_path: ssh_key,
                passphrase: item
                    .get("sshKeyfilePassword")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
            }
        } else {
            SshTunnelConfig::default()
        };

        let mut conn = ConnectionConfig {
            id: new_connection_id(),
            kind,
            host: if kind == DbKind::Sqlite { String::new() } else { host },
            port,
            database: if kind == DbKind::Sqlite { String::new() } else { default_db.clone() },
            file_path: if kind == DbKind::Sqlite { default_db } else { String::new() },
            username,
            password,
            ssl,
            read_only: item.get("readOnlyMode").and_then(|v| v.as_bool()).unwrap_or(false),
            ssh,
            ..ConnectionConfig::default()
        };
        conn.name = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| fallback_conn_name(&conn));
        out.push(conn);
    }
    out
}

// ---------------------------------------------------------------------------
// 5. Azure Data Studio & VS Code DB extensions (`settings.json`)
// ---------------------------------------------------------------------------

fn parse_vscode_settings(val: &Value, warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();

    if let Some(arr) = val.get("datasource.connections").and_then(|v| v.as_array()) {
        for item in arr {
            let provider = item
                .get("providerName")
                .and_then(|v| v.as_str())
                .unwrap_or("MSSQL");
            let Some(kind) = map_db_kind(provider) else {
                warnings.push(format!("Azure Data Studio: skipped unsupported provider '{provider}'"));
                continue;
            };
            let opts = item.get("options").unwrap_or(item);
            let server = opts
                .get("server")
                .and_then(|v| v.as_str())
                .unwrap_or_default();
            let (host, parsed_port) = split_host_port(server, kind.default_port());
            let port = opts
                .get("port")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .map(|n| n as u16)
                .unwrap_or(parsed_port);
            let db = opts
                .get("database")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string();
            let mut conn = ConnectionConfig {
                id: new_connection_id(),
                kind,
                host: if kind == DbKind::Sqlite { String::new() } else { host },
                port,
                database: if kind == DbKind::Sqlite { String::new() } else { db.clone() },
                file_path: if kind == DbKind::Sqlite { db } else { String::new() },
                username: opts
                    .get("user")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                password: opts
                    .get("password")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                ssl: opts
                    .get("encrypt")
                    .and_then(|v| v.as_bool().or_else(|| v.as_str().map(|s| s == "true" || s == "mandatory")))
                    .unwrap_or(false),
                ..ConnectionConfig::default()
            };
            conn.name = opts
                .get("connectionName")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| fallback_conn_name(&conn));
            out.push(conn);
        }
    }

    if let Some(arr) = val.get("sqltools.connections").and_then(|v| v.as_array()) {
        out.extend(parse_sqltools_array(arr, warnings));
    }

    if let Some(arr) = val
        .get("database-client.connections")
        .and_then(|v| v.as_array())
    {
        for item in arr {
            let db_type = item
                .get("dbType")
                .or_else(|| item.get("type"))
                .and_then(|v| v.as_str())
                .unwrap_or("MySQL");
            let Some(kind) = map_db_kind(db_type) else {
                continue;
            };
            let mut conn = ConnectionConfig {
                id: new_connection_id(),
                kind,
                host: item
                    .get("host")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                port: item
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u16)
                    .unwrap_or_else(|| kind.default_port()),
                database: item
                    .get("database")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                file_path: item
                    .get("dbPath")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                username: item
                    .get("user")
                    .or_else(|| item.get("username"))
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                password: item
                    .get("password")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string(),
                ssl: item.get("useSSL").and_then(|v| v.as_bool()).unwrap_or(false),
                ..ConnectionConfig::default()
            };
            conn.name = item
                .get("name")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| fallback_conn_name(&conn));
            out.push(conn);
        }
    }

    out
}

fn parse_sqltools_array(arr: &[Value], warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for item in arr {
        let driver = item
            .get("driver")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let Some(kind) = map_db_kind(driver) else {
            warnings.push(format!("SQLTools: skipped unsupported driver '{driver}'"));
            continue;
        };
        let db = item
            .get("database")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let mut conn = ConnectionConfig {
            id: new_connection_id(),
            kind,
            host: item
                .get("server")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            port: item
                .get("port")
                .and_then(|v| v.as_u64())
                .map(|n| n as u16)
                .unwrap_or_else(|| kind.default_port()),
            database: if kind == DbKind::Sqlite { String::new() } else { db.clone() },
            file_path: if kind == DbKind::Sqlite { db } else { String::new() },
            username: item
                .get("username")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            password: item
                .get("password")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            group: item
                .get("group")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            ..ConnectionConfig::default()
        };
        conn.name = item
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| fallback_conn_name(&conn));
        out.push(conn);
    }
    out
}

// ---------------------------------------------------------------------------
// 6. TablePlus (JSON & `Connections.plist` XML)
// ---------------------------------------------------------------------------

fn parse_tableplus_json_array(arr: &[Value], warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for item in arr {
        let driver = item
            .get("Driver")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let Some(kind) = map_db_kind(driver) else {
            warnings.push(format!("TablePlus: skipped unsupported driver '{driver}'"));
            continue;
        };
        let mut conn = ConnectionConfig {
            id: new_connection_id(),
            kind,
            host: item
                .get("ServerAddress")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            port: item
                .get("ServerPort")
                .and_then(|v| v.as_u64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                .map(|n| n as u16)
                .unwrap_or_else(|| kind.default_port()),
            database: item
                .get("DatabaseName")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            file_path: item
                .get("DatabasePath")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            username: item
                .get("DatabaseUser")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
                .to_string(),
            ssl: item
                .get("TlsMode")
                .and_then(|v| v.as_str())
                .is_some_and(|m| !m.is_empty() && !m.eq_ignore_ascii_case("DISABLED")),
            ..ConnectionConfig::default()
        };
        conn.name = item
            .get("ConnectionName")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| fallback_conn_name(&conn));
        out.push(conn);
    }
    out
}

// ---------------------------------------------------------------------------
// 7. XML formats: DataGrip, TablePlus Plist, Navicat .ncx, MySQL Workbench, SSMS
// ---------------------------------------------------------------------------

fn try_import_xml(text: &str) -> Result<Option<ImportedBundle>, TransferError> {
    let nodes = parse_xml_nodes(text);
    let mut warnings = Vec::new();

    // 7a. JetBrains DataGrip (`dataSources.xml`)
    if find_elements(&nodes, "data-source").next().is_some() {
        let connections = parse_datagrip_xml(&nodes, &mut warnings);
        return Ok(Some(ImportedBundle {
            source_format: ImportFormat::DataGripXml,
            connections,
            app_config: None,
            history: None,
            warnings,
        }));
    }

    // 7b. TablePlus `Connections.plist`
    if find_elements(&nodes, "plist").next().is_some() {
        let connections = parse_tableplus_plist(&nodes, &mut warnings);
        if !connections.is_empty() {
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::TablePlusPlist,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }
    }

    // 7c. Navicat `.ncx`
    if find_elements(&nodes, "Connections").next().is_some()
        && find_elements(&nodes, "Connection").next().is_some()
    {
        let connections = parse_navicat_ncx(&nodes, &mut warnings);
        return Ok(Some(ImportedBundle {
            source_format: ImportFormat::NavicatNcx,
            connections,
            app_config: None,
            history: None,
            warnings,
        }));
    }

    // 7d. MySQL Workbench `connections.xml`
    if text.contains("db.mgmt.Connection") {
        let connections = parse_mysql_workbench_xml(&nodes);
        if !connections.is_empty() {
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::MySqlWorkbenchXml,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }
    }

    // 7e. SSMS `.regsrvr`
    if text.contains("RegisteredServer") {
        let connections = parse_ssms_regsrvr(&nodes);
        if !connections.is_empty() {
            return Ok(Some(ImportedBundle {
                source_format: ImportFormat::SsmsRegSrvrXml,
                connections,
                app_config: None,
                history: None,
                warnings,
            }));
        }
    }

    Ok(None)
}

fn parse_datagrip_xml(nodes: &[XmlNode], warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for ds in find_elements(nodes, "data-source") {
        let url = ds.child_text("jdbc-url").unwrap_or_default();
        let driver_ref = ds.child_text("jdbc-driver").unwrap_or_default();
        let mut conn = if !url.is_empty() {
            match parse_db_uri(&url) {
                Some(c) => c,
                None => {
                    warnings.push(format!("DataGrip: skipped unsupported JDBC URL '{url}'"));
                    continue;
                }
            }
        } else if let Some(kind) = map_db_kind(&driver_ref) {
            ConnectionConfig {
                id: new_connection_id(),
                kind,
                port: kind.default_port(),
                ..ConnectionConfig::default()
            }
        } else {
            continue;
        };

        if let Some(name) = ds.attr("name").filter(|s| !s.is_empty()) {
            conn.name = name.to_string();
        }
        if let Some(group) = ds.attr("group").filter(|s| !s.is_empty()) {
            conn.group = group.to_string();
        }
        if let Some(user) = ds.child_text("user-name") {
            conn.username = user;
        }
        if ds.child_text("read-only").as_deref() == Some("true") {
            conn.read_only = true;
        }
        if let Some(ssh_node) = ds.child("ssh-properties") {
            let enabled = ssh_node.child_text("enabled").as_deref() == Some("true");
            let ssh_host = ssh_node.child_text("host").unwrap_or_default();
            if enabled && !ssh_host.is_empty() {
                let key = ssh_node.child_text("key-file").unwrap_or_default();
                conn.ssh = SshTunnelConfig {
                    enabled: true,
                    host: ssh_host,
                    port: ssh_node
                        .child_text("port")
                        .and_then(|p| p.parse().ok())
                        .unwrap_or(22),
                    username: ssh_node.child_text("username").unwrap_or_default(),
                    auth_method: if !key.is_empty() {
                        SshAuthMethod::PrivateKey
                    } else {
                        SshAuthMethod::Password
                    },
                    private_key_path: key,
                    ..SshTunnelConfig::default()
                };
            }
        }
        out.push(conn);
    }
    if !out.is_empty() {
        warnings.push("DataGrip XML does not export passwords; enter passwords after import".into());
    }
    out
}

fn parse_tableplus_plist(nodes: &[XmlNode], warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for dict in find_elements(nodes, "dict") {
        let map = plist_dict_to_map(dict);
        let Some(driver) = map.get("Driver") else {
            continue;
        };
        let Some(kind) = map_db_kind(driver) else {
            warnings.push(format!("TablePlus: skipped unsupported driver '{driver}'"));
            continue;
        };
        let mut conn = ConnectionConfig {
            id: new_connection_id(),
            kind,
            host: map.get("ServerAddress").cloned().unwrap_or_default(),
            port: map
                .get("ServerPort")
                .and_then(|s| s.parse().ok())
                .unwrap_or_else(|| kind.default_port()),
            database: map.get("DatabaseName").cloned().unwrap_or_default(),
            file_path: map.get("DatabasePath").cloned().unwrap_or_default(),
            username: map.get("DatabaseUser").cloned().unwrap_or_default(),
            ssl: map
                .get("TlsMode")
                .is_some_and(|m| !m.is_empty() && !m.eq_ignore_ascii_case("DISABLED")),
            ..ConnectionConfig::default()
        };
        if let Some(ssh_host) = map.get("SshAddress").filter(|s| !s.is_empty())
            && map.get("OverSSH").map(String::as_str) == Some("true")
        {
            let key = map.get("SshKeyPath").cloned().unwrap_or_default();
            conn.ssh = SshTunnelConfig {
                enabled: true,
                host: ssh_host.clone(),
                port: map.get("SshPort").and_then(|s| s.parse().ok()).unwrap_or(22),
                username: map.get("SshUser").cloned().unwrap_or_default(),
                auth_method: if !key.is_empty() {
                    SshAuthMethod::PrivateKey
                } else {
                    SshAuthMethod::Password
                },
                private_key_path: key,
                ..SshTunnelConfig::default()
            };
        }
        conn.name = map
            .get("ConnectionName")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| fallback_conn_name(&conn));
        out.push(conn);
    }
    out
}

fn plist_dict_to_map(dict: &XmlNode) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut current_key: Option<String> = None;
    for child in &dict.children {
        if child.tag == "key" {
            current_key = Some(child.text.trim().to_string());
        } else if let Some(k) = current_key.take() {
            let val = match child.tag.as_str() {
                "true" => "true".to_string(),
                "false" => "false".to_string(),
                _ => child.text.trim().to_string(),
            };
            map.insert(k, val);
        }
    }
    map
}

fn parse_navicat_ncx(nodes: &[XmlNode], warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for node in find_elements(nodes, "Connection") {
        let ctype = node.attr("ConnType").unwrap_or_default();
        let Some(kind) = map_db_kind(ctype) else {
            warnings.push(format!("Navicat: skipped unsupported ConnType '{ctype}'"));
            continue;
        };
        let db_or_file = node.attr("Database").unwrap_or_default().to_string();
        let mut conn = ConnectionConfig {
            id: new_connection_id(),
            kind,
            host: node.attr("Host").unwrap_or_default().to_string(),
            port: node
                .attr("Port")
                .and_then(|p| p.parse().ok())
                .unwrap_or_else(|| kind.default_port()),
            database: if kind == DbKind::Sqlite { String::new() } else { db_or_file.clone() },
            file_path: if kind == DbKind::Sqlite { db_or_file } else { String::new() },
            username: node.attr("UserName").unwrap_or_default().to_string(),
            ssl: node.attr("SSL").is_some_and(|s| s.eq_ignore_ascii_case("true") || s == "1"),
            ..ConnectionConfig::default()
        };
        if node.attr("SSH").is_some_and(|s| s.eq_ignore_ascii_case("true") || s == "1")
            && let Some(ssh_host) = node.attr("SSH_Host").filter(|s| !s.is_empty())
        {
            let key = node.attr("SSH_PrivateKey").unwrap_or_default().to_string();
            conn.ssh = SshTunnelConfig {
                enabled: true,
                host: ssh_host.to_string(),
                port: node.attr("SSH_Port").and_then(|p| p.parse().ok()).unwrap_or(22),
                username: node.attr("SSH_UserName").unwrap_or_default().to_string(),
                auth_method: if !key.is_empty() {
                    SshAuthMethod::PrivateKey
                } else {
                    SshAuthMethod::Password
                },
                private_key_path: key,
                ..SshTunnelConfig::default()
            };
        }
        conn.name = node
            .attr("ConnectionName")
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| fallback_conn_name(&conn));
        out.push(conn);
    }
    out
}

fn parse_mysql_workbench_xml(nodes: &[XmlNode]) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for val_node in find_elements(nodes, "value") {
        if val_node.attr("struct-name") != Some("db.mgmt.Connection") {
            continue;
        }
        let mut name = String::new();
        let mut host = String::new();
        let mut port = 3306u16;
        let mut username = String::new();
        let mut database = String::new();

        for child in &val_node.children {
            if child.tag != "value" {
                continue;
            }
            match child.attr("key") {
                Some("name") => name = child.text.trim().to_string(),
                Some("parameterValues") => {
                    for p in &child.children {
                        match p.attr("key") {
                            Some("hostName") => host = p.text.trim().to_string(),
                            Some("port") => port = p.text.trim().parse().unwrap_or(3306),
                            Some("userName") => username = p.text.trim().to_string(),
                            Some("schema") => database = p.text.trim().to_string(),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if host.is_empty() && name.is_empty() {
            continue;
        }
        out.push(ConnectionConfig {
            id: new_connection_id(),
            name: if name.is_empty() { host.clone() } else { name },
            kind: DbKind::Mysql,
            host,
            port,
            database,
            username,
            ..ConnectionConfig::default()
        });
    }
    out
}

fn parse_ssms_regsrvr(nodes: &[XmlNode]) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    for srv in find_elements(nodes, "RegisteredServer") {
        let name = srv.child_text("Name").unwrap_or_default();
        let server_name = srv.child_text("ServerName").unwrap_or_default();
        if server_name.is_empty() && name.is_empty() {
            continue;
        }
        let (host, port) = if let Some((h, p)) = server_name.split_once(',') {
            (h.trim().to_string(), p.trim().parse().unwrap_or(1433))
        } else {
            (server_name.trim().to_string(), 1433)
        };
        out.push(ConnectionConfig {
            id: new_connection_id(),
            name: if name.is_empty() { host.clone() } else { name },
            kind: DbKind::Mssql,
            host,
            port,
            ..ConnectionConfig::default()
        });
    }
    out
}

// ---------------------------------------------------------------------------
// 8. HeidiSQL (`Export settings` `.txt`)
// ---------------------------------------------------------------------------

fn parse_heidisql_txt(text: &str, warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut servers: BTreeMap<String, HashMap<String, String>> = BTreeMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split("<|||>").collect();
        if parts.len() < 3 {
            continue;
        }
        let key_path = parts[0].trim();
        let val = parts[2..].join("<|||>");
        let Some(rest) = key_path.strip_prefix("Servers\\") else {
            continue;
        };
        if let Some((srv_name, prop)) = rest.rsplit_once('\\') {
            servers
                .entry(srv_name.to_string())
                .or_default()
                .insert(prop.to_string(), val);
        }
    }

    let mut out = Vec::new();
    for (srv_name, props) in servers {
        let net_type: u32 = props
            .get("NetType")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let kind = match net_type {
            0..=2 => DbKind::Mysql,
            3..=5 => DbKind::Mssql,
            6 | 7 => DbKind::Postgres,
            8 => DbKind::Sqlite,
            _ => {
                warnings.push(format!("HeidiSQL: skipped '{srv_name}' (unsupported NetType {net_type})"));
                continue;
            }
        };
        let host = props.get("Host").cloned().unwrap_or_default();
        let port = props
            .get("Port")
            .and_then(|s| s.parse::<u16>().ok())
            .filter(|&p| p > 0)
            .unwrap_or_else(|| kind.default_port());
        let db = props
            .get("Databases")
            .and_then(|s| s.split(';').next())
            .unwrap_or_default()
            .trim()
            .to_string();
        let username = props.get("User").cloned().unwrap_or_default();
        let password = props
            .get("Password")
            .map(|p| decode_heidisql_password(p))
            .unwrap_or_default();

        let ssh_host = props.get("SSHtunnelHost").cloned().unwrap_or_default();
        let ssh = if !ssh_host.is_empty() && (net_type == 2 || net_type == 7) {
            let key = props.get("SSHtunnelKeyFile").cloned().unwrap_or_default();
            SshTunnelConfig {
                enabled: true,
                host: ssh_host,
                port: props
                    .get("SSHtunnelPort")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(22),
                username: props.get("SSHtunnelUser").cloned().unwrap_or_default(),
                auth_method: if !key.is_empty() {
                    SshAuthMethod::PrivateKey
                } else {
                    SshAuthMethod::Password
                },
                private_key_path: key,
                ..SshTunnelConfig::default()
            }
        } else {
            SshTunnelConfig::default()
        };

        out.push(ConnectionConfig {
            id: new_connection_id(),
            name: srv_name,
            kind,
            host: if kind == DbKind::Sqlite { String::new() } else { host },
            port,
            database: if kind == DbKind::Sqlite { String::new() } else { db.clone() },
            file_path: if kind == DbKind::Sqlite { db } else { String::new() },
            username,
            password,
            ssl: props.get("SSL_Active").map(String::as_str) == Some("1"),
            ssh,
            ..ConnectionConfig::default()
        });
    }
    out
}

fn decode_heidisql_password(hex_str: &str) -> String {
    let s = hex_str.trim();
    if s.len() < 3 || s.len().is_multiple_of(2) {
        return String::new();
    }
    let Some(shift_char) = s.chars().last().and_then(|c| c.to_digit(16)) else {
        return String::new();
    };
    let hex_part = &s[..s.len() - 1];
    if !hex_part.len().is_multiple_of(2) {
        return String::new();
    }
    let mut bytes = Vec::with_capacity(hex_part.len() / 2);
    for chunk in hex_part.as_bytes().chunks_exact(2) {
        let Ok(hex_byte) = std::str::from_utf8(chunk) else {
            return String::new();
        };
        let Ok(val) = u8::from_str_radix(hex_byte, 16) else {
            return String::new();
        };
        bytes.push(val.saturating_sub(shift_char as u8));
    }
    String::from_utf8(bytes).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// 9. `.env`, `docker-compose.yml`, and generic SQL/Mongo URI lists
// ---------------------------------------------------------------------------

fn parse_docker_compose(text: &str, warnings: &mut Vec<String>) -> Vec<ConnectionConfig> {
    let mut out = Vec::new();
    let mut in_services = false;
    let mut services_indent: Option<usize> = None;
    let mut current_svc: Option<String> = None;
    let mut svc_indent: Option<usize> = None;

    #[derive(Default)]
    struct SvcData {
        image: String,
        ports: Vec<u16>,
        env: HashMap<String, String>,
    }
    let mut collected: BTreeMap<String, SvcData> = BTreeMap::new();
    let mut in_ports = false;
    let mut in_env = false;

    for raw_line in text.lines() {
        let line_no_comment = raw_line.split('#').next().unwrap_or("");
        if line_no_comment.trim().is_empty() {
            continue;
        }
        let indent = line_no_comment.len() - line_no_comment.trim_start().len();
        let trimmed = line_no_comment.trim();

        if trimmed == "services:" {
            in_services = true;
            services_indent = Some(indent);
            continue;
        }
        if !in_services {
            continue;
        }
        if let Some(si) = services_indent
            && indent <= si
        {
            break;
        }

        if let Some(svc_key) = trimmed.strip_suffix(':')
            && !svc_key.contains(' ')
        {
            if svc_indent.is_none() || Some(indent) == svc_indent {
                svc_indent = Some(indent);
                current_svc = Some(svc_key.to_string());
                in_ports = false;
                in_env = false;
                continue;
            }
        }

        let Some(ref svc_name) = current_svc else {
            continue;
        };
        let entry = collected.entry(svc_name.clone()).or_default();

        if trimmed == "ports:" {
            in_ports = true;
            in_env = false;
            continue;
        }
        if trimmed == "environment:" {
            in_env = true;
            in_ports = false;
            continue;
        }
        if let Some(img) = trimmed.strip_prefix("image:") {
            in_ports = false;
            in_env = false;
            entry.image = trim_quotes(img.trim()).to_string();
            continue;
        }
        if in_ports {
            if let Some(item) = trimmed.strip_prefix('-') {
                let p = trim_quotes(item.trim());
                let p_no_proto = p.split('/').next().unwrap_or(p);
                let parts: Vec<&str> = p_no_proto.split(':').collect();
                if parts.len() >= 2
                    && let Ok(port) = parts[parts.len() - 2].trim().parse::<u16>()
                {
                    entry.ports.push(port);
                }
                continue;
            } else {
                in_ports = false;
            }
        }
        if in_env {
            let clean = trimmed.strip_prefix('-').map(str::trim).unwrap_or(trimmed);
            if let Some((k, v)) = clean.split_once('=').or_else(|| clean.split_once(':')) {
                entry
                    .env
                    .insert(k.trim().to_string(), trim_quotes(v.trim()).to_string());
                continue;
            } else {
                in_env = false;
            }
        }
    }

    for (svc_name, data) in collected {
        let img = data.image.to_ascii_lowercase();
        let kind = if img.contains("postgres") || img.contains("postgis") {
            DbKind::Postgres
        } else if img.contains("mysql") || img.contains("mariadb") {
            DbKind::Mysql
        } else if img.contains("mongo") {
            DbKind::Mongo
        } else if img.contains("mssql") || img.contains("sql-server") {
            DbKind::Mssql
        } else {
            continue;
        };

        let port = data.ports.first().copied().unwrap_or_else(|| kind.default_port());
        let (username, password, database) = match kind {
            DbKind::Postgres => (
                data.env
                    .get("POSTGRES_USER")
                    .cloned()
                    .unwrap_or_else(|| "postgres".into()),
                data.env.get("POSTGRES_PASSWORD").cloned().unwrap_or_default(),
                data.env
                    .get("POSTGRES_DB")
                    .cloned()
                    .unwrap_or_else(|| "postgres".into()),
            ),
            DbKind::Mysql => (
                data.env
                    .get("MYSQL_USER")
                    .or_else(|| data.env.get("MARIADB_USER"))
                    .cloned()
                    .unwrap_or_else(|| "root".into()),
                data.env
                    .get("MYSQL_PASSWORD")
                    .or_else(|| data.env.get("MYSQL_ROOT_PASSWORD"))
                    .or_else(|| data.env.get("MARIADB_PASSWORD"))
                    .cloned()
                    .unwrap_or_default(),
                data.env
                    .get("MYSQL_DATABASE")
                    .or_else(|| data.env.get("MARIADB_DATABASE"))
                    .cloned()
                    .unwrap_or_default(),
            ),
            DbKind::Mongo => (
                data.env
                    .get("MONGO_INITDB_ROOT_USERNAME")
                    .cloned()
                    .unwrap_or_default(),
                data.env
                    .get("MONGO_INITDB_ROOT_PASSWORD")
                    .cloned()
                    .unwrap_or_default(),
                data.env
                    .get("MONGO_INITDB_DATABASE")
                    .cloned()
                    .unwrap_or_default(),
            ),
            DbKind::Mssql => (
                "sa".into(),
                data.env
                    .get("SA_PASSWORD")
                    .or_else(|| data.env.get("MSSQL_SA_PASSWORD"))
                    .cloned()
                    .unwrap_or_default(),
                String::new(),
            ),
            DbKind::Sqlite => continue,
        };

        out.push(ConnectionConfig {
            id: new_connection_id(),
            name: svc_name,
            kind,
            host: "127.0.0.1".into(),
            port,
            database,
            username,
            password,
            ..ConnectionConfig::default()
        });
    }

    if out.is_empty() {
        warnings.push("No supported database services found in docker-compose file".into());
    }
    out
}

fn parse_env_or_uri_list(text: &str) -> (Vec<ConnectionConfig>, bool) {
    let mut connections = Vec::new();
    let mut is_env = false;
    let mut pending_name: Option<String> = None;

    for raw_line in text.lines() {
        let l = raw_line.trim();
        if l.is_empty() {
            continue;
        }
        if let Some(comment) = l.strip_prefix("//").or_else(|| l.strip_prefix('#')) {
            pending_name = Some(comment.trim().to_string());
            continue;
        }

        // Check `.env` `KEY=VALUE`
        if let Some((key, val)) = l.split_once('=')
            && !key.contains("://")
            && key
                .trim()
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            let clean_val = trim_quotes(val.trim());
            if let Some(mut conn) = parse_db_uri(clean_val) {
                is_env = true;
                conn.name = key.trim().to_string();
                connections.push(conn);
                pending_name = None;
                continue;
            }
        }

        // Check bare URI line
        if let Some(mut conn) = parse_db_uri(l) {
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

    (connections, is_env)
}

// ---------------------------------------------------------------------------
// Shared URI & Engine Mapping Helpers
// ---------------------------------------------------------------------------

pub(crate) fn parse_db_uri(raw_uri: &str) -> Option<ConnectionConfig> {
    let uri = raw_uri.trim().strip_prefix("jdbc:").unwrap_or(raw_uri.trim());
    if let Some(sqlite_path) = uri
        .strip_prefix("sqlite:")
        .filter(|rest| !rest.starts_with("//"))
    {
        let path = sqlite_path.split('?').next().unwrap_or(sqlite_path).to_string();
        return Some(ConnectionConfig {
            id: new_connection_id(),
            name: std::path::Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("SQLite")
                .to_string(),
            kind: DbKind::Sqlite,
            file_path: path,
            ..ConnectionConfig::default()
        });
    }
    let (scheme, rest) = uri.split_once("://")?;
    let lower_scheme = scheme.to_ascii_lowercase();

    let (kind, ssl) = match lower_scheme.as_str() {
        "mongodb" => (DbKind::Mongo, false),
        "mongodb+srv" => (DbKind::Mongo, true),
        "postgres" | "postgresql" => (DbKind::Postgres, false),
        "mysql" | "mariadb" => (DbKind::Mysql, false),
        "sqlserver" | "mssql" => (DbKind::Mssql, false),
        "sqlite" | "sqlite3" => (DbKind::Sqlite, false),
        _ => return None,
    };

    if kind == DbKind::Sqlite {
        let path = rest.split('?').next().unwrap_or(rest).to_string();
        return Some(ConnectionConfig {
            id: new_connection_id(),
            name: std::path::Path::new(&path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("SQLite")
                .to_string(),
            kind,
            file_path: path,
            ..ConnectionConfig::default()
        });
    }

    // Handle JDBC sqlserver semicolon properties (`localhost:1433;databaseName=db`)
    let (authority_and_path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (authority_part, semi_props) = if kind == DbKind::Mssql {
        authority_and_path
            .split_once(';')
            .unwrap_or((authority_and_path, ""))
    } else {
        (authority_and_path, "")
    };

    let (authority, db_path) = authority_part.split_once('/').unwrap_or((authority_part, ""));
    let mut database = db_path.to_string();
    for prop in semi_props.split(';') {
        if let Some((k, v)) = prop.split_once('=')
            && (k.eq_ignore_ascii_case("databaseName") || k.eq_ignore_ascii_case("database"))
        {
            database = v.to_string();
        }
    }

    let mut username = String::new();
    let mut password = String::new();
    let host_part = if let Some((creds, hosts)) = authority.rsplit_once('@') {
        if let Some((u, p)) = creds.split_once(':') {
            username = u.to_string();
            password = p.to_string();
        } else {
            username = creds.to_string();
        }
        hosts
    } else {
        authority
    };

    let first_host = host_part.split(',').next().unwrap_or(host_part);
    let (host, port) = split_host_port(first_host, kind.default_port());

    let query_ssl = query.contains("ssl=true")
        || query.contains("tls=true")
        || query.contains("sslmode=require")
        || query.contains("sslmode=verify");

    Some(ConnectionConfig {
        id: new_connection_id(),
        name: if host.is_empty() {
            kind.label().to_string()
        } else {
            host.clone()
        },
        kind,
        host,
        port,
        database,
        username,
        password,
        ssl: ssl || query_ssl,
        ..ConnectionConfig::default()
    })
}

fn map_db_kind(raw: &str) -> Option<DbKind> {
    let s = raw.trim().to_ascii_lowercase();
    if s.contains("postgres") || s == "pgsql" || s == "pg" || s == "cockroach" || s == "redshift" {
        Some(DbKind::Postgres)
    } else if s.contains("mysql") || s.contains("mariadb") {
        Some(DbKind::Mysql)
    } else if s.contains("mssql") || s.contains("sqlserver") || s.contains("sql server") {
        Some(DbKind::Mssql)
    } else if s.contains("sqlite") {
        Some(DbKind::Sqlite)
    } else if s.contains("mongo") {
        Some(DbKind::Mongo)
    } else {
        None
    }
}

fn split_host_port(s: &str, default_port: u16) -> (String, u16) {
    if let Some((h, p)) = s.rsplit_once(':')
        && let Ok(port) = p.parse::<u16>()
    {
        return (h.to_string(), port);
    }
    (s.to_string(), default_port)
}

fn fallback_conn_name(conn: &ConnectionConfig) -> String {
    if !conn.host.is_empty() {
        conn.host.clone()
    } else if !conn.file_path.is_empty() {
        std::path::Path::new(&conn.file_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("SQLite")
            .to_string()
    } else {
        conn.kind.label().to_string()
    }
}

fn trim_quotes(s: &str) -> &str {
    let b = s.as_bytes();
    if b.len() >= 2 && ((b[0] == b'"' && b[b.len() - 1] == b'"') || (b[0] == b'\'' && b[b.len() - 1] == b'\'')) {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency XML tree parser
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct XmlNode {
    tag: String,
    attrs: HashMap<String, String>,
    text: String,
    children: Vec<XmlNode>,
}

impl XmlNode {
    fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.get(key).map(String::as_str)
    }

    fn child(&self, name: &str) -> Option<&XmlNode> {
        self.children.iter().find(|c| strip_ns(&c.tag) == name)
    }

    fn child_text(&self, name: &str) -> Option<String> {
        self.child(name)
            .map(|c| c.text.trim().to_string())
            .filter(|s| !s.is_empty())
    }
}

fn strip_ns(tag: &str) -> &str {
    tag.split_once(':').map(|(_, local)| local).unwrap_or(tag)
}

fn find_elements<'a>(nodes: &'a [XmlNode], local_name: &'a str) -> Box<dyn Iterator<Item = &'a XmlNode> + 'a> {
    let mut acc = Vec::new();
    collect_elements(nodes, local_name, &mut acc);
    Box::new(acc.into_iter())
}

fn collect_elements<'a>(nodes: &'a [XmlNode], local_name: &str, out: &mut Vec<&'a XmlNode>) {
    for n in nodes {
        if strip_ns(&n.tag) == local_name {
            out.push(n);
        }
        collect_elements(&n.children, local_name, out);
    }
}

fn parse_xml_nodes(input: &str) -> Vec<XmlNode> {
    let mut stack: Vec<XmlNode> = vec![XmlNode::default()];
    let bytes = input.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'<' {
            // Skip comments, processing instructions, DOCTYPE
            if input[i..].starts_with("<!--") {
                if let Some(end) = input[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                }
                break;
            }
            if input[i..].starts_with("<?") {
                if let Some(end) = input[i + 2..].find("?>") {
                    i += 2 + end + 2;
                    continue;
                }
                break;
            }
            if input[i..].starts_with("<![CDATA[") {
                if let Some(end) = input[i + 9..].find("]]>") {
                    if let Some(top) = stack.last_mut() {
                        top.text.push_str(&input[i + 9..i + 9 + end]);
                    }
                    i += 9 + end + 3;
                    continue;
                }
                break;
            }
            if input[i..].starts_with("<!") {
                if let Some(end) = input[i + 2..].find('>') {
                    i += 2 + end + 1;
                    continue;
                }
                break;
            }

            let Some(gt_rel) = input[i + 1..].find('>') else {
                break;
            };
            let tag_content = input[i + 1..i + 1 + gt_rel].trim();
            i += 1 + gt_rel + 1;

            if tag_content.starts_with('/') {
                if stack.len() > 1 {
                    let top = stack.pop().unwrap();
                    stack.last_mut().unwrap().children.push(top);
                }
            } else {
                let self_closing = tag_content.ends_with('/');
                let inner = tag_content.strip_suffix('/').unwrap_or(tag_content).trim();
                let (tag_name, attr_str) = match inner.find(char::is_whitespace) {
                    Some(pos) => (&inner[..pos], inner[pos..].trim()),
                    None => (inner, ""),
                };
                let node = XmlNode {
                    tag: tag_name.to_string(),
                    attrs: parse_xml_attrs(attr_str),
                    text: String::new(),
                    children: Vec::new(),
                };
                if self_closing {
                    stack.last_mut().unwrap().children.push(node);
                } else {
                    stack.push(node);
                }
            }
        } else {
            let next_lt = input[i..].find('<').map(|p| i + p).unwrap_or(bytes.len());
            let txt = unescape_xml(&input[i..next_lt]);
            if !txt.trim().is_empty()
                && let Some(top) = stack.last_mut()
            {
                top.text.push_str(&txt);
            }
            i = next_lt;
        }
    }

    while stack.len() > 1 {
        let top = stack.pop().unwrap();
        stack.last_mut().unwrap().children.push(top);
    }
    stack.pop().map(|r| r.children).unwrap_or_default()
}

fn parse_xml_attrs(s: &str) -> HashMap<String, String> {
    let mut attrs = HashMap::new();
    let mut rest = s.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else {
            break;
        };
        let key = rest[..eq].trim();
        rest = rest[eq + 1..].trim_start();
        let quote = rest.chars().next();
        if quote == Some('"') || quote == Some('\'') {
            let q = quote.unwrap();
            rest = &rest[1..];
            if let Some(end) = rest.find(q) {
                attrs.insert(key.to_string(), unescape_xml(&rest[..end]));
                rest = rest[end + 1..].trim_start();
            } else {
                break;
            }
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            attrs.insert(key.to_string(), unescape_xml(&rest[..end]));
            rest = rest[end..].trim_start();
        }
    }
    attrs
}

fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn is_beekeeper_item(item: &Value) -> bool {
    item.get("connectionType")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.eq_ignore_ascii_case("Direct"))
        || item.get("defaultDatabase").is_some()
}

/// Strip `//` line comments, `/* */` block comments, and trailing commas for JSONC (e.g. VS Code `settings.json`).
pub(crate) fn strip_jsonc(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut i = 0;
    let mut in_str = false;
    let mut escape = false;

    while i < n {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            i += 1;
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '/' {
            i += 2;
            while i < n && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && chars[i + 1] == '*' {
            i += 2;
            while i + 1 < n && !(chars[i] == '*' && chars[i + 1] == '/') {
                i += 1;
            }
            i = (i + 2).min(n);
            continue;
        }
        out.push(c);
        i += 1;
    }

    // Remove trailing commas before `}` or `]`
    let mut cleaned = String::with_capacity(out.len());
    let oc: Vec<char> = out.chars().collect();
    let m = oc.len();
    let mut j = 0;
    in_str = false;
    escape = false;
    while j < m {
        let c = oc[j];
        if in_str {
            cleaned.push(c);
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if c == '"' {
            in_str = true;
            cleaned.push(c);
            j += 1;
            continue;
        }
        if c == ',' {
            let mut k = j + 1;
            while k < m && oc[k].is_whitespace() {
                k += 1;
            }
            if k < m && (oc[k] == '}' || oc[k] == ']') {
                j += 1;
                continue;
            }
        }
        cleaned.push(c);
        j += 1;
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use crate::conn_transfer::{ImportFormat, import_connections_bytes};
    use crate::model::DbKind;

    #[test]
    fn import_dbeaver_json() {
        let json = r#"{
            "connections": {
                "pg-1": {
                    "provider": "postgresql",
                    "driver": "postgres-jdbc",
                    "name": "Prod Postgres",
                    "folder": "Production",
                    "read-only": true,
                    "configuration": {
                        "host": "pg.example.com",
                        "port": "5432",
                        "database": "analytics",
                        "user": "readonly",
                        "handlers": {
                            "ssh_tunnel": {
                                "enabled": true,
                                "properties": { "host": "bastion.example.com", "port": 2222, "user": "ops" }
                            }
                        }
                    }
                }
            }
        }"#;
        let bundle = import_connections_bytes(json.as_bytes(), None).unwrap();
        assert_eq!(bundle.source_format, ImportFormat::DBeaverJson);
        assert_eq!(bundle.connections.len(), 1);
        let c = &bundle.connections[0];
        assert_eq!(c.name, "Prod Postgres");
        assert_eq!(c.kind, DbKind::Postgres);
        assert_eq!(c.host, "pg.example.com");
        assert_eq!(c.port, 5432);
        assert_eq!(c.database, "analytics");
        assert_eq!(c.group, "Production");
        assert!(c.read_only);
        assert!(c.ssh.enabled);
        assert_eq!(c.ssh.port, 2222);
    }

    #[test]
    fn import_datagrip_xml() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <project version="4">
          <component name="DataSourceManagerImpl">
            <data-source source="LOCAL" name="Core MySQL" group="Backend" uuid="123">
              <jdbc-driver>com.mysql.cj.jdbc.Driver</jdbc-driver>
              <jdbc-url>jdbc:mysql://db.internal:3307/orders?ssl=true</jdbc-url>
              <user-name>app_user</user-name>
              <read-only>true</read-only>
            </data-source>
          </component>
        </project>"#;
        let bundle = import_connections_bytes(xml.as_bytes(), None).unwrap();
        assert_eq!(bundle.source_format, ImportFormat::DataGripXml);
        assert_eq!(bundle.connections.len(), 1);
        let c = &bundle.connections[0];
        assert_eq!(c.name, "Core MySQL");
        assert_eq!(c.group, "Backend");
        assert_eq!(c.kind, DbKind::Mysql);
        assert_eq!(c.host, "db.internal");
        assert_eq!(c.port, 3307);
        assert_eq!(c.database, "orders");
        assert_eq!(c.username, "app_user");
        assert!(c.ssl);
        assert!(c.read_only);
    }

    #[test]
    fn import_pgadmin_servers_json() {
        let json = r#"{
            "Servers": {
                "1": {
                    "Name": "Staging PG",
                    "Group": "Staging",
                    "Host": "10.0.0.12",
                    "Port": 5432,
                    "MaintenanceDB": "app_db",
                    "Username": "pgadmin",
                    "SSLMode": "require"
                }
            }
        }"#;
        let bundle = import_connections_bytes(json.as_bytes(), None).unwrap();
        assert_eq!(bundle.source_format, ImportFormat::PgAdminJson);
        assert_eq!(bundle.connections.len(), 1);
        assert_eq!(bundle.connections[0].name, "Staging PG");
        assert_eq!(bundle.connections[0].group, "Staging");
        assert!(bundle.connections[0].ssl);
    }

    #[test]
    fn import_mongo_compass_json() {
        let json = r#"{
            "type": "Compass Connections",
            "connections": [
                {
                    "_id": "abc",
                    "connectionInfo": {
                        "connectionString": "mongodb+srv://admin:secret@cluster0.mongodb.net/shop",
                        "favorite": { "name": "Atlas Shop" }
                    }
                }
            ]
        }"#;
        let bundle = import_connections_bytes(json.as_bytes(), None).unwrap();
        assert_eq!(bundle.source_format, ImportFormat::MongoCompassJson);
        assert_eq!(bundle.connections.len(), 1);
        let c = &bundle.connections[0];
        assert_eq!(c.name, "Atlas Shop");
        assert_eq!(c.kind, DbKind::Mongo);
        assert_eq!(c.database, "shop");
        assert_eq!(c.username, "admin");
        assert_eq!(c.password, "secret");
        assert!(c.ssl);
    }

    #[test]
    fn import_beekeeper_and_vscode_and_tableplus() {
        let bk = r#"[{
            "name": "Local BK",
            "connectionType": "postgresql",
            "host": "localhost",
            "port": 5432,
            "defaultDatabase": "dev",
            "username": "postgres",
            "password": "pw"
        }]"#;
        let b1 = import_connections_bytes(bk.as_bytes(), None).unwrap();
        assert_eq!(b1.source_format, ImportFormat::BeekeeperJson);
        assert_eq!(b1.connections[0].kind, DbKind::Postgres);

        let vscode = r#"{
            "datasource.connections": [{
                "providerName": "MSSQL",
                "options": { "connectionName": "ADS SQL", "server": "127.0.0.1,1433", "database": "master", "user": "sa" }
            }],
            "sqltools.connections": [{
                "name": "SQLTools PG",
                "driver": "PostgreSQL",
                "server": "localhost",
                "port": 5432,
                "database": "app",
                "username": "dev"
            }]
        }"#;
        let b2 = import_connections_bytes(vscode.as_bytes(), None).unwrap();
        assert_eq!(b2.source_format, ImportFormat::VsCodeSettingsJson);
        assert_eq!(b2.connections.len(), 2);

        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
        <plist version="1.0"><array><dict>
            <key>ConnectionName</key><string>TP Maria</string>
            <key>Driver</key><string>MySQL</string>
            <key>ServerAddress</key><string>127.0.0.1</string>
            <key>ServerPort</key><string>3306</string>
            <key>DatabaseName</key><string>shop</string>
            <key>DatabaseUser</key><string>root</string>
        </dict></array></plist>"#;
        let b3 = import_connections_bytes(plist.as_bytes(), None).unwrap();
        assert_eq!(b3.source_format, ImportFormat::TablePlusPlist);
        assert_eq!(b3.connections[0].name, "TP Maria");
    }

    #[test]
    fn import_heidisql_navicat_workbench_ssms() {
        // HeidiSQL: password "abc" with shift 1 -> hex bytes 62 63 64 + '1' -> "6263641"
        let heidi = "Servers\\LocalMySQL\\Host<|||>1<|||>127.0.0.1\n\
                     Servers\\LocalMySQL\\Port<|||>1<|||>3306\n\
                     Servers\\LocalMySQL\\User<|||>1<|||>root\n\
                     Servers\\LocalMySQL\\Password<|||>1<|||>6263641\n\
                     Servers\\LocalMySQL\\NetType<|||>3<|||>0\n\
                     Servers\\LocalMySQL\\Databases<|||>1<|||>mydb;test\n";
        let bh = import_connections_bytes(heidi.as_bytes(), None).unwrap();
        assert_eq!(bh.source_format, ImportFormat::HeidiSqlTxt);
        assert_eq!(bh.connections[0].password, "abc");
        assert_eq!(bh.connections[0].database, "mydb");

        let ncx = r#"<Connections Ver="1.1">
            <Connection ConnectionName="NavPG" ConnType="PGSQL" Host="db.local" Port="5432" Database="app" UserName="pg" SSL="true" />
        </Connections>"#;
        let bn = import_connections_bytes(ncx.as_bytes(), None).unwrap();
        assert_eq!(bn.source_format, ImportFormat::NavicatNcx);
        assert_eq!(bn.connections[0].kind, DbKind::Postgres);
        assert!(bn.connections[0].ssl);

        let wb = r#"<data><value type="list" content-type="object" content-struct-name="db.mgmt.Connection">
            <value type="object" struct-name="db.mgmt.Connection">
                <value type="string" key="name">WB Local</value>
                <value type="dict" key="parameterValues">
                    <value type="string" key="hostName">127.0.0.1</value>
                    <value type="int" key="port">3306</value>
                    <value type="string" key="userName">root</value>
                    <value type="string" key="schema">crm</value>
                </value>
            </value>
        </value></data>"#;
        let bw = import_connections_bytes(wb.as_bytes(), None).unwrap();
        assert_eq!(bw.source_format, ImportFormat::MySqlWorkbenchXml);
        assert_eq!(bw.connections[0].database, "crm");

        let ssms = r#"<RegisteredServers:BufferData>
            <RegisteredServers:RegisteredServer>
                <RegisteredServers:Name>Prod MSSQL</RegisteredServers:Name>
                <RegisteredServers:ServerName>10.1.2.3,1433</RegisteredServers:ServerName>
            </RegisteredServers:RegisteredServer>
        </RegisteredServers:BufferData>"#;
        let bs = import_connections_bytes(ssms.as_bytes(), None).unwrap();
        assert_eq!(bs.source_format, ImportFormat::SsmsRegSrvrXml);
        assert_eq!(bs.connections[0].kind, DbKind::Mssql);
        assert_eq!(bs.connections[0].host, "10.1.2.3");
    }

    #[test]
    fn import_env_and_docker_compose() {
        let env = "DATABASE_URL=\"postgresql://app:pass@db.prod:5432/main?sslmode=require\"\n\
                   MONGO_URI=mongodb://root:pw@localhost:27017/admin\n";
        let be = import_connections_bytes(env.as_bytes(), None).unwrap();
        assert_eq!(be.source_format, ImportFormat::EnvOrComposeFile);
        assert_eq!(be.connections.len(), 2);
        assert_eq!(be.connections[0].name, "DATABASE_URL");
        assert!(be.connections[0].ssl);

        let compose = r#"
services:
  postgres:
    image: postgres:16
    ports:
      - "5433:5432"
    environment:
      POSTGRES_USER: dev
      POSTGRES_PASSWORD: secret
      POSTGRES_DB: appdb
  mongo:
    image: mongo:7
    ports:
      - "27017:27017"
"#;
        let bc = import_connections_bytes(compose.as_bytes(), None).unwrap();
        assert_eq!(bc.source_format, ImportFormat::EnvOrComposeFile);
        assert_eq!(bc.connections.len(), 2);
        assert_eq!(bc.connections[1].port, 5433);
        assert_eq!(bc.connections[1].database, "appdb");
    }

    #[test]
    fn import_edge_cases_jsonc_jdbc_sqlite_beekeeper_obj_compose_ip_port() {
        // 1. VS Code settings.json with JSONC comments & trailing commas
        let jsonc = r#"{
            // User DB settings
            "sqltools.connections": [
                {
                    "name": "JSONC PG",
                    "driver": "PostgreSQL",
                    "server": "127.0.0.1",
                    "port": 5432,
                    "database": "dev",
                },
            ],
        }"#;
        let b_jsonc = import_connections_bytes(jsonc.as_bytes(), None).unwrap();
        assert_eq!(b_jsonc.source_format, ImportFormat::VsCodeSettingsJson);
        assert_eq!(b_jsonc.connections[0].name, "JSONC PG");

        // 2. DataGrip jdbc:sqlite:C:/data/app.sqlite (no ://)
        let dg_sqlite = r#"<dataSources><data-source name="Local SQLite">
            <jdbc-url>jdbc:sqlite:C:/data/app.sqlite</jdbc-url>
        </data-source></dataSources>"#;
        let b_dg = import_connections_bytes(dg_sqlite.as_bytes(), None).unwrap();
        assert_eq!(b_dg.source_format, ImportFormat::DataGripXml);
        assert_eq!(b_dg.connections[0].kind, DbKind::Sqlite);
        assert_eq!(b_dg.connections[0].file_path, "C:/data/app.sqlite");

        // 3. Beekeeper wrapped in { "connections": [...] }
        let bk_obj = r#"{ "connections": [{ "name": "BK Wrapped", "connectionType": "mysql", "host": "db", "port": 3306, "defaultDatabase": "app" }] }"#;
        let b_bk = import_connections_bytes(bk_obj.as_bytes(), None).unwrap();
        assert_eq!(b_bk.source_format, ImportFormat::BeekeeperJson);
        assert_eq!(b_bk.connections[0].kind, DbKind::Mysql);

        // 4. docker-compose with 127.0.0.1:5433:5432/tcp
        let compose = "services:\n  db:\n    image: postgres:16\n    ports:\n      - \"127.0.0.1:5433:5432/tcp\"\n";
        let b_cmp = import_connections_bytes(compose.as_bytes(), None).unwrap();
        assert_eq!(b_cmp.connections[0].port, 5433);
    }
}
