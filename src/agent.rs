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
    pub fn is_answered(&self) -> bool {
        self.reply.lock().map(|g| g.is_none()).unwrap_or(true)
    }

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
    /// The page the entry came from.
    pub page: String,
    pub timestamp_ms: u64,
    /// Finds the entry again once its objects are read.
    #[serde(skip)]
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentNetworkEntry {
    pub request_id: String,
    pub url: String,
    /// The page that made the request.
    pub page: String,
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
            return Err("The user does not let AI apps open local files. They can turn that on in Edgey's settings, under AI apps.".to_string());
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

fn act_properties() -> Value {
    json!({
        "action": {
            "type": "string",
            "enum": ["click", "dblclick", "right_click", "hover", "drag", "fill", "type", "press_key", "scroll", "select", "set_viewport"]
        },
        "ref": { "type": "string", "description": "Target from snapshot or find, such as e5." },
        "selector": { "type": "string", "description": "CSS selector of the target, if there is no ref. For type and press_key it gets the keyboard focus first; without a target the keys go to what has the focus. For scroll it is what to scroll, or something in it; without a target the page scrolls." },
        "text": { "type": "string", "description": "Text for fill (replaces the field's value) and type (adds to it with key presses; text over 300 characters is inserted at once), or the option's value or label for select." },
        "key": { "type": "string", "description": "For press_key: a character, a name such as Enter, Escape, ArrowDown or F5, or a combination such as Control+A." },
        "submit": { "type": "boolean", "description": "Press Enter after fill or type." },
        "x": { "type": "number", "description": "For the mouse actions and scroll, without a ref or selector: the point in the visible page." },
        "y": { "type": "number" },
        "modifiers": { "type": "array", "items": { "type": "string", "enum": ["Alt", "Control", "Meta", "Shift"] }, "description": "Keys held during click, dblclick or right_click." },
        "to_ref": { "type": "string", "description": "For drag: where to drop, as a ref, a selector or a point. Both places must fit on screen together." },
        "to_selector": { "type": "string" },
        "to_x": { "type": "number" },
        "to_y": { "type": "number" },
        "dx": { "type": "number", "description": "For scroll: pixels to the right." },
        "dy": { "type": "number", "description": "For scroll: pixels down (default 500)." },
        "width": { "type": "integer", "description": "For set_viewport, which fails while the user has the tab on screen. Without width and height the page gets the window's own size." },
        "height": { "type": "integer" }
    })
}

/// What one condition of `wait_for` can hold.
fn condition_properties() -> Value {
    json!({
        "selector": { "type": "string", "description": "This CSS selector matches something." },
        "state": { "type": "string", "enum": ["visible", "hidden", "enabled"], "description": "What the selector's element has to be. hidden also means gone." },
        "text": { "type": "string", "description": "The page shows this text." },
        "text_gone": { "type": "string", "description": "The page no longer shows this text, such as Loading." },
        "url": { "type": "string", "description": "The address contains this." },
        "network_idle_ms": { "type": "integer", "minimum": 100, "maximum": 10000, "description": "No requests for this long." },
        "download": { "type": "boolean", "description": "A download from this tab is finished; returns its path." },
        "new_tab": { "type": "boolean", "description": "The page opened a tab, now or because of the action just before." },
        "dialog": { "type": "boolean", "description": "The page shows an alert, confirm or prompt." }
    })
}

fn wait_properties() -> Value {
    let mut all = condition_properties();
    all["any_of"] = json!({
        "type": "array",
        "minItems": 1,
        "maxItems": 10,
        "items": { "type": "object", "properties": short(condition_properties()) },
        "description": "Conditions, each with the fields above. Ends at the first one that is met; matched tells which, counted from 0."
    });
    all["timeout_ms"] = json!({ "type": "integer", "minimum": 200, "maximum": 45000 });
    all
}

/// The same fields without their descriptions, for a place where they were already given.
fn short(mut properties: Value) -> Value {
    for (_, field) in properties.as_object_mut().into_iter().flatten() {
        if let Some(f) = field.as_object_mut() {
            f.remove("description");
        }
    }
    properties
}

fn with_tab_id(mut properties: Value) -> Value {
    properties["tab_id"] = json!({ "type": "integer" });
    properties
}

/// A step of `batch`: the fields of `act` and those of `wait_for`.
fn step_properties() -> Value {
    let mut all = short(act_properties());
    for (name, field) in short(wait_properties()).as_object().into_iter().flatten() {
        all[name] = field.clone();
    }
    if let Some(actions) = all["action"]["enum"].as_array_mut() {
        actions.push("wait_for".into());
    }
    all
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
                    "name": { "type": "string", "description": "Workspace name." },
                    "isolated": { "type": "boolean", "description": "Give it its own cookies and logins, so its tabs start logged out." }
                },
                "required": ["name"]
            }
        },
        {
            "name": "delete_workspace",
            "description": "Delete a workspace that an AI app made since Edgey started, and close the agent's tabs in it. Refused if it holds tabs of the user.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Workspace name or ID." }
                },
                "required": ["workspace"]
            }
        },
        {
            "name": "list_tabs",
            "description": "List agent-accessible tabs: opened by the agent, opened by a page the agent works in, or shared by the user. access tells what you may do: full, read_only, user (the user has it because of request_user) or blocked (the user keeps AI apps off this site). A tab with an open alert or other dialog shows it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": { "type": "string", "description": "Optional workspace name or ID filter." }
                }
            }
        },
        {
            "name": "open_tab",
            "description": "Open a new agent-scoped tab, optionally targeting or creating a workspace. Returns the HTTP status, or load_error if the page did not load.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "URL to open (http, https, localhost or about:blank; file:// and local paths only if the user turned on Open local files in Edgey's settings)." },
                    "workspace": { "type": "string", "description": "Target workspace name or ID." },
                    "create_workspace": { "type": "boolean", "description": "Create the workspace if it does not exist." },
                    "activate": { "type": "boolean", "description": "Whether to show the tab in the window. By default it is shown when you start working and while the user is watching your tab. Pass false to keep it in the background, where it uses the viewport size, until you call activate_tab." },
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
            "name": "activate_tab",
            "description": "Show one of your tabs to the user, in the window.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "request_user",
            "description": "Hand a tab to the user for something only they can do, such as a login, a CAPTCHA, a payment or an approval. Shows the tab with your message and the buttons Done and Cancel; until they press one, other tools refuse the tab. Returns status done or cancelled, or waiting when timeout_ms is over: then call it again without a message to keep waiting.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "message": { "type": "string", "description": "What the user should do, in one short sentence." },
                    "timeout_ms": { "type": "integer", "minimum": 1000, "maximum": 50000, "description": "How long this call waits (default 45000)." }
                },
                "required": ["tab_id"]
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
            "description": "Navigate an agent-accessible tab to a URL, or back, forward or again, and wait for load completion. Returns the final URL, title and HTTP status (also for pages such as 404 and 500), and fails if the page did not load.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "url": { "type": "string", "description": "Takes the same addresses as open_tab." },
                    "action": { "type": "string", "enum": ["back", "forward", "reload"], "description": "Instead of a URL." },
                    "skip_cache": { "type": "boolean", "description": "For reload: load everything from the server again." },
                    "wait_until": { "type": "string", "enum": ["load", "none"] },
                    "timeout_ms": { "type": "integer", "minimum": 500, "maximum": 45000 }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "wait_for",
            "description": "Wait until something is true of a tab. selector, state, text, text_gone and url can be combined and then all have to be true; the other conditions stand alone. Use any_of to wait for one of several, such as a result or an error message. Keeps waiting if the tab goes to another page.",
            "inputSchema": {
                "type": "object",
                "properties": with_tab_id(wait_properties()),
                "required": ["tab_id"]
            }
        },
        {
            "name": "find",
            "description": "Find elements by text or role, without a full snapshot. Returns the best matches with refs, controls before plain text, and how many there are.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "text": { "type": "string", "description": "Part of the name, visible text, value, placeholder or label, in any case." },
                    "role": { "type": "string", "description": "Such as button, link, textbox, checkbox, heading or text." },
                    "within": { "type": "string", "description": "Only look inside this ref or CSS selector." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Default 10." }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "snapshot",
            "description": "Capture a compact interactive DOM/accessibility tree with @e1, @e2 ref IDs for fast low-token navigation and actions. Includes open shadow DOM and frames from the same site; a frame from another site is listed as one item. An element keeps its ref until the page removes it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "interactive_only": { "type": "boolean", "description": "Default true. Pass false to also get the page's headings and text." },
                    "within": { "type": "string", "description": "Only what is inside this ref or CSS selector." },
                    "on_screen": { "type": "boolean", "description": "Only what is in the visible part of the page." },
                    "start": { "type": "integer", "minimum": 0, "description": "Where to go on after a truncated snapshot, as it says at its end." },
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
            "description": "Capture a JPEG screenshot of an agent-accessible tab (works in background tabs), or of one part of it. Optionally draws the refs of the last snapshot or find.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "full_page": { "type": "boolean" },
                    "target": { "type": "string", "description": "Only this ref or CSS selector. The page scrolls to it if it is not on screen." },
                    "region": {
                        "type": "object",
                        "description": "Only this part of the visible page.",
                        "properties": {
                            "x": { "type": "number" }, "y": { "type": "number" },
                            "width": { "type": "number" }, "height": { "type": "number" }
                        },
                        "required": ["x", "y", "width", "height"]
                    },
                    "scale": { "type": "number", "minimum": 0.1, "maximum": 1, "description": "Below 1 for a smaller picture that costs fewer tokens." },
                    "quality": { "type": "integer", "minimum": 20, "maximum": 100 },
                    "annotate_refs": { "type": "boolean" }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "act",
            "description": "Act on the page with real mouse and keyboard input. fill replaces the text at once, with a real input event; its change event is simulated, and a real one follows when the field loses the focus. Text over 2000 characters, dates, times, colors and sliders are set directly, with simulated events. Actions fail if the target is missing, disabled, read-only or covered. The result has url if the address changed, focused if the keyboard focus moved, opened_tabs if the action opened any, and dialog if the page now shows an alert, confirm or prompt.",
            "inputSchema": {
                "type": "object",
                "properties": with_tab_id(act_properties()),
                "required": ["tab_id", "action"]
            }
        },
        {
            "name": "handle_dialog",
            "description": "Answer the alert, confirm, prompt or 'leave this page?' dialog that a tab shows. The page stands still until then, so other tools refuse the tab.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "accept": { "type": "boolean", "description": "true for OK (default), false for Cancel." },
                    "text": { "type": "string", "description": "What to enter in a prompt." }
                },
                "required": ["tab_id"]
            }
        },
        {
            "name": "batch",
            "description": "Execute multiple act/wait_for steps sequentially in a single round-trip and optionally return a fresh snapshot. Steps take the fields of act, or action wait_for with those of wait_for. Stops at the first step that fails (counted from 0) and returns the results of the steps before it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer" },
                    "steps": {
                        "type": "array",
                        "items": { "type": "object", "properties": step_properties(), "required": ["action"] },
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
            "description": "Evaluate JavaScript inside an agent-accessible tab and return the value of the last expression. Top-level await works. Elements come back as HTML.",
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
            "name": "list_downloads",
            "description": "List the files that agent tabs downloaded since Edgey started, with their path and status. A file with status needs_user is held back as possibly unsafe until the user keeps it. Use wait_for with download to wait for one.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "tab_id": { "type": "integer", "description": "Only downloads from this tab." }
                }
            }
        },
        {
            "name": "get_console_logs",
            "description": "Read captured console logs and uncaught exceptions for an agent-accessible tab (last 200 entries, kept across pages; page tells where each came from).",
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
            "description": "Read captured network requests/responses/failures for an agent-accessible tab (last 200 entries, kept across pages; page tells where each came from).",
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

fn is_empty(v: &Value) -> bool {
    v.is_null() || v.as_str() == Some("")
}

/// Checks a value against the part of a tool's schema that describes it.
fn check_value(schema: &Value, value: &Value, what: &str, name: &str) -> Result<(), String> {
    let (fits, kind) = match schema.get("type").and_then(|t| t.as_str()).unwrap_or("") {
        "string" => (value.is_string(), "text"),
        "integer" => (value.is_i64() || value.is_u64(), "a whole number"),
        "number" => (value.is_number(), "a number"),
        "boolean" => (value.is_boolean(), "true or false"),
        "array" => (value.is_array(), "a list"),
        "object" => (value.is_object(), "an object"),
        _ => (true, ""),
    };
    if !fits {
        return Err(format!("{what}: {name} has to be {kind}."));
    }
    if let Some(allowed) = schema.get("enum").and_then(|e| e.as_array()) {
        if !allowed.contains(value) {
            let list: Vec<&str> = allowed.iter().filter_map(|a| a.as_str()).collect();
            return Err(format!("{what}: {name} can't be {value}. It has to be one of: {}.", list.join(", ")));
        }
    }
    if let (Some(items), Some(list)) = (schema.get("items"), value.as_array()) {
        for item in list {
            check_value(items, item, what, name)?;
        }
    }
    if schema.get("properties").is_some() {
        check_fields(schema, value, what)?;
    }
    Ok(())
}

/// Checks the fields of an object. Nothing is left out quietly: a field that does not exist is an error.
fn check_fields(schema: &Value, value: &Value, what: &str) -> Result<(), String> {
    let empty = serde_json::Map::new();
    let known = schema.get("properties").and_then(|p| p.as_object()).unwrap_or(&empty);
    let given = value.as_object().unwrap_or(&empty);
    for (name, v) in given.iter().filter(|(_, v)| !v.is_null()) {
        match known.get(name) {
            Some(field) => check_value(field, v, what, name)?,
            None if is_empty(v) => {}
            None => {
                let list: Vec<&str> = known.keys().map(String::as_str).collect();
                let list = if list.is_empty() { "nothing".to_string() } else { list.join(", ") };
                return Err(format!("{what} has no '{name}'. It takes: {list}."));
            }
        }
    }
    for name in schema.get("required").and_then(|r| r.as_array()).into_iter().flatten().filter_map(|n| n.as_str()) {
        if given.get(name).is_none_or(Value::is_null) {
            return Err(format!("{what} needs {name}."));
        }
    }
    Ok(())
}

/// Checks that an action has what it needs and nothing that it would leave out.
fn check_action(params: &Value) -> Result<(), String> {
    let action = params.get("action").and_then(|a| a.as_str()).unwrap_or("");
    let target = ["ref", "selector", "x", "y"].as_slice();
    let (own, needed): (&[&str], &[&str]) = match action {
        "click" | "dblclick" | "right_click" => (&["modifiers"], &[]),
        "hover" => (&[], &[]),
        "drag" => (&["to_ref", "to_selector", "to_x", "to_y"], &[]),
        "fill" | "type" => (&["text", "submit"], &["text"]),
        "press_key" => (&["key"], &["key"]),
        "scroll" => (&["dx", "dy"], &[]),
        "select" => (&["text"], &["text"]),
        "set_viewport" => (&["width", "height"], &[]),
        _ => return Ok(()),
    };
    let targets = match action {
        "set_viewport" => &[],
        "fill" | "type" | "press_key" | "select" => &target[..2],
        _ => target,
    };
    let given = |name: &str| params.get(name).is_some_and(|v| !is_empty(v));
    for (name, v) in params.as_object().into_iter().flatten() {
        let fits = matches!(name.as_str(), "action" | "tab_id") || own.contains(&name.as_str()) || targets.contains(&name.as_str());
        if !fits && !is_empty(v) {
            let list: Vec<&str> = targets.iter().chain(own).copied().collect();
            return Err(format!("{action} does not use {name}. It takes: {}.", list.join(", ")));
        }
    }
    for name in needed {
        if params.get(*name).is_none_or(Value::is_null) {
            return Err(format!("{action} needs {name}."));
        }
    }
    for (x, y) in [("x", "y"), ("to_x", "to_y"), ("width", "height")] {
        if given(x) != given(y) {
            return Err(format!("{action} needs both {x} and {y}, or neither."));
        }
    }
    if given("x") && (given("ref") || given("selector")) {
        return Err(format!("{action} takes a ref or selector, or a point, not both."));
    }
    if action == "drag" {
        if !given("ref") && !given("selector") && !given("x") {
            return Err("drag needs what to drag: ref, selector, or x and y.".to_string());
        }
        let ends = [given("to_ref") || given("to_selector"), given("to_x")];
        if ends[0] == ends[1] {
            return Err("drag needs one place to drop: to_ref, to_selector, or to_x and to_y.".to_string());
        }
    }
    Ok(())
}

/// Checks one condition of a `wait_for`, or the whole of it if it has no `any_of`.
fn check_condition(params: &Value) -> Result<(), String> {
    let given = |name: &str| params.get(name).is_some_and(|v| !is_empty(v) && v.as_bool() != Some(false));
    let page: Vec<&str> = ["selector", "text", "text_gone", "url"].into_iter().filter(|n| given(n)).collect();
    let alone: Vec<&str> = ["network_idle_ms", "download", "new_tab", "dialog"].into_iter().filter(|n| given(n)).collect();
    if given("state") && !given("selector") {
        return Err("wait_for: state needs a selector.".to_string());
    }
    match (page.len(), alone.len()) {
        (0, 0) => Err("wait_for needs a condition, such as text, selector, url or any_of.".to_string()),
        (_, 0) | (0, 1) => Ok(()),
        _ => Err(format!("wait_for can't combine {} with other conditions. Use any_of to wait for one of several.", alone[0])),
    }
}

fn check_wait(params: &Value) -> Result<(), String> {
    let Some(list) = params.get("any_of").and_then(|a| a.as_array()) else {
        return check_condition(params);
    };
    if list.is_empty() {
        return Err("wait_for: any_of is empty.".to_string());
    }
    let mut rest = params.clone();
    if let Some(rest) = rest.as_object_mut() {
        rest.retain(|k, v| !matches!(k.as_str(), "any_of" | "timeout_ms" | "tab_id" | "action") && !is_empty(v));
        if let Some(name) = rest.keys().next() {
            return Err(format!("wait_for: put {name} inside any_of."));
        }
    }
    list.iter().try_for_each(check_condition)
}

/// Checks the arguments of a tool before anything is done.
pub fn check_arguments(tool: &str, args: &Value) -> Result<(), String> {
    static TOOLS: OnceLock<Value> = OnceLock::new();
    let tools = TOOLS.get_or_init(mcp_tool_definitions);
    let Some(def) = tools.as_array().into_iter().flatten().find(|t| t["name"] == tool) else {
        return Ok(());
    };
    let given = |name: &str| args.get(name).is_some_and(|v| !is_empty(v));
    if tool == "batch" {
        // Checked one by one below, to tell which step is wrong.
        let mut schema = def["inputSchema"].clone();
        schema["properties"]["steps"]["items"] = json!({ "type": "object" });
        check_fields(&schema, args, tool)?;
        for (i, step) in args["steps"].as_array().into_iter().flatten().enumerate() {
            check_step(&def["inputSchema"]["properties"]["steps"]["items"], step, args.get("tab_id"))
                .map_err(|e| format!("Batch step {i}: {e}"))?;
        }
        return Ok(());
    }
    check_fields(&def["inputSchema"], args, tool)?;
    match tool {
        "act" => check_action(args),
        "wait_for" => check_wait(args),
        "navigate" if given("url") == given("action") => Err("navigate needs a url or an action, and not both.".to_string()),
        "navigate" if given("skip_cache") && args["action"] != "reload" => Err("navigate: skip_cache is only for reload.".to_string()),
        "find" if !given("text") && !given("role") => Err("find needs text or role.".to_string()),
        "screenshot" if [given("target"), given("region"), args["full_page"] == true].iter().filter(|g| **g).count() > 1 => {
            Err("screenshot takes only one of target, region and full_page.".to_string())
        }
        _ => Ok(()),
    }
}

fn check_step(schema: &Value, step: &Value, tab_id: Option<&Value>) -> Result<(), String> {
    let mut step = step.clone();
    if let Some(fields) = step.as_object_mut() {
        if fields.get("tab_id").is_some_and(|id| Some(id) != tab_id) {
            return Err("all steps work in the tab of the batch.".to_string());
        }
        fields.remove("tab_id");
        // Also accepted: { "wait_for": { ... } }
        if let Some(inner) = fields.remove("wait_for").filter(Value::is_object) {
            step = inner;
            step["action"] = "wait_for".into();
        }
    }
    let what = step.get("action").and_then(|a| a.as_str()).unwrap_or("The step").to_string();
    if what == "wait_for" {
        let mut fields = wait_properties();
        fields["action"] = json!({ "type": "string" });
        check_fields(&json!({ "properties": fields }), &step, &what)?;
        return check_wait(&step);
    }
    // First what the action itself takes, as the schema knows the fields of all of them.
    check_action(&step)?;
    check_fields(schema, &step, &what)
}

/// The site as it is stored in the list of sites that AI apps stay away from.
pub fn clean_site(raw: &str) -> Option<String> {
    let raw = raw.trim().to_ascii_lowercase();
    let raw = raw.strip_prefix("*.").unwrap_or(&raw);
    let url = if raw.contains("://") { raw.to_string() } else { format!("https://{raw}") };
    let host = Url::parse(&url).ok()?.host_str()?.trim_end_matches('.').to_string();
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    (!host.is_empty()).then_some(host)
}

/// Whether the address is on one of the sites, or on a subdomain of one.
pub fn is_site_blocked(url: &str, sites: &[String]) -> bool {
    if sites.is_empty() {
        return false;
    }
    let Some(host) = Url::parse(url).ok().and_then(|u| u.host_str().map(|h| h.trim_end_matches('.').to_ascii_lowercase())) else {
        return false;
    };
    sites.iter().any(|s| host == *s || host.strip_suffix(s.as_str()).is_some_and(|rest| rest.ends_with('.')))
}

/// Tabs whose next right click comes from an agent. Edgey's own menu would open on the user's screen.
static RIGHT_CLICKS: Mutex<Vec<(u64, Instant)>> = Mutex::new(Vec::new());

pub fn expect_right_click(tab_id: u64) {
    if let Ok(mut c) = RIGHT_CLICKS.lock() {
        c.retain(|(id, at)| *id != tab_id && at.elapsed() < Duration::from_secs(5));
        c.push((tab_id, Instant::now()));
    }
}

/// Whether the menu that is about to open is the agent's, so that it should stay closed.
pub fn is_agent_menu(tab_id: u64) -> bool {
    let fresh = |(id, at): &(u64, Instant)| *id == tab_id && at.elapsed() < Duration::from_secs(3);
    RIGHT_CLICKS.lock().is_ok_and(|c| c.iter().any(fresh))
}

const PAGE_JS: &str = include_str!("../assets/agent.js");

/// Calls one of the functions in `assets/agent.js` in the page.
fn page_call(name: &str, args: &[Value]) -> String {
    let args = args.iter().map(Value::to_string).collect::<Vec<_>>().join(", ");
    format!("(\n{PAGE_JS}).{name}({args})")
}

fn clean_ref(ref_id: Option<&str>) -> &str {
    ref_id.unwrap_or("").trim().trim_start_matches('@')
}

fn clean_selector(selector: Option<&str>) -> &str {
    selector.unwrap_or("").trim()
}

/// `base` is the first ref number that no page in the tab has used yet.
pub fn build_snapshot_js(controls: bool, within: &str, on_screen: bool, start: u64, base: u64) -> String {
    page_call("snapshot", &[json!({
        "controls": controls, "within": within.trim(), "onScreen": on_screen, "start": start, "base": base,
    })])
}

pub fn build_find_js(text: &str, role: &str, within: &str, limit: u64, base: u64) -> String {
    page_call("search", &[json!({
        "text": text, "role": role, "within": within.trim(), "limit": limit, "base": base,
    })])
}

/// Tells what an action left behind, once the page had a moment to react.
pub fn build_settled_js() -> String {
    page_call("settled", &[])
}

pub fn build_picture_area_js(target: &str, region: &Value, full_page: bool) -> String {
    page_call("pictureArea", &[json!(target.trim()), region.clone(), json!(full_page)])
}

/// Where to pick up and drop something, from the arguments of `act`.
pub fn build_drag_points_js(params: &Value) -> String {
    let end = |prefix: &str| {
        let text = |k: &str| params.get(format!("{prefix}{k}")).and_then(|v| v.as_str());
        let num = |k: &str| params.get(format!("{prefix}{k}")).and_then(|v| v.as_f64());
        json!({ "ref": clean_ref(text("ref")), "sel": clean_selector(text("selector")), "x": num("x"), "y": num("y") })
    };
    page_call("dragPoints", &[end(""), end("to_")])
}

pub fn build_menu_watch_js(start: bool) -> String {
    page_call("menuWatch", &[json!(start)])
}

pub fn build_drop_watch_js(start: bool) -> String {
    page_call("dropWatch", &[json!(start)])
}

/// A function for the value it is called on: a copy that survives as JSON. `safe` is for logged
/// values, see `plain` in `assets/agent.js`.
pub fn build_plain_value_js(safe: bool) -> String {
    format!("function() {{ return (\n{PAGE_JS}).plain(this, {safe}); }}")
}

pub fn build_tall_page_js() -> String {
    page_call("tallPage", &[])
}

fn snapshot_line(item: &Value) -> String {
    use std::fmt::Write;
    let text = |v: &Value, k: &str| v.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let level = item.get("level").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let mut line = "  ".repeat(level);
    let (role, name) = (text(item, "role"), text(item, "name"));
    if let Some(r) = item.get("ref").and_then(|v| v.as_str()) {
        let _ = write!(line, "[{r}] {role}");
        if !name.is_empty() {
            let _ = write!(line, " \"{name}\"");
        }
        if let Some(t) = item.get("type").and_then(|v| v.as_str()) {
            let _ = write!(line, " type={t}");
        }
        if let Some(v) = item.get("value").and_then(|v| v.as_str()).filter(|v| !v.is_empty()) {
            let _ = write!(line, " value=\"{v}\"");
        }
        for (key, yes, no) in [
            ("checked", " checked", " unchecked"),
            ("expanded", " expanded", " collapsed"),
            ("selected", " selected", ""),
            ("focused", " focused", ""),
            ("disabled", " disabled", ""),
            ("readonly", " read-only", ""),
            ("transparent", " see-through", ""),
            ("off", " off-screen", ""),
        ] {
            if let Some(on) = item.get(key).and_then(|v| v.as_bool()) {
                line.push_str(if on { yes } else { no });
            }
        }
        let href = text(item, "href");
        if !href.is_empty() {
            let _ = write!(line, " -> {href}");
        }
        if let Some(area) = item.get("area").and_then(|v| v.as_str()) {
            let _ = write!(line, " (from another site, so its contents aren't listed: take a screenshot and use x/y; it is at {area})");
        }
    } else {
        let _ = write!(line, "{role}: {name}");
    }
    line
}

/// The answer of `find`.
pub fn format_find_text(val: &Value) -> String {
    let empty = Vec::new();
    let items = val.get("items").and_then(|v| v.as_array()).unwrap_or(&empty);
    let total = val.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
    let mut out = match total {
        0 => "No matches.".to_string(),
        n if n as usize > items.len() => format!("{n} matches, the best {}:", items.len()),
        1 => "1 match:".to_string(),
        n => format!("{n} matches:"),
    };
    for item in items {
        out.push('\n');
        out.push_str(&snapshot_line(item));
    }
    out
}

pub fn format_snapshot_text(val: &Value, max_chars: usize) -> String {
    use std::fmt::Write;
    let text = |v: &Value, k: &str| v.get(k).and_then(|v| v.as_str()).unwrap_or("").to_string();
    let mut out = format!("Page: {} ({})\n", text(val, "title"), text(val, "url"));
    let empty = Vec::new();
    let items = val.get("items").and_then(|v| v.as_array()).unwrap_or(&empty);
    let start = val.get("start").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    if items.is_empty() {
        out.push_str(if start > 0 { "(nothing more)\n" } else { "(no interactive elements found)\n" });
    }
    for (i, item) in items.iter().enumerate() {
        let mut line = snapshot_line(item);
        line.push('\n');
        if out.len() + line.len() > max_chars {
            let _ = writeln!(out, "... (truncated: {} more items; pass start: {} for the rest)", items.len() - i, start + i);
            return out;
        }
        out.push_str(&line);
    }
    if val.get("more").and_then(|v| v.as_bool()) == Some(true) {
        let _ = writeln!(out, "... (the page has more; pass start: {} for the rest)", start + items.len());
    }
    out
}

pub fn build_extract_markdown_js(max_chars: usize) -> String {
    page_call("markdown", &[json!(max_chars)])
}

pub fn build_annotate_refs_js(show: bool) -> String {
    page_call("annotate", &[json!(show)])
}

/// How an action uses its target.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TargetUse {
    /// The mouse must reach it, and it must be enabled.
    Click,
    /// The mouse must reach it.
    Hover,
    /// A script uses it, so it only has to exist.
    Script,
}

