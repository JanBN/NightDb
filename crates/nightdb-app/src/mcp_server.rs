//! Local HTTP + SSE MCP (Model Context Protocol) server and human-in-the-loop approval engine.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use nightdb_core::driver::DbDriver;
use nightdb_core::mcp::{
    McpApprovalPolicy, McpCallerInfo, McpLogEntry, McpLogStatus, McpServerInfo,
    authorize_mcp_request, dangerous_query_warning, format_query_results_json, jsonrpc_err,
    jsonrpc_ok, mcp_auto_approves, mcp_initialize_result, mcp_read_only_violation,
    mcp_runs_read_only, mcp_tool_err, mcp_tool_ok, mcp_tools_list,
};
use nightdb_core::model::{ConnectionConfig, DbKind};
use nightdb_drivers::create_driver;
use rust_i18n::t;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};

use crate::state::AppEvent;

const MAX_MCP_ROWS: usize = 2000;
const APPROVAL_TIMEOUT_SECS: u64 = 120;
const EXECUTION_TIMEOUT_SECS: u64 = 60;

#[derive(Debug, Clone)]
pub struct McpClientRecord {
    pub key: String,
    pub display_name: String,
    pub ip_address: Option<String>,
    pub last_seen: Instant,
    pub request_count: u64,
}

#[derive(Debug)]
pub enum McpApprovalDecision {
    Approve { edited_query: Option<String> },
    Reject { reason: String },
}

pub struct PendingMcpRequest {
    pub id: u64,
    pub timestamp: String,
    pub created_at: Instant,
    pub caller: String,
    pub caller_ip: Option<String>,
    pub request_type: String,
    pub server_id: String,
    pub server_name: String,
    pub engine: String,
    pub kind: Option<DbKind>,
    pub database_name: String,
    pub query_text: String,
    pub edited_query: String,
    pub reason: Option<String>,
    pub warning: Option<String>,
    pub responder: Option<oneshot::Sender<McpApprovalDecision>>,
}

pub struct ActiveMcpExecution {
    pub id: u64,
    pub started_at: Instant,
    pub caller: String,
    pub server_name: String,
    pub engine: String,
    pub database_name: String,
    pub query_text: String,
    pub stopping: bool,
    pub abort_reason: Arc<Mutex<Option<String>>>,
    pub cancel_tx: Option<oneshot::Sender<()>>,
    pub driver: Option<Arc<dyn DbDriver>>,
}

#[derive(Clone)]
pub struct McpSnapshot {
    pub active_clients: Vec<McpClientRecord>,
    pub total_requests: u64,
}

pub struct McpServerRuntime {
    pub port: u16,
    token: String,
    policy: RwLock<McpApprovalPolicy>,
    connections: RwLock<Vec<ConnectionConfig>>,
    known_databases: RwLock<HashMap<String, Vec<String>>>,
    total_requests: AtomicU64,
    next_id: AtomicU64,
    clients: Mutex<HashMap<String, McpClientRecord>>,
    sse_sessions: Mutex<HashMap<String, mpsc::UnboundedSender<String>>>,
    shutdown_tx: watch::Sender<bool>,
    ui_tx: std::sync::mpsc::Sender<AppEvent>,
    ctx: egui::Context,
}

impl McpServerRuntime {
    pub fn start(
        rt: &tokio::runtime::Runtime,
        port: u16,
        token: String,
        policy: McpApprovalPolicy,
        connections: Vec<ConnectionConfig>,
        known_databases: HashMap<String, Vec<String>>,
        ui_tx: std::sync::mpsc::Sender<AppEvent>,
        ctx: egui::Context,
    ) -> Arc<Self> {
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let runtime = Arc::new(Self {
            port,
            token,
            policy: RwLock::new(policy),
            connections: RwLock::new(connections),
            known_databases: RwLock::new(known_databases),
            total_requests: AtomicU64::new(0),
            next_id: AtomicU64::new(1),
            clients: Mutex::new(HashMap::new()),
            sse_sessions: Mutex::new(HashMap::new()),
            shutdown_tx,
            ui_tx,
            ctx,
        });

        let srv = runtime.clone();
        rt.spawn(async move {
            srv.run_accept_loop(shutdown_rx).await;
        });

        runtime
    }

    pub fn stop(&self) {
        let _ = self.shutdown_tx.send(true);
        if let Ok(mut sessions) = self.sse_sessions.lock() {
            sessions.clear();
        }
    }

    pub fn set_policy(&self, policy: McpApprovalPolicy) {
        if let Ok(mut p) = self.policy.write() {
            *p = policy;
        }
    }

    pub fn set_connections(&self, connections: Vec<ConnectionConfig>) {
        if let Ok(mut c) = self.connections.write() {
            *c = connections;
        }
    }

