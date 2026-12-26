use crate::app::{enqueue_bg_event, BgEvent};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufRead, Write};
use std::os::windows::process::CommandExt;
use std::process::Command;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, ServerOptions};
use tokio::sync::oneshot;
use url::Url;

pub const PIPE_NAME: &str = r"\\.\pipe\edgey-agent";
pub const DEFAULT_AGENT_VIEWPORT: (i32, i32) = (1280, 800);
pub const AGENT_LOG_CAP: usize = 200;
const ERROR_PIPE_BUSY: i32 = 231;
const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;

static PIPE_SERVER_STARTED: OnceLock<()> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipeRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
    /// What the app that asks calls itself.
    #[serde(default)]
    pub client: Option<String>,
}

/// The names of the apps that use Edgey right now, one for each connection.
static CLIENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());

pub fn connected_clients() -> Vec<String> {
    CLIENTS.lock().map(|c| c.clone()).unwrap_or_default()
}

/// Keeps an app in `CLIENTS` for as long as its connection lasts.
struct ClientName(String);

impl ClientName {
    fn new(name: String) -> Self {
        if let Ok(mut c) = CLIENTS.lock() {
            c.push(name.clone());
        }
        ClientName(name)
    }
}

impl Drop for ClientName {
    fn drop(&mut self) {
        if let Ok(mut c) = CLIENTS.lock() {
            if let Some(at) = c.iter().position(|n| *n == self.0) {
                c.swap_remove(at);
            }
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipeResponse {
    pub id: u64,
    pub ok: bool,
    #[serde(default)]
    pub result: Value,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct AgentRpcRequest {
    pub req: PipeRequest,
    pub reply: Arc<Mutex<Option<oneshot::Sender<PipeResponse>>>>,
}

impl AgentRpcRequest {
    pub fn reply_ok(&self, result: Value) {
        if let Ok(mut g) = self.reply.lock() {
            if let Some(tx) = g.take() {
                let _ = tx.send(PipeResponse {
                    id: self.req.id,
                    ok: true,
                    result,
                    error: None,
                });
            }
        }
    }

    pub fn reply_err(&self, msg: impl Into<String>) {
        if let Ok(mut g) = self.reply.lock() {
            if let Some(tx) = g.take() {
                let _ = tx.send(PipeResponse {
                    id: self.req.id,
                    ok: false,
                    result: Value::Null,
                    error: Some(msg.into()),
                });
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentConsoleEntry {
    pub level: String,
    pub text: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNetworkEntry {
    pub request_id: String,
    pub url: String,
    pub method: String,
    pub resource_type: String,
    pub status: Option<u16>,
    pub status_text: String,
    pub mime_type: String,
    pub failed: bool,
    pub error_text: String,
    pub started_ms: u64,
    pub duration_ms: Option<u64>,
}

pub fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Validates and normalizes URLs passed by AI agents, enforcing internal scheme blocks.
pub fn validate_agent_url(raw: &str, allow_file_urls: bool) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL must not be empty.".to_string());
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("edgey://")
        || lower.starts_with("chrome://")
        || lower.starts_with("chrome-extension://")
        || lower.starts_with("extension://")
        || lower.starts_with("edge://")
        || lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("data:")
        || lower.starts_with("blob:")
    {
        return Err(format!("Blocked URL scheme for agent access: {trimmed}"));
    }

    let bytes = trimmed.as_bytes();
    let is_win_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let is_file = lower.starts_with("file://") || is_win_drive || trimmed.starts_with("\\\\");
    if is_file {
        if !allow_file_urls {
            return Err("file:// URLs are disabled in AI Agent settings.".to_string());
        }
        if lower.starts_with("file://") {
            return Ok(trimmed.to_string());
        }
        return Url::from_file_path(trimmed)
            .map(String::from)
            .map_err(|_| format!("Invalid file path: {trimmed}"));
    }

    if lower == "about:blank" || lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(trimmed.to_string());
    }

    if lower.contains("://") {
        return Err(format!("Blocked URL scheme for agent access: {trimmed}"));
    }

    if trimmed.contains(char::is_whitespace) {
        return Err(format!("Invalid URL: {trimmed}"));
    }

    let host_part = lower.split(['/', '?', '#']).next().unwrap_or(&lower);
    let host_only = host_part.split(':').next().unwrap_or(host_part);
    if host_only == "localhost"
        || host_only == "127.0.0.1"
        || host_only.parse::<std::net::Ipv4Addr>().is_ok()
    {
        Ok(format!("http://{trimmed}"))
    } else if host_only.contains('.') {
        Ok(format!("https://{trimmed}"))
    } else {
        Err(format!("Invalid URL: {trimmed}"))
    }
}

/// Starts the same-user Windows Named Pipe server on a dedicated background thread.
pub fn start_agent_pipe_server() {
    if PIPE_SERVER_STARTED.set(()).is_err() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("edgey-agent-pipe".to_string())
        .spawn(|| {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(_) => return,
            };
            rt.block_on(run_pipe_server_loop(PIPE_NAME.to_string(), |rpc| {
                enqueue_bg_event(BgEvent::AgentRpc(rpc));
            }, |delta| {
                enqueue_bg_event(BgEvent::AgentConnectionChanged(delta));
            }));
        });
}

async fn run_pipe_server_loop<F, C>(pipe_name: String, on_rpc: F, on_conn: C)
where
    F: Fn(AgentRpcRequest) + Send + Sync + 'static,
    C: Fn(i32) + Send + Sync + 'static,
{
    let on_rpc = Arc::new(on_rpc);
    let on_conn = Arc::new(on_conn);
    let mut first = true;
    loop {
        let server = match ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create(&pipe_name)
        {
            Ok(s) => {
                first = false;
                s
            }
            Err(_) => {
                // Another Edgey window currently owns the pipe; retry so we automatically
                // take over if that window closes.
                let delay = if first {
                    Duration::from_millis(500)
                } else {
                    Duration::from_millis(100)
                };
                tokio::time::sleep(delay).await;
                continue;
            }
        };

        if server.connect().await.is_err() {
            continue;
        }

        let on_rpc_c = on_rpc.clone();
        let on_conn_c = on_conn.clone();
        tokio::spawn(async move {
            on_conn_c(1);
            let (reader, mut writer) = tokio::io::split(server);
            let mut lines = BufReader::new(reader).lines();
            let mut client: Option<ClientName> = None;
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                let req = match serde_json::from_str::<PipeRequest>(&line) {
                    Ok(r) => r,
                    Err(e) => {
                        let resp = PipeResponse {
                            id: 0,
                            ok: false,
                            result: Value::Null,
                            error: Some(format!("Invalid request JSON: {e}")),
                        };
                        if let Ok(mut out) = serde_json::to_string(&resp) {
                            out.push('\n');
                            let _ = writer.write_all(out.as_bytes()).await;
                            let _ = writer.flush().await;
                        }
                        continue;
                    }
                };
                if client.is_none() {
                    if let Some(name) = req.client.clone() {
                        client = Some(ClientName::new(name));
                        on_conn_c(0);
                    }
                }
                let req_id = req.id;
                let (tx, rx) = oneshot::channel();
                let rpc = AgentRpcRequest {
                    req,
                    reply: Arc::new(Mutex::new(Some(tx))),
                };
                on_rpc_c(rpc);

                let resp = match tokio::time::timeout(Duration::from_secs(60), rx).await {
                    Ok(Ok(r)) => r,
                    Ok(Err(_)) => PipeResponse {
                        id: req_id,
                        ok: false,
                        result: Value::Null,
                        error: Some("Browser closed before responding.".to_string()),
                    },
                    Err(_) => PipeResponse {
                        id: req_id,
                        ok: false,
                        result: Value::Null,
                        error: Some("Request timed out after 60s.".to_string()),
                    },
                };

                if let Ok(mut out) = serde_json::to_string(&resp) {
                    out.push('\n');
                    if writer.write_all(out.as_bytes()).await.is_err() {
                        break;
                    }
                    if writer.flush().await.is_err() {
                        break;
                    }
                }
            }
            drop(client);
            on_conn_c(-1);
        });
    }
}

/// Runs the MCP JSON-RPC 2.0 server on stdin/stdout (`edgey.exe --mcp`).
pub fn run_mcp_stdio() {
    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("[edgey-mcp] Failed to start runtime: {e}");
            std::process::exit(1);
        }
    };

    let mut pipe_client: Option<NamedPipeClient> = None;
    let mut next_pipe_id: u64 = 1;
    let mut client_name: Option<String> = None;

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();

    for line_res in stdin.lock().lines() {
        let Ok(line) = line_res else {
            break;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                let _ = write_json_line(&mut out, &err_resp);
                continue;
            }
        };

        let id = msg.get("id").cloned();
        let method_opt = msg
            .as_object()
            .and_then(|o| o.get("method"))
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        // Notifications have no id and require no response.
        let Some(req_id) = id else {
            continue;
        };

        let Some(method) = method_opt else {
            let err_resp = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": { "code": -32600, "message": "Invalid Request" }
            });
            if write_json_line(&mut out, &err_resp).is_err() {
                break;
            }
            continue;
        };

        let resp = match method.as_str() {
            "initialize" => {
                client_name = params
                    .pointer("/clientInfo/name")
                    .and_then(|v| v.as_str())
                    .map(|n| n.chars().take(60).collect());
                let requested = params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-03-26");
                let protocol_version = match requested {
                    "2024-11-05" | "2025-03-26" | "2025-06-18" => requested,
                    _ => "2025-03-26",
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": protocol_version,
                        "capabilities": { "tools": {} },
                        "serverInfo": {
                            "name": "edgey",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    }
                })
            }
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {
                    "tools": mcp_tool_definitions()
                }
            }),
            "tools/call" => {
                let tool_name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let pid = next_pipe_id;
                next_pipe_id += 1;
                let pipe_req = PipeRequest {
                    id: pid,
                    method: tool_name,
                    params: args,
                    client: client_name.clone(),
                };
                let call_res = rt.block_on(send_pipe_request_with_retry(&mut pipe_client, &pipe_req));
                match call_res {
                    Ok(pr) if pr.ok => {
                        if let Some(b64) = pr.result.get("__image_base64").and_then(|v| v.as_str()) {
                            let mut meta = pr.result.clone();
                            if let Some(obj) = meta.as_object_mut() {
                                obj.remove("__image_base64");
                            }
                            let meta_text = serde_json::to_string(&meta).unwrap_or_default();
                            json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": {
                                    "content": [
                                        {
                                            "type": "image",
                                            "data": b64,
                                            "mimeType": "image/jpeg"
                                        },
                                        {
                                            "type": "text",
                                            "text": meta_text
                                        }
                                    ],
                                    "isError": false
                                }
                            })
                        } else {
                            let text = if let Some(s) = pr.result.as_str() {
                                s.to_string()
                            } else {
                                serde_json::to_string_pretty(&pr.result).unwrap_or_default()
                            };
                            json!({
                                "jsonrpc": "2.0",
                                "id": req_id,
                                "result": {
                                    "content": [{ "type": "text", "text": text }],
                                    "isError": false
                                }
                            })
                        }
                    }
                    Ok(pr) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{
                                "type": "text",
                                "text": pr.error.unwrap_or_else(|| "Tool call failed.".to_string())
                            }],
                            "isError": true
                        }
                    }),
                    Err(err) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [{ "type": "text", "text": err }],
                            "isError": true
                        }
                    }),
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {method}")
                }
            }),
        };

        if write_json_line(&mut out, &resp).is_err() {
            break;
        }
    }
}

