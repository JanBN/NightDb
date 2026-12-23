//! V8 JavaScript runtime & Chrome DevTools Protocol (CDP) debugger for MongoDB scripts.
//!
//! Uses an out-of-process Node.js V8 worker (`--inspect=127.0.0.1:0`) with a synchronous
//! TCP + `SharedArrayBuffer` bridge back to `MongoDriver`, keeping the UI decoupled via
//! `nightdb_core::mongo_debug` types so the transport can be swapped to in-process `v8`
//! later without touching the UI.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use base64::Engine as _;
use mongodb::Client;
use nightdb_core::driver::{DbError, DbResult, ScriptProgress, ScriptProgressSink};
use nightdb_core::mongo::MongoValue;
use nightdb_core::mongo_debug::{
    DebugCommand, DebugEvent, DebugFrame, DebugPausedState, DebugScope, DebugScopeKind, DebugVar,
    WatchResult,
};

use crate::mongo::{
    JsStatementOutput, JsWriteOp, JsScriptOutput, exec_bridge_op, format_js_args_preview, format_write_ops_log,
    is_write_or_ddl_op, write_op_affected,
};
use crate::mongo_statements::{Instrumented, instrument_statements};

const WORKER_JS: &str = include_str!("mongo_node_worker.js");
const USER_SCRIPT_URL: &str = "nightdb_query.js";

static MANAGED_NODE_PATH: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);
static CACHED_NODE_PATH: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

/// Registers a managed portable `node` binary path (e.g. downloaded into app data).
pub fn set_managed_node_path(path: PathBuf) {
    if let Ok(mut guard) = MANAGED_NODE_PATH.write() {
        *guard = Some(path.clone());
    }
    if let Ok(mut guard) = CACHED_NODE_PATH.write() {
        *guard = Some(path);
    }
}

/// Locates the `node` executable (`NIGHTDB_NODE_PATH`, managed app-data binary, `PATH`, or standard install).
pub fn find_node_binary() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("NIGHTDB_NODE_PATH") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    if let Ok(guard) = MANAGED_NODE_PATH.read()
        && let Some(ref pb) = *guard
        && pb.is_file()
    {
        return Some(pb.clone());
    }
    if let Ok(guard) = CACHED_NODE_PATH.read()
        && let Some(ref pb) = *guard
        && pb.is_file()
    {
        return Some(pb.clone());
    }

    let exe_name = if cfg!(windows) { "node.exe" } else { "node" };
    let mut found = std::env::var_os("PATH").and_then(|path_var| {
        std::env::split_paths(&path_var)
            .map(|dir| dir.join(exe_name))
            .find(|candidate| candidate.is_file())
    });

    #[cfg(windows)]
    if found.is_none() {
        for candidate in [
            r"C:\Program Files\nodejs\node.exe",
            r"C:\Program Files (x86)\nodejs\node.exe",
        ] {
            let pb = PathBuf::from(candidate);
            if pb.is_file() {
                found = Some(pb);
                break;
            }
        }
    }

    #[cfg(not(windows))]
    if found.is_none() {
        for candidate in ["/usr/local/bin/node", "/opt/homebrew/bin/node", "/usr/bin/node"] {
            let pb = PathBuf::from(candidate);
            if pb.is_file() {
                found = Some(pb);
                break;
            }
        }
    }

    if let Some(ref pb) = found
        && let Ok(mut guard) = CACHED_NODE_PATH.write()
    {
        *guard = Some(pb.clone());
    }
    found
}

/// Returns `true` when a Node.js V8 binary is available on this system.
pub fn is_v8_node_available() -> bool {
    find_node_binary().is_some()
}

/// Writes the embedded worker script to a deterministic temp file so `node` can spawn `Worker(__filename)`.
fn ensure_worker_file() -> DbResult<PathBuf> {
    let dir = std::env::temp_dir().join("nightdb_v8");
    std::fs::create_dir_all(&dir)
        .map_err(|e| DbError::Query(format!("Failed to create V8 temp dir: {e}")))?;
    let path = dir.join("mongo_node_worker.js");
    let needs_write = match std::fs::read_to_string(&path) {
        Ok(existing) => existing != WORKER_JS,
        Err(_) => true,
    };
    if needs_write {
        std::fs::write(&path, WORKER_JS)
            .map_err(|e| DbError::Query(format!("Failed to write V8 worker script: {e}")))?;
    }
    Ok(path)
}

#[derive(Clone)]
struct BridgeContext {
    client: Option<Client>,
    db_name: String,
    handle: tokio::runtime::Handle,
    max_rows: usize,
    script: String,
    logs: Arc<Mutex<Vec<String>>>,
    write_ops: Arc<Mutex<Vec<JsWriteOp>>>,
    final_result: Arc<Mutex<Option<Result<serde_json::Value, String>>>>,
    statements: Arc<Mutex<Vec<JsStatementOutput>>>,
    debug_tx: Option<mpsc::Sender<DebugEvent>>,
    /// Receives logs and statement results as they happen, when the caller streams them.
    progress: Option<ScriptProgressSink>,
    /// Source of the user's script, recorded on each streamed statement result.
    executed_sql: Option<String>,
}