pub fn build_resolve_target_js(ref_id: Option<&str>, selector: Option<&str>, target_use: TargetUse) -> String {
    let mode = match target_use {
        TargetUse::Click => "click",
        TargetUse::Hover => "hover",
        TargetUse::Script => "any",
    };
    page_call("locate", &[json!(clean_ref(ref_id)), json!(clean_selector(selector)), json!(mode)])
}

pub fn build_point_in_view_js(x: f64, y: f64) -> String {
    page_call("pointInView", &[json!(x), json!(y)])
}

/// Gives the target the keyboard. Without a target it only tells whether a field has it.
pub fn build_focus_js(ref_id: Option<&str>, selector: Option<&str>, typing: bool) -> String {
    page_call("focus", &[json!(clean_ref(ref_id)), json!(clean_selector(selector)), json!(typing)])
}

pub fn build_scroll_js(
    ref_id: Option<&str>,
    selector: Option<&str>,
    point: Option<(f64, f64)>,
    (dx, dy): (f64, f64),
) -> String {
    page_call("scroll", &[
        json!(clean_ref(ref_id)),
        json!(clean_selector(selector)),
        json!(point.map(|p| p.0)),
        json!(point.map(|p| p.1)),
        json!(dx),
        json!(dy),
    ])
}

/// Fills a field. With `typed`, short text appears letter by letter, as if someone typed it.
pub fn build_fill_js(ref_id: Option<&str>, selector: Option<&str>, text: &str, typed: bool) -> String {
    page_call("fill", &[json!(clean_ref(ref_id)), json!(clean_selector(selector)), json!(text), json!(typed)])
}

