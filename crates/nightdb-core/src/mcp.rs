//! Core MCP (Model Context Protocol) models, approval policies, read-only validation,
//! and JSON-RPC 2.0 protocol helpers.

use rust_i18n::t;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::model::{CellValue, ConnectionConfig, DbKind, QueryResult};
use crate::sql::split_statements;
use crate::write_guard::{ScriptAccess, classify_script, is_mongo_javascript};

/// Security policy governing which MCP operations require human approval.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpApprovalPolicy {
    /// Human must approve both server discovery and every query execution.
    #[default]
    #[serde(alias = "DbOnly")]
    RequireAll,
    /// Pure read-only queries (single SELECT / Mongo read) run automatically;
    /// writes, DDL, and multi-statement scripts require human approval.
    AutoApproveReadOnly,
    /// Autonomous mode: all discovery and queries execute immediately without confirmation.
    AutoApprove,
}

impl McpApprovalPolicy {
    pub const ALL: [McpApprovalPolicy; 3] = [
        McpApprovalPolicy::RequireAll,
        McpApprovalPolicy::AutoApproveReadOnly,
        McpApprovalPolicy::AutoApprove,
    ];

    pub fn label(self) -> String {
        match self {
            McpApprovalPolicy::RequireAll => t!("mcp.policy.require_all_label").into_owned(),
            McpApprovalPolicy::AutoApproveReadOnly => t!("mcp.policy.auto_read_label").into_owned(),
            McpApprovalPolicy::AutoApprove => t!("mcp.policy.auto_all_label").into_owned(),
        }
    }

    pub fn short_tag(self) -> String {
        match self {
            McpApprovalPolicy::RequireAll => t!("mcp.policy.require_all_tag").into_owned(),
            McpApprovalPolicy::AutoApproveReadOnly => t!("mcp.policy.auto_read_tag").into_owned(),
            McpApprovalPolicy::AutoApprove => t!("mcp.policy.auto_all_tag").into_owned(),
        }
    }

    pub fn description(self) -> String {
        match self {
            McpApprovalPolicy::RequireAll => t!("mcp.policy.require_all_desc").into_owned(),
            McpApprovalPolicy::AutoApproveReadOnly => t!("mcp.policy.auto_read_desc").into_owned(),
            McpApprovalPolicy::AutoApprove => t!("mcp.policy.auto_all_desc").into_owned(),
        }
    }

    pub fn db_rule_text(self) -> String {
        match self {
            McpApprovalPolicy::RequireAll => t!("mcp.policy.require_all_db_rule").into_owned(),
            McpApprovalPolicy::AutoApproveReadOnly => t!("mcp.policy.auto_read_db_rule").into_owned(),
            McpApprovalPolicy::AutoApprove => t!("mcp.policy.auto_all_db_rule").into_owned(),
        }
    }

    pub fn discovery_rule_text(self) -> String {
        match self {
            McpApprovalPolicy::RequireAll => t!("mcp.policy.discovery_confirm").into_owned(),
            McpApprovalPolicy::AutoApproveReadOnly | McpApprovalPolicy::AutoApprove => {
                t!("mcp.policy.discovery_auto").into_owned()
            }
        }
    }
}

/// Information about the MCP client making a request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpCallerInfo {
    pub client_name: String,
    pub client_version: Option<String>,
    pub user_agent: Option<String>,
    pub ip_address: Option<String>,
    pub session_id: Option<String>,
}

impl Default for McpCallerInfo {
    fn default() -> Self {
        Self {
            client_name: "AI Agent".to_string(),
            client_version: None,
            user_agent: None,
            ip_address: None,
            session_id: None,
        }
    }
}

impl McpCallerInfo {
    pub fn display_name(&self) -> String {
        match (&self.client_name, &self.client_version) {
            (name, Some(ver)) if !name.trim().is_empty() && !ver.trim().is_empty() => {
                format!("{name} {ver}")
            }
            (name, _) if !name.trim().is_empty() => name.clone(),
            _ => match &self.ip_address {
                Some(ip) if !ip.trim().is_empty() => format!("Agent ({ip})"),
                _ => "AI Agent".to_string(),
            },
        }
    }