fn spawn_bridge_server(ctx: BridgeContext) -> DbResult<(u16, Arc<AtomicBool>)> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| DbError::Query(format!("Failed to bind V8 bridge socket: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| DbError::Query(format!("Failed to read bridge port: {e}")))?
        .port();
    let done = Arc::new(AtomicBool::new(false));
    let done_clone = done.clone();

    std::thread::Builder::new()
        .name("nightdb-v8-bridge".into())
        .spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                done_clone.store(true, Ordering::SeqCst);
                return;
            };
            let Ok(mut writer) = stream.try_clone() else {
                done_clone.store(true, Ordering::SeqCst);
                return;
            };
            let reader = BufReader::new(stream);
            // Write-op count and start time of the running top-level statement.
            let mut mark = (0_usize, Instant::now());
            for line in reader.lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                let req: serde_json::Value = match serde_json::from_str(&line) {
                    Ok(v) => v,
                    Err(e) => {
                        let resp = serde_json::json!({ "ok": false, "error": e.to_string() });
                        let _ = writeln!(writer, "{resp}");
                        continue;
                    }
                };
                let msg_type = req.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let resp = match msg_type {
                    "get_script" => {
                        serde_json::json!({ "ok": true, "script": ctx.script })
                    }
                    "log" => {
                        let text = req
                            .get("line")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if let Ok(mut g) = ctx.logs.lock() {
                            g.push(text.clone());
                        }
                        if let Some(progress) = &ctx.progress {
                            progress(ScriptProgress::Log(text.clone()));
                        }
                        if let Some(tx) = &ctx.debug_tx {
                            let _ = tx.send(DebugEvent::ConsoleLog(text));
                        }
                        serde_json::json!({ "ok": true })
                    }
                    "exec" => {
                        let db_override = req.get("db").and_then(|v| v.as_str()).unwrap_or("");
                        let coll_name = req.get("coll").and_then(|v| v.as_str()).unwrap_or("");
                        let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");
                        let args_str = req.get("args").and_then(|v| v.as_str()).unwrap_or("[]");

                        let parsed_args: serde_json::Value =
                            serde_json::from_str(args_str).unwrap_or(serde_json::json!([]));
                        let target_db = if db_override.is_empty() {
                            ctx.db_name.clone()
                        } else {
                            db_override.to_string()
                        };

                        let exec_res = match &ctx.client {
                            Some(client) => ctx.handle.block_on(exec_bridge_op(
                                client,
                                &target_db,
                                coll_name,
                                op,
                                &parsed_args,
                                ctx.max_rows,
                            )),
                            None => Err(DbError::Query(
                                "No MongoDB client attached in offline test mode".into(),
                            )),
                        };

                        match exec_res {
                            Ok(val) => {
                                if is_write_or_ddl_op(op) {
                                    if let Ok(mut g) = ctx.write_ops.lock() {
                                        g.push(JsWriteOp {
                                            db_name: target_db,
                                            coll_name: coll_name.to_string(),
                                            op: op.to_string(),
                                            args_preview: format_js_args_preview(op, &parsed_args),
                                            affected: write_op_affected(op, &val),
                                            result: val.clone(),
                                        });
                                    }
                                }
                                serde_json::json!({ "ok": true, "data": val })
                            }
                            Err(e) => serde_json::json!({ "ok": false, "error": e.to_string() }),
                        }
                    }
                    "mark" => {
                        let writes = ctx.write_ops.lock().map(|g| g.len()).unwrap_or_default();
                        mark = (writes, Instant::now());
                        serde_json::json!({ "ok": true })
                    }
                    "output" => {
                        let affected_rows = ctx.write_ops.lock().ok().and_then(|g| {
                            let writes = g.get(mark.0..).filter(|w| !w.is_empty())?;
                            Some(writes.iter().map(|w| w.affected).sum())
                        });
                        let statement = JsStatementOutput {
                            value: req.get("value").cloned().unwrap_or_default(),
                            affected_rows,
                            elapsed_ms: mark.1.elapsed().as_millis(),
                        };
                        if let Some(progress) = &ctx.progress {
                            let result = crate::mongo::statement_result(
                                statement.clone(),
                                ctx.executed_sql.clone(),
                                ctx.max_rows,
                                mark.1,
                            );
                            progress(ScriptProgress::Result(result));
                        }
                        if let Ok(mut g) = ctx.statements.lock() {
                            g.push(statement);
                        }
                        serde_json::json!({ "ok": true })
                    }
                    "result" => {
                        let ok = req.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                        let res = if ok {
                            Ok(req.get("value").cloned().unwrap_or(serde_json::Value::Null))
                        } else {
                            Err(req
                                .get("error")
                                .and_then(|v| v.as_str())
                                .unwrap_or("Unknown V8 execution error")
                                .to_string())
                        };
                        if let Ok(mut g) = ctx.final_result.lock() {
                            *g = Some(res);
                        }
                        let _ = writeln!(writer, "{}", serde_json::json!({ "ok": true }));
                        break;
                    }
                    other => serde_json::json!({
                        "ok": false,
                        "error": format!("Unknown bridge message type: {other}")
                    }),
                };
                if writeln!(writer, "{resp}").is_err() {
                    break;
                }
            }
            done_clone.store(true, Ordering::SeqCst);
        })
        .map_err(|e| DbError::Query(format!("Failed to spawn V8 bridge thread: {e}")))?;

    Ok((port, done))
}

fn build_script_output(
    final_val: Result<serde_json::Value, String>,
    logs: &Arc<Mutex<Vec<String>>>,
    write_ops: &Arc<Mutex<Vec<JsWriteOp>>>,
    max_rows: usize,
    statements: &Arc<Mutex<Vec<JsStatementOutput>>>,
    ends_in_compound: bool,
) -> DbResult<JsScriptOutput> {
    let (val, error) = match final_val {
        Ok(val) => (val, None),
        Err(e) => (serde_json::Value::Null, Some(e)),
    };
    let mut statements = statements.lock().map(|g| g.clone()).unwrap_or_default();
    if ends_in_compound
        && !val.is_null()
        && statements.last().is_some_and(|s| s.value != val)
    {
        statements.push(JsStatementOutput {
            value: val.clone(),
            affected_rows: None,
            elapsed_ms: 0,
        });
    }
    let out_docs = value_to_docs(val, max_rows);
    let mut collected_logs = logs.lock().map(|g| g.clone()).unwrap_or_default();
    let collected_write_ops = write_ops.lock().map(|g| g.clone()).unwrap_or_default();
    let affected_rows = if collected_write_ops.is_empty() {
        None
    } else {
        let total = collected_write_ops.iter().map(|w| w.affected).sum();
        collected_logs.push(format_write_ops_log(&collected_write_ops));
        Some(total)
    };
    Ok(JsScriptOutput {
        docs: out_docs,
        logs: collected_logs,
        affected_rows,
        statements,
        error,
    })
}

/// Splits a script value into result documents.
pub(crate) fn value_to_docs(val: serde_json::Value, max_rows: usize) -> Vec<MongoValue> {
    match val {
        serde_json::Value::Null => Vec::new(),
        serde_json::Value::Array(arr) => {
            let limit = if max_rows == 0 { usize::MAX } else { max_rows };
            arr.iter()
                .take(limit)
                .map(MongoValue::from_json_value)
                .collect()
        }
        other => vec![MongoValue::from_json_value(&other)],
    }
}

/// Returns the source to execute and whether it ends in a compound statement.
fn prepare_script(script: &str) -> (String, bool) {
    match instrument_statements(script) {
        Some(Instrumented {
            source,
            ends_in_compound,
        }) => (source, ends_in_compound),
        None => (script.to_string(), false),
    }
}

/// Runs a MongoDB JS script in V8 (Node.js) without streaming.
#[cfg(test)]
pub(crate) fn run_v8_mongo_script(
    client: Option<&Client>,
    db_name: &str,
    handle: &tokio::runtime::Handle,
    script: &str,
    max_rows: usize,
) -> DbResult<JsScriptOutput> {
    run_v8_mongo_script_streaming(client, db_name, handle, script, max_rows, None)
}

