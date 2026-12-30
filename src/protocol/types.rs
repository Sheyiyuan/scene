//! JSON-RPC 2.0 request/response types, error codes, and method/params parsing.

use std::io;
use std::path::PathBuf;
use std::sync::mpsc;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

use crate::action::Action;
use crate::record::{AudioMode, RecordFormat, RecordOptions};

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
    Scroll,
    Ocr,
    Qr,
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
    #[serde(default)]
    pub scrolling: bool,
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
    Ocr,
    Qr,
    CopyText {
        text: String,
    },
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
            Self::Ocr => ("ocr", Value::Null),
            Self::Qr => ("qr", Value::Null),
            Self::CopyText { text } => ("clipboard.copy_text", json!({ "text": text })),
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
            "ocr" => Ok(Self::Ocr),
            "qr" => Ok(Self::Qr),
            "clipboard.copy_text" => {
                let text = params
                    .get("text")
                    .and_then(Value::as_str)
                    .ok_or_else(|| (ERR_INVALID_PARAMS, "missing string field 'text'".to_owned()))?
                    .to_owned();
                Ok(Self::CopyText { text })
            }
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