    pub fn from_http_headers(
        ip: Option<String>,
        custom_client: Option<&str>,
        user_agent: Option<&str>,
    ) -> Self {
        let mut info = Self {
            ip_address: ip.map(|s| if s == "::1" { "127.0.0.1".into() } else { s }),
            user_agent: user_agent.map(str::to_string),
            ..Default::default()
        };

        if let Some(custom) = custom_client.map(str::trim).filter(|s| !s.is_empty()) {
            info.client_name = custom.to_string();
            return info;
        }

        if let Some(ua) = user_agent.map(str::trim).filter(|s| !s.is_empty()) {
            let lower = ua.to_ascii_lowercase();
            info.client_name = if lower.contains("cursor") {
                "Cursor".into()
            } else if lower.contains("claude") {
                "Claude Desktop".into()
            } else if lower.contains("antigravity") {
                "Antigravity".into()
            } else if lower.contains("cline") {
                "Cline".into()
            } else if lower.contains("roo") {
                "Roo Code".into()
            } else if lower.contains("python") {
                "Python MCP Client".into()
            } else if lower.contains("curl") {
                "cURL Terminal".into()
            } else if lower.contains("postman") {
                "Postman".into()
            } else {
                ua.split(&[' ', '/'][..])
                    .find(|p| !p.is_empty())
                    .filter(|p| p.len() < 30)
                    .unwrap_or("AI Agent")
                    .to_string()
            };
        }

        info
    }
}

/// Public server metadata exposed to AI agents via `get_available_servers` (no credentials).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerInfo {
    pub server_id: String,
    pub name: String,
    pub engine: String,
    pub default_database: String,
    pub environment: String,
    pub read_only: bool,
    pub databases: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub databases_note: Option<String>,
}