/// Like [`run_v8_mongo_script`], but reports console lines and statement results through
/// `progress` while the script runs.
pub(crate) fn run_v8_mongo_script_streaming(
    client: Option<&Client>,
    db_name: &str,
    handle: &tokio::runtime::Handle,
    script: &str,
    max_rows: usize,
    progress: Option<ScriptProgressSink>,
) -> DbResult<JsScriptOutput> {
    let node_bin = find_node_binary()
        .ok_or_else(|| DbError::Query("Node.js (V8) binary not found on this system".into()))?;
    let worker_path = ensure_worker_file()?;

    let logs = Arc::new(Mutex::new(Vec::new()));
    let write_ops = Arc::new(Mutex::new(Vec::new()));
    let final_result = Arc::new(Mutex::new(None));
    let statements = Arc::new(Mutex::new(Vec::new()));
    let (source, ends_in_compound) = prepare_script(script);

    let (port, _done) = spawn_bridge_server(BridgeContext {
        client: client.cloned(),
        db_name: db_name.to_string(),
        handle: handle.clone(),
        max_rows,
        script: source,
        logs: logs.clone(),
        write_ops: write_ops.clone(),
        final_result: final_result.clone(),
        statements: statements.clone(),
        debug_tx: None,
        progress,
        executed_sql: Some(script.trim().to_string()),
    })?;

    let mut cmd = Command::new(&node_bin);
    cmd.arg(&worker_path)
        .env("NIGHTDB_BRIDGE_PORT", port.to_string())
        .env("NIGHTDB_DEBUG", "0")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let output = cmd
        .output()
        .map_err(|e| DbError::Query(format!("Failed to launch Node.js V8 worker: {e}")))?;

    let res_opt = final_result.lock().ok().and_then(|mut g| g.take());
    match res_opt {
        Some(r) => build_script_output(
            r.map_err(|e| format!("JS execution error: {e}")),
            &logs,
            &write_ops,
            max_rows,
            &statements,
            ends_in_compound,
        ),
        None => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(DbError::Query(format!(
                "V8 worker exited without result (code {:?}): {}",
                output.status.code(),
                stderr.trim()
            )))
        }
    }
}

// ============================================================================
// Minimal RFC 6455 WebSocket + Chrome DevTools Protocol (CDP) Client
// ============================================================================

#[derive(Debug)]
enum CdpIncoming {
    Response {
        id: u64,
        result: Option<serde_json::Value>,
        error: Option<String>,
    },
    Event {
        method: String,
        params: serde_json::Value,
    },
    Closed,
}

struct CdpClient {
    writer: TcpStream,
    rx: mpsc::Receiver<CdpIncoming>,
    next_id: u64,
    pending_events: Vec<(String, serde_json::Value)>,
}

impl CdpClient {
    fn connect(port: u16, ws_path: &str) -> Result<Self, String> {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .map_err(|e| format!("CDP TCP connect failed: {e}"))?;
        let _ = stream.set_nodelay(true);

        let key_bytes: [u8; 16] = rand::random();
        let ws_key = base64::engine::general_purpose::STANDARD.encode(key_bytes);

        let handshake = format!(
            "GET {ws_path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {ws_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(handshake.as_bytes())
            .map_err(|e| format!("CDP handshake write failed: {e}"))?;

        let mut reader_stream = stream
            .try_clone()
            .map_err(|e| format!("CDP stream clone failed: {e}"))?;

        // Read HTTP upgrade headers byte-by-byte until \r\n\r\n so we don't over-read WS frames.
        let mut hdr = Vec::with_capacity(512);
        let mut byte = [0u8; 1];
        loop {
            reader_stream
                .read_exact(&mut byte)
                .map_err(|e| format!("CDP handshake read failed: {e}"))?;
            hdr.push(byte[0]);
            if hdr.ends_with(b"\r\n\r\n") {
                break;
            }
            if hdr.len() > 8192 {
                return Err("CDP handshake header too large".into());
            }
        }
        let hdr_str = String::from_utf8_lossy(&hdr);
        if !hdr_str.contains("101") {
            return Err(format!("CDP WebSocket upgrade failed: {hdr_str}"));
        }

        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("nightdb-cdp-reader".into())
            .spawn(move || {
                loop {
                    match read_ws_frame(&mut reader_stream) {
                        Ok(Some((opcode, payload))) => {
                            if opcode == 0x8 {
                                let _ = tx.send(CdpIncoming::Closed);
                                break;
                            }
                            if opcode == 0x1 || opcode == 0x0 {
                                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&payload)
                                {
                                    if let Some(id) = v.get("id").and_then(|x| x.as_u64()) {
                                        let err = v.get("error").map(|e| {
                                            e.get("message")
                                                .and_then(|m| m.as_str())
                                                .unwrap_or("CDP error")
                                                .to_string()
                                        });
                                        let res = v.get("result").cloned();
                                        let _ = tx.send(CdpIncoming::Response {
                                            id,
                                            result: res,
                                            error: err,
                                        });
                                    } else if let Some(method) =
                                        v.get("method").and_then(|m| m.as_str())
                                    {
                                        let params = v
                                            .get("params")
                                            .cloned()
                                            .unwrap_or(serde_json::Value::Null);
                                        let _ = tx.send(CdpIncoming::Event {
                                            method: method.to_string(),
                                            params,
                                        });
                                    }
                                }
                            }
                        }
                        Ok(None) | Err(_) => {
                            let _ = tx.send(CdpIncoming::Closed);
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn CDP reader thread: {e}"))?;

        Ok(Self {
            writer: stream,
            rx,
            next_id: 0,
            pending_events: Vec::new(),
        })
    }

    fn send_method(&mut self, method: &str, params: serde_json::Value) -> Result<u64, String> {
        self.next_id += 1;
        let id = self.next_id;
        let msg = serde_json::json!({
            "id": id,
            "method": method,
            "params": params,
        });
        let text = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
        write_ws_text_frame(&mut self.writer, text.as_bytes())
            .map_err(|e| format!("CDP write failed: {e}"))?;
        Ok(id)
    }

    fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let id = self.send_method(method, params)?;
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return Err(format!("CDP call '{method}' timed out"));
            }
            match self.rx.recv_timeout(rem) {
                Ok(CdpIncoming::Response {
                    id: resp_id,
                    result,
                    error,
                }) if resp_id == id => {
                    if let Some(err) = error {
                        return Err(err);
                    }
                    return Ok(result.unwrap_or(serde_json::Value::Null));
                }
                Ok(CdpIncoming::Response { .. }) => {}
                Ok(CdpIncoming::Event { method, params }) => {
                    self.pending_events.push((method, params));
                }
                Ok(CdpIncoming::Closed) => return Err("CDP connection closed".into()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(format!("CDP call '{method}' timed out"));
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err("CDP reader disconnected".into());
                }
            }
        }
    }

    fn drain_events(&mut self) -> Vec<(String, serde_json::Value)> {
        let mut out = std::mem::take(&mut self.pending_events);
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                CdpIncoming::Event { method, params } => out.push((method, params)),
                CdpIncoming::Closed => out.push(("__closed".into(), serde_json::Value::Null)),
                CdpIncoming::Response { .. } => {}
            }
        }
        out
    }
}

