//! Unix domain socket client, server listener, and `SO_PEERCRED` UID verification.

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

use serde_json::{Value, json};

use super::types::{
    DaemonRequest, ERR_INTERNAL_ERROR, ERR_INVALID_REQUEST, ERR_PARSE_ERROR, ERR_UNAUTHORIZED,
    IncomingRpc, RpcError, RpcResult,
};

const MAX_RPC_LINE_BYTES: usize = 32 * 1024 * 1024;
const DEFAULT_CLIENT_TIMEOUT: Duration = Duration::from_secs(15);
const SERVER_READ_TIMEOUT: Duration = Duration::from_secs(5);
const SERVER_DISPATCH_TIMEOUT: Duration = Duration::from_secs(120);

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
