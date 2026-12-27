//! Unix domain socket JSON-RPC 2.0 protocol, client, and server with `SO_PEERCRED` UID verification.

use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::action::Action;
use crate::record::{AudioMode, RecordFormat, RecordOptions};

const MAX_RPC_LINE_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_CLIENT_TIMEOUT: Duration = Duration::from_secs(15);
const SERVER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const SERVER_DISPATCH_TIMEOUT: Duration = Duration::from_secs(120);

// Standard JSON-RPC 2.0 error codes.
pub const ERR_PARSE_ERROR: i32 = -32700;
pub const ERR_INVALID_REQUEST: i32 = -32600;
pub const ERR_METHOD_NOT_FOUND: i32 = -32601;
pub const ERR_INVALID_PARAMS: i32 = -32602;
pub const ERR_INTERNAL_ERROR: i32 = -32603;
pub const ERR_UNAUTHORIZED: i32 = -32001;

/// Capture mode requested over RPC or CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    #[default]
    Region,
    Window,
    Screen,
}

/// Post-capture delivery target.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureDelivery {
    #[default]
    Interactive,
    Copy,
    Pin,
    Save(PathBuf),
    Record(RecordOptions),
}

/// Parameters for the `"capture"` RPC command.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CaptureCommand {
    #[serde(default)]
    pub mode: CaptureMode,
    #[serde(default)]
    pub delay_secs: u64,
    #[serde(default)]
    pub delivery: CaptureDelivery,
    #[serde(default)]
    pub show_cursor: Option<bool>,
}

/// Parameters for the `"record.start"` RPC command.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RecordCommand {
    #[serde(default)]
    pub mode: CaptureMode,
    #[serde(default)]
    pub format: Option<RecordFormat>,
    #[serde(default)]
    pub fps: Option<u32>,
    #[serde(default)]
    pub audio: Option<AudioMode>,
    #[serde(default)]
    pub show_cursor: Option<bool>,
    #[serde(default)]
    pub out: Option<PathBuf>,
}

/// Source content for creating a new floating pin window.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinSource {
    #[default]
    Clipboard,
    File(PathBuf),
    Text(String),
    Last,
    History(u64),
}

/// Source image for launching the standalone annotation window (`scene annotate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotateSource {
    File(PathBuf),
    PngBase64(String),
    History(u64),
}

/// Wire payload for the `"annotate"` RPC method.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct AnnotateParams {
    source: AnnotateSource,
    #[serde(default)]
    delivery: CaptureDelivery,
}

/// Public metadata describing an active pin window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PinSummary {
    pub id: u64,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub zoom: f32,
    pub alpha: f32,
    pub collapsed: bool,
    pub ghost: bool,
    pub visible: bool,
}

/// Public daemon health and state summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaemonStatus {
    pub running: bool,
    pub pid: u32,
    pub pin_count: usize,
    pub ghost_count: usize,
    pub hidden: bool,
    pub overlay_active: bool,
    #[serde(default)]
    pub history_count: usize,
    #[serde(default)]
    pub recording: bool,
    #[serde(default)]
    pub recording_paused: bool,
    #[serde(default)]
    pub recording_elapsed_secs: u64,
    #[serde(default)]
    pub capture_show_cursor: bool,
}

/// Parsed daemon RPC request delivered to the main calloop event loop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonRequest {
    Status,
    Trigger(Action),
    ListActions,
    Capture(CaptureCommand),
    RecordStart(RecordCommand),
    RecordStop,
    RecordPauseToggle,
    RecordCancel,
    Pin(PinSource),
    Annotate {
        source: AnnotateSource,
        delivery: CaptureDelivery,
    },
    HistoryList,
    PinsList,
    PinsHide,
    PinsShow,
    PinsToggle,
    PinsClear,
    PinsUnghost,
    Reauth,
    Quit,
}