fn write_json_line(out: &mut impl Write, val: &Value) -> std::io::Result<()> {
    let mut line = serde_json::to_string(val).unwrap_or_else(|_| "{}".to_string());
    line.push('\n');
    out.write_all(line.as_bytes())?;
    out.flush()
}

async fn connect_pipe_with_autolaunch(pipe_name: &str, allow_launch: bool) -> Result<NamedPipeClient, String> {
    let mut launched = false;
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut busy_deadline: Option<Instant> = None;

    loop {
        match ClientOptions::new().open(pipe_name) {
            Ok(client) => return Ok(client),
            Err(err) => {
                let raw = err.raw_os_error();
                if raw == Some(ERROR_PIPE_BUSY) {
                    let bd = *busy_deadline.get_or_insert_with(|| Instant::now() + Duration::from_secs(3));
                    if Instant::now() < bd {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        continue;
                    }
                    return Err("Timed out waiting for Edgey agent pipe (busy).".to_string());
                }
                if err.kind() == std::io::ErrorKind::NotFound {
                    if allow_launch && !launched && !crate::window::has_running_normal_edgey_window() {
                        launched = true;
                        if let Ok(exe) = std::env::current_exe() {
                            let _ = Command::new(exe)
                                .creation_flags(CREATE_NEW_PROCESS_GROUP)
                                .spawn();
                        }
                    }
                    if Instant::now() < deadline {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        continue;
                    }
                    return Err("Could not connect to Edgey browser pipe (timed out after 10s).".to_string());
                }
                return Err(format!("Failed to open Edgey pipe: {err}"));
            }
        }
    }
}

async fn send_pipe_request_with_retry(
    client_slot: &mut Option<NamedPipeClient>,
    req: &PipeRequest,
) -> Result<PipeResponse, String> {
    for attempt in 0..2 {
        if client_slot.is_none() {
            *client_slot = Some(connect_pipe_with_autolaunch(PIPE_NAME, true).await?);
        }
        let Some(client) = client_slot.as_mut() else {
            continue;
        };
        let mut line = serde_json::to_string(req).map_err(|e| format!("Serialize error: {e}"))?;
        line.push('\n');

        let write_ok = client.write_all(line.as_bytes()).await.is_ok() && client.flush().await.is_ok();
        if !write_ok {
            *client_slot = None;
            if attempt == 0 {
                continue;
            }
            return Err("Failed writing to Edgey pipe.".to_string());
        }

        let mut reader = BufReader::new(client);
        let mut resp_line = String::new();
        match tokio::time::timeout(Duration::from_secs(65), reader.read_line(&mut resp_line)).await {
            Ok(Ok(n)) if n > 0 => {
                let parsed = serde_json::from_str::<PipeResponse>(resp_line.trim())
                    .map_err(|e| format!("Invalid pipe response JSON: {e}"))?;
                return Ok(parsed);
            }
            Ok(Ok(_)) | Ok(Err(_)) => {
                *client_slot = None;
                if attempt == 0 {
                    continue;
                }
                return Err("Edgey closed the pipe connection.".to_string());
            }
            Err(_) => {
                *client_slot = None;
                return Err("Timed out waiting for Edgey response.".to_string());
            }
        }
    }
    Err("Failed to communicate with Edgey.".to_string())
}