impl McpServerInfo {
    pub fn from_config(c: &ConnectionConfig, loaded_databases: Option<&[String]>) -> Self {
        let engine = match c.kind {
            DbKind::Sqlite => "sqlite",
            DbKind::Postgres => "postgres",
            DbKind::Mysql => "mysql",
            DbKind::Mssql => "mssql",
            DbKind::Mongo => "mongodb",
        };
        let default_db = if c.kind == DbKind::Sqlite {
            c.file_path.clone()
        } else {
            c.database.clone()
        };
        let databases = loaded_databases.map(<[String]>::to_vec).unwrap_or_default();
        let databases_note = if databases.is_empty() {
            Some("Database names not yet loaded; call list_databases(serverId) on demand.".to_string())
        } else {
            None
        };
        Self {
            server_id: c.id.clone(),
            name: c.name.clone(),
            engine: engine.to_string(),
            default_database: default_db,
            environment: c.effective_environment().to_string(),
            read_only: c.read_only,
            databases,
            databases_note,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum McpLogStatus {
    Approved,
    AutoApproved,
    Rejected,
    Stopped,
    Error,
}

impl McpLogStatus {
    pub fn label(self) -> &'static str {
        match self {
            McpLogStatus::Approved => "Approved",
            McpLogStatus::AutoApproved => "Auto-Approved",
            McpLogStatus::Rejected => "Rejected",
            McpLogStatus::Stopped => "Stopped",
            McpLogStatus::Error => "Error",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpLogEntry {
    pub id: u64,
    pub timestamp: String,
    pub caller: String,
    pub caller_ip: Option<String>,
    pub request_type: String,
    pub server_name: String,
    pub engine: String,
    pub database_name: String,
    pub query: String,
    #[serde(default)]
    pub reason: Option<String>,
    pub status: McpLogStatus,
    pub duration_ms: u64,
    pub result_preview: Option<String>,
    pub row_count: usize,
    pub error_message: Option<String>,
}

/// Strict read-only check for MCP `AutoApproveReadOnly` mode: every statement of the
/// script has to be recognised as a read, see `write_guard::classify_script`.
pub fn is_safe_read_only_for_mcp(kind: DbKind, query: &str) -> Result<(), String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Err(t!("mcp.validation.empty_query").into_owned());
    }
    match classify_script(kind, trimmed) {
        ScriptAccess::ReadOnly => Ok(()),
        ScriptAccess::Write(op) => Err(t!("mcp.validation.modifying_op", op = op).into_owned()),
        ScriptAccess::Unknown(what) => {
            Err(t!("mcp.verdict.unknown", what = what).into_owned())
        }
    }
}

/// Whether `query` may run without a human looking at it.
pub fn mcp_auto_approves(policy: McpApprovalPolicy, kind: DbKind, query: &str) -> bool {
    // Mongo JavaScript can reach the whole computer: no policy runs it unattended.
    if kind == DbKind::Mongo && is_mongo_javascript(query) {
        return false;
    }
    match policy {
        McpApprovalPolicy::AutoApprove => true,
        McpApprovalPolicy::AutoApproveReadOnly => is_safe_read_only_for_mcp(kind, query).is_ok(),
        McpApprovalPolicy::RequireAll => false,
    }
}

/// On a read-only connection only a provable read passes. Returns what stands in the way.
pub fn mcp_read_only_violation(kind: DbKind, query: &str) -> Option<String> {
    match classify_script(kind, query) {
        ScriptAccess::ReadOnly => None,
        ScriptAccess::Write(what) | ScriptAccess::Unknown(what) => Some(what),
    }
}

/// Whether the database itself should be told to refuse writes: always on a read-only
/// connection, and for reads unless the policy allows everything anyway.
pub fn mcp_runs_read_only(
    policy: McpApprovalPolicy,
    read_only_connection: bool,
    kind: DbKind,
    query: &str,
) -> bool {
    read_only_connection
        || (policy != McpApprovalPolicy::AutoApprove
            && classify_script(kind, query) == ScriptAccess::ReadOnly)
}

/// Accept a request only from a local, non-web caller that knows the access token.
pub fn authorize_mcp_request(
    token: &str,
    host: Option<&str>,
    origin: Option<&str>,
    authorization: Option<&str>,
    query_string: &str,
) -> Result<(), (&'static str, &'static str)> {
    fn is_local(authority: &str) -> bool {
        let name = match authority.rsplit_once(':') {
            Some((name, port)) if port.parse::<u16>().is_ok() => name,
            _ => authority,
        };
        name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "[::1]"
    }

    // A foreign `Host` means DNS rebinding, a foreign `Origin` a web page in a browser.
    if host.is_some_and(|h| !is_local(h)) {
        return Err(("403 Forbidden", "Host not allowed."));
    }
    if origin.is_some_and(|o| {
        !o.strip_prefix("http://")
            .or_else(|| o.strip_prefix("https://"))
            .is_some_and(is_local)
    }) {
        return Err(("403 Forbidden", "Origin not allowed."));
    }
    let bearer = authorization.and_then(|a| a.strip_prefix("Bearer "));
    let from_url = query_string
        .split('&')
        .find_map(|pair| pair.strip_prefix("token="));
    if token.is_empty() || (bearer != Some(token) && from_url != Some(token)) {
        return Err((
            "401 Unauthorized",
            "Missing or wrong access token. Copy the MCP config from NightDB again.",
        ));
    }
    Ok(())
}

/// Heuristic warning for the approval UI when a query is destructive or lacks a WHERE clause.
pub fn dangerous_query_warning(kind: DbKind, query: &str) -> Option<String> {
    if kind == DbKind::Mongo {
        if is_mongo_javascript(query) {
            return Some(t!("mcp.warning.mongo_javascript").into_owned());
        }
        let lower = query.to_ascii_lowercase();
        if lower.contains(".dropdatabase(") || lower.contains(".drop(") {
            return Some(t!("mcp.warning.mongo_drop").into_owned());
        }
        if lower.contains(".deletemany({})") || lower.contains(".deletemany({ })") {
            return Some(t!("mcp.warning.mongo_delete_all").into_owned());
        }
        return None;
    }

    let upper = query.to_ascii_uppercase();
    if upper.contains("DROP TABLE") || upper.contains("DROP DATABASE") || upper.contains("TRUNCATE") {
        return Some(t!("mcp.warning.destructive_ddl").into_owned());
    }
    for range in split_statements(query, kind) {
        let stmt = query[range].trim();
        let u = stmt.to_ascii_uppercase();
        if (u.starts_with("DELETE ") || u.starts_with("UPDATE ")) && !u.contains(" WHERE ") {
            return Some(t!("mcp.warning.delete_update_no_where").into_owned());
        }
    }
    None
}

/// Convert a `CellValue` to `serde_json::Value` for MCP JSON responses.
pub fn cell_to_json(v: &CellValue) -> Value {
    match v {
        CellValue::Null => Value::Null,
        CellValue::Bool(b) => Value::Bool(*b),
        CellValue::Int(i) => json!(*i),
        CellValue::Float(f) => serde_json::Number::from_f64(*f)
            .map(Value::Number)
            .unwrap_or_else(|| Value::String(f.to_string())),
        CellValue::Text(s) => Value::String(s.clone()),
        CellValue::Bytes(b) => Value::String(format!("0x{}", hex::encode(b))),
    }
}

/// Format `Vec<QueryResult>` into compact JSON matching AZURKO's MCP output, capped at `max_rows`.
pub fn format_query_results_json(
    results: &[QueryResult],
    max_rows: usize,
) -> (String, usize, bool) {
    let mut total_rows = 0usize;
    let mut truncated = false;
    let mut sets = Vec::with_capacity(results.len());

    for qr in results {
        if let Some(ref mongo_res) = qr.mongo {
            if mongo_res.is_explain && mongo_res.docs.is_empty() {
                if let Some(ref ej) = mongo_res.explain_json {
                    if let Ok(val) = serde_json::from_str::<Value>(ej) {
                        sets.push(val);
                        continue;
                    }
                }
            }
            if mongo_res.docs.is_empty() && !qr.console_logs.is_empty() {
                sets.push(json!({ "consoleLogs": qr.console_logs }));
                continue;
            }
            let mut rows_json = Vec::new();
            for doc in &mongo_res.docs {
                total_rows += 1;
                if total_rows > max_rows {
                    truncated = true;
                    break;
                }
                rows_json.push(doc.to_json_value());
            }
            sets.push(Value::Array(rows_json));
            continue;
        }
        if qr.columns.is_empty() && qr.affected_rows.is_some() {
            sets.push(json!({
                "affectedRows": qr.affected_rows.unwrap_or(0),
                "message": "Command completed successfully."
            }));
            continue;
        }
        if qr.columns.is_empty() && qr.rows.is_empty() && !qr.console_logs.is_empty() {
            sets.push(json!({ "consoleLogs": qr.console_logs }));
            continue;
        }
        let mut rows_json = Vec::new();
        for row in &qr.rows {
            total_rows += 1;
            if total_rows > max_rows {
                truncated = true;
                break;
            }
            let mut obj = serde_json::Map::new();
            for (idx, col) in qr.columns.iter().enumerate() {
                let key = if obj.contains_key(&col.name) {
                    format!("{}_{idx}", col.name)
                } else {
                    col.name.clone()
                };
                let val = row.get(idx).map(cell_to_json).unwrap_or(Value::Null);
                obj.insert(key, val);
            }
            rows_json.push(Value::Object(obj));
        }
        sets.push(Value::Array(rows_json));
    }

    let payload = if truncated {
        json!({
            "truncated": true,
            "maxRows": max_rows,
            "results": if sets.len() == 1 { sets.into_iter().next().unwrap_or(Value::Array(vec![])) } else { Value::Array(sets) }
        })
    } else if sets.is_empty() {
        json!({ "message": "Command completed successfully." })
    } else if sets.len() == 1 {
        sets.into_iter().next().unwrap_or(Value::Array(vec![]))
    } else {
        Value::Array(sets)
    };

    let json_text = serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "[]".to_string());
    (json_text, total_rows.min(max_rows), truncated)
}

pub fn mcp_initialize_result() -> Value {
    json!({
        "protocolVersion": "2024-11-05",
        "capabilities": {
            "tools": {
                "listChanged": false
            }
        },
        "serverInfo": {
            "name": "NightDB-MCP",
            "version": env!("CARGO_PKG_VERSION")
        },
        "instructions": "This MCP server provides controlled access to database connections registered in NightDB (SQLite, PostgreSQL, MySQL, MSSQL, MongoDB). Depending on the active security policy, queries may require human interactive approval in the NightDB desktop application before execution."
    })
}

pub fn mcp_tools_list() -> Value {
    json!({
        "tools": [
            {
                "name": "get_available_servers",
                "description": "Returns all configured database connections registered in NightDB (SQLite, PostgreSQL, MySQL, MSSQL, MongoDB) along with already-loaded database names in 'databases' to avoid extra list_databases roundtrips. When 'databases' is empty for a server, 'databasesNote' indicates that database names can be fetched on demand via list_databases(serverId). Does not expose credentials.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "reason": {
                            "type": "string",
                            "description": "Brief explanation of why you need to inspect available database servers (e.g. 'Find the staging Postgres connection for order debugging'). Displayed to the human approver and recorded in the audit log."
                        }
                    },
                    "required": []
                }
            },
            {
                "name": "list_databases",
                "description": "Lists databases on a registered server on demand. Check the 'databases' field from get_available_servers first to avoid unnecessary roundtrips; call this only if 'databases' is empty or you need a fresh live list.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "serverId": {
                            "type": "string",
                            "description": "The ID or name of the target server as returned by get_available_servers."
                        },
                        "reason": {
                            "type": "string",
                            "description": "Concise human-readable reason explaining why you need to list databases on this server (e.g. 'Locate the reporting database to inspect invoice tables'). Displayed to the human approver and recorded in the audit log."
                        }
                    },
                    "required": ["serverId", "reason"]
                }
            },
            {
                "name": "list_tables",
                "description": "Lists tables, views, and collections in the target database.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "serverId": {
                            "type": "string",
                            "description": "The ID or name of the target server as returned by get_available_servers."
                        },
                        "database": {
                            "type": "string",
                            "description": "Optional database name overriding the server's default database."
                        },
                        "reason": {
                            "type": "string",
                            "description": "Concise human-readable reason explaining why you need to list tables/collections (e.g. 'Find table names and column types for user orders'). Displayed to the human approver and recorded in the audit log."
                        }
                    },
                    "required": ["serverId", "reason"]
                }
            },
            {
                "name": "execute_query",
                "description": "Executes a SQL query (SQLite, PostgreSQL, MySQL, MSSQL) or a MongoDB shell/JSON command. Executions may require human interactive approval depending on the configured security policy in NightDB.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "serverId": {
                            "type": "string",
                            "description": "The ID or name of the target server as returned by get_available_servers."
                        },
                        "query": {
                            "type": "string",
                            "description": "The SQL or MongoDB query to execute."
                        },
                        "database": {
                            "type": "string",
                            "description": "Optional database name to execute against, overriding the server's default database."
                        },
                        "reason": {
                            "type": "string",
                            "description": "Concise human-readable explanation of why you need this data or query run, referencing the user's goal (e.g. 'Check failed orders from today for ticket #123'). Displayed to the human approver and recorded in the audit log."
                        }
                    },
                    "required": ["serverId", "query", "reason"]
                }
            }
        ]
    })
}