pub(crate) fn encode_ws_text_frame(payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let len = payload.len();
    let mut out = Vec::with_capacity(len + 14);
    out.push(0x81); // FIN + Text
    if len <= 125 {
        out.push(0x80 | (len as u8));
    } else if len <= 65535 {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    for (i, b) in payload.iter().enumerate() {
        out.push(b ^ mask[i % 4]);
    }
    out
}

fn write_ws_text_frame(stream: &mut TcpStream, payload: &[u8]) -> std::io::Result<()> {
    let mask: [u8; 4] = rand::random();
    let frame = encode_ws_text_frame(payload, mask);
    stream.write_all(&frame)?;
    stream.flush()
}

fn read_ws_frame(stream: &mut TcpStream) -> std::io::Result<Option<(u8, Vec<u8>)>> {
    let mut full_payload = Vec::new();
    let mut first_opcode = 0u8;
    loop {
        let mut header = [0u8; 2];
        if let Err(e) = stream.read_exact(&mut header) {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                return Ok(None);
            }
            return Err(e);
        }
        let fin = (header[0] & 0x80) != 0;
        let opcode = header[0] & 0x0F;
        if first_opcode == 0 {
            first_opcode = opcode;
        }
        let masked = (header[1] & 0x80) != 0;
        let mut len = (header[1] & 0x7F) as u64;
        if len == 126 {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext)?;
            len = u16::from_be_bytes(ext) as u64;
        } else if len == 127 {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext)?;
            len = u64::from_be_bytes(ext);
        }
        let mut mask_key = [0u8; 4];
        if masked {
            stream.read_exact(&mut mask_key)?;
        }
        let mut payload = vec![0u8; len as usize];
        stream.read_exact(&mut payload)?;
        if masked {
            for (i, b) in payload.iter_mut().enumerate() {
                *b ^= mask_key[i % 4];
            }
        }
        full_payload.extend_from_slice(&payload);
        if fin {
            return Ok(Some((first_opcode, full_payload)));
        }
    }
}

// ============================================================================
// Interactive V8 CDP Debug Session
// ============================================================================

fn is_sandbox_builtin_global(name: &str) -> bool {
    matches!(
        name,
        "Object"
            | "Function"
            | "Array"
            | "Number"
            | "parseFloat"
            | "parseInt"
            | "Infinity"
            | "NaN"
            | "undefined"
            | "Boolean"
            | "String"
            | "Symbol"
            | "Date"
            | "Promise"
            | "RegExp"
            | "Error"
            | "AggregateError"
            | "EvalError"
            | "RangeError"
            | "ReferenceError"
            | "SyntaxError"
            | "TypeError"
            | "URIError"
            | "globalThis"
            | "JSON"
            | "Math"
            | "Intl"
            | "ArrayBuffer"
            | "SharedArrayBuffer"
            | "Atomics"
            | "DataView"
            | "Uint8Array"
            | "Int8Array"
            | "Uint8ClampedArray"
            | "Int16Array"
            | "Uint16Array"
            | "Int32Array"
            | "Uint32Array"
            | "Float32Array"
            | "Float64Array"
            | "BigInt64Array"
            | "BigUint64Array"
            | "BigInt"
            | "Map"
            | "Set"
            | "WeakMap"
            | "WeakSet"
            | "WeakRef"
            | "FinalizationRegistry"
            | "Proxy"
            | "Reflect"
            | "decodeURI"
            | "decodeURIComponent"
            | "encodeURI"
            | "encodeURIComponent"
            | "escape"
            | "unescape"
            | "eval"
            | "isFinite"
            | "isNaN"
            | "console"
            | "print"
            | "db"
            | "ObjectId"
            | "ISODate"
            | "NumberLong"
            | "NumberDecimal"
            | "UUID"
            | "__nightdb_exec"
            | "__ndb_mark"
            | "__ndb_out"
            | "structuredClone"
            | "atob"
            | "btoa"
            | "fetch"
            | "URL"
            | "URLSearchParams"
            | "TextEncoder"
            | "TextDecoder"
            | "AbortController"
            | "AbortSignal"
            | "Event"
            | "EventTarget"
            | "crypto"
            | "performance"
    )
}

fn format_preview(obj: &serde_json::Value) -> Option<String> {
    let preview = obj.get("preview")?;
    let props = preview.get("properties")?.as_array()?;
    let subtype = preview.get("subtype").and_then(|v| v.as_str()).unwrap_or("");
    let overflow = preview
        .get("overflow")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if props.is_empty() {
        return None;
    }
    let parts: Vec<String> = props
        .iter()
        .take(4)
        .map(|p| {
            let k = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let val = p
                .get("value")
                .and_then(|v| v.as_str())
                .unwrap_or_else(|| p.get("type").and_then(|v| v.as_str()).unwrap_or("…"));
            if subtype == "array" {
                val.to_string()
            } else {
                format!("{k}: {val}")
            }
        })
        .collect();
    let ellipsis = if overflow || props.len() > 4 { ", …" } else { "" };
    if subtype == "array" {
        let desc = obj
            .get("description")
            .and_then(|v| v.as_str())
            .unwrap_or("Array");
        Some(format!("{desc} [{}{ellipsis}]", parts.join(", ")))
    } else {
        Some(format!("{{ {}{ellipsis} }}", parts.join(", ")))
    }
}

fn parse_remote_object(name: String, obj: &serde_json::Value) -> DebugVar {
    let type_name = obj
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("undefined")
        .to_string();
    let subtype = obj
        .get("subtype")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);
    let object_id = obj
        .get("objectId")
        .and_then(|v| v.as_str())
        .map(ToString::to_string);

    let value = if type_name == "undefined" {
        "undefined".to_string()
    } else if subtype.as_deref() == Some("null") {
        "null".to_string()
    } else if type_name == "string" {
        format!(
            "\"{}\"",
            obj.get("value").and_then(|v| v.as_str()).unwrap_or("")
        )
    } else if let Some(v) = obj.get("value") {
        v.to_string()
    } else if let Some(prev) = format_preview(obj) {
        prev
    } else if let Some(desc) = obj.get("description").and_then(|v| v.as_str()) {
        desc.to_string()
    } else if let Some(cls) = obj.get("className").and_then(|v| v.as_str()) {
        cls.to_string()
    } else {
        type_name.clone()
    };

    let expandable = object_id.is_some() && type_name == "object";
    DebugVar {
        name,
        value,
        type_name,
        subtype,
        object_id,
        expandable,
    }
}