pub fn mcp_tool_definitions() -> Value {
    json!([
        {
            "name": "list_workspaces",
            "description": "List all Edgey workspaces with IDs, names, and tab counts.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "create_workspace",
            "description": "Create a new Edgey workspace (or return the existing one if the name already exists).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Workspace name." }
                },
                "required": ["name"]
            }
        },
        {
            "name": "list_tabs",
            "description": "List agent-accessible tabs (tabs opened by the agent or explicitly shared by the user).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional workspace name or ID filter." }
                }
            }
        },
        {
            "name": "open_tab",
            "description": "Open a new agent-scoped tab, optionally targeting or creating a workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "URL to open (http/https/localhost/about:blank)." },
                    "workspace": { "type": "string", "description": "Target workspace name or ID." },
                    "create_workspace": { "type": "boolean", "description": "Create the workspace if it does not exist." },
                    "activate": { "type": "boolean", "description": "Whether to show the tab in the window. By default it is shown when you start working and while the user is watching your tab. Pass false to keep it in the background, where it uses the viewport size." },
                    "viewport": {
                        "type": "object",
                        "description": "Page size in the background (default 1280x800). A tab opened with this stays in the background unless activate is true.",
                        "properties": {
                            "width": { "type": "integer", "minimum": 320, "maximum": 3840 },
                            "height": { "type": "integer", "minimum": 240, "maximum": 2160 }
                        }
                    }
                },
                "required": ["url"]
            }
        },
        {
            "name": "close_tab",
            "description": "Close an agent-accessible tab.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "move_tab",
            "description": "Move an agent-accessible tab to another workspace.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "workspace": { "type": "string", "description": "Destination workspace name or ID." }
                },
                "required": ["tab_id", "workspace"]
            }
        },
        {
            "name": "navigate",
            "description": "Navigate an agent-accessible tab to a URL and wait for load completion.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "url": { "type": "string" },
                    "wait_until": { "type": "string", "enum": ["load", "none"] },
                    "timeout_ms": { "type": "integer", "minimum": 500, "maximum": 45000 }
                },
                "required": ["tab_id", "url"]
            }
        },
        {
            "name": "wait_for",
            "description": "Wait for a CSS selector, visible text, or network idle inside an agent-accessible tab.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "selector": { "type": "string" },
                    "text": { "type": "string" },
                    "network_idle_ms": { "type": "integer", "minimum": 100, "maximum": 10000 },
                    "timeout_ms": { "type": "integer", "minimum": 200, "maximum": 45000 }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "snapshot",
            "description": "Capture a compact interactive DOM/accessibility tree with @e1, @e2 ref IDs for fast low-token navigation and actions.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "interactive_only": { "type": "boolean", "description": "Default true." },
                    "max_chars": { "type": "integer", "minimum": 500, "maximum": 60000 }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "extract_markdown",
            "description": "Extract clean readable Markdown from the main content of an agent-accessible tab.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "max_chars": { "type": "integer", "minimum": 500, "maximum": 100000 }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "screenshot",
            "description": "Capture a JPEG screenshot of an agent-accessible tab (works in background tabs). Optionally draws @eN ref badges.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "full_page": { "type": "boolean" },
                    "quality": { "type": "integer", "minimum": 20, "maximum": 100 },
                    "annotate_refs": { "type": "boolean" }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "act",
            "description": "Perform a trusted input action (click, dblclick, hover, fill, type, press_key, scroll, select, set_viewport) using @eN ref or CSS selector.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "action": {
                        "type": "string",
                        "enum": ["click", "dblclick", "hover", "fill", "type", "press_key", "scroll", "select", "set_viewport"]
                    },
                    "ref": { "type": "string" },
                    "selector": { "type": "string" },
                    "text": { "type": "string" },
                    "key": { "type": "string" },
                    "submit": { "type": "boolean" },
                    "x": { "type": "number" },
                    "y": { "type": "number" },
                    "dx": { "type": "number" },
                    "dy": { "type": "number" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" }
                },
                "required": ["tab_id", "action"]
            }
        },
        {
            "name": "batch",
            "description": "Execute multiple act/wait_for steps sequentially in a single round-trip and optionally return a fresh snapshot.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "steps": {
                        "type": "array",
                        "items": { "type": "object" },
                        "minItems": 1,
                        "maxItems": 30
                    },
                    "return_snapshot": { "type": "boolean" }
                },
                "required": ["tab_id", "steps"]
            }
        },
        {
            "name": "eval_js",
            "description": "Evaluate JavaScript inside an agent-accessible tab (supports async/await promises).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "expression": { "type": "string" }
                },
                "required": ["tab_id", "expression"]
            }
        },
        {
            "name": "get_console_logs",
            "description": "Read captured console logs and uncaught exceptions for an agent-accessible tab (last 200 entries).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "level": { "type": "string" },
                    "clear": { "type": "boolean" }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "get_network_requests",
            "description": "Read captured network requests/responses/failures for an agent-accessible tab (last 200 entries).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "filter": { "type": "string" },
                    "failed_only": { "type": "boolean" },
                    "clear": { "type": "boolean" }
                },
                "required": ["tab_id"]
            }
        }
    ])
}