impl DaemonRequest {
    /// Convert this typed request into a JSON-RPC `(method, params)` pair.
    pub fn to_method_params(&self) -> (&'static str, Value) {
        match self {
            Self::Status => ("status", Value::Null),
            Self::Trigger(action) => ("trigger", json!({ "action": action.id() })),
            Self::ListActions => ("list_actions", Value::Null),
            Self::Capture(cmd) => ("capture", serde_json::to_value(cmd).unwrap_or(Value::Null)),
            Self::RecordStart(cmd) => (
                "record.start",
                serde_json::to_value(cmd).unwrap_or(Value::Null),
            ),
            Self::RecordStop => ("record.stop", Value::Null),
            Self::RecordPauseToggle => ("record.pause_toggle", Value::Null),
            Self::RecordCancel => ("record.cancel", Value::Null),
            Self::Pin(src) => ("pin", serde_json::to_value(src).unwrap_or(Value::Null)),
            Self::Annotate { source, delivery } => (
                "annotate",
                serde_json::to_value(AnnotateParams {
                    source: source.clone(),
                    delivery: delivery.clone(),
                })
                .unwrap_or(Value::Null),
            ),
            Self::HistoryList => ("history.list", Value::Null),
            Self::PinsList => ("pins.list", Value::Null),
            Self::PinsHide => ("pins.hide", Value::Null),
            Self::PinsShow => ("pins.show", Value::Null),
            Self::PinsToggle => ("pins.toggle", Value::Null),
            Self::PinsClear => ("pins.clear", Value::Null),
            Self::PinsUnghost => ("pins.unghost", Value::Null),
            Self::Reauth => ("reauth", Value::Null),
            Self::Quit => ("quit", Value::Null),
        }
    }

    /// Decode a JSON-RPC `(method, params)` pair into a typed [`DaemonRequest`].
    pub fn from_method_params(method: &str, params: Value) -> Result<Self, (i32, String)> {
        match method {
            "status" => Ok(Self::Status),
            "list_actions" => Ok(Self::ListActions),
            "history.list" => Ok(Self::HistoryList),
            "pins.list" => Ok(Self::PinsList),
            "pins.hide" => Ok(Self::PinsHide),
            "pins.show" => Ok(Self::PinsShow),
            "pins.toggle" => Ok(Self::PinsToggle),
            "pins.clear" => Ok(Self::PinsClear),
            "pins.unghost" => Ok(Self::PinsUnghost),
            "record.stop" => Ok(Self::RecordStop),
            "record.pause_toggle" => Ok(Self::RecordPauseToggle),
            "record.cancel" => Ok(Self::RecordCancel),
            "reauth" => Ok(Self::Reauth),
            "quit" => Ok(Self::Quit),
            "trigger" => {
                let action_id = match &params {
                    Value::String(s) => s.as_str(),
                    Value::Object(map) => {
                        map.get("action").and_then(Value::as_str).ok_or_else(|| {
                            (
                                ERR_INVALID_PARAMS,
                                "missing string field 'action'".to_owned(),
                            )
                        })?
                    }
                    _ => {
                        return Err((
                            ERR_INVALID_PARAMS,
                            "trigger params must be an action id string or {\"action\": \"...\"}"
                                .to_owned(),
                        ));
                    }
                };
                let action = Action::from_id(action_id).ok_or_else(|| {
                    (
                        ERR_INVALID_PARAMS,
                        format!("unknown action id '{action_id}'"),
                    )
                })?;
                Ok(Self::Trigger(action))
            }
            "capture" => {
                let cmd = if params.is_null() {
                    CaptureCommand::default()
                } else {
                    serde_json::from_value(params)
                        .map_err(|e| (ERR_INVALID_PARAMS, format!("invalid capture params: {e}")))?
                };
                Ok(Self::Capture(cmd))
            }
            "record.start" => {
                let cmd = if params.is_null() {
                    RecordCommand::default()
                } else {
                    serde_json::from_value(params)
                        .map_err(|e| (ERR_INVALID_PARAMS, format!("invalid record params: {e}")))?
                };
                Ok(Self::RecordStart(cmd))
            }
            "pin" => {
                let src = if params.is_null() {
                    PinSource::default()
                } else {
                    serde_json::from_value(params)
                        .map_err(|e| (ERR_INVALID_PARAMS, format!("invalid pin params: {e}")))?
                };
                Ok(Self::Pin(src))
            }
            "annotate" => {
                let parsed: AnnotateParams = serde_json::from_value(params)
                    .map_err(|e| (ERR_INVALID_PARAMS, format!("invalid annotate params: {e}")))?;
                Ok(Self::Annotate {
                    source: parsed.source,
                    delivery: parsed.delivery,
                })
            }
            other => Err((ERR_METHOD_NOT_FOUND, format!("unknown method '{other}'"))),
        }
    }
}