pub fn jsonrpc_ok(id: Option<&Value>, result: Value) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id.cloned().unwrap_or(Value::Null),
        "result": result
    })
    .to_string()
}

pub fn jsonrpc_err(id: Option<&Value>, code: i64, message: &str) -> String {
    json!({
        "jsonrpc": "2.0",
        "id": id.cloned().unwrap_or(Value::Null),
        "error": {
            "code": code,
            "message": message
        }
    })
    .to_string()
}

pub fn mcp_tool_ok(id: Option<&Value>, text: &str) -> String {
    jsonrpc_ok(
        id,
        json!({
            "content": [{ "type": "text", "text": text }],
            "isError": false
        }),
    )
}

pub fn mcp_tool_err(id: Option<&Value>, error_message: &str) -> String {
    jsonrpc_ok(
        id,
        json!({
            "isError": true,
            "content": [{ "type": "text", "text": error_message }]
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_read_only_blocks_multi_statement_and_writes() {
        assert!(is_safe_read_only_for_mcp(DbKind::Postgres, "SELECT * FROM users;").is_ok());
        assert!(
            is_safe_read_only_for_mcp(
                DbKind::Postgres,
                "WITH c AS (SELECT 1) SELECT * FROM c"
            )
            .is_ok()
        );
        assert!(
            is_safe_read_only_for_mcp(DbKind::Postgres, "SELECT 1; DROP TABLE users").is_err()
        );
        assert!(
            is_safe_read_only_for_mcp(DbKind::Mssql, "SELECT * INTO tmp FROM users").is_err()
        );
        assert!(
            is_safe_read_only_for_mcp(DbKind::Mongo, "db.users.find({ a: 1 });").is_ok()
        );
        assert!(
            is_safe_read_only_for_mcp(DbKind::Mongo, "db.users.find({}); db.users.drop()").is_err()
        );
        assert!(
            is_safe_read_only_for_mcp(DbKind::Mongo, "db.users.deleteOne({ _id: 1 })").is_err()
        );
        assert!(is_safe_read_only_for_mcp(DbKind::Mssql, "SELECT 1; SELECT 2;").is_ok());
    }

    #[test]
    fn mongo_javascript_is_never_auto_approved() {
        let js = "require('fs').unlinkSync('x')";
        for policy in McpApprovalPolicy::ALL {
            assert!(!mcp_auto_approves(policy, DbKind::Mongo, js));
        }
        assert!(mcp_read_only_violation(DbKind::Mongo, js).is_some());
        assert!(mcp_auto_approves(
            McpApprovalPolicy::AutoApproveReadOnly,
            DbKind::Mongo,
            "db.a.find({})"
        ));
    }

    #[test]
    fn read_only_connection_lets_only_provable_reads_through() {
        assert!(mcp_read_only_violation(DbKind::Mssql, "SELECT 1").is_none());
        assert!(mcp_read_only_violation(DbKind::Mssql, "sp_rename 't', 'u'").is_some());
        assert!(mcp_read_only_violation(DbKind::Mssql, "purge_all_orders").is_some());
    }

    #[test]
    fn requests_need_the_token_and_a_local_caller() {
        let ok = |host, origin, auth, query| {
            authorize_mcp_request("abc", host, origin, auth, query).is_ok()
        };
        assert!(ok(Some("127.0.0.1:5242"), None, None, "token=abc"));
        assert!(ok(Some("localhost:5242"), None, Some("Bearer abc"), ""));
        assert!(ok(None, Some("http://localhost:6274"), None, "sessionId=s1&token=abc"));
        assert!(!ok(Some("127.0.0.1:5242"), None, None, ""));
        assert!(!ok(None, None, None, "token=abd"));
        assert!(!ok(Some("evil.example:5242"), None, None, "token=abc"));
        assert!(!ok(None, Some("https://evil.example"), None, "token=abc"));
        assert!(!ok(None, Some("null"), None, "token=abc"));
        assert!(authorize_mcp_request("", None, None, None, "token=").is_err());
    }

    #[test]
    fn dangerous_warning_detects_unfiltered_writes() {
        assert!(dangerous_query_warning(DbKind::Postgres, "DELETE FROM users").is_some());
        assert!(
            dangerous_query_warning(DbKind::Postgres, "DELETE FROM users WHERE id = 1").is_none()
        );
        assert!(dangerous_query_warning(DbKind::Mssql, "DROP TABLE orders").is_some());
    }

    #[test]
    fn server_info_includes_loaded_databases_or_on_demand_note() {
        let mut cfg = ConnectionConfig::default();
        cfg.id = "srv-1".to_string();
        cfg.name = "AVE-produkce".to_string();
        cfg.kind = DbKind::Mssql;
        cfg.database = "master".to_string();

        let with_dbs = McpServerInfo::from_config(
            &cfg,
            Some(&["AGRO_TEST".to_string(), "TST_TISK".to_string()]),
        );
        assert_eq!(with_dbs.databases, vec!["AGRO_TEST", "TST_TISK"]);
        assert!(with_dbs.databases_note.is_none());
        assert_eq!(with_dbs.environment, "Prod");

        cfg.environment = "CustomStage".to_string();
        let without_dbs = McpServerInfo::from_config(&cfg, None);
        assert!(without_dbs.databases.is_empty());
        assert_eq!(without_dbs.environment, "CustomStage");
        assert!(
            without_dbs
                .databases_note
                .as_deref()
                .is_some_and(|n| n.contains("list_databases"))
        );
    }

    #[test]
    fn format_query_results_json_handles_mongo_strings_and_documents() {
        use crate::mongo::{MongoResult, MongoValue};

        let collections_qr = QueryResult {
            columns: vec![],
            rows: vec![
                vec![CellValue::Text("users".into())],
                vec![CellValue::Text("orders".into())],
            ],
            mongo: Some(MongoResult {
                collection: None,
                docs: vec![
                    MongoValue::String("users".into()),
                    MongoValue::String("orders".into()),
                ],
                total_count: None,
                explain_json: None,
                is_explain: false,
            }),
            ..Default::default()
        };
        let (json_text, count, truncated) = format_query_results_json(&[collections_qr], 100);
        assert_eq!(count, 2);
        assert!(!truncated);
        let parsed: Value = serde_json::from_str(&json_text).unwrap();
        assert_eq!(parsed, json!(["users", "orders"]));

        let docs_qr = QueryResult {
            mongo: Some(MongoResult {
                collection: Some("districtVehicleCrew".into()),
                docs: vec![MongoValue::Document(vec![
                    ("_id".into(), MongoValue::ObjectId("507f1f77bcf86cd799439011".into())),
                    ("districtName".into(), MongoValue::String("Center".into())),
                    ("meta".into(), MongoValue::Document(vec![("active".into(), MongoValue::Boolean(true))])),
                ])],
                total_count: None,
                explain_json: None,
                is_explain: false,
            }),
            ..Default::default()
        };
        let (docs_json, count2, _) = format_query_results_json(&[docs_qr], 100);
        assert_eq!(count2, 1);
        let parsed2: Value = serde_json::from_str(&docs_json).unwrap();
        assert_eq!(
            parsed2,
            json!([{
                "_id": "507f1f77bcf86cd799439011",
                "districtName": "Center",
                "meta": { "active": true }
            }])
        );
    }

    #[test]
    fn mcp_tools_list_includes_reason_on_all_tools() {
        let list = mcp_tools_list();
        let tools = list["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 4);
        for tool in tools {
            let name = tool["name"].as_str().unwrap();
            assert!(
                tool["inputSchema"]["properties"]["reason"].is_object(),
                "tool {name} should define 'reason' property"
            );
            let req = tool["inputSchema"]["required"].as_array().unwrap();
            if name != "get_available_servers" {
                assert!(
                    req.iter().any(|v| v.as_str() == Some("reason")),
                    "tool {name} should require 'reason' in schema"
                );
            }
        }
    }
}