    pub fn set_databases(&self, databases: HashMap<String, Vec<String>>) {
        if let Ok(mut d) = self.known_databases.write() {
            *d = databases;
        }
    }

    pub fn snapshot(&self) -> McpSnapshot {
        let now = Instant::now();
        let cutoff = Duration::from_secs(30 * 60);
        let mut active_clients = Vec::new();
        if let Ok(clients) = self.clients.lock() {
            for rec in clients.values() {
                if now.duration_since(rec.last_seen) <= cutoff {
                    active_clients.push(rec.clone());
                }
            }
        }
        active_clients.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
        McpSnapshot {
            active_clients,
            total_requests: self.total_requests.load(Ordering::Relaxed),
        }
    }

    fn next_seq_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    fn emit(&self, ev: AppEvent) {
        let _ = self.ui_tx.send(ev);
        self.ctx.request_repaint();
    }

    fn record_caller(&self, caller: &McpCallerInfo) {
        let ip_part = caller.ip_address.as_deref().unwrap_or("local");
        let key = format!("{}@{ip_part}", caller.client_name);
        if let Ok(mut map) = self.clients.lock() {
            let entry = map.entry(key.clone()).or_insert_with(|| McpClientRecord {
                key,
                display_name: caller.display_name(),
                ip_address: caller.ip_address.clone(),
                last_seen: Instant::now(),
                request_count: 0,
            });
            entry.last_seen = Instant::now();
            entry.request_count += 1;
            if caller.client_version.is_some() {
                entry.display_name = caller.display_name();
            }
        }
    }

    async fn run_accept_loop(self: Arc<Self>, mut shutdown_rx: watch::Receiver<bool>) {
        let addr = format!("127.0.0.1:{}", self.port);
        let listener = match TcpListener::bind(&addr).await {
            Ok(l) => l,
            Err(e) => {
                self.emit(AppEvent::McpServerFailed(
                    t!("mcp.server.bind_failed", addr = addr, err = e).into_owned(),
                ));
                return;
            }
        };

        self.emit(AppEvent::McpServerStarted(self.port));

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                accept_res = listener.accept() => {
                    match accept_res {
                        Ok((stream, peer)) => {
                            let srv = self.clone();
                            let rx = shutdown_rx.clone();
                            tokio::spawn(async move {
                                srv.handle_connection(stream, peer.ip().to_string(), rx).await;
                            });
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    }

    async fn handle_connection(
        self: Arc<Self>,
        stream: TcpStream,
        peer_ip: String,
        mut shutdown_rx: watch::Receiver<bool>,
    ) {
        let (read_half, mut write_half) = stream.into_split();
        let mut reader = BufReader::new(read_half);

        let mut request_line = String::new();
        if reader.read_line(&mut request_line).await.unwrap_or(0) == 0 {
            return;
        }
        let parts: Vec<&str> = request_line.trim_end().split_whitespace().collect();
        if parts.len() < 2 {
            return;
        }
        let method = parts[0].to_ascii_uppercase();
        let target = parts[1];
        let (path, query_str) = target.split_once('?').unwrap_or((target, ""));

        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                break;
            }
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }

        if method == "OPTIONS" {
            let _ = write_http_response(&mut write_half, "204 No Content", "text/plain", b"").await;
            return;
        }

        let header = |name: &str| headers.get(name).map(String::as_str);
        if let Err((status, message)) = authorize_mcp_request(
            &self.token,
            header("host"),
            header("origin"),
            header("authorization"),
            query_str,
        ) {
            let _ = write_http_response(&mut write_half, status, "text/plain", message.as_bytes())
                .await;
            return;
        }

        let caller = McpCallerInfo::from_http_headers(
            Some(peer_ip),
            headers
                .get("x-mcp-client")
                .or_else(|| headers.get("x-client-name"))
                .map(String::as_str),
            headers.get("user-agent").map(String::as_str),
        );

        // SSE stream endpoint: GET /mcp/sse or GET /api/mcp/sse
        if method == "GET" && (path == "/mcp/sse" || path == "/api/mcp/sse") {
            let session_id = format!("s{}", self.next_seq_id());
            let (sse_tx, mut sse_rx) = mpsc::unbounded_channel::<String>();
            if let Ok(mut map) = self.sse_sessions.lock() {
                map.insert(session_id.clone(), sse_tx);
            }
            self.record_caller(&caller);
            self.ctx.request_repaint();

            let head = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: text/event-stream\r\n",
                "Cache-Control: no-cache\r\n",
                "Connection: keep-alive\r\n",
                "\r\n"
            );
            if write_half.write_all(head.as_bytes()).await.is_err() {
                if let Ok(mut map) = self.sse_sessions.lock() {
                    map.remove(&session_id);
                }
                return;
            }

            let endpoint_ev = format!("event: endpoint\ndata: /mcp/message?sessionId={session_id}&token={}\n\n", self.token);
            if write_half.write_all(endpoint_ev.as_bytes()).await.is_err() {
                if let Ok(mut map) = self.sse_sessions.lock() {
                    map.remove(&session_id);
                }
                return;
            }
            let _ = write_half.flush().await;

            let mut keepalive = tokio::time::interval(Duration::from_secs(25));
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = keepalive.tick() => {
                        if write_half.write_all(b": ping\n\n").await.is_err() {
                            break;
                        }
                        let _ = write_half.flush().await;
                    }
                    msg = sse_rx.recv() => {
                        match msg {
                            Some(json) => {
                                let frame = format!("event: message\ndata: {json}\n\n");
                                if write_half.write_all(frame.as_bytes()).await.is_err() {
                                    break;
                                }
                                let _ = write_half.flush().await;
                            }
                            None => break,
                        }
                    }
                }
            }