pub fn build_snapshot_js(interactive_only: bool) -> String {
    let only = if interactive_only { "true" } else { "false" };
    format!(
        r#"(() => {{
  const INTERACTIVE_ONLY = {only};
  const refs = {{}};
  window.__edgeyRefs = refs;
  const items = [];
  let nextId = 1;
  const seen = new Set();

  function isVisible(el) {{
    const s = getComputedStyle(el);
    if (s.display === 'none' || s.visibility === 'hidden' || parseFloat(s.opacity) === 0) return false;
    const r = el.getBoundingClientRect();
    return r.width > 1 && r.height > 1;
  }}

  function roleOf(el) {{
    const r = (el.getAttribute('role') || '').trim().toLowerCase();
    if (r) return r;
    const tag = el.tagName.toLowerCase();
    if (tag === 'a' && el.hasAttribute('href')) return 'link';
    if (tag === 'button') return 'button';
    if (tag === 'textarea') return 'textbox';
    if (tag === 'select') return 'combobox';
    if (tag === 'input') {{
      const t = (el.getAttribute('type') || 'text').toLowerCase();
      if (t === 'submit' || t === 'button' || t === 'reset') return 'button';
      if (t === 'checkbox') return 'checkbox';
      if (t === 'radio') return 'radio';
      if (t === 'hidden') return '';
      return 'textbox';
    }}
    if (el.isContentEditable) return 'textbox';
    if (/^h[1-6]$/.test(tag)) return 'heading';
    return '';
  }}

  function isInteractive(el, role) {{
    if (['link','button','textbox','checkbox','radio','combobox','tab','menuitem','switch','option'].includes(role)) return true;
    const ti = el.getAttribute('tabindex');
    return ti !== null && ti !== '-1';
  }}

  function labelOf(el) {{
    const aria = el.getAttribute('aria-label');
    if (aria && aria.trim()) return aria.trim().slice(0, 120);
    const lblBy = el.getAttribute('aria-labelledby');
    if (lblBy) {{
      const txt = lblBy.split(/\s+/).map(id => document.getElementById(id)?.innerText || '').join(' ').trim();
      if (txt) return txt.slice(0, 120);
    }}
    if (el.labels && el.labels.length) {{
      const txt = Array.from(el.labels).map(l => l.innerText).join(' ').trim();
      if (txt) return txt.slice(0, 120);
    }}
    const ph = el.getAttribute('placeholder');
    if (ph && ph.trim()) return ph.trim().slice(0, 120);
    const title = el.getAttribute('title');
    if (title && title.trim()) return title.trim().slice(0, 120);
    const alt = el.getAttribute('alt');
    if (alt && alt.trim()) return alt.trim().slice(0, 120);
    const inner = (el.innerText || el.value || '').replace(/\s+/g, ' ').trim();
    return inner.slice(0, 120);
  }}

  function walk(root) {{
    const nodes = root.querySelectorAll ? root.querySelectorAll('*') : [];
    for (const el of nodes) {{
      if (items.length >= 250) break;
      if (seen.has(el)) continue;
      seen.add(el);
      if (el.tagName === 'SCRIPT' || el.tagName === 'STYLE' || el.tagName === 'NOSCRIPT') continue;
      const role = roleOf(el);
      const inter = isInteractive(el, role);
      if (inter && isVisible(el)) {{
        const id = 'e' + (nextId++);
        refs[id] = el;
        const r = el.getBoundingClientRect();
        const entry = {{
          ref: id,
          role: role || el.tagName.toLowerCase(),
          name: labelOf(el),
          rect: {{ x: Math.round(r.left), y: Math.round(r.top), w: Math.round(r.width), h: Math.round(r.height) }}
        }};
        if (el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.tagName === 'SELECT') {{
          if ((el.type || '').toLowerCase() === 'password') entry.value = '***';
          else if (el.value) entry.value = String(el.value).slice(0, 80);
          if (el.type === 'checkbox' || el.type === 'radio') entry.checked = !!el.checked;
        }}
        if (el.disabled) entry.disabled = true;
        if (document.activeElement === el) entry.focused = true;
        if (el.tagName === 'A' && el.href) entry.href = String(el.href).slice(0, 160);
        items.push(entry);
      }} else if (!INTERACTIVE_ONLY && role === 'heading' && isVisible(el)) {{
        const txt = (el.innerText || '').replace(/\s+/g, ' ').trim().slice(0, 140);
        if (txt) items.push({{ role: el.tagName.toLowerCase(), name: txt }});
      }} else if (!INTERACTIVE_ONLY && (el.tagName === 'P' || el.tagName === 'LI') && el.children.length === 0 && isVisible(el)) {{
        const txt = (el.innerText || '').replace(/\s+/g, ' ').trim().slice(0, 200);
        if (txt.length > 3) items.push({{ role: 'text', name: txt }});
      }}
      if (el.shadowRoot) walk(el.shadowRoot);
    }}
  }}
  walk(document);
  return {{
    title: document.title || '',
    url: location.href || '',
    viewport: {{ w: window.innerWidth, h: window.innerHeight }},
    items
  }};
}})()"#
    )
}

pub fn format_snapshot_text(val: &Value, max_chars: usize) -> String {
    use std::fmt::Write;
    let title = val.get("title").and_then(|v| v.as_str()).unwrap_or("");
    let url = val.get("url").and_then(|v| v.as_str()).unwrap_or("");
    let mut out = format!("Page: {title} ({url})\n");
    if let Some(items) = val.get("items").and_then(|v| v.as_array()) {
        if items.is_empty() {
            out.push_str("(no interactive elements found)\n");
        }
        for item in items {
            let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("node");
            let name = item.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(r) = item.get("ref").and_then(|v| v.as_str()) {
                let mut line = format!("[{r}] {role}");
                if !name.is_empty() {
                    let _ = write!(line, " \"{name}\"");
                }
                if let Some(val_s) = item.get("value").and_then(|v| v.as_str()) {
                    let _ = write!(line, " value=\"{val_s}\"");
                }
                if item.get("checked").and_then(|v| v.as_bool()) == Some(true) {
                    line.push_str(" checked");
                }
                if item.get("focused").and_then(|v| v.as_bool()) == Some(true) {
                    line.push_str(" focused");
                }
                if item.get("disabled").and_then(|v| v.as_bool()) == Some(true) {
                    line.push_str(" disabled");
                }
                if let Some(href) = item.get("href").and_then(|v| v.as_str()) {
                    let _ = write!(line, " -> {href}");
                }
                line.push('\n');
                if out.len() + line.len() > max_chars {
                    out.push_str("... (truncated)\n");
                    break;
                }
                out.push_str(&line);
            } else {
                let line = format!("{role}: {name}\n");
                if out.len() + line.len() > max_chars {
                    out.push_str("... (truncated)\n");
                    break;
                }
                out.push_str(&line);
            }
        }
    }
    out
}

pub fn build_extract_markdown_js(max_chars: usize) -> String {
    format!(
        r#"(() => {{
  const root = document.querySelector('article, main, [role="main"]') || document.body;
  const SKIP = new Set(['SCRIPT','STYLE','NOSCRIPT','SVG','IFRAME','NAV','FOOTER','ASIDE']);
  function walk(node) {{
    if (!node) return '';
    if (node.nodeType === 3) return node.nodeValue || '';
    if (node.nodeType !== 1) return '';
    const tag = node.tagName;
    if (SKIP.has(tag)) return '';
    const children = () => Array.from(node.childNodes).map(walk).join('');
    if (/^H[1-6]$/.test(tag)) {{
      const lvl = parseInt(tag[1], 10);
      return '\n' + '#'.repeat(lvl) + ' ' + children().trim() + '\n\n';
    }}
    if (tag === 'P' || tag === 'DIV' || tag === 'SECTION') {{
      const inner = children().trim();
      return inner ? inner + '\n\n' : '';
    }}
    if (tag === 'BR') return '\n';
    if (tag === 'LI') return '- ' + children().trim() + '\n';
    if (tag === 'UL' || tag === 'OL') return children() + '\n';
    if (tag === 'PRE') return '\n```\n' + (node.innerText || '').trim() + '\n```\n\n';
    if (tag === 'CODE') return '`' + (node.innerText || '') + '`';
    if (tag === 'A' && node.href) {{
      const txt = children().trim() || node.href;
      return '[' + txt + '](' + node.href + ')';
    }}
    return children();
  }}
  const md = ('# ' + (document.title || '') + '\nURL: ' + location.href + '\n\n' + walk(root))
    .replace(/\n{{3,}}/g, '\n\n')
    .trim();
  const limit = {max_chars};
  return md.length > limit ? md.slice(0, limit) + '\n\n... (truncated)' : md;
}})()"#
    )
}