fn fetch_object_properties(
    cdp: &mut CdpClient,
    object_id: &str,
) -> Result<Vec<DebugVar>, String> {
    let res = cdp.call(
        "Runtime.getProperties",
        serde_json::json!({
            "objectId": object_id,
            "ownProperties": true,
            "accessorPropertiesOnly": false,
            "generatePreview": true,
        }),
    )?;
    let mut vars = Vec::new();
    if let Some(arr) = res.get("result").and_then(|v| v.as_array()) {
        for prop in arr {
            let name = prop
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if name == "__proto__" {
                continue;
            }
            if let Some(val) = prop.get("value") {
                vars.push(parse_remote_object(name, val));
            }
        }
    }
    Ok(vars)
}

fn serialize_object_json(cdp: &mut CdpClient, object_id: &str) -> Result<String, String> {
    let res = cdp.call(
        "Runtime.callFunctionOn",
        serde_json::json!({
            "objectId": object_id,
            "functionDeclaration": "function() { try { const seen = new WeakSet(); const s = JSON.stringify(this, (k, v) => { if (typeof v === 'bigint') return v.toString(); if (v && typeof v === 'object') { if (seen.has(v)) return '[Circular]'; seen.add(v); } return v; }, 2); return s === undefined ? 'null' : s; } catch (e) { return JSON.stringify(String(this)); } }",
            "returnByValue": true,
        }),
    )?;
    if let Some(exc) = res.get("exceptionDetails") {
        let msg = exc
            .pointer("/exception/description")
            .or_else(|| exc.get("text"))
            .and_then(|v| v.as_str())
            .unwrap_or("Serialization failed");
        return Err(msg.to_string());
    }
    res.pointer("/result/value")
        .and_then(|v| v.as_str())
        .map(ToString::to_string)
        .ok_or_else(|| "Unable to serialize value as JSON".to_string())
}

fn eval_on_frame(
    cdp: &mut CdpClient,
    call_frame_id: Option<&str>,
    expression: &str,
) -> Result<DebugVar, String> {
    let res = if let Some(fid) = call_frame_id {
        cdp.call(
            "Debugger.evaluateOnCallFrame",
            serde_json::json!({
                "callFrameId": fid,
                "expression": expression,
                "generatePreview": true,
                "returnByValue": false,
            }),
        )?
    } else {
        cdp.call(
            "Runtime.evaluate",
            serde_json::json!({
                "expression": expression,
                "generatePreview": true,
                "returnByValue": false,
            }),
        )?
    };
    if let Some(exc) = res.get("exceptionDetails") {
        let msg = exc
            .get("exception")
            .and_then(|e| e.get("description"))
            .and_then(|d| d.as_str())
            .or_else(|| exc.get("text").and_then(|t| t.as_str()))
            .unwrap_or("Evaluation error")
            .to_string();
        return Err(msg);
    }
    let obj = res.get("result").unwrap_or(&serde_json::Value::Null);
    Ok(parse_remote_object(expression.to_string(), obj))
}

fn evaluate_watches(
    cdp: &mut CdpClient,
    call_frame_id: Option<&str>,
    watches: &[String],
) -> Vec<WatchResult> {
    watches
        .iter()
        .map(|expr| WatchResult {
            expression: expr.clone(),
            value: eval_on_frame(cdp, call_frame_id, expr),
        })
        .collect()
}

fn sync_breakpoints(
    cdp: &mut CdpClient,
    active_ids: &mut Vec<String>,
    lines: &[u32],
) {
    for bp_id in active_ids.drain(..) {
        let _ = cdp.call(
            "Debugger.removeBreakpoint",
            serde_json::json!({ "breakpointId": bp_id }),
        );
    }
    for &line in lines {
        if line == 0 {
            continue;
        }
        if let Ok(res) = cdp.call(
            "Debugger.setBreakpointByUrl",
            serde_json::json!({
                "lineNumber": line - 1,
                "url": USER_SCRIPT_URL,
                "columnNumber": 0,
            }),
        ) {
            if let Some(id) = res.get("breakpointId").and_then(|v| v.as_str()) {
                active_ids.push(id.to_string());
            }
        }
    }
}