            if let Ok(mut map) = self.sse_sessions.lock() {
                map.remove(&session_id);
            }
            return;
        }

        // Read HTTP body for POST endpoints
        let content_len = headers
            .get("content-length")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(0);
        if content_len > 16 * 1024 * 1024 {
            let _ = write_http_response(
                &mut write_half,
                "413 Payload Too Large",
                "text/plain",
                b"Request body too large.",
            )
            .await;
            return;
        }
        let mut body_bytes = vec![0u8; content_len];
        if content_len > 0 && reader.read_exact(&mut body_bytes).await.is_err() {
            return;
        }
        let body = String::from_utf8_lossy(&body_bytes).to_string();

        // Direct JSON-RPC POST /api/mcp or POST /mcp
        if method == "POST" && (path == "/api/mcp" || path == "/mcp") {
            if body.trim().is_empty() {
                let _ = write_http_response(
                    &mut write_half,
                    "400 Bad Request",
                    "text/plain",
                    b"Empty request body.",
                )
                .await;
                return;
            }
            self.record_caller(&caller);
            match self.handle_jsonrpc(&body, caller).await {
                Some(resp) => {
                    let _ = write_http_response(
                        &mut write_half,
                        "200 OK",
                        "application/json; charset=utf-8",
                        resp.as_bytes(),
                    )
                    .await;
                }
                None => {
                    let _ =
                        write_http_response(&mut write_half, "204 No Content", "text/plain", b"")
                            .await;
                }
            }
            return;
        }

        // SSE message ingestion: POST /mcp/message?sessionId=...
        if method == "POST" && (path == "/mcp/message" || path == "/api/mcp/message") {
            let session_id = query_str
                .split('&')
                .find_map(|pair| pair.strip_prefix("sessionId="))
                .unwrap_or("");
            if session_id.is_empty() {
                let _ = write_http_response(
                    &mut write_half,
                    "400 Bad Request",
                    "text/plain",
                    b"Missing sessionId query parameter.",
                )
                .await;
                return;
            }

            let sse_tx = self
                .sse_sessions
                .lock()
                .ok()
                .and_then(|m| m.get(session_id).cloned());
            let Some(sse_tx) = sse_tx else {
                let _ = write_http_response(
                    &mut write_half,
                    "404 Not Found",
                    "text/plain",
                    b"Session not found or expired.",
                )
                .await;
                return;
            };

            let mut caller_with_session = caller;
            caller_with_session.session_id = Some(session_id.to_string());
            self.record_caller(&caller_with_session);

            let srv = self.clone();
            tokio::spawn(async move {
                if let Some(resp) = srv.handle_jsonrpc(&body, caller_with_session).await {
                    let _ = sse_tx.send(resp);
                }
            });

            let _ =
                write_http_response(&mut write_half, "202 Accepted", "text/plain", b"Accepted")
                    .await;
            return;
        }

        let _ = write_http_response(&mut write_half, "404 Not Found", "text/plain", b"Not Found")
            .await;
    }

    async fn handle_jsonrpc(self: &Arc<Self>, raw: &str, mut caller: McpCallerInfo) -> Option<String> {
        self.total_requests.fetch_add(1, Ordering::Relaxed);
        self.ctx.request_repaint();

        let root: Value = match serde_json::from_str(raw) {
            Ok(v) => v,
            Err(e) => return Some(jsonrpc_err(None, -32700, &format!("Parse error: {e}"))),
        };

        let Some(obj) = root.as_object() else {
            return Some(jsonrpc_err(
                None,
                -32600,
                "Invalid Request: root must be an object.",
            ));
        };

        let id = obj.get("id");
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return Some(jsonrpc_err(id, -32600, "Invalid Request: missing method."));
        };

        // JSON-RPC notifications have no id
        if id.is_none() || id == Some(&Value::Null) {
            return None;
        }

        let params = obj.get("params");

        let resp = match method {
            "initialize" => {
                if let Some(ci) = params.and_then(|p| p.get("clientInfo")) {
                    if let Some(name) = ci.get("name").and_then(Value::as_str)
                        && !name.trim().is_empty()
                    {
                        caller.client_name = name.to_string();
                    }
                    if let Some(ver) = ci.get("version").and_then(Value::as_str) {
                        caller.client_version = Some(ver.to_string());
                    }
                }
                self.record_caller(&caller);
                jsonrpc_ok(id, mcp_initialize_result())
            }
            "ping" => jsonrpc_ok(id, json!({})),
            "tools/list" => jsonrpc_ok(id, mcp_tools_list()),
            "tools/call" => self.handle_tools_call(id, params, caller).await,
            _ => jsonrpc_err(id, -32601, &format!("Method not found: '{method}'")),
        };

        Some(resp)
    }

    async fn handle_tools_call(
        self: &Arc<Self>,
        id: Option<&Value>,
        params: Option<&Value>,
        caller: McpCallerInfo,
    ) -> String {
        let Some(params_obj) = params.and_then(Value::as_object) else {
            return jsonrpc_err(id, -32602, "Invalid params: params object is missing.");
        };

        let Some(tool_name) = params_obj.get("name").and_then(Value::as_str) else {
            return jsonrpc_err(id, -32602, "Invalid params: tool name is required.");
        };

        let args = params_obj.get("arguments").and_then(Value::as_object);
        let reason = extract_reason(args);
        self.record_caller(&caller);

        match tool_name {
            "get_available_servers" => self.tool_get_servers(id, &caller, reason).await,
            "list_databases" => {
                let server_id = args
                    .and_then(|a| a.get("serverId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if server_id.trim().is_empty() {
                    return mcp_tool_err(id, "Parameter 'serverId' is required.");
                }
                self.tool_list_databases(id, &caller, server_id, reason).await
            }
            "list_tables" => {
                let server_id = args
                    .and_then(|a| a.get("serverId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let database = args
                    .and_then(|a| a.get("database"))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                if server_id.trim().is_empty() {
                    return mcp_tool_err(id, "Parameter 'serverId' is required.");
                }
                self.tool_list_tables(id, &caller, server_id, database, reason).await
            }
            "execute_query" => {
                let Some(args) = args else {
                    return jsonrpc_err(
                        id,
                        -32602,
                        "Invalid params: arguments object is required for execute_query.",
                    );
                };
                let server_id = args.get("serverId").and_then(Value::as_str).unwrap_or("");
                let query = args.get("query").and_then(Value::as_str).unwrap_or("");
                let database = args
                    .get("database")
                    .and_then(Value::as_str)
                    .map(str::to_string);

                if server_id.trim().is_empty() {
                    return mcp_tool_err(id, "Parameter 'serverId' is required.");
                }
                if query.trim().is_empty() {
                    return mcp_tool_err(id, "Parameter 'query' is required.");
                }
                self.tool_execute_query(id, &caller, server_id, query, database, reason)
                    .await
            }
            _ => jsonrpc_err(id, -32601, &format!("Unknown tool: '{tool_name}'")),
        }
    }

    fn current_policy(&self) -> McpApprovalPolicy {
        self.policy.read().map(|p| *p).unwrap_or_default()
    }

    fn find_connection(&self, server_id_or_name: &str) -> Option<ConnectionConfig> {
        let guard = self.connections.read().ok()?;
        guard
            .iter()
            .find(|c| c.id.eq_ignore_ascii_case(server_id_or_name))
            .or_else(|| {
                guard
                    .iter()
                    .find(|c| c.name.eq_ignore_ascii_case(server_id_or_name))
            })
            .cloned()
    }

    fn all_public_servers(&self) -> Vec<McpServerInfo> {
        let dbs_guard = self.known_databases.read();
        let dbs_map = dbs_guard.as_ref().ok();
        self.connections
            .read()
            .map(|list| {
                list.iter()
                    .map(|c| {
                        let dbs = dbs_map.and_then(|m| m.get(&c.id)).map(Vec::as_slice);
                        McpServerInfo::from_config(c, dbs)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    async fn await_human_approval(
        &self,
        caller: &McpCallerInfo,
        request_type: &str,
        server_id: &str,
        server_name: &str,
        engine: &str,
        kind: Option<DbKind>,
        database_name: &str,
        query_text: &str,
        reason: Option<String>,
    ) -> Result<Option<String>, String> {
        let req_id = self.next_seq_id();
        let (tx, rx) = oneshot::channel();
        let warning = kind.and_then(|k| dangerous_query_warning(k, query_text));

        let pending = PendingMcpRequest {
            id: req_id,
            timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
            created_at: Instant::now(),
            caller: caller.display_name(),
            caller_ip: caller.ip_address.clone(),
            request_type: request_type.to_string(),
            server_id: server_id.to_string(),
            server_name: server_name.to_string(),
            engine: engine.to_string(),
            kind,
            database_name: database_name.to_string(),
            query_text: query_text.to_string(),
            edited_query: query_text.to_string(),
            reason,
            warning,
            responder: Some(tx),
        };

        self.emit(AppEvent::McpApprovalRequested(pending));

        let mut shutdown_rx = self.shutdown_tx.subscribe();
        let decision = tokio::select! {
            res = tokio::time::timeout(Duration::from_secs(APPROVAL_TIMEOUT_SECS), rx) => {
                match res {
                    Ok(Ok(dec)) => dec,
                    Ok(Err(_)) => return Err("Request cancelled.".to_string()),
                    Err(_) => {
                        self.emit(AppEvent::McpRequestExpired(req_id));
                        return Err(format!(
                            "Approval timed out after {APPROVAL_TIMEOUT_SECS} seconds."
                        ));
                    }
                }
            }
            _ = shutdown_rx.changed() => {
                self.emit(AppEvent::McpRequestExpired(req_id));
                return Err("MCP Server was stopped in NightDB.".to_string());
            }
        };

        match decision {
            McpApprovalDecision::Approve { edited_query } => Ok(edited_query),
            McpApprovalDecision::Reject { reason } => Err(reason),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn log_entry(
        &self,
        caller: &McpCallerInfo,
        request_type: &str,
        server_name: &str,
        engine: &str,
        database_name: &str,
        query: &str,
        reason: Option<String>,
        status: McpLogStatus,
        duration_ms: u64,
        result_preview: Option<String>,
        row_count: usize,
        error_message: Option<String>,
    ) {
        self.emit(AppEvent::McpLogAdded(McpLogEntry {
            id: self.next_seq_id(),
            timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
            caller: caller.display_name(),
            caller_ip: caller.ip_address.clone(),
            request_type: request_type.to_string(),
            server_name: server_name.to_string(),
            engine: engine.to_string(),
            database_name: database_name.to_string(),
            query: query.to_string(),
            reason,
            status,
            duration_ms,
            result_preview,
            row_count,
            error_message,
        }));
    }

    async fn tool_get_servers(
        &self,
        id: Option<&Value>,
        caller: &McpCallerInfo,
        reason: Option<String>,
    ) -> String {
        let discovery_server = t!("mcp.server.discovery_server_label").into_owned();
        let discovery_query = t!("mcp.server.discovery_log_query").into_owned();
        let policy = self.current_policy();
        let status = if policy == McpApprovalPolicy::RequireAll {
            match self
                .await_human_approval(
                    caller,
                    "get_available_servers",
                    "all",
                    &discovery_server,
                    "NightDB",
                    None,
                    "-",
                    &t!("mcp.server.discovery_request_text"),
                    reason.clone(),
                )
                .await
            {
                Ok(_) => McpLogStatus::Approved,
                Err(reject_reason) => {
                    self.log_entry(
                        caller,
                        "get_available_servers",
                        &discovery_server,
                        "NightDB",
                        "",
                        &discovery_query,
                        reason,
                        McpLogStatus::Rejected,
                        0,
                        None,
                        0,
                        Some(reject_reason.clone()),
                    );
                    return mcp_tool_err(id, &reject_reason);
                }
            }
        } else {
            McpLogStatus::AutoApproved
        };

        let sw = Instant::now();
        let servers = self.all_public_servers();
        let json_text = serde_json::to_string_pretty(&servers).unwrap_or_else(|_| "[]".into());
        let elapsed = sw.elapsed().as_millis() as u64;

        self.log_entry(
            caller,
            "get_available_servers",
            &discovery_server,
            "NightDB",
            "",
            &discovery_query,
            reason,
            status,
            elapsed,
            Some(
                t!(
                    "mcp.server.discovery_result_summary",
                    count = servers.len(),
                    json = json_text
                )
                .into_owned(),
            ),
            servers.len(),
            None,
        );

        mcp_tool_ok(id, &json_text)
    }

    async fn tool_list_databases(
        &self,
        id: Option<&Value>,
        caller: &McpCallerInfo,
        server_id: &str,
        reason: Option<String>,
    ) -> String {
        let Some(conn) = self.find_connection(server_id) else {
            return mcp_tool_err(
                id,
                &format!("Server '{server_id}' not found in NightDB. Call get_available_servers first."),
            );
        };
        let policy = self.current_policy();
        let status = if policy == McpApprovalPolicy::RequireAll {
            match self
                .await_human_approval(
                    caller,
                    "list_databases",
                    &conn.id,
                    &conn.name,
                    conn.kind.short_label(),
                    Some(conn.kind),
                    &conn.database,
                    "list_databases()",
                    reason.clone(),
                )
                .await
            {
                Ok(_) => McpLogStatus::Approved,
                Err(reject_reason) => {
                    self.log_entry(
                        caller,
                        "list_databases",
                        &conn.name,
                        conn.kind.short_label(),
                        &conn.database,
                        "list_databases()",
                        reason,
                        McpLogStatus::Rejected,
                        0,
                        None,
                        0,
                        Some(reject_reason.clone()),
                    );
                    return mcp_tool_err(id, &reject_reason);
                }
            }
        } else {
            McpLogStatus::AutoApproved
        };

        let sw = Instant::now();
        let driver = match create_driver(&conn) {
            Ok(d) => d,
            Err(e) => return mcp_tool_err(id, &e.to_string()),
        };
        match tokio::time::timeout(Duration::from_secs(EXECUTION_TIMEOUT_SECS), driver.list_databases()).await {
            Ok(Ok(dbs)) => {
                if let Ok(mut known) = self.known_databases.write() {
                    known.insert(conn.id.clone(), dbs.clone());
                }
                self.emit(AppEvent::CatalogDatabasesIndexed {
                    conn_id: conn.id.clone(),
                    databases: dbs.clone(),
                });
                let json_text = serde_json::to_string_pretty(&dbs).unwrap_or_else(|_| "[]".into());
                self.log_entry(
                    caller,
                    "list_databases",
                    &conn.name,
                    conn.kind.short_label(),
                    &conn.database,
                    "list_databases()",
                    reason,
                    status,
                    sw.elapsed().as_millis() as u64,
                    Some(json_text.clone()),
                    dbs.len(),
                    None,
                );
                mcp_tool_ok(id, &json_text)
            }
            Ok(Err(e)) => mcp_tool_err(id, &e.to_string()),
            Err(_) => mcp_tool_err(id, "Timed out listing databases."),
        }
    }

    async fn tool_list_tables(
        &self,
        id: Option<&Value>,
        caller: &McpCallerInfo,
        server_id: &str,
        database: Option<String>,
        reason: Option<String>,
    ) -> String {
        let Some(mut conn) = self.find_connection(server_id) else {
            return mcp_tool_err(
                id,
                &format!("Server '{server_id}' not found in NightDB. Call get_available_servers first."),
            );
        };
        if let Some(db) = database.as_deref().filter(|s| !s.trim().is_empty()) {
            conn.database = db.to_string();
        }
        let policy = self.current_policy();
        let status = if policy == McpApprovalPolicy::RequireAll {
            match self
                .await_human_approval(
                    caller,
                    "list_tables",
                    &conn.id,
                    &conn.name,
                    conn.kind.short_label(),
                    Some(conn.kind),
                    &conn.database,
                    "list_tables()",
                    reason.clone(),
                )
                .await
            {
                Ok(_) => McpLogStatus::Approved,
                Err(reject_reason) => {
                    self.log_entry(
                        caller,
                        "list_tables",
                        &conn.name,
                        conn.kind.short_label(),
                        &conn.database,
                        "list_tables()",
                        reason,
                        McpLogStatus::Rejected,
                        0,
                        None,
                        0,
                        Some(reject_reason.clone()),
                    );
                    return mcp_tool_err(id, &reject_reason);
                }
            }
        } else {
            McpLogStatus::AutoApproved
        };

        let sw = Instant::now();
        let driver = match create_driver(&conn) {
            Ok(d) => d,
            Err(e) => return mcp_tool_err(id, &e.to_string()),
        };
        match tokio::time::timeout(Duration::from_secs(EXECUTION_TIMEOUT_SECS), driver.list_schema()).await {
            Ok(Ok(schema)) => {
                let tables: Vec<Value> = schema
                    .tables
                    .iter()
                    .map(|t| {
                        json!({
                            "schema": t.schema,
                            "name": t.name,
                            "isView": t.is_view,
                            "columns": t.columns.iter().map(|c| json!({
                                "name": c.name,
                                "type": c.data_type,
                                "nullable": c.nullable,
                                "pk": c.is_primary_key,
                            })).collect::<Vec<_>>()
                        })
                    })
                    .collect();
                let json_text =
                    serde_json::to_string_pretty(&tables).unwrap_or_else(|_| "[]".into());
                self.log_entry(
                    caller,
                    "list_tables",
                    &conn.name,
                    conn.kind.short_label(),
                    &conn.database,
                    "list_tables()",
                    reason,
                    status,
                    sw.elapsed().as_millis() as u64,
                    Some(json_text.clone()),
                    tables.len(),
                    None,
                );
                mcp_tool_ok(id, &json_text)
            }
            Ok(Err(e)) => mcp_tool_err(id, &e.to_string()),
            Err(_) => mcp_tool_err(id, "Timed out listing schema."),
        }
    }

    async fn tool_execute_query(
        &self,
        id: Option<&Value>,
        caller: &McpCallerInfo,
        server_id: &str,
        query: &str,
        database: Option<String>,
        reason: Option<String>,
    ) -> String {
        let Some(mut conn) = self.find_connection(server_id) else {
            return mcp_tool_err(
                id,
                &format!("Server '{server_id}' not found in NightDB. Call get_available_servers to see valid server IDs."),
            );
        };
        if let Some(db) = database.as_deref().filter(|s| !s.trim().is_empty()) {
            conn.database = db.to_string();
        }
        let db_name = if conn.kind == DbKind::Sqlite {
            conn.file_path.clone()
        } else {
            conn.database.clone()
        };

        // Hard lock for Read-Only connections
        if conn.read_only
            && let Some(op) = mcp_read_only_violation(conn.kind, query)
        {
            let msg = t!(
                "mcp.server.read_only_blocked",
                name = conn.name,
                op = op
            )
            .into_owned();
            self.log_entry(
                caller,
                "execute_query",
                &conn.name,
                conn.kind.short_label(),
                &db_name,
                query,
                reason,
                McpLogStatus::Rejected,
                0,
                None,
                0,
                Some(msg.clone()),
            );
            return mcp_tool_err(id, &msg);
        }

        let policy = self.current_policy();
        let should_auto_approve = mcp_auto_approves(policy, conn.kind, query);

        let (final_query, approved_status) = if should_auto_approve {
            (query.to_string(), McpLogStatus::AutoApproved)
        } else {
            match self
                .await_human_approval(
                    caller,
                    "execute_query",
                    &conn.id,
                    &conn.name,
                    conn.kind.short_label(),
                    Some(conn.kind),
                    &db_name,
                    query,
                    reason.clone(),
                )
                .await
            {
                Ok(edited) => (
                    edited.filter(|s| !s.trim().is_empty()).unwrap_or_else(|| query.to_string()),
                    McpLogStatus::Approved,
                ),
                Err(reject_reason) => {
                    self.log_entry(
                        caller,
                        "execute_query",
                        &conn.name,
                        conn.kind.short_label(),
                        &db_name,
                        query,
                        reason,
                        McpLogStatus::Rejected,
                        0,
                        None,
                        0,
                        Some(reject_reason.clone()),
                    );
                    return mcp_tool_err(id, &reject_reason);
                }
            }
        };

        // Re-check Read-Only in case user edited the query on a read-only connection
        if conn.read_only
            && let Some(op) = mcp_read_only_violation(conn.kind, &final_query)
        {
            let msg = t!(
                "mcp.server.read_only_blocked",
                name = conn.name,
                op = op
            )
            .into_owned();
            self.log_entry(
                caller,
                "execute_query",
                &conn.name,
                conn.kind.short_label(),
                &db_name,
                &final_query,
                reason,
                McpLogStatus::Rejected,
                0,
                None,
                0,
                Some(msg.clone()),
            );
            return mcp_tool_err(id, &msg);
        }

        let exec_id = self.next_seq_id();
        let driver = match create_driver(&conn) {
            Ok(d) => d,
            Err(e) => {
                let msg = format!("Driver error: {e}");
                self.log_entry(
                    caller,
                    "execute_query",
                    &conn.name,
                    conn.kind.short_label(),
                    &db_name,
                    &final_query,
                    reason,
                    McpLogStatus::Error,
                    0,
                    None,
                    0,
                    Some(msg.clone()),
                );
                return mcp_tool_err(id, &msg);
            }
        };

        let (cancel_tx, cancel_rx) = oneshot::channel::<()>();
        let abort_reason = Arc::new(Mutex::new(None));
        self.emit(AppEvent::McpExecutionStarted(ActiveMcpExecution {
            id: exec_id,
            started_at: Instant::now(),
            caller: caller.display_name(),
            server_name: conn.name.clone(),
            engine: conn.kind.short_label().to_string(),
            database_name: db_name.clone(),
            query_text: final_query.clone(),
            stopping: false,
            abort_reason: abort_reason.clone(),
            cancel_tx: Some(cancel_tx),
            driver: Some(driver.clone()),
        }));

        let sw = Instant::now();
        let read_only = mcp_runs_read_only(policy, conn.read_only, conn.kind, &final_query);
        let execution = async {
            if read_only {
                driver.execute_read_only(&final_query, MAX_MCP_ROWS + 1).await
            } else {
                driver.execute_script(&final_query, MAX_MCP_ROWS + 1).await
            }
        };
        let exec_res = tokio::select! {
            res = tokio::time::timeout(
                Duration::from_secs(EXECUTION_TIMEOUT_SECS),
                execution,
            ) => {
                match res {
                    Ok(r) => r.map_err(|e| (McpLogStatus::Error, e.to_string())),
                    Err(_) => {
                        driver.cancel().await;
                        Err((
                            McpLogStatus::Stopped,
                            format!("Query timed out after {EXECUTION_TIMEOUT_SECS} seconds."),
                        ))
                    }
                }
            }
            _ = cancel_rx => {
                driver.cancel().await;
                let msg = abort_reason
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .unwrap_or_else(|| "Query was stopped by user.".to_string());
                Err((McpLogStatus::Stopped, msg))
            }
        };

        let elapsed = sw.elapsed().as_millis() as u64;
        self.emit(AppEvent::McpExecutionFinished(exec_id));

        match exec_res {
            Ok(results) => {
                let (json_text, row_count, _) = format_query_results_json(&results, MAX_MCP_ROWS);
                self.log_entry(
                    caller,
                    "execute_query",
                    &conn.name,
                    conn.kind.short_label(),
                    &db_name,
                    &final_query,
                    reason,
                    approved_status,
                    elapsed,
                    Some(json_text.clone()),
                    row_count,
                    None,
                );
                mcp_tool_ok(id, &json_text)
            }
            Err((err_status, err_msg)) => {
                self.log_entry(
                    caller,
                    "execute_query",
                    &conn.name,
                    conn.kind.short_label(),
                    &db_name,
                    &final_query,
                    reason,
                    err_status,
                    elapsed,
                    None,
                    0,
                    Some(err_msg.clone()),
                );
                mcp_tool_err(id, &err_msg)
            }
        }
    }
}

fn extract_reason(args: Option<&serde_json::Map<String, Value>>) -> Option<String> {
    let args = args?;
    for key in ["reason", "requestReason", "requestDescription", "description"] {
        if let Some(val) = args.get(key).and_then(Value::as_str) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

async fn write_http_response<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let header = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    writer.write_all(header.as_bytes()).await?;
    if !body.is_empty() {
        writer.write_all(body).await?;
    }
    writer.flush().await
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use super::*;

    fn post(port: u16, path: &str, body: &str) -> String {
        let mut stream = (0..100)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(20));
                std::net::TcpStream::connect(("127.0.0.1", port)).ok()
            })
            .expect("MCP server did not start");
        write!(
            stream,
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        response
    }

    fn query(port: u16, server: &str, sql: &str) -> String {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "execute_query",
                "arguments": { "serverId": server, "query": sql, "reason": "test" }
            }
        });
        post(port, "/api/mcp?token=secret", &body.to_string())
    }

    #[test]
    fn server_guards_token_read_only_and_javascript() {
        let db = std::env::temp_dir().join(format!("nightdb-mcp-{}.db", std::process::id()));
        std::fs::write(&db, b"").unwrap();
        let mut sqlite = ConnectionConfig::new_sqlite("locked", db.to_string_lossy().into_owned());
        sqlite.read_only = true;
        let mongo = ConnectionConfig {
            name: "mongo".into(),
            kind: DbKind::Mongo,
            ..Default::default()
        };

        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let server = McpServerRuntime::start(
            &rt,
            port,
            "secret".into(),
            McpApprovalPolicy::AutoApprove,
            vec![sqlite, mongo],
            HashMap::new(),
            tx,
            egui::Context::default(),
        );

        assert!(post(port, "/api/mcp", "{}").starts_with("HTTP/1.1 401"));
        assert!(query(port, "locked", "SELECT 41 + 1 AS answer").contains("42"));
        assert!(query(port, "locked", "CREATE TABLE t (a)").contains("\"isError\":true"));
        assert!(query(port, "locked", "PRAGMA user_version(5)").contains("\"isError\":true"));

        // JavaScript waits for a human even when everything else is auto-approved.
        std::thread::scope(|scope| {
            let call = scope.spawn(|| query(port, "mongo", "require('fs').unlinkSync('x')"));
            let responder = loop {
                match rx.recv_timeout(Duration::from_secs(10)).expect("no approval request") {
                    AppEvent::McpApprovalRequested(mut request) => {
                        assert!(request.warning.is_some());
                        break request.responder.take().unwrap();
                    }
                    AppEvent::McpExecutionStarted(exec) => {
                        assert_ne!(exec.engine, "Mongo", "ran without approval");
                    }
                    _ => {}
                }
            };
            let _ = responder.send(McpApprovalDecision::Reject { reason: "nope".into() });
            assert!(call.join().unwrap().contains("nope"));
        });

        server.stop();
        let _ = std::fs::remove_file(db);
    }
}