pub fn build_annotate_refs_js(show: bool) -> String {
    if !show {
        return "(() => { const el = document.getElementById('__edgey-som-overlay'); if (el) el.remove(); return true; })()".to_string();
    }
    r#"(() => {
  const existing = document.getElementById('__edgey-som-overlay');
  if (existing) existing.remove();
  const box = document.createElement('div');
  box.id = '__edgey-som-overlay';
  box.style.cssText = 'position:fixed;inset:0;pointer-events:none;z-index:2147483647;';
  const refs = window.__edgeyRefs || {};
  for (const [id, el] of Object.entries(refs)) {
    if (!el || !el.getBoundingClientRect) continue;
    const r = el.getBoundingClientRect();
    if (r.width < 2 || r.height < 2 || r.bottom < 0 || r.top > window.innerHeight) continue;
    const badge = document.createElement('div');
    badge.textContent = '@' + id;
    badge.style.cssText = `position:fixed;left:${Math.max(0, r.left)}px;top:${Math.max(0, r.top)}px;padding:1px 4px;background:#0f172a;color:#f8fafc;border:1px solid #cbd5e1;border-radius:3px;font:600 10px/12px monospace;`;
    box.appendChild(badge);
  }
  document.documentElement.appendChild(box);
  return true;
})()"#
        .to_string()
}

pub fn build_resolve_target_js(ref_id: Option<&str>, selector: Option<&str>) -> String {
    let ref_json = serde_json::to_string(ref_id.unwrap_or("").trim().trim_start_matches('@')).unwrap_or_else(|_| "\"\"".to_string());
    let sel_json = serde_json::to_string(selector.unwrap_or("").trim()).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
  const refKey = {ref_json};
  const sel = {sel_json};
  let el = null;
  if (refKey) el = (window.__edgeyRefs || {{}})[refKey] || null;
  if (!el && sel) el = document.querySelector(sel);
  if (!el) return {{ ok: false, error: refKey ? ('Ref @' + refKey + ' not found. Run snapshot again.') : ('Selector not found: ' + sel) }};
  try {{ el.scrollIntoView({{ block: 'center', inline: 'center', behavior: 'instant' }}); }} catch (_) {{}}
  const r = el.getBoundingClientRect();
  const rawLbl = (el.getAttribute('aria-label') || (el.tagName === 'SELECT' ? '' : el.innerText) || el.getAttribute('placeholder') || el.getAttribute('name') || el.tagName.toLowerCase()).trim().replace(/\s+/g, ' ');
  const label = rawLbl.slice(0, 36);
  return {{
    ok: true,
    x: Math.round(r.left + r.width / 2),
    y: Math.round(r.top + r.height / 2),
    rx: Math.round(r.left),
    ry: Math.round(r.top),
    rw: Math.round(r.width),
    rh: Math.round(r.height),
    label,
    tag: el.tagName.toLowerCase(),
    isInput: el.tagName === 'INPUT' || el.tagName === 'TEXTAREA' || el.isContentEditable
  }};
}})()"#
    )
}

/// Fills a field. With `typed`, short text appears letter by letter, as if someone typed it.
pub fn build_fill_js(ref_id: Option<&str>, selector: Option<&str>, text: &str, typed: bool) -> String {
    let ref_json = serde_json::to_string(ref_id.unwrap_or("").trim().trim_start_matches('@')).unwrap_or_else(|_| "\"\"".to_string());
    let sel_json = serde_json::to_string(selector.unwrap_or("").trim()).unwrap_or_else(|_| "\"\"".to_string());
    let txt_json = serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(async () => {{
  const refKey = {ref_json};
  const sel = {sel_json};
  const value = {txt_json};
  let el = refKey ? (window.__edgeyRefs || {{}})[refKey] : null;
  if (!el && sel) el = document.querySelector(sel);
  if (!el) return {{ ok: false, error: 'Target element not found.' }};
  el.scrollIntoView({{ block: 'center', behavior: 'instant' }});
  el.focus();
  const set = (v) => {{
    if (el.isContentEditable) {{
      el.innerText = v;
    }} else {{
      const proto = el.tagName === 'TEXTAREA' ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
      const setter = Object.getOwnPropertyDescriptor(proto, 'value')?.set;
      if (setter) setter.call(el, v); else el.value = v;
    }}
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  }};
  // Fields such as dates reject half a value, so only plain text is typed.
  const plain = el.tagName === 'TEXTAREA' || (el.tagName === 'INPUT' && ['text', 'search', 'email', 'url', 'tel', 'password'].includes(el.type));
  if ({typed} && plain && value.length > 1 && value.length <= 80) {{
    // Goes by the clock, not by the number of ticks: a covered window gets very few of those.
    const total = Math.min(value.length * 25, 600), start = performance.now();
    let shown = 0, spent = 0;
    while (el.isConnected && (spent = performance.now() - start) < total) {{
      const n = Math.floor(spent / total * value.length);
      if (n > shown) set(value.slice(0, shown = n));
      await new Promise(r => setTimeout(r, 20));
    }}
    if (!el.isConnected) return {{ ok: false, error: 'The page replaced the field while it was being filled. Run snapshot again.' }};
  }}
  set(value);
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return {{ ok: true }};
}})()"#
    )
}

pub fn build_select_js(ref_id: Option<&str>, selector: Option<&str>, value: &str) -> String {
    let ref_json = serde_json::to_string(ref_id.unwrap_or("").trim().trim_start_matches('@')).unwrap_or_else(|_| "\"\"".to_string());
    let sel_json = serde_json::to_string(selector.unwrap_or("").trim()).unwrap_or_else(|_| "\"\"".to_string());
    let val_json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(() => {{
  const refKey = {ref_json};
  const sel = {sel_json};
  const target = {val_json};
  let el = refKey ? (window.__edgeyRefs || {{}})[refKey] : null;
  if (!el && sel) el = document.querySelector(sel);
  if (!el || el.tagName !== 'SELECT') return {{ ok: false, error: 'Select element not found.' }};
  const opt = Array.from(el.options).find(o => o.value === target || o.text.trim() === target);
  if (!opt) return {{ ok: false, error: 'Option not found: ' + target }};
  el.value = opt.value;
  el.dispatchEvent(new Event('input', {{ bubbles: true }}));
  el.dispatchEvent(new Event('change', {{ bubbles: true }}));
  return {{ ok: true, value: opt.value }};
}})()"#
    )
}

/// How long the agent's cursor takes to reach its next target.
pub const AGENT_GLIDE_MS: u64 = 300;
/// How long the cursor stays after the agent's last action, also across page changes.
pub const AGENT_CURSOR_MS: u64 = 30_000;