/// Result returned by the daemon main loop for a single JSON-RPC call.
#[derive(Debug, Clone, PartialEq)]
pub enum RpcResult {
    Ok(Value),
    Err { code: i32, message: String },
}

impl RpcResult {
    /// Construct a successful response by serializing `value`.
    pub fn ok<T: Serialize>(value: T) -> Self {
        match serde_json::to_value(value) {
            Ok(v) => Self::Ok(v),
            Err(err) => Self::err(
                ERR_INTERNAL_ERROR,
                format!("failed to serialize result: {err}"),
            ),
        }
    }

    /// Construct a JSON-RPC error response.
    pub fn err(code: i32, message: impl Into<String>) -> Self {
        Self::Err {
            code,
            message: message.into(),
        }
    }

    /// Serialize into a single LF-terminated JSON-RPC 2.0 response frame.
    pub fn to_json_rpc_line(&self, id: Value) -> String {
        let payload = match self {
            Self::Ok(result) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result,
            }),
            Self::Err { code, message } => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": {
                    "code": code,
                    "message": message,
                }
            }),
        };
        let mut line = serde_json::to_string(&payload).unwrap_or_else(|_| {
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"serialization error"}}"#
                .to_owned()
        });
        line.push('\n');
        line
    }
}

/// Incoming RPC message delivered to the calloop main loop alongside a one-shot reply channel.
#[derive(Debug)]
pub struct IncomingRpc {
    pub request: DaemonRequest,
    pub responder: mpsc::SyncSender<RpcResult>,
}

impl IncomingRpc {
    /// Send the response back to the waiting socket worker thread.
    pub fn respond(self, result: RpcResult) {
        let _ = self.responder.send(result);
    }
}

/// Client-side RPC error distinguishing connection refusal / missing daemon from timeouts and RPC errors.
#[derive(Debug, Error)]
pub enum RpcError {
    #[error("scene daemon is not running at {}", .0.display())]
    DaemonNotRunning(PathBuf),
    #[error("RPC request timed out")]
    Timeout,
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON serialization/deserialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("RPC error ({code}): {message}")]
    Remote { code: i32, message: String },
}

/// Default daemon Unix socket path: `${XDG_RUNTIME_DIR:-/run/user/<uid>}/scene/daemon.sock`.
pub fn default_socket_path() -> PathBuf {
    let runtime_dir = env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", current_uid())));
    runtime_dir.join("scene").join("daemon.sock")
}

/// Synchronous JSON-RPC 2.0 client over Unix domain socket.
pub struct RpcClient;

impl RpcClient {
    /// Invoke a JSON-RPC method on `socket_path` with the default timeout.
    pub fn call(socket_path: &Path, method: &str, params: Value) -> Result<Value, RpcError> {
        Self::call_with_timeout(socket_path, method, params, DEFAULT_CLIENT_TIMEOUT)
    }

    /// Invoke a typed [`DaemonRequest`] on `socket_path`.
    pub fn send_request(socket_path: &Path, req: &DaemonRequest) -> Result<Value, RpcError> {
        let (method, params) = req.to_method_params();
        Self::call(socket_path, method, params)
    }

    /// Invoke a typed [`DaemonRequest`] on `socket_path` with an explicit read/write timeout.
    pub fn send_request_with_timeout(
        socket_path: &Path,
        req: &DaemonRequest,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let (method, params) = req.to_method_params();
        Self::call_with_timeout(socket_path, method, params, timeout)
    }

    /// Invoke a JSON-RPC method on `socket_path` with an explicit read/write timeout.
    pub fn call_with_timeout(
        socket_path: &Path,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, RpcError> {
        let mut stream = UnixStream::connect(socket_path).map_err(|err| match err.kind() {
            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => {
                RpcError::DaemonNotRunning(socket_path.to_path_buf())
            }
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => RpcError::Timeout,
            _ => RpcError::Io(err),
        })?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;

        let frame = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        });
        let mut line = serde_json::to_string(&frame)?;
        line.push('\n');
        stream.write_all(line.as_bytes()).map_err(map_io_timeout)?;
        stream.flush().map_err(map_io_timeout)?;