/// Runs a MongoDB JS script under V8 Inspector (CDP) with full interactive debugging.
pub(crate) fn debug_v8_mongo_script(
    client: Option<&Client>,
    db_name: &str,
    handle: &tokio::runtime::Handle,
    script: &str,
    max_rows: usize,
    initial_breakpoints: Vec<u32>,
    initial_watches: Vec<String>,
    cmd_rx: mpsc::Receiver<DebugCommand>,
    event_tx: mpsc::Sender<DebugEvent>,
    aborted: Arc<AtomicBool>,
) -> DbResult<JsScriptOutput> {
    let node_bin = find_node_binary()
        .ok_or_else(|| DbError::Query("Node.js (V8) binary not found on this system".into()))?;
    let worker_path = ensure_worker_file()?;

    let logs = Arc::new(Mutex::new(Vec::new()));
    let write_ops = Arc::new(Mutex::new(Vec::new()));
    let final_result = Arc::new(Mutex::new(None));
    let statements = Arc::new(Mutex::new(Vec::new()));
    let (source, ends_in_compound) = prepare_script(script);

    let (bridge_port, bridge_done) = spawn_bridge_server(BridgeContext {
        client: client.cloned(),
        db_name: db_name.to_string(),
        handle: handle.clone(),
        max_rows,
        script: source,
        logs: logs.clone(),
        write_ops: write_ops.clone(),
        final_result: final_result.clone(),
        statements: statements.clone(),
        debug_tx: Some(event_tx.clone()),
        progress: None,
        executed_sql: None,
    })?;

    let mut cmd = Command::new(&node_bin);
    cmd.arg(&worker_path)
        .env("NIGHTDB_BRIDGE_PORT", bridge_port.to_string())
        .env("NIGHTDB_DEBUG", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child: Child = cmd
        .spawn()
        .map_err(|e| DbError::Query(format!("Failed to launch Node.js V8 debugger: {e}")))?;

    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| DbError::Query("Failed to capture V8 stderr".into()))?;

    // Wait for `Debugger listening on ws://127.0.0.1:<port>/<uuid>`
    let (ws_port, ws_path) = {
        let mut reader = BufReader::new(stderr);
        let mut found = None;
        let mut lines_buf = Vec::new();
        let mut line = String::new();
        for _ in 0..40 {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Some(idx) = line.find("ws://127.0.0.1:") {
                        let rest = &line[idx + "ws://127.0.0.1:".len()..];
                        if let Some(slash) = rest.find('/') {
                            if let Ok(p) = rest[..slash].parse::<u16>() {
                                let path = rest[slash..].trim().to_string();
                                found = Some((p, path));
                                break;
                            }
                        }
                    }
                    lines_buf.push(line.clone());
                }
            }
        }
        // Keep draining stderr in background so Node never blocks on stderr pipe.
        std::thread::spawn(move || {
            let mut sink = String::new();
            while reader.read_line(&mut sink).unwrap_or(0) > 0 {
                sink.clear();
            }
        });
        found.ok_or_else(|| {
            let _ = child.kill();
            DbError::Query(format!(
                "V8 Inspector did not start: {}",
                lines_buf.join(" ")
            ))
        })?
    };

    let mut cdp = CdpClient::connect(ws_port, &ws_path).map_err(|e| {
        let _ = child.kill();
        DbError::Query(format!("Failed to connect to V8 Inspector: {e}"))
    })?;

    let _ = cdp.call("Runtime.enable", serde_json::json!({}));
    let _ = cdp.call("Debugger.enable", serde_json::json!({}));
    let _ = cdp.call(
        "Debugger.setBlackboxPatterns",
        serde_json::json!({ "patterns": [r"^(?!(nightdb_query\.js|__nightdb_entry\.js)$).*$"] }),
    );
    let _ = cdp.call(
        "Debugger.setAsyncCallStackDepth",
        serde_json::json!({ "maxDepth": 0 }),
    );

    let mut active_bp_ids = Vec::new();
    let mut entry_handled = false;

    let _ = event_tx.send(DebugEvent::Started {
        engine: "V8 (Node.js CDP)".into(),
    });

    let _ = cdp.call("Runtime.runIfWaitingForDebugger", serde_json::json!({}));

    let mut script_urls: HashMap<String, String> = HashMap::new();
    let mut current_frames: Vec<DebugFrame> = Vec::new();
    let mut selected_frame_idx: usize = 0;
    let mut watches = initial_watches;
    let mut is_paused = false;

    loop {
        if aborted.load(Ordering::SeqCst) {
            let _ = child.kill();
            let _ = child.wait();
            return build_script_output(
                Err("Debug session aborted by user".into()),
                &logs,
                &write_ops,
                max_rows,
                &statements,
                ends_in_compound,
            );
        }

        // Process CDP events.
        for (method, params) in cdp.drain_events() {
            match method.as_str() {
                "Debugger.scriptParsed" => {
                    if let (Some(sid), Some(url)) = (
                        params.get("scriptId").and_then(|v| v.as_str()),
                        params.get("url").and_then(|v| v.as_str()),
                    ) {
                        script_urls.insert(sid.to_string(), url.to_string());
                    }
                }
                "Debugger.paused" => {
                    let reason = params
                        .get("reason")
                        .and_then(|v| v.as_str())
                        .unwrap_or("paused")
                        .to_string();
                    let raw_frames = params
                        .get("callFrames")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();

                    // Check if top frame is inside user script; if not, step out of Node/VM wrapper.
                    let top_url = raw_frames
                        .first()
                        .and_then(|f| {
                            f.get("url")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                                .or_else(|| {
                                    f.get("location")
                                        .and_then(|l| l.get("scriptId"))
                                        .and_then(|s| s.as_str())
                                        .and_then(|sid| script_urls.get(sid).map(String::as_str))
                                })
                        })
                        .unwrap_or("");

                    if top_url == "__nightdb_entry.js" && !entry_handled {
                        entry_handled = true;
                        let bps = if initial_breakpoints.is_empty() {
                            vec![1]
                        } else {
                            initial_breakpoints.clone()
                        };
                        sync_breakpoints(&mut cdp, &mut active_bp_ids, &bps);
                        let _ = cdp.send_method("Debugger.resume", serde_json::json!({}));
                        continue;
                    }

                    if top_url != USER_SCRIPT_URL {
                        let has_user_frame = raw_frames.iter().any(|f| {
                            let u = f.get("url").and_then(|v| v.as_str()).unwrap_or("");
                            u == USER_SCRIPT_URL
                        });
                        if has_user_frame {
                            let _ = cdp.send_method("Debugger.stepOut", serde_json::json!({}));
                        } else {
                            let _ = cdp.send_method("Debugger.resume", serde_json::json!({}));
                        }
                        continue;
                    }

                    let mut parsed_frames = Vec::new();
                    for (idx, rf) in raw_frames.iter().enumerate() {
                        let frame_url = rf
                            .get("url")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                rf.get("location")
                                    .and_then(|l| l.get("scriptId"))
                                    .and_then(|s| s.as_str())
                                    .and_then(|sid| script_urls.get(sid).map(String::as_str))
                            })
                            .unwrap_or("");
                        if frame_url != USER_SCRIPT_URL {
                            continue;
                        }
                        let call_frame_id = rf
                            .get("callFrameId")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let fn_name = rf
                            .get("functionName")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or("<top-level>")
                            .to_string();
                        let loc = rf.get("location").unwrap_or(&serde_json::Value::Null);
                        let line = loc
                            .get("lineNumber")
                            .and_then(|v| v.as_u64())
                            .map(|n| (n + 1) as u32)
                            .unwrap_or(1);
                        let column = loc
                            .get("columnNumber")
                            .and_then(|v| v.as_u64())
                            .map(|n| (n + 1) as u32)
                            .unwrap_or(1);

                        let mut scopes = Vec::new();
                        if idx < 16 {
                            if let Some(chain) = rf.get("scopeChain").and_then(|v| v.as_array()) {
                                for sc in chain {
                                    let stype = sc
                                        .get("type")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("other");
                                    let kind = match stype {
                                        "local" => DebugScopeKind::Local,
                                        "closure" => DebugScopeKind::Closure,
                                        "script" => DebugScopeKind::Script,
                                        "block" => DebugScopeKind::Block,
                                        "catch" => DebugScopeKind::Catch,
                                        "with" => DebugScopeKind::With,
                                        "global" => DebugScopeKind::Global,
                                        other => DebugScopeKind::Other(other.to_string()),
                                    };
                                    let oid = sc
                                        .get("object")
                                        .and_then(|o| o.get("objectId"))
                                        .and_then(|v| v.as_str())
                                        .map(ToString::to_string);
                                    let vars = if let Some(ref id) = oid {
                                        let mut props =
                                            fetch_object_properties(&mut cdp, id).unwrap_or_default();
                                        if matches!(kind, DebugScopeKind::Global) {
                                            props.retain(|v| !is_sandbox_builtin_global(&v.name));
                                        }
                                        props
                                    } else {
                                        Vec::new()
                                    };
                                    if matches!(kind, DebugScopeKind::Global) && vars.is_empty() {
                                        continue;
                                    }
                                    let sname = sc
                                        .get("name")
                                        .and_then(|v| v.as_str())
                                        .filter(|s| !s.is_empty())
                                        .map(ToString::to_string);
                                    scopes.push(DebugScope {
                                        kind,
                                        name: sname,
                                        object_id: oid,
                                        vars,
                                    });
                                }
                            }
                        }

                        parsed_frames.push(DebugFrame {
                            call_frame_id,
                            function_name: fn_name,
                            line,
                            column,
                            scopes,
                        });
                    }

                    current_frames = parsed_frames;
                    selected_frame_idx = 0;
                    is_paused = true;

                    let top_fid = current_frames.first().map(|f| f.call_frame_id.as_str());
                    let watch_results = evaluate_watches(&mut cdp, top_fid, &watches);
                    let (line, column) = current_frames
                        .first()
                        .map(|f| (f.line, f.column))
                        .unwrap_or((1, 1));

                    let _ = event_tx.send(DebugEvent::Paused(DebugPausedState {
                        reason,
                        line,
                        column,
                        frames: current_frames.clone(),
                        selected_frame: 0,
                        watches: watch_results,
                    }));
                }
                "Debugger.resumed" => {
                    is_paused = false;
                    let _ = event_tx.send(DebugEvent::Resumed);
                }
                "__closed" => break,
                _ => {}
            }
        }

        // Process UI commands.
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                DebugCommand::Continue => {
                    let _ = cdp.send_method("Debugger.resume", serde_json::json!({}));
                }
                DebugCommand::StepOver => {
                    let _ = cdp.send_method("Debugger.stepOver", serde_json::json!({}));
                }
                DebugCommand::StepInto => {
                    let _ = cdp.send_method("Debugger.stepInto", serde_json::json!({}));
                }
                DebugCommand::StepOut => {
                    let _ = cdp.send_method("Debugger.stepOut", serde_json::json!({}));
                }
                DebugCommand::Pause => {
                    let _ = cdp.send_method("Debugger.pause", serde_json::json!({}));
                }
                DebugCommand::Abort => {
                    aborted.store(true, Ordering::SeqCst);
                    let _ = child.kill();
                    let _ = child.wait();
                    return build_script_output(
                        Err("Debug session stopped by user".into()),
                        &logs,
                        &write_ops,
                        max_rows,
                        &statements,
                        ends_in_compound,
                    );
                }
                DebugCommand::SetBreakpoints { lines } => {
                    sync_breakpoints(&mut cdp, &mut active_bp_ids, &lines);
                }
                DebugCommand::Eval {
                    request_id,
                    call_frame_id,
                    expression,
                } => {
                    let fid = call_frame_id.as_deref().or_else(|| {
                        current_frames
                            .get(selected_frame_idx)
                            .map(|f| f.call_frame_id.as_str())
                    });
                    let result = eval_on_frame(&mut cdp, fid, &expression);
                    let _ = event_tx.send(DebugEvent::EvalResult {
                        request_id,
                        expression,
                        result,
                    });
                }
                DebugCommand::GetProperties {
                    request_id,
                    object_id,
                } => {
                    let result = fetch_object_properties(&mut cdp, &object_id);
                    let _ = event_tx.send(DebugEvent::PropertiesResult {
                        request_id,
                        object_id,
                        result,
                    });
                }
                DebugCommand::SerializeJson {
                    request_id,
                    object_id,
                } => {
                    let result = serialize_object_json(&mut cdp, &object_id);
                    let _ = event_tx.send(DebugEvent::JsonSerialized { request_id, result });
                }
                DebugCommand::SetWatches { expressions } => {
                    watches = expressions;
                    if is_paused {
                        let fid = current_frames
                            .get(selected_frame_idx)
                            .map(|f| f.call_frame_id.as_str());
                        let updated = evaluate_watches(&mut cdp, fid, &watches);
                        let _ = event_tx.send(DebugEvent::WatchesUpdated(updated));
                    }
                }
                DebugCommand::SelectFrame { frame_index } => {
                    if frame_index < current_frames.len() {
                        selected_frame_idx = frame_index;
                        if is_paused {
                            let fid = current_frames
                                .get(selected_frame_idx)
                                .map(|f| f.call_frame_id.as_str());
                            let updated = evaluate_watches(&mut cdp, fid, &watches);
                            let _ = event_tx.send(DebugEvent::WatchesUpdated(updated));
                        }
                    }
                }
            }
        }

        if bridge_done.load(Ordering::SeqCst) {
            // Give Node a brief moment to exit cleanly, then terminate if inspector keeps it open.
            for _ in 0..10 {
                if let Ok(Some(_)) = child.try_wait() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = child.kill();
            break;
        }
        if let Ok(Some(_)) = child.try_wait() {
            if bridge_done.load(Ordering::SeqCst) {
                break;
            }
        }

        std::thread::sleep(Duration::from_millis(15));
    }

    let _ = child.wait();
    let res_opt = final_result.lock().ok().and_then(|mut g| g.take());
    match res_opt {
        Some(r) => build_script_output(
            r.map_err(|e| format!("JS execution error: {e}")),
            &logs,
            &write_ops,
            max_rows,
            &statements,
            ends_in_compound,
        ),
        None => Err(DbError::Query(
            "V8 debug session ended without returning a result".into(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_masked_websocket_text_frame() {
        let frame = encode_ws_text_frame(b"hi", [1, 2, 3, 4]);
        assert_eq!(frame[0], 0x81);
        assert_eq!(frame[1], 0x82);
        assert_eq!(&frame[2..6], &[1, 2, 3, 4]);
        assert_eq!(frame[6], b'h' ^ 1);
        assert_eq!(frame[7], b'i' ^ 2);
    }

    #[test]
    fn runs_v8_script_and_captures_logs_when_node_present() {
        if !is_v8_node_available() {
            return;
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        let script = r#"
            const items = [1, 2, 3].map(x => x * 10);
            print("sum =", items.reduce((a, b) => a + b, 0));
            items;
        "#;
        let out = run_v8_mongo_script(None, "test", rt.handle(), script, 100).unwrap();
        assert_eq!(out.logs, vec!["sum = 60"]);
        assert_eq!(out.docs.len(), 3);
    }

    #[test]
    fn streams_logs_and_statement_results_while_script_runs() {
        if !is_v8_node_available() {
            return;
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        let events: Arc<Mutex<Vec<ScriptProgress>>> = Arc::new(Mutex::new(Vec::new()));
        let sink_events = events.clone();
        let sink: ScriptProgressSink = Arc::new(move |p| {
            sink_events.lock().unwrap().push(p);
        });
        let script = r#"
            console.log("first");
            const n = 2 + 3;
            print("second");
            n;
        "#;
        let out = run_v8_mongo_script_streaming(None, "test", rt.handle(), script, 100, Some(sink))
            .unwrap();
        let events = events.lock().unwrap();
        let logs: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                ScriptProgress::Log(line) => Some(line.as_str()),
                ScriptProgress::Result(_) => None,
            })
            .collect();
        assert_eq!(logs, vec!["first", "second"]);
        // Console lines are streamed as they happen, before the script ends.
        assert!(matches!(events.first(), Some(ScriptProgress::Log(line)) if line == "first"));
        assert_eq!(out.logs, vec!["first".to_string(), "second".to_string()]);
    }

    #[test]
    fn yields_one_result_per_database_statement() {
        if !is_v8_node_available() {
            return;
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        // No client is attached, so each call fails; the statement still counts as database work.
        let script = r#"
            const ids = [1];
            const op = (n) => { try { db.a.countDocuments({}); } catch (e) {} return n; };
            op(4);
            ids.push(2);
            op(0);
            "done";
        "#;
        let out = run_v8_mongo_script(None, "test", rt.handle(), script, 100).unwrap();
        let values: Vec<_> = out.statements.iter().map(|s| s.value.clone()).collect();
        assert_eq!(values, vec![serde_json::json!(4), serde_json::json!(0)]);
    }

    #[test]
    fn keeps_earlier_statements_when_a_later_one_fails() {
        if !is_v8_node_available() {
            return;
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        let script = r#"
            const op = () => { try { db.a.countDocuments({}); } catch (e) {} return 7; };
            op();
            missing();
        "#;
        let out = run_v8_mongo_script(None, "test", rt.handle(), script, 100).unwrap();
        assert_eq!(out.statements.len(), 1);
        let error = out.error.expect("script failed");
        assert!(error.contains("missing is not defined"), "{error}");
        assert!(!error.contains("__ndb_"), "{error}");
    }

    #[test]
    fn debugs_v8_script_with_breakpoint_step_and_watch() {
        if !is_v8_node_available() {
            return;
        }
        let rt = tokio::runtime::Runtime::new().unwrap();
        let script = "let x = 10;\nlet y = x + 5;\ny * 2;";
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (evt_tx, evt_rx) = mpsc::channel();
        let aborted = Arc::new(AtomicBool::new(false));

        let handle = rt.handle().clone();
        let worker = std::thread::spawn(move || {
            debug_v8_mongo_script(
                None,
                "test",
                &handle,
                script,
                100,
                vec![2],
                vec!["x".into()],
                cmd_rx,
                evt_tx,
                aborted,
            )
        });

        // Wait for initial pause at line 2.
        let mut saw_pause_2 = false;
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if let Ok(evt) = evt_rx.try_recv() {
                if let DebugEvent::Paused(state) = evt {
                    assert_eq!(state.line, 2);
                    assert_eq!(state.watches[0].expression, "x");
                    assert_eq!(
                        state.watches[0].value.as_ref().unwrap().value,
                        "10"
                    );
                    saw_pause_2 = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_pause_2, "Expected debugger to pause at line 2");

        // Step over to line 3, then evaluate `y`.
        cmd_tx.send(DebugCommand::StepOver).unwrap();
        let mut saw_pause_3 = false;
        while Instant::now() < deadline {
            if let Ok(evt) = evt_rx.try_recv() {
                if let DebugEvent::Paused(state) = evt {
                    if state.line == 3 {
                        saw_pause_3 = true;
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_pause_3, "Expected debugger to step over to line 3");

        cmd_tx
            .send(DebugCommand::Eval {
                request_id: 42,
                call_frame_id: None,
                expression: "y".into(),
            })
            .unwrap();
        let mut saw_eval = false;
        while Instant::now() < deadline {
            if let Ok(evt) = evt_rx.try_recv() {
                if let DebugEvent::EvalResult {
                    request_id: 42,
                    result,
                    ..
                } = evt
                {
                    assert_eq!(result.unwrap().value, "15");
                    saw_eval = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(saw_eval, "Expected eval result for y == 15");

        cmd_tx.send(DebugCommand::Continue).unwrap();
        let out = worker.join().unwrap().unwrap();
        assert_eq!(out.docs.len(), 1);
    }

    #[test]
    fn runs_v8_script_with_node_require_fs_and_top_level_await() {
        if !is_v8_node_available() {
            return;
        }
        let temp_file = std::env::temp_dir().join(format!(
            "nightdb_v8_fs_test_{}.json",
            std::process::id()
        ));
        std::fs::write(&temp_file, r#"{"hello":"world","n":42}"#).unwrap();
        let escaped_path = temp_file.to_string_lossy().replace('\\', "\\\\");

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Synchronous require("fs") + Buffer
        let sync_script = format!(
            r#"
            const fs = require("fs");
            const raw = fs.readFileSync("{escaped_path}", "utf8");
            const parsed = JSON.parse(raw);
            ({{ ...parsed, hasBuffer: Buffer.isBuffer(Buffer.from("ok")) }});
            "#
        );
        let doc_field = |val: &MongoValue, key: &str| -> Option<MongoValue> {
            match val {
                MongoValue::Document(entries) => {
                    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
                }
                _ => None,
            }
        };

        let sync_out =
            run_v8_mongo_script(None, "test", rt.handle(), &sync_script, 100).unwrap();
        assert_eq!(sync_out.docs.len(), 1);
        assert_eq!(
            doc_field(&sync_out.docs[0], "hello"),
            Some(MongoValue::String("world".into()))
        );
        assert_eq!(doc_field(&sync_out.docs[0], "n"), Some(MongoValue::Int32(42)));
        assert_eq!(
            doc_field(&sync_out.docs[0], "hasBuffer"),
            Some(MongoValue::Boolean(true))
        );

        // 2. Top-level await + fs.promises + setTimeout Promise
        let await_script = format!(
            r#"
            const fs = require("fs/promises");
            const raw = await fs.readFile("{escaped_path}", "utf8");
            await new Promise((r) => setTimeout(r, 10));
            return JSON.parse(raw);
            "#
        );
        let await_out =
            run_v8_mongo_script(None, "test", rt.handle(), &await_script, 100).unwrap();
        assert_eq!(await_out.docs.len(), 1);
        assert_eq!(
            doc_field(&await_out.docs[0], "hello"),
            Some(MongoValue::String("world".into()))
        );
        assert_eq!(doc_field(&await_out.docs[0], "n"), Some(MongoValue::Int32(42)));

        // 3. Async function returning a Promise
        let promise_script = r#"
            async function run() {
                return { ok: true, sum: 2 + 3 };
            }
            run();
        "#;
        let promise_out =
            run_v8_mongo_script(None, "test", rt.handle(), promise_script, 100).unwrap();
        assert_eq!(promise_out.docs.len(), 1);
        assert_eq!(
            doc_field(&promise_out.docs[0], "ok"),
            Some(MongoValue::Boolean(true))
        );
        assert_eq!(
            doc_field(&promise_out.docs[0], "sum"),
            Some(MongoValue::Int32(5))
        );

        let _ = std::fs::remove_file(&temp_file);
    }
}