/// Draws the agent's cursor, highlight and status on the page. An empty `action` only puts the
/// cursor back, on a page that has just replaced the one it was on. `from` is where the cursor was.
///
/// Pages may forbid inline styles and `innerHTML`, so this uses neither.
pub fn build_agent_visual_js(
    action: &str,
    label: &str,
    coords: Option<(f64, f64)>,
    rect: Option<(f64, f64, f64, f64)>,
    ripple: bool,
    from: Option<(f64, f64)>,
) -> String {
    let payload = serde_json::json!({
        "action": action,
        "label": label,
        "x": coords.map(|c| c.0),
        "y": coords.map(|c| c.1),
        "rx": rect.map(|r| r.0),
        "ry": rect.map(|r| r.1),
        "rw": rect.map(|r| r.2),
        "rh": rect.map(|r| r.3),
        "ripple": ripple,
        "fx": from.map(|c| c.0),
        "fy": from.map(|c| c.1),
    });
    let payload_json = payload.to_string();
    format!(
        r##"(() => {{
  const p = {payload_json};
  let st = window.__edgeyAgentHud;
  let host = document.getElementById('__edgey-agent-hud');
  if (!st || !host || !host.isConnected) {{
    if (host) host.remove();
    host = document.createElement('div');
    host.id = '__edgey-agent-hud';
    host.style.cssText = 'position:fixed;inset:0;width:auto;height:auto;margin:0;padding:0;border:0;background:none;overflow:visible;pointer-events:none;z-index:2147483647;';
    const root = host.attachShadow({{ mode: 'open' }});
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(`
      .border {{
        position: fixed; inset: 0; pointer-events: none;
        border: 2px solid rgba(16, 185, 129, 0.72);
        box-shadow: inset 0 0 24px rgba(16, 185, 129, 0.22);
        opacity: 0; transition: opacity 280ms ease;
      }}
      .border.active {{
        opacity: 1;
        animation: edgeyHudPulse 1.8s ease-in-out infinite;
      }}
      .border.dim {{ opacity: 0.28; animation: none; }}
      @keyframes edgeyHudPulse {{
        0%, 100% {{ box-shadow: inset 0 0 20px rgba(16, 185, 129, 0.16); border-color: rgba(16, 185, 129, 0.62); }}
        50% {{ box-shadow: inset 0 0 34px rgba(16, 185, 129, 0.30); border-color: rgba(52, 211, 153, 0.90); }}
      }}
      .whisper {{
        position: fixed; left: 16px; bottom: 16px; pointer-events: none;
        display: flex; align-items: center; gap: 8px;
        padding: 6px 12px; border-radius: 999px;
        background: rgba(16, 18, 23, 0.94);
        border: 1px solid rgba(16, 185, 129, 0.38);
        color: #f1f5f9;
        font: 500 12px/1.2 "Segoe UI Variable", "Segoe UI", system-ui, sans-serif;
        box-shadow: 0 8px 24px rgba(0, 0, 0, 0.45);
        opacity: 0; transform: translateY(6px);
        transition: opacity 200ms ease, transform 200ms cubic-bezier(0.16, 1, 0.3, 1);
        max-width: 340px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis;
      }}
      .whisper.show {{ opacity: 1; transform: translateY(0); }}
      .dot {{
        width: 7px; height: 7px; border-radius: 999px; background: #10b981; flex-shrink: 0;
        box-shadow: 0 0 8px rgba(16, 185, 129, 0.8);
      }}
      .cursor {{
        position: fixed; left: 0; top: 0; pointer-events: none;
        display: flex; align-items: flex-start; gap: 2px;
        opacity: 0;
        transition: transform {AGENT_GLIDE_MS}ms cubic-bezier(0.3, 0, 0.2, 1), opacity 220ms ease;
        will-change: transform;
      }}
      .cursor.show {{ opacity: 1; }}
      .cursor-arrow {{
        filter: drop-shadow(0 2px 5px rgba(0, 0, 0, 0.55));
        transition: transform 90ms ease;
      }}
      .cursor.click .cursor-arrow {{ transform: scale(0.84) translate(-1px, -1px); }}
      .cursor-tag {{
        margin-top: 14px; margin-left: -4px;
        padding: 2px 7px; border-radius: 999px;
        background: #10b981; color: #032217;
        font: 700 10px/1.2 "Segoe UI Variable", "Segoe UI", system-ui, sans-serif;
        letter-spacing: 0.01em;
        box-shadow: 0 4px 12px rgba(0, 0, 0, 0.35);
      }}
      .hl {{
        position: fixed; pointer-events: none; border-radius: 5px;
        border: 1.5px solid #34d399;
        background: rgba(16, 185, 129, 0.10);
        opacity: 0; transition: opacity 260ms ease;
      }}
      .hl.show {{ opacity: 1; }}
      .ripple {{
        position: fixed; width: 12px; height: 12px; border-radius: 999px;
        border: 2px solid #34d399;
        transform: translate(-50%, -50%) scale(0.5);
        opacity: 0.95; pointer-events: none;
        animation: edgeyRipple 480ms cubic-bezier(0.16, 1, 0.3, 1) forwards;
      }}
      @keyframes edgeyRipple {{
        to {{ transform: translate(-50%, -50%) scale(4.2); opacity: 0; }}
      }}
      @media (prefers-reduced-motion: reduce) {{
        .cursor {{ transition: none; }}
        .border.active {{ animation: none; }}
      }}
    `);
    root.adoptedStyleSheets = [sheet];
    const border = document.createElement('div');
    border.className = 'border';
    const hl = document.createElement('div');
    hl.className = 'hl';
    const whisper = document.createElement('div');
    whisper.className = 'whisper';
    const dot = document.createElement('span');
    dot.className = 'dot';
    const wText = document.createElement('span');
    whisper.appendChild(dot);
    whisper.appendChild(wText);
    const cursor = document.createElement('div');
    cursor.className = 'cursor';
    const svg = (name, attrs) => {{
      const el = document.createElementNS('http://www.w3.org/2000/svg', name);
      for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
      return el;
    }};
    const arrow = svg('svg', {{ class: 'cursor-arrow', width: 20, height: 20, viewBox: '0 0 24 24', fill: 'none' }});
    arrow.appendChild(svg('path', {{ d: 'M5 3L19 10.5L12 12.6L9.2 19.5L5 3Z', fill: '#10b981', stroke: '#ecfdf5', 'stroke-width': 1.6, 'stroke-linejoin': 'round' }}));
    const tag = document.createElement('span');
    tag.className = 'cursor-tag';
    tag.textContent = 'Claude';
    cursor.append(arrow, tag);
    root.appendChild(border);
    root.appendChild(hl);
    root.appendChild(whisper);
    root.appendChild(cursor);
    (document.documentElement || document.body).appendChild(host);
    st = {{
      host, root, border, hl, whisper, wText, cursor,
      x: Math.round(p.fx ?? window.innerWidth / 2),
      y: Math.round(p.fy ?? window.innerHeight / 2),
      dimTimer: null, hideTimer: null, hlTimer: null, clickTimer: null
    }};
    window.__edgeyAgentHud = st;
    cursor.style.transform = `translate(${{st.x}}px, ${{st.y}}px)`;
  }} else if (!p.action) {{
    return;
  }}

  // A page's own dialogs and popovers cover everything else, so join them, as the last one.
  try {{
    host.popover = 'manual';
    const open = host.matches(':popover-open');
    if (!open || document.querySelector(':modal, :popover-open:not(#__edgey-agent-hud)')) {{
      if (open) host.hidePopover();
      host.showPopover();
    }}
  }} catch (_) {{
    host.removeAttribute('popover');
  }}
  // Settle the cursor where it is, so that it glides from there.
  st.cursor.getBoundingClientRect();

  if (p.action) {{
    st.wText.textContent = `Claude · ${{p.label ? `${{p.action}} ${{p.label}}` : p.action}}`;
    st.border.classList.remove('dim');
    st.border.classList.add('active');
    st.whisper.classList.add('show');
  }}

  let tx = p.x ?? st.x, ty = p.y ?? st.y;
  if (p.x === null && p.action === 'Typing' && document.activeElement && document.activeElement !== document.body) {{
    const r = document.activeElement.getBoundingClientRect();
    if (r.width > 0 && r.height > 0) {{
      tx = Math.round(r.left + Math.min(r.width / 2, 120));
      ty = Math.round(r.top + r.height / 2);
    }}
  }}
  if (typeof tx === 'number' && typeof ty === 'number') {{
    st.x = tx; st.y = ty;
    st.cursor.style.transform = `translate(${{Math.round(tx)}}px, ${{Math.round(ty)}}px)`;
    st.cursor.classList.add('show');
    if (p.ripple) {{
      st.cursor.classList.add('click');
      clearTimeout(st.clickTimer);
      st.clickTimer = setTimeout(() => st.cursor.classList.remove('click'), 130);
      const rip = document.createElement('div');
      rip.className = 'ripple';
      rip.style.left = `${{Math.round(tx)}}px`;
      rip.style.top = `${{Math.round(ty)}}px`;
      st.root.appendChild(rip);
      setTimeout(() => rip.remove(), 520);
    }}
  }}

  if (typeof p.rx === 'number' && typeof p.ry === 'number' && typeof p.rw === 'number' && typeof p.rh === 'number' && p.rw > 0 && p.rh > 0) {{
    st.hl.style.left = `${{Math.max(0, Math.round(p.rx) - 3)}}px`;
    st.hl.style.top = `${{Math.max(0, Math.round(p.ry) - 3)}}px`;
    st.hl.style.width = `${{Math.round(p.rw) + 6}}px`;
    st.hl.style.height = `${{Math.round(p.rh) + 6}}px`;
    st.hl.classList.add('show');
    clearTimeout(st.hlTimer);
    st.hlTimer = setTimeout(() => st.hl.classList.remove('show'), 950);
  }}

  clearTimeout(st.dimTimer);
  clearTimeout(st.hideTimer);
  st.dimTimer = setTimeout(() => {{
    st.border.classList.remove('active');
    st.border.classList.add('dim');
    st.whisper.classList.remove('show');
  }}, 1800);
  st.hideTimer = setTimeout(() => {{
    st.border.classList.remove('active', 'dim');
    st.cursor.classList.remove('show');
  }}, {AGENT_CURSOR_MS});
}})()"##
    )
}