        let mut reader = BufReader::new(stream.take(MAX_RPC_LINE_BYTES as u64));
        let mut resp_line = String::new();
        let n = reader.read_line(&mut resp_line).map_err(map_io_timeout)?;
        if n == 0 {
            return Err(RpcError::Protocol(
                "daemon closed connection without responding".to_owned(),
            ));
        }

        let resp: Value = serde_json::from_str(&resp_line)?;
        if resp.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Err(RpcError::Protocol(
                "missing or invalid jsonrpc version in response".to_owned(),
            ));
        }
        if let Some(err_obj) = resp.get("error") {
            let code = err_obj
                .get("code")
                .and_then(Value::as_i64)
                .unwrap_or(ERR_INTERNAL_ERROR as i64) as i32;
            let message = err_obj
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_owned();
            return Err(RpcError::Remote { code, message });
        }
        resp.get("result")
            .cloned()
            .ok_or_else(|| RpcError::Protocol("response missing both result and error".to_owned()))
    }
}

fn map_io_timeout(err: io::Error) -> RpcError {
    match err.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => RpcError::Timeout,
        _ => RpcError::Io(err),
    }
}

/// Running Unix socket RPC server handle. Cleans up the listener thread and socket file on drop.
pub struct RpcServerHandle {
    socket_path: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl RpcServerHandle {
    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Gracefully stop the listener thread and remove the socket file.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Unblock `accept()` cleanly by initiating a brief self-connection.
        let _ = UnixStream::connect(&self.socket_path);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
        let _ = fs::remove_file(&self.socket_path);
    }
}

impl Drop for RpcServerHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Bind a `0600` Unix domain socket inside a `0700` parent directory and spawn a background
/// JSON-RPC 2.0 listener forwarding verified same-UID requests into `tx`.
pub fn spawn_rpc_server(
    socket_path: impl Into<PathBuf>,
    tx: calloop::channel::Sender<IncomingRpc>,
) -> io::Result<RpcServerHandle> {
    let socket_path = socket_path.into();
    let parent = socket_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;

    if socket_path.exists() {
        match UnixStream::connect(&socket_path) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!(
                        "another scene daemon is already listening on {}",
                        socket_path.display()
                    ),
                ));
            }
            Err(_) => {
                let _ = fs::remove_file(&socket_path);
            }
        }
    }

    let listener = UnixListener::bind(&socket_path)?;
    fs::set_permissions(&socket_path, fs::Permissions::from_mode(0o600))?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let expected_uid = current_uid();

    let thread = thread::Builder::new()
        .name("scene-rpc-server".into())
        .spawn(move || {
            for incoming in listener.incoming() {
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = incoming else {
                    continue;
                };
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                let tx_clone = tx.clone();
                let _ = thread::Builder::new()
                    .name("scene-rpc-conn".into())
                    .spawn(move || {
                        handle_connection(stream, expected_uid, tx_clone);
                    });
            }
        })?;

    Ok(RpcServerHandle {
        socket_path,
        stop,
        thread: Some(thread),
    })
}