/// `pressed`: the key that chooses the option was sent, so see to it that it did.
pub fn build_select_js(ref_id: Option<&str>, selector: Option<&str>, value: &str, pressed: bool) -> String {
    page_call("select", &[json!(clean_ref(ref_id)), json!(clean_selector(selector)), json!(value), json!(pressed)])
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

/// Waits for one of the conditions, each with its number in `index`.
pub fn build_wait_for_js(conditions: &[Value], timeout_ms: u64) -> String {
    page_call("waitFor", &[json!(conditions), json!(timeout_ms)])
}

/// The keys held during a click, as the engine counts them.
pub fn modifier_bits(modifiers: Option<&Value>) -> i32 {
    let bit = |m: &Value| match m.as_str().unwrap_or("") {
        "Alt" => 1,
        "Control" => 2,
        "Meta" => 4,
        "Shift" => 8,
        _ => 0,
    };
    modifiers.and_then(|m| m.as_array()).into_iter().flatten().fold(0, |all, m| all | bit(m))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeySpec {
    pub modifiers: i32,
    pub key: String,
    pub code: String,
    pub vk: i32,
    pub text: Option<String>,
}

/// The key that types this character on a US keyboard: its code, its number and whether it needs Shift.
fn char_key(ch: char) -> Option<(String, i32, bool)> {
    if ch.is_ascii_alphabetic() {
        let up = ch.to_ascii_uppercase();
        return Some((format!("Key{up}"), up as i32, ch.is_ascii_uppercase()));
    }
    if ch.is_ascii_digit() {
        return Some((format!("Digit{ch}"), ch as i32, false));
    }
    if let Some(n) = ")!@#$%^&*(".find(ch) {
        return Some((format!("Digit{n}"), 48 + n as i32, true));
    }
    const KEYS: [(char, char, &str, i32); 11] = [
        (';', ':', "Semicolon", 186),
        ('=', '+', "Equal", 187),
        (',', '<', "Comma", 188),
        ('-', '_', "Minus", 189),
        ('.', '>', "Period", 190),
        ('/', '?', "Slash", 191),
        ('`', '~', "Backquote", 192),
        ('[', '{', "BracketLeft", 219),
        ('\\', '|', "Backslash", 220),
        (']', '}', "BracketRight", 221),
        ('\'', '"', "Quote", 222),
    ];
    KEYS.iter()
        .find(|k| k.0 == ch || k.1 == ch)
        .map(|k| (k.2.to_string(), k.3, k.1 == ch))
}

/// The key press that types this character, or `None` if a US keyboard has no key for it.
pub fn key_for_char(ch: char) -> Option<KeySpec> {
    match ch {
        '\n' => return parse_key_spec("Enter").ok(),
        ' ' => return parse_key_spec("Space").ok(),
        _ => {}
    }
    let (code, vk, shift) = char_key(ch)?;
    let modifiers = if shift { 8 } else { 0 };
    Some(KeySpec { modifiers, key: ch.to_string(), code, vk, text: Some(ch.to_string()) })
}

/// Parses key combos like `"Enter"`, `"Tab"`, `"Ctrl+A"`, `"Shift+Tab"` for CDP `Input.dispatchKeyEvent`.
pub fn parse_key_spec(spec: &str) -> Result<KeySpec, String> {
    let mut modifiers = 0i32;
    let mut key_part = "";
    let mut alone = "";
    // The plus key itself: "+" or "Ctrl++".
    let (spec_mods, plus) = match spec.trim().strip_suffix('+') {
        Some(rest) => (rest, true),
        None => (spec, false),
    };
    let unknown = || {
        format!("Unknown key '{spec}'. Use a character, a name such as Enter, Tab, Escape, Backspace, Delete, Space, Home, End, PageUp, PageDown, ArrowDown or F5, or a combination such as Control+A.")
    };
    for part in spec_mods.split('+') {
        let p = if part == " " { part } else { part.trim() };
        let (bit, name) = match p.to_ascii_lowercase().as_str() {
            "alt" => (1, "Alt"),
            "ctrl" | "control" => (2, "Control"),
            "meta" | "cmd" | "win" => (4, "Meta"),
            "shift" => (8, "Shift"),
            "" => continue,
            _ if key_part.is_empty() && !plus => {
                key_part = p;
                continue;
            }
            _ => return Err(unknown()),
        };
        modifiers |= bit;
        alone = name;
    }
    if plus {
        key_part = "+";
    }

    let named = |key: &str, vk: i32, text: Option<&str>| (key.to_string(), key.to_string(), vk, text.map(str::to_string));
    let lower = key_part.to_ascii_lowercase();
    let (key, code, vk, text) = match lower.as_str() {
        "" => match alone {
            "Shift" => ("Shift".into(), "ShiftLeft".into(), 16, None),
            "Control" => ("Control".into(), "ControlLeft".into(), 17, None),
            "Alt" => ("Alt".into(), "AltLeft".into(), 18, None),
            "Meta" => ("Meta".into(), "MetaLeft".into(), 91, None),
            _ => return Err(unknown()),
        },
        "enter" | "return" => named("Enter", 13, Some("\r")),
        "tab" => named("Tab", 9, None),
        "escape" | "esc" => named("Escape", 27, None),
        "backspace" => named("Backspace", 8, None),
        "delete" | "del" => named("Delete", 46, None),
        "insert" | "ins" => named("Insert", 45, None),
        "space" | " " => (" ".into(), "Space".into(), 32, Some(" ".into())),
        "arrowup" | "up" => named("ArrowUp", 38, None),
        "arrowdown" | "down" => named("ArrowDown", 40, None),
        "arrowleft" | "left" => named("ArrowLeft", 37, None),
        "arrowright" | "right" => named("ArrowRight", 39, None),
        "home" => named("Home", 36, None),
        "end" => named("End", 35, None),
        "pageup" => named("PageUp", 33, None),
        "pagedown" => named("PageDown", 34, None),
        "contextmenu" => named("ContextMenu", 93, None),
        s => {
            let mut chars = key_part.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let ch = if modifiers & 8 != 0 { ch.to_ascii_uppercase() } else { ch };
                let (code, vk, shift) = char_key(ch).unwrap_or_default();
                // Shortcuts such as Ctrl+A name the letter, not a wish for Shift.
                if shift && modifiers & 7 == 0 {
                    modifiers |= 8;
                }
                (ch.to_string(), code, vk, (modifiers & 7 == 0).then(|| ch.to_string()))
            } else if let Some(n) = s.strip_prefix('f').and_then(|n| n.parse::<i32>().ok()).filter(|n| (1..=24).contains(n)) {
                named(&format!("F{n}"), 111 + n, None)
            } else {
                return Err(unknown());
            }
        }
    };

    Ok(KeySpec {
        modifiers,
        key,
        code,
        vk,
        text,
    })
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
                { "ref": "e3", "role": "link", "name": "Docs", "href": "https://docs.rs" },
                { "ref": "e4", "level": 1, "role": "checkbox", "name": "Agree", "checked": false }
            ]
        });
        let text = format_snapshot_text(&val, 4096);
        assert!(text.contains("Page: Example (https://example.com)"));
        assert!(text.contains("[e1] textbox \"Search\" focused"));
        assert!(text.contains("[e2] button \"Submit\""));
        assert!(text.contains("[e3] link \"Docs\" -> https://docs.rs"));
        assert!(text.contains("\n  [e4] checkbox \"Agree\" unchecked"));
        assert!(format_snapshot_text(&val, 80).contains("3 more items; pass start: 1"));
        let found = format_find_text(&json!({ "total": 12, "items": [{ "ref": "e7", "role": "button", "name": "Buy", "off": true }] }));
        assert_eq!(found, "12 matches, the best 1:\n[e7] button \"Buy\" off-screen");
    }

    #[test]
    fn parses_key_specs_with_modifiers() {
        let enter = parse_key_spec("Enter").unwrap();
        assert_eq!(enter.vk, 13);
        assert_eq!(enter.modifiers, 0);
        assert_eq!(enter.text.as_deref(), Some("\r"));

        let ctrl_a = parse_key_spec("Ctrl+A").unwrap();
        assert_eq!(ctrl_a.modifiers, 2);
        assert_eq!(ctrl_a.code, "KeyA");
        assert_eq!(ctrl_a.text, None);

        assert_eq!(parse_key_spec("f5").unwrap().vk, 116);
        assert_eq!(parse_key_spec("Shift").unwrap().code, "ShiftLeft");
        assert_eq!(parse_key_spec("Ctrl++").unwrap().code, "Equal");
        assert_eq!(parse_key_spec("+").unwrap().text.as_deref(), Some("+"));
        for bad in ["Bogus", "", "a+b", "F99"] {
            assert!(parse_key_spec(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn characters_use_their_own_key() {
        // The number of '.' as a character is the Delete key.
        let dot = parse_key_spec(".").unwrap();
        assert_eq!((dot.vk, dot.code.as_str(), dot.modifiers), (190, "Period", 0));
        let percent = key_for_char('%').unwrap();
        assert_eq!((percent.vk, percent.code.as_str(), percent.modifiers), (53, "Digit5", 8));
        assert_eq!(key_for_char('Q').unwrap().modifiers, 8);
        assert_eq!(key_for_char('\n').unwrap().key, "Enter");
        assert!(key_for_char('é').is_none());
    }

    #[test]
    fn exposes_all_22_mcp_tools() {
        let tools = mcp_tool_definitions();
        let arr = tools.as_array().expect("tools array");
        assert_eq!(arr.len(), 22);
    }

    #[test]
    fn refuses_arguments_that_would_be_left_out() {
        let ok = |tool: &str, args: Value| check_arguments(tool, &args).unwrap_or_else(|e| panic!("{tool} {args}: {e}"));
        let bad = |tool: &str, args: Value, part: &str| {
            let e = check_arguments(tool, &args).expect_err(&format!("{tool} {args}"));
            assert!(e.contains(part), "{tool} {args}: {e}");
        };
        ok("act", json!({ "tab_id": 1, "action": "click", "ref": "e1", "text": null, "key": "", "modifiers": ["Control"] }));
        bad("act", json!({ "tab_id": 1, "action": "click", "ref": "e1", "text": "x" }), "click does not use text");
        bad("act", json!({ "tab_id": 1, "action": "click", "button": "left" }), "has no 'button'");
        bad("act", json!({ "tab_id": 1, "action": "tap" }), "one of: click");
        bad("act", json!({ "tab_id": "1", "action": "click" }), "whole number");
        bad("act", json!({ "action": "click" }), "needs tab_id");
        bad("act", json!({ "tab_id": 1, "action": "click", "x": 5 }), "both x and y");
        bad("act", json!({ "tab_id": 1, "action": "click", "x": 5, "y": 5, "ref": "e1" }), "not both");
        ok("act", json!({ "tab_id": 1, "action": "fill", "ref": "e1", "text": "" }));
        bad("act", json!({ "tab_id": 1, "action": "fill", "ref": "e1" }), "fill needs text");
        ok("act", json!({ "tab_id": 1, "action": "drag", "ref": "e1", "to_x": 1, "to_y": 2.5 }));
        bad("act", json!({ "tab_id": 1, "action": "drag", "ref": "e1" }), "place to drop");
        ok("wait_for", json!({ "tab_id": 1, "selector": "#a", "state": "hidden", "url": "/b" }));
        ok("wait_for", json!({ "tab_id": 1, "any_of": [{ "text": "a" }, { "download": true }], "timeout_ms": 500 }));
        bad("wait_for", json!({ "tab_id": 1 }), "needs a condition");
        bad("wait_for", json!({ "tab_id": 1, "text": "a", "download": true }), "can't combine download");
        bad("wait_for", json!({ "tab_id": 1, "text": "a", "any_of": [{ "text": "b" }] }), "inside any_of");
        bad("wait_for", json!({ "tab_id": 1, "any_of": [{ "txt": "b" }] }), "has no 'txt'");
        ok("batch", json!({ "tab_id": 1, "steps": [{ "action": "click", "ref": "e1" }, { "action": "wait_for", "text": "a" }, { "wait_for": { "text": "a" } }] }));
        bad("batch", json!({ "tab_id": 1, "steps": [{ "action": "click", "ref": "e1" }, { "action": "click", "ref": "e1", "text": "a" }] }), "Batch step 1: click does not use text");
        bad("batch", json!({ "tab_id": 1, "steps": [{ "action": "wait_for", "ref": "e1", "text": "a" }] }), "wait_for has no 'ref'");
        bad("batch", json!({ "tab_id": 1, "steps": [{ "action": "click", "ref": "e1", "delay": 5 }] }), "click does not use delay. It takes: ref, selector, x, y, modifiers.");
        bad("batch", json!({ "tab_id": 1, "steps": [{ "action": "tap" }] }), "one of: click");
        ok("navigate", json!({ "tab_id": 1, "action": "reload", "skip_cache": true }));
        bad("navigate", json!({ "tab_id": 1 }), "url or an action");
        bad("find", json!({ "tab_id": 1, "limit": 3 }), "text or role");
        bad("list_workspaces", json!({ "a": 1 }), "It takes: nothing");
    }

    #[test]
    fn blocks_a_site_with_its_subdomains() {
        assert_eq!(clean_site(" https://www.Bank.com/login?a=1 ").as_deref(), Some("bank.com"));
        assert_eq!(clean_site("*.bank.com").as_deref(), Some("bank.com"));
        assert_eq!(clean_site("  "), None);
        let sites = vec!["bank.com".to_string()];
        for url in ["https://bank.com/", "http://BANK.com:8080/a", "https://my.www.bank.com/x", "https://bank.com./"] {
            assert!(is_site_blocked(url, &sites), "{url}");
        }
        for url in ["https://notbank.com/", "https://bank.com.evil.org/", "https://a.org/?u=bank.com", "about:blank"] {
            assert!(!is_site_blocked(url, &sites), "{url}");
        }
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