pub fn build_agent_visual_visibility_js(visible: bool) -> String {
    let disp = if visible { "" } else { "none" };
    format!(
        "(() => {{ const el = document.getElementById('__edgey-agent-hud'); if (el) el.style.display = '{disp}'; return true; }})()"
    )
}

pub fn build_remove_agent_visual_js() -> String {
    "(() => { const el = document.getElementById('__edgey-agent-hud'); if (el) el.remove(); delete window.__edgeyAgentHud; return true; })()".to_string()
}

pub fn build_wait_for_js(selector: Option<&str>, text: Option<&str>, timeout_ms: u64) -> String {
    let sel_json = serde_json::to_string(selector.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_string());
    let txt_json = serde_json::to_string(text.unwrap_or("")).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        r#"(new Promise((resolve) => {{
  const sel = {sel_json};
  const txt = {txt_json};
  const timeoutMs = {timeout_ms};
  function check() {{
    const selOk = !sel || !!document.querySelector(sel);
    const txtOk = !txt || ((document.body?.innerText || '').includes(txt));
    return selOk && txtOk;
  }}
  if (check()) {{ resolve({{ ok: true }}); return; }}
  let done = false;
  const finish = (res) => {{
    if (done) return;
    done = true;
    observer.disconnect();
    clearInterval(iv);
    clearTimeout(to);
    resolve(res);
  }};
  const observer = new MutationObserver(() => {{ if (check()) finish({{ ok: true }}); }});
  observer.observe(document.documentElement || document, {{ childList: true, subtree: true, characterData: true }});
  const iv = setInterval(() => {{ if (check()) finish({{ ok: true }}); }}, 150);
  const to = setTimeout(() => finish({{ ok: false, error: 'Timed out waiting for condition after ' + timeoutMs + 'ms.' }}), timeoutMs);
}}))"#
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySpec {
    pub modifiers: i32,
    pub key: String,
    pub code: String,
    pub vk: i32,
    pub text: Option<String>,
}