fn handle_connection(
    mut stream: UnixStream,
    expected_uid: u32,
    tx: calloop::channel::Sender<IncomingRpc>,
) {
    let _ = stream.set_read_timeout(Some(SERVER_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(SERVER_READ_TIMEOUT));

    match peer_uid(&stream) {
        Ok(uid) if uid == expected_uid => {}
        Ok(uid) => {
            let line = RpcResult::err(
                ERR_UNAUTHORIZED,
                format!("peer uid {uid} does not match daemon uid {expected_uid}"),
            )
            .to_json_rpc_line(Value::Null);
            let _ = stream.write_all(line.as_bytes());
            return;
        }
        Err(_) => {
            let line = RpcResult::err(ERR_UNAUTHORIZED, "failed to verify peer credentials")
                .to_json_rpc_line(Value::Null);
            let _ = stream.write_all(line.as_bytes());
            return;
        }
    }

    let mut line = String::new();
    {
        let mut reader = BufReader::new((&stream).take(MAX_RPC_LINE_BYTES as u64));
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(_) => return,
        }
    }

    let response = process_rpc_line(&line, &tx);
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

fn process_rpc_line(line: &str, tx: &calloop::channel::Sender<IncomingRpc>) -> String {
    let parsed: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(err) => {
            return RpcResult::err(ERR_PARSE_ERROR, format!("parse error: {err}"))
                .to_json_rpc_line(Value::Null);
        }
    };

    let id = parsed.get("id").cloned().unwrap_or(Value::Null);

    let Some(obj) = parsed.as_object() else {
        return RpcResult::err(ERR_INVALID_REQUEST, "request must be a JSON object")
            .to_json_rpc_line(id);
    };
    if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return RpcResult::err(ERR_INVALID_REQUEST, "jsonrpc field must be \"2.0\"")
            .to_json_rpc_line(id);
    }
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return RpcResult::err(ERR_INVALID_REQUEST, "missing string field 'method'")
            .to_json_rpc_line(id);
    };
    let params = obj.get("params").cloned().unwrap_or(Value::Null);

    let request = match DaemonRequest::from_method_params(method, params) {
        Ok(req) => req,
        Err((code, msg)) => return RpcResult::err(code, msg).to_json_rpc_line(id),
    };

    let (resp_tx, resp_rx) = mpsc::sync_channel(1);
    if tx
        .send(IncomingRpc {
            request,
            responder: resp_tx,
        })
        .is_err()
    {
        return RpcResult::err(ERR_INTERNAL_ERROR, "daemon event loop is shutting down")
            .to_json_rpc_line(id);
    }

    match resp_rx.recv_timeout(SERVER_DISPATCH_TIMEOUT) {
        Ok(result) => result.to_json_rpc_line(id),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            RpcResult::err(ERR_INTERNAL_ERROR, "daemon timed out handling request")
                .to_json_rpc_line(id)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            RpcResult::err(ERR_INTERNAL_ERROR, "daemon dropped RPC request").to_json_rpc_line(id)
        }
    }
}

#[repr(C)]
struct Ucred {
    pid: i32,
    uid: u32,
    gid: u32,
}

const SOL_SOCKET: i32 = 1;
const SO_PEERCRED: i32 = 17;

unsafe extern "C" {
    fn geteuid() -> u32;
    fn getsockopt(
        sockfd: i32,
        level: i32,
        optname: i32,
        optval: *mut std::ffi::c_void,
        optlen: *mut u32,
    ) -> i32;
}

fn current_uid() -> u32 {
    // SAFETY: `geteuid` has no preconditions and always succeeds on POSIX.
    unsafe { geteuid() }
}

