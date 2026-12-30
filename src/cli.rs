//! CLI argument definitions and output formatting helpers for `scene`.

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

use scene::action::{Action, ActionScope, KeyStroke, Keymap};
use scene::history::{HistoryKind, HistorySummary};
use scene::protocol::{
    CaptureMode, DaemonRequest, DaemonStatus, PinSummary, RpcClient, RpcError, default_socket_path,
};
use scene::record::{AudioMode, RecordFormat};

#[derive(Debug, Parser)]
#[command(
    name = "scene",
    version,
    about = "Wayland-native screenshot, screen-pinning, and vector annotation tool built on skypath-core"
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Commands,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Commands {
    /// Run the resident Wayland daemon (tray, GlobalShortcuts, Unix RPC, pins, IME)
    Daemon,
    /// Capture screen region, active window, or full display
    Capture(CaptureArgs),
    /// Start interactive vertical scroll capture (`scene capture --scroll` alias)
    Scroll,
    /// Extract text via offline OCR from a PNG file or interactive region capture
    Ocr(OcrArgs),
    /// Decode QR codes from a PNG file or interactive region capture
    Qr(QrArgs),
    /// Record screen region or full display to MP4, GIF, WebP, or WebM
    Record(RecordArgs),
    /// Annotate an existing PNG file, stdin PNG (`-`), or history entry in a standalone window
    Annotate(AnnotateArgs),
    /// Pin an image, text card, or history item onto the desktop
    Pin(PinArgs),
    /// Manage active floating pin windows
    Pins(PinsArgs),
    /// List the recent in-memory capture and closed-pin history (up to 20 entries)
    History {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Trigger any semantic action by ID (see `scene actions`)
    Trigger {
        /// Semantic action identifier (e.g. `capture.region`, `pin.reopen_last`)
        action_id: String,
    },
    /// List all semantic actions and their current keymap bindings (offline, no daemon needed)
    Actions {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Show daemon status without auto-starting it
    Status {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Clear saved ScreenCast authorization and re-select displays
    Reauth,
    /// Stop the running daemon cleanly
    Quit,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CliCaptureMode {
    Region,
    Window,
    Screen,
}

impl From<CliCaptureMode> for CaptureMode {
    fn from(value: CliCaptureMode) -> Self {
        match value {
            CliCaptureMode::Region => Self::Region,
            CliCaptureMode::Window => Self::Window,
            CliCaptureMode::Screen => Self::Screen,
        }
    }
}

#[derive(Debug, Args)]
pub(crate) struct OcrArgs {
    /// PNG file path to recognize offline (omit for interactive region OCR)
    #[arg(value_name = "PATH", conflicts_with = "download_models")]
    pub(crate) path: Option<PathBuf>,

    /// Emit machine-readable JSON
    #[arg(long)]
    pub(crate) json: bool,

    /// Copy recognized text to clipboard via running daemon
    #[arg(long, conflicts_with = "download_models")]
    pub(crate) copy: bool,

    /// Download and verify offline PP-OCRv5 ONNX models
    #[arg(long = "download-models")]
    pub(crate) download_models: bool,
}

#[derive(Debug, Args)]
pub(crate) struct QrArgs {
    /// PNG file path to scan offline (omit for interactive region QR decode)
    #[arg(value_name = "PATH")]
    pub(crate) path: Option<PathBuf>,

    /// Emit machine-readable JSON
    #[arg(long)]
    pub(crate) json: bool,

    /// Copy decoded QR payload to clipboard via running daemon
    #[arg(long)]
    pub(crate) copy: bool,
}

#[derive(Debug, Args)]
pub(crate) struct CaptureArgs {
    /// Capture mode
    #[arg(long, value_enum, default_value_t = CliCaptureMode::Region)]
    pub(crate) mode: CliCaptureMode,

    /// Delay in seconds before freezing/capturing
    #[arg(long, value_name = "SECS", default_value_t = 0)]
    pub(crate) delay: u64,

    /// Copy captured result directly to clipboard
    #[arg(long, group = "delivery")]
    pub(crate) copy: bool,

    /// Pin captured result directly onto the desktop
    #[arg(long, group = "delivery")]
    pub(crate) pin: bool,

    /// Save captured result directly to a PNG file
    #[arg(long, value_name = "PATH", group = "delivery")]
    pub(crate) save: Option<PathBuf>,

    /// Open capture overlay directly in vertical scroll capture mode
    #[arg(long, group = "delivery")]
    pub(crate) scroll: bool,

    /// Include system mouse cursor in screenshot
    #[arg(long, conflicts_with = "no_cursor")]
    pub(crate) cursor: bool,

    /// Exclude system mouse cursor from screenshot
    #[arg(long = "no-cursor", conflicts_with = "cursor")]
    pub(crate) no_cursor: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CliRecordFormat {
    Mp4,
    Gif,
    Webp,
    Webm,
}

impl From<CliRecordFormat> for RecordFormat {
    fn from(value: CliRecordFormat) -> Self {
        match value {
            CliRecordFormat::Mp4 => Self::Mp4,
            CliRecordFormat::Gif => Self::Gif,
            CliRecordFormat::Webp => Self::Webp,
            CliRecordFormat::Webm => Self::Webm,
        }
    }
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CliAudioMode {
    None,
    System,
    Mic,
    Both,
}

impl From<CliAudioMode> for AudioMode {
    fn from(value: CliAudioMode) -> Self {
        match value {
            CliAudioMode::None => Self::None,
            CliAudioMode::System => Self::System,
            CliAudioMode::Mic => Self::Mic,
            CliAudioMode::Both => Self::Both,
        }
    }
}

#[derive(Debug, Args)]
pub(crate) struct RecordArgs {
    #[command(subcommand)]
    pub(crate) action: Option<RecordSubcommand>,

    /// Select a screen region to record (default)
    #[arg(long, group = "record_mode")]
    pub(crate) region: bool,

    /// Record the primary screen immediately
    #[arg(long, group = "record_mode")]
    pub(crate) screen: bool,

    /// Output format: mp4, gif, webp, or webm
    #[arg(long, value_enum)]
    pub(crate) format: Option<CliRecordFormat>,

    /// Target frame rate (5..=120)
    #[arg(long, value_name = "FPS")]
    pub(crate) fps: Option<u32>,

    /// Audio capture mode: none, system, mic, or both
    #[arg(long, value_enum)]
    pub(crate) audio: Option<CliAudioMode>,

    /// Include mouse cursor in recording
    #[arg(long, conflicts_with = "no_cursor")]
    pub(crate) cursor: bool,

    /// Hide mouse cursor in recording
    #[arg(long = "no-cursor", conflicts_with = "cursor")]
    pub(crate) no_cursor: bool,

    /// Explicit output file path
    #[arg(short = 'o', long = "out", value_name = "FILE")]
    pub(crate) out: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
pub(crate) enum RecordSubcommand {
    /// Stop the active screen recording and finalize the output file
    Stop,
    /// Pause or resume the active screen recording
    Pause,
    /// Cancel the active screen recording and discard temporary files
    Cancel,
}

#[derive(Debug, Args)]
pub(crate) struct AnnotateArgs {
    /// PNG file path, or `-` to read PNG bytes from stdin
    #[arg(
        value_name = "SOURCE",
        required_unless_present = "history",
        conflicts_with = "history"
    )]
    pub(crate) source: Option<String>,

    /// Annotate an existing entry from the in-memory history by ID (see `scene history`)
    #[arg(long, value_name = "ID")]
    pub(crate) history: Option<u64>,

    /// Default Enter action: copy annotated image to clipboard
    #[arg(long, group = "delivery")]
    pub(crate) copy: bool,

    /// Default Enter action: pin annotated image onto desktop
    #[arg(long, group = "delivery")]
    pub(crate) pin: bool,

    /// Default Enter/Save action: write annotated PNG to PATH
    #[arg(long, value_name = "PATH", group = "delivery")]
    pub(crate) save: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub(crate) struct PinArgs {
    /// Pin current clipboard PNG image or plain text (default)
    #[arg(long, group = "source")]
    pub(crate) clipboard: bool,

    /// Pin a local PNG file
    #[arg(long, value_name = "PATH", group = "source")]
    pub(crate) file: Option<PathBuf>,

    /// Render plain text as a dark SkyPath card and pin it
    #[arg(long, value_name = "STR", group = "source")]
    pub(crate) text: Option<String>,

    /// Reopen the most recent capture or closed pin (preserving vector annotations)
    #[arg(long, group = "source")]
    pub(crate) last: bool,

    /// Reopen a specific history entry by ID (see `scene history`)
    #[arg(long, value_name = "ID", group = "source")]
    pub(crate) history: Option<u64>,
}

#[derive(Debug, Args)]
pub(crate) struct PinsArgs {
    #[command(subcommand)]
    pub(crate) action: PinsCommand,

    /// Emit machine-readable JSON
    #[arg(long, global = true)]
    pub(crate) json: bool,
}

#[derive(Debug, Subcommand)]
pub(crate) enum PinsCommand {
    /// List all active pin windows
    List,
    /// Hide all pin windows
    Hide,
    /// Show all hidden pin windows
    Show,
    /// Toggle visibility of all pin windows
    Toggle,
    /// Close and clear all pin windows
    Clear,
    /// Disable click-through ghost mode on all pins
    Unghost,
}

pub(crate) fn resolve_cli_path(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    if let Ok(canon) = fs::canonicalize(path) {
        return Ok(canon);
    }
    Ok(env::current_dir()?.join(path))
}

pub(crate) fn print_pins_list(val: Value) -> Result<(), Box<dyn std::error::Error>> {
    let pins: Vec<PinSummary> = serde_json::from_value(val)?;
    if pins.is_empty() {
        println!("No active pins.");
    } else {
        println!(
            "{:<5} {:<13} {:<11} {:<6} {:<6} FLAGS",
            "ID", "POS", "SIZE", "ZOOM", "ALPHA"
        );
        for p in pins {
            let mut flags = Vec::new();
            if !p.visible {
                flags.push("hidden");
            }
            if p.ghost {
                flags.push("ghost");
            }
            if p.collapsed {
                flags.push("collapsed");
            }
            let flags_str = if flags.is_empty() {
                "-".to_owned()
            } else {
                flags.join(",")
            };
            println!(
                "{:<5} {:<13} {:<11} {:<6} {:<6} {}",
                p.id,
                format!("({},{})", p.x, p.y),
                format!("{}x{}", p.width, p.height),
                format!("{}%", (p.zoom * 100.0).round() as u32),
                format!("{}%", (p.alpha * 100.0).round() as u32),
                flags_str
            );
        }
    }
    Ok(())
}

pub(crate) fn print_actions(as_json: bool) -> Result<(), Box<dyn std::error::Error>> {
    let keymap = Keymap::load_default_path();
    if as_json {
        let items: Vec<Value> = Action::all()
            .iter()
            .map(|&a| {
                let shortcuts: Vec<String> = keymap
                    .shortcuts_for(a)
                    .iter()
                    .map(KeyStroke::to_label)
                    .collect();
                json!({
                    "id": a.id(),
                    "scope": a.scope(),
                    "description": a.description(),
                    "shortcuts": shortcuts,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&items)?);
    } else {
        println!(
            "{:<28} {:<10} {:<22} DESCRIPTION",
            "ACTION ID", "SCOPE", "SHORTCUTS"
        );
        for &a in Action::all() {
            let scope = match a.scope() {
                ActionScope::Global => "global",
                ActionScope::Overlay => "overlay",
                ActionScope::Pin => "pin",
                ActionScope::Annotate => "annotate",
                ActionScope::Scroll => "scroll",
            };
            let shortcuts: Vec<String> = keymap
                .shortcuts_for(a)
                .iter()
                .map(KeyStroke::to_label)
                .collect();
            let sc = if shortcuts.is_empty() {
                "-".to_owned()
            } else {
                shortcuts.join(", ")
            };
            println!(
                "{:<28} {:<10} {:<22} {}",
                a.id(),
                scope,
                sc,
                a.description()
            );
        }
    }
    Ok(())
}

pub(crate) fn print_history(as_json: bool) -> Result<(), Box<dyn std::error::Error>> {
    let sock = default_socket_path();
    match RpcClient::send_request(&sock, &DaemonRequest::HistoryList) {
        Ok(val) => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                let entries: Vec<HistorySummary> = serde_json::from_value(val)?;
                if entries.is_empty() {
                    println!("No history entries.");
                } else {
                    println!(
                        "{:<5} {:<11} {:<12} {:<10} LABEL",
                        "ID", "KIND", "SIZE", "ANNOTATED"
                    );
                    for entry in entries {
                        let kind = match entry.kind {
                            HistoryKind::Capture => "capture",
                            HistoryKind::ClosedPin => "closed_pin",
                        };
                        let ann = if entry.has_annotations { "yes" } else { "no" };
                        println!(
                            "{:<5} {:<11} {:<12} {:<10} {}",
                            entry.id,
                            kind,
                            format!("{}x{}", entry.width, entry.height),
                            ann,
                            entry.label
                        );
                    }
                }
            }
            Ok(())
        }
        Err(RpcError::DaemonNotRunning(_)) => {
            if as_json {
                println!("[]");
            } else {
                println!("No history entries (daemon is not running).");
            }
            Ok(())
        }
        Err(err) => Err(Box::new(err)),
    }
}

pub(crate) fn print_status(as_json: bool) -> Result<(), Box<dyn std::error::Error>> {
    let sock = default_socket_path();
    match RpcClient::send_request(&sock, &DaemonRequest::Status) {
        Ok(val) => {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else {
                let status: DaemonStatus = serde_json::from_value(val)?;
                println!(
                    "running: true (pid {})\npins: {} (ghost: {}, hidden: {})\nhistory: {}\noverlay_active: {}\nrecording: {} (paused: {}, elapsed: {}s)\nscrolling: {}\ncapture_show_cursor: {}",
                    status.pid,
                    status.pin_count,
                    status.ghost_count,
                    status.hidden,
                    status.history_count,
                    status.overlay_active,
                    status.recording,
                    status.recording_paused,
                    status.recording_elapsed_secs,
                    status.scrolling,
                    status.capture_show_cursor,
                );
            }
            Ok(())
        }
        Err(RpcError::DaemonNotRunning(_)) => {
            let offline = DaemonStatus {
                running: false,
                pid: 0,
                pin_count: 0,
                ghost_count: 0,
                hidden: false,
                overlay_active: false,
                history_count: 0,
                recording: false,
                recording_paused: false,
                recording_elapsed_secs: 0,
                capture_show_cursor: false,
                scrolling: false,
            };
            if as_json {
                println!("{}", serde_json::to_string_pretty(&offline)?);
            } else {
                println!("running: false");
            }
            Ok(())
        }
        Err(err) => Err(Box::new(err)),
    }
}