/// Parses key combos like `"Enter"`, `"Tab"`, `"Ctrl+A"`, `"Shift+Tab"` for CDP `Input.dispatchKeyEvent`.
pub fn parse_key_spec(spec: &str) -> KeySpec {
    let mut modifiers = 0i32;
    let mut key_part = "";
    for part in spec.split('+') {
        let p = part.trim();
        match p.to_ascii_lowercase().as_str() {
            "alt" => modifiers |= 1,
            "ctrl" | "control" => modifiers |= 2,
            "meta" | "cmd" | "win" => modifiers |= 4,
            "shift" => modifiers |= 8,
            _ => key_part = p,
        }
    }

    let (key, code, vk, text) = match key_part.to_ascii_lowercase().as_str() {
        "enter" | "return" => ("Enter".into(), "Enter".into(), 13, Some("\r".into())),
        "tab" => ("Tab".into(), "Tab".into(), 9, None),
        "escape" | "esc" => ("Escape".into(), "Escape".into(), 27, None),
        "backspace" => ("Backspace".into(), "Backspace".into(), 8, None),
        "delete" | "del" => ("Delete".into(), "Delete".into(), 46, None),
        "space" | " " => (" ".into(), "Space".into(), 32, Some(" ".into())),
        "arrowup" | "up" => ("ArrowUp".into(), "ArrowUp".into(), 38, None),
        "arrowdown" | "down" => ("ArrowDown".into(), "ArrowDown".into(), 40, None),
        "arrowleft" | "left" => ("ArrowLeft".into(), "ArrowLeft".into(), 37, None),
        "arrowright" | "right" => ("ArrowRight".into(), "ArrowRight".into(), 39, None),
        "home" => ("Home".into(), "Home".into(), 36, None),
        "end" => ("End".into(), "End".into(), 35, None),
        "pageup" => ("PageUp".into(), "PageUp".into(), 33, None),
        "pagedown" => ("PageDown".into(), "PageDown".into(), 34, None),
        s => {
            let mut chars = s.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let vk = ch.to_ascii_uppercase() as i32;
                let code = if ch.is_ascii_alphabetic() {
                    format!("Key{}", ch.to_ascii_uppercase())
                } else if ch.is_ascii_digit() {
                    format!("Digit{ch}")
                } else {
                    String::new()
                };
                let txt = if modifiers & (2 | 4) == 0 {
                    Some(key_part.to_string())
                } else {
                    None
                };
                (key_part.to_string(), code, vk, txt)
            } else {
                (key_part.to_string(), key_part.to_string(), 0, None)
            }
        }
    };

    KeySpec {
        modifiers,
        key,
        code,
        vk,
        text,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_agent_urls_and_blocks_internal_schemes() {
        assert_eq!(
            validate_agent_url("https://example.com/a", false).unwrap(),
            "https://example.com/a"
        );
        assert_eq!(
            validate_agent_url("localhost:3000/app", false).unwrap(),
            "http://localhost:3000/app"
        );
        assert_eq!(
            validate_agent_url("docs.rs", false).unwrap(),
            "https://docs.rs"
        );
        assert!(validate_agent_url("edgey://settings", false).is_err());
        assert!(validate_agent_url("javascript:alert(1)", false).is_err());
        assert!(validate_agent_url("file:///C:/secret.txt", false).is_err());
        assert_eq!(
            validate_agent_url("file:///C:/index.html", true).unwrap(),
            "file:///C:/index.html"
        );
    }

    #[test]
    fn formats_compact_snapshot_and_truncates() {
        let val = json!({
            "title": "Example",
            "url": "https://example.com",
            "items": [
                { "ref": "e1", "role": "textbox", "name": "Search", "focused": true },
                { "ref": "e2", "role": "button", "name": "Submit" },
                { "ref": "e3", "role": "link", "name": "Docs", "href": "https://docs.rs" }
            ]
        });
        let text = format_snapshot_text(&val, 4096);
        assert!(text.contains("Page: Example (https://example.com)"));
        assert!(text.contains("[e1] textbox \"Search\" focused"));
        assert!(text.contains("[e2] button \"Submit\""));
        assert!(text.contains("[e3] link \"Docs\" -> https://docs.rs"));
    }

    #[test]
    fn parses_key_specs_with_modifiers() {
        let enter = parse_key_spec("Enter");
        assert_eq!(enter.vk, 13);
        assert_eq!(enter.modifiers, 0);
        assert_eq!(enter.text.as_deref(), Some("\r"));

        let ctrl_a = parse_key_spec("Ctrl+A");
        assert_eq!(ctrl_a.modifiers, 2);
        assert_eq!(ctrl_a.code, "KeyA");
        assert_eq!(ctrl_a.text, None);
    }

    #[test]
    fn exposes_all_16_mcp_tools() {
        let tools = mcp_tool_definitions();
        let arr = tools.as_array().expect("tools array");
        assert_eq!(arr.len(), 16);
    }

    #[test]
    fn named_pipe_round_trip() {
        let pipe = format!(r"\\.\pipe\edgey-agent-test-{}", std::process::id());
        let pipe_srv = pipe.clone();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async move {
            let server_task = tokio::spawn(run_pipe_server_loop(
                pipe_srv,
                |rpc| {
                    rpc.reply_ok(json!({ "echo": rpc.req.method }));
                },
                |_| {},
            ));
            tokio::time::sleep(Duration::from_millis(50)).await;

            let mut client = Some(connect_pipe_with_autolaunch(&pipe, false).await.unwrap());
            let req = PipeRequest {
                id: 1,
                method: "list_workspaces".to_string(),
                params: json!({}),
                client: Some("tester".into()),
            };
            let resp = send_pipe_request_with_retry(&mut client, &req).await.unwrap();
            assert!(resp.ok);
            assert_eq!(resp.result.get("echo").and_then(|v| v.as_str()), Some("list_workspaces"));
            assert!(connected_clients().contains(&"tester".to_string()));
            drop(client);
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(!connected_clients().contains(&"tester".to_string()));
            server_task.abort();
        });
    }

    #[test]
    fn named_pipe_failover_takes_over_when_primary_exits() {
        let pipe = format!(r"\\.\pipe\edgey-agent-failover-{}", std::process::id());
        let pipe_s1 = pipe.clone();
        let pipe_s2 = pipe.clone();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        rt.block_on(async move {
            let s1 = tokio::spawn(run_pipe_server_loop(
                pipe_s1,
                |rpc| rpc.reply_ok(json!({ "owner": 1 })),
                |_| {},
            ));
            tokio::time::sleep(Duration::from_millis(80)).await;

            // Secondary server starts while s1 owns the pipe and waits for failover.
            let s2 = tokio::spawn(run_pipe_server_loop(
                pipe_s2,
                |rpc| rpc.reply_ok(json!({ "owner": 2 })),
                |_| {},
            ));
            tokio::time::sleep(Duration::from_millis(120)).await;

            // Confirm s1 owns the pipe first.
            let mut c1 = Some(connect_pipe_with_autolaunch(&pipe, false).await.unwrap());
            let r1 = send_pipe_request_with_retry(
                &mut c1,
                &PipeRequest {
                    id: 1,
                    method: "ping".into(),
                    params: json!({}),
                    client: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(r1.result.get("owner").and_then(|v| v.as_i64()), Some(1));
            drop(c1);

            // Kill primary server and confirm secondary takes over cleanly.
            s1.abort();
            tokio::time::sleep(Duration::from_millis(750)).await;

            let mut c2 = Some(connect_pipe_with_autolaunch(&pipe, false).await.unwrap());
            let r2 = send_pipe_request_with_retry(
                &mut c2,
                &PipeRequest {
                    id: 2,
                    method: "ping".into(),
                    params: json!({}),
                    client: None,
                },
            )
            .await
            .unwrap();
            assert_eq!(r2.result.get("owner").and_then(|v| v.as_i64()), Some(2));
            s2.abort();
        });
    }

    #[test]
    fn agent_visual_js_builders_produce_valid_snippets() {
        let show = build_agent_visual_js(
            "Clicking",
            "'Sign in'",
            Some((120.0, 340.0)),
            Some((80.0, 320.0, 90.0, 40.0)),
            true,
            None,
        );
        assert!(show.contains("__edgey-agent-hud"));
        assert!(show.contains("attachShadow"));
        // Strict sites block both, and then nothing at all is drawn.
        assert!(!show.contains("innerHTML") && !show.contains("createElement('style')"));
        assert!(show.contains("'Sign in'"));
        assert!(show.contains("\"ripple\":true"));

        let hide = build_agent_visual_visibility_js(false);
        assert!(hide.contains("display = 'none'"));
        let unhide = build_agent_visual_visibility_js(true);
        assert!(unhide.contains("display = ''"));

        let rm = build_remove_agent_visual_js();
        assert!(rm.contains("delete window.__edgeyAgentHud"));
    }
}