fn peer_uid(stream: &UnixStream) -> io::Result<u32> {
    let mut cred = Ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<Ucred>() as u32;
    // SAFETY: `cred` is a valid `ucred` buffer of size `len` for `SO_PEERCRED` on Linux.
    let rc = unsafe {
        getsockopt(
            stream.as_raw_fd(),
            SOL_SOCKET,
            SO_PEERCRED,
            (&mut cred as *mut Ucred).cast(),
            &mut len,
        )
    };
    if rc == 0 && len as usize == std::mem::size_of::<Ucred>() {
        Ok(cred.uid)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Zero-dependency RFC 4648 standard Base64 encoder for piping PNG bytes over JSON-RPC.
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut i = 0;
    while i + 3 <= input.len() {
        let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8) | (input[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        out.push(TABLE[(n & 0x3f) as usize] as char);
        i += 3;
    }
    match input.len() - i {
        1 => {
            let n = (input[i] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((input[i] as u32) << 16) | ((input[i + 1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
            out.push('=');
        }
        _ => {}
    }
    out
}

/// Zero-dependency RFC 4648 standard Base64 decoder (ignores ASCII whitespace).
pub fn base64_decode(input: &str) -> Result<Vec<u8>, String> {
    let mut vals = Vec::with_capacity(input.len());
    let mut pad = 0usize;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            pad += 1;
            vals.push(0u8);
            continue;
        }
        if pad > 0 {
            return Err("unexpected base64 data after '=' padding".to_owned());
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("invalid base64 byte 0x{b:02x}")),
        };
        vals.push(v);
    }
    if !vals.len().is_multiple_of(4) || pad > 2 {
        return Err("invalid base64 length or padding".to_owned());
    }
    if vals.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.as_chunks::<4>().0 {
        let n = ((chunk[0] as u32) << 18)
            | ((chunk[1] as u32) << 12)
            | ((chunk[2] as u32) << 6)
            | (chunk[3] as u32);
        out.push(((n >> 16) & 0xff) as u8);
        out.push(((n >> 8) & 0xff) as u8);
        out.push((n & 0xff) as u8);
    }
    for _ in 0..pad {
        out.pop();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use calloop::EventLoop;

    #[test]
    fn rpc_server_and_client_end_to_end_roundtrip_and_invalid_json() {
        let dir = env::temp_dir().join(format!("scene-rpc-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let sock = dir.join("scene").join("daemon.sock");

        // Before server starts, client reports DaemonNotRunning.
        let err = RpcClient::call(&sock, "status", Value::Null).unwrap_err();
        assert!(matches!(err, RpcError::DaemonNotRunning(_)));

        let (tx, rx) = calloop::channel::channel::<IncomingRpc>();
        let mut server = spawn_rpc_server(&sock, tx).unwrap();

        // Verify 0700 directory and 0600 socket permissions.
        let dir_mode = fs::metadata(sock.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let sock_mode = fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(sock_mode, 0o600);

        // Drive calloop event loop in a worker thread.
        let stop_loop = Arc::new(AtomicBool::new(false));
        let stop_loop_clone = Arc::clone(&stop_loop);
        let loop_thread = thread::spawn(move || {
            let mut event_loop: EventLoop<()> = EventLoop::try_new().unwrap();
            event_loop
                .handle()
                .insert_source(rx, |evt, _, _| {
                    if let calloop::channel::Event::Msg(rpc) = evt {
                        let res = match &rpc.request {
                            DaemonRequest::Status => RpcResult::ok(DaemonStatus {
                                running: true,
                                pid: 4242,
                                pin_count: 2,
                                ghost_count: 1,
                                hidden: false,
                                overlay_active: false,
                                history_count: 3,
                                recording: false,
                                recording_paused: false,
                                recording_elapsed_secs: 0,
                                capture_show_cursor: false,
                            }),
                            DaemonRequest::Trigger(action) => {
                                RpcResult::ok(json!({ "triggered": action.id() }))
                            }
                            DaemonRequest::Capture(cmd) => RpcResult::ok(cmd),
                            _ => RpcResult::ok(json!({ "ok": true })),
                        };
                        rpc.respond(res);
                    }
                })
                .unwrap();

            while !stop_loop_clone.load(Ordering::SeqCst) {
                event_loop
                    .dispatch(Some(Duration::from_millis(20)), &mut ())
                    .unwrap();
            }
        });

        // 1. Valid status request.
        let status_val = RpcClient::send_request(&sock, &DaemonRequest::Status).unwrap();
        let status: DaemonStatus = serde_json::from_value(status_val).unwrap();
        assert!(status.running);
        assert_eq!(status.pid, 4242);
        assert_eq!(status.pin_count, 2);
        assert_eq!(status.ghost_count, 1);

        // 2. Valid trigger request.
        let trig =
            RpcClient::send_request(&sock, &DaemonRequest::Trigger(Action::PinClipboard)).unwrap();
        assert_eq!(trig, json!({ "triggered": "pin.clipboard" }));

        // 3. Valid capture request with Save path.
        let cmd = CaptureCommand {
            mode: CaptureMode::Window,
            delay_secs: 3,
            delivery: CaptureDelivery::Save(PathBuf::from("/tmp/out.png")),
            show_cursor: Some(true),
        };
        let cap_val = RpcClient::send_request(&sock, &DaemonRequest::Capture(cmd.clone())).unwrap();
        let cap_back: CaptureCommand = serde_json::from_value(cap_val).unwrap();
        assert_eq!(cap_back, cmd);

        // 4. Unknown method returns -32601.
        let err = RpcClient::call(&sock, "does.not.exist", Value::Null).unwrap_err();
        assert!(matches!(
            err,
            RpcError::Remote {
                code: ERR_METHOD_NOT_FOUND,
                ..
            }
        ));

        // 5. Raw invalid JSON returns standard JSON-RPC -32700 Parse Error.
        {
            let mut raw = UnixStream::connect(&sock).unwrap();
            raw.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            raw.write_all(b"{not valid json\n").unwrap();
            raw.flush().unwrap();
            let mut reader = BufReader::new(raw);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let v: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(v["jsonrpc"], "2.0");
            assert_eq!(v["error"]["code"], ERR_PARSE_ERROR);
        }

        // Shutdown cleans up the socket file.
        stop_loop.store(true, Ordering::SeqCst);
        server.shutdown();
        let _ = loop_thread.join();
        assert!(!sock.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn base64_and_m2_protocol_roundtrip() {
        for sample in [
            b"".as_slice(),
            b"f",
            b"fo",
            b"foo",
            b"foob",
            b"fooba",
            b"foobar",
            b"\x89PNG\r\n\x1a\n\x00\x01\xff\xfe",
        ] {
            let encoded = base64_encode(sample);
            let decoded = base64_decode(&encoded).unwrap();
            assert_eq!(decoded, sample);
        }
        assert!(base64_decode("!!!").is_err());

        let req = DaemonRequest::Annotate {
            source: AnnotateSource::PngBase64(base64_encode(b"pngdata")),
            delivery: CaptureDelivery::Copy,
        };
        let (method, params) = req.to_method_params();
        assert_eq!(method, "annotate");
        let back = DaemonRequest::from_method_params(method, params).unwrap();
        assert_eq!(back, req);

        let pin_last = DaemonRequest::Pin(PinSource::Last);
        let (m2, p2) = pin_last.to_method_params();
        assert_eq!(DaemonRequest::from_method_params(m2, p2).unwrap(), pin_last);

        let hist = DaemonRequest::HistoryList;
        let (m3, p3) = hist.to_method_params();
        assert_eq!(DaemonRequest::from_method_params(m3, p3).unwrap(), hist);

        let reauth = DaemonRequest::Reauth;
        let (m4, p4) = reauth.to_method_params();
        assert_eq!(m4, "reauth");
        assert_eq!(DaemonRequest::from_method_params(m4, p4).unwrap(), reauth);
    }

    #[test]
    fn record_and_cursor_protocol_roundtrip() {
        let start = DaemonRequest::RecordStart(RecordCommand {
            mode: CaptureMode::Screen,
            format: Some(RecordFormat::Webm),
            fps: Some(30),
            audio: Some(AudioMode::Both),
            show_cursor: Some(false),
            out: Some(PathBuf::from("/tmp/demo.webm")),
        });
        let (m, p) = start.to_method_params();
        assert_eq!(m, "record.start");
        assert_eq!(DaemonRequest::from_method_params(m, p).unwrap(), start);

        // Null params decode cleanly to default RecordCommand.
        assert_eq!(
            DaemonRequest::from_method_params("record.start", Value::Null).unwrap(),
            DaemonRequest::RecordStart(RecordCommand::default())
        );

        for (req, expected_method) in [
            (DaemonRequest::RecordStop, "record.stop"),
            (DaemonRequest::RecordPauseToggle, "record.pause_toggle"),
            (DaemonRequest::RecordCancel, "record.cancel"),
        ] {
            let (method, params) = req.to_method_params();
            assert_eq!(method, expected_method);
            assert_eq!(
                DaemonRequest::from_method_params(method, params).unwrap(),
                req
            );
        }

        // Legacy CaptureCommand without `show_cursor` deserializes cleanly to `None`.
        let legacy_json = json!({
            "mode": "region",
            "delay_secs": 0,
            "delivery": "interactive"
        });
        let decoded = DaemonRequest::from_method_params("capture", legacy_json).unwrap();
        assert_eq!(
            decoded,
            DaemonRequest::Capture(CaptureCommand {
                mode: CaptureMode::Region,
                delay_secs: 0,
                delivery: CaptureDelivery::Interactive,
                show_cursor: None,
            })
        );

        // CaptureCommand with explicit `show_cursor: Some(true)` and Record delivery roundtrips.
        let with_cursor = DaemonRequest::Capture(CaptureCommand {
            mode: CaptureMode::Region,
            delay_secs: 0,
            delivery: CaptureDelivery::Record(RecordOptions {
                format: RecordFormat::Gif,
                fps: 15,
                audio: AudioMode::None,
                show_cursor: true,
                out_path: Some(PathBuf::from("/tmp/clip.gif")),
                encoder: None,
            }),
            show_cursor: Some(true),
        });
        let (cm, cp) = with_cursor.to_method_params();
        assert_eq!(
            DaemonRequest::from_method_params(cm, cp).unwrap(),
            with_cursor
        );
    }
}
