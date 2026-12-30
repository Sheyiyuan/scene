//! `scene` first-class CLI and Wayland daemon entrypoint.

use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

use scene::action::{Action, ActionScope, KeyStroke, Keymap};
use scene::history::{HistoryKind, HistorySummary};
use scene::protocol::{
    AnnotateSource, CaptureCommand, CaptureDelivery, CaptureMode, DaemonRequest, DaemonStatus,
    PinSource, PinSummary, RecordCommand, RpcClient, RpcError, base64_encode, default_socket_path,
};
use scene::record::{AudioMode, RecordFormat};

const AUTOSTART_TIMEOUT: Duration = Duration::from_millis(2500);
const AUTOSTART_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Parser)]
#[command(
    name = "scene",
    version,
    about = "Wayland-native screenshot, screen-pinning, and vector annotation tool built on skypath-core"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the resident Wayland daemon (tray, GlobalShortcuts, Unix RPC, pins, IME)
    Daemon,
    /// Capture screen region, active window, or full display
    Capture(CaptureArgs),
    /// Start interactive vertical scroll capture (`scene capture --scroll` alias)
    Scroll,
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
enum CliCaptureMode {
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
struct CaptureArgs {
    /// Capture mode
    #[arg(long, value_enum, default_value_t = CliCaptureMode::Region)]
    mode: CliCaptureMode,

    /// Delay in seconds before freezing/capturing
    #[arg(long, value_name = "SECS", default_value_t = 0)]
    delay: u64,

    /// Copy captured result directly to clipboard
    #[arg(long, group = "delivery")]
    copy: bool,

    /// Pin captured result directly onto the desktop
    #[arg(long, group = "delivery")]
    pin: bool,

    /// Save captured result directly to a PNG file
    #[arg(long, value_name = "PATH", group = "delivery")]
    save: Option<PathBuf>,

    /// Open capture overlay directly in vertical scroll capture mode
    #[arg(long, group = "delivery")]
    scroll: bool,

    /// Include system mouse cursor in screenshot
    #[arg(long, conflicts_with = "no_cursor")]
    cursor: bool,

    /// Exclude system mouse cursor from screenshot
    #[arg(long = "no-cursor", conflicts_with = "cursor")]
    no_cursor: bool,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliRecordFormat {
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
enum CliAudioMode {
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
struct RecordArgs {
    #[command(subcommand)]
    action: Option<RecordSubcommand>,

    /// Select a screen region to record (default)
    #[arg(long, group = "record_mode")]
    region: bool,

    /// Record the primary screen immediately
    #[arg(long, group = "record_mode")]
    screen: bool,

    /// Output format: mp4, gif, webp, or webm
    #[arg(long, value_enum)]
    format: Option<CliRecordFormat>,

    /// Target frame rate (5..=120)
    #[arg(long, value_name = "FPS")]
    fps: Option<u32>,

    /// Audio capture mode: none, system, mic, or both
    #[arg(long, value_enum)]
    audio: Option<CliAudioMode>,

    /// Include mouse cursor in recording
    #[arg(long, conflicts_with = "no_cursor")]
    cursor: bool,

    /// Hide mouse cursor in recording
    #[arg(long = "no-cursor", conflicts_with = "cursor")]
    no_cursor: bool,

    /// Explicit output file path
    #[arg(short = 'o', long = "out", value_name = "FILE")]
    out: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum RecordSubcommand {
    /// Stop the active screen recording and finalize the output file
    Stop,
    /// Pause or resume the active screen recording
    Pause,
    /// Cancel the active screen recording and discard temporary files
    Cancel,
}

#[derive(Debug, Args)]
struct AnnotateArgs {
    /// PNG file path, or `-` to read PNG bytes from stdin
    #[arg(
        value_name = "SOURCE",
        required_unless_present = "history",
        conflicts_with = "history"
    )]
    source: Option<String>,

    /// Annotate an existing entry from the in-memory history by ID (see `scene history`)
    #[arg(long, value_name = "ID")]
    history: Option<u64>,

    /// Default Enter action: copy annotated image to clipboard
    #[arg(long, group = "delivery")]
    copy: bool,

    /// Default Enter action: pin annotated image onto desktop
    #[arg(long, group = "delivery")]
    pin: bool,

    /// Default Enter/Save action: write annotated PNG to PATH
    #[arg(long, value_name = "PATH", group = "delivery")]
    save: Option<PathBuf>,
}

#[derive(Debug, Args)]
struct PinArgs {
    /// Pin current clipboard PNG image or plain text (default)
    #[arg(long, group = "source")]
    clipboard: bool,

    /// Pin a local PNG file
    #[arg(long, value_name = "PATH", group = "source")]
    file: Option<PathBuf>,

    /// Render plain text as a dark SkyPath card and pin it
    #[arg(long, value_name = "STR", group = "source")]
    text: Option<String>,

    /// Reopen the most recent capture or closed pin (preserving vector annotations)
    #[arg(long, group = "source")]
    last: bool,

    /// Reopen a specific history entry by ID (see `scene history`)
    #[arg(long, value_name = "ID", group = "source")]
    history: Option<u64>,
}

#[derive(Debug, Args)]
struct PinsArgs {
    #[command(subcommand)]
    action: PinsCommand,

    /// Emit machine-readable JSON
    #[arg(long, global = true)]
    json: bool,
}

#[derive(Debug, Subcommand)]
enum PinsCommand {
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

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("scene: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), Box<dyn std::error::Error>> {
    match cli.command {
        Commands::Daemon => {
            scene::wayland::run_daemon()?;
        }
        Commands::Actions { json: as_json } => {
            print_actions(as_json)?;
        }
        Commands::Status { json: as_json } => {
            print_status(as_json)?;
        }
        Commands::History { json: as_json } => {
            print_history(as_json)?;
        }
        Commands::Reauth => {
            let sock = default_socket_path();
            let val = send_with_autostart_timeout(
                &sock,
                &DaemonRequest::Reauth,
                Duration::from_secs(120),
            )?;
            let displays = val.get("displays").and_then(Value::as_u64).unwrap_or(0);
            println!("Re-authorized ScreenCast session ({displays} display stream(s)).");
        }
        Commands::Quit => {
            let sock = default_socket_path();
            match RpcClient::send_request(&sock, &DaemonRequest::Quit) {
                Ok(_) => println!("Scene daemon stopped."),
                Err(RpcError::DaemonNotRunning(_)) => println!("Scene daemon is not running."),
                Err(err) => return Err(Box::new(err)),
            }
        }
        Commands::Capture(args) => {
            let delivery = if args.copy {
                CaptureDelivery::Copy
            } else if args.pin {
                CaptureDelivery::Pin
            } else if args.scroll {
                CaptureDelivery::Scroll
            } else if let Some(path) = args.save {
                CaptureDelivery::Save(resolve_cli_path(&path)?)
            } else {
                CaptureDelivery::Interactive
            };
            let show_cursor = if args.cursor {
                Some(true)
            } else if args.no_cursor {
                Some(false)
            } else {
                None
            };
            let req = DaemonRequest::Capture(CaptureCommand {
                mode: args.mode.into(),
                delay_secs: args.delay,
                delivery,
                show_cursor,
            });
            let sock = default_socket_path();
            let val = send_with_autostart(&sock, &req)?;
            if val.get("scheduled").and_then(Value::as_bool) == Some(true) {
                println!("Scheduled capture in {}s.", args.delay);
            } else if let Some(path) = val.get("path").and_then(Value::as_str) {
                println!("Saved screenshot to {path}");
            } else if let Some(pin_id) = val.get("pin_id").and_then(Value::as_u64) {
                println!("Pinned screenshot #{pin_id}");
            }
        }
        Commands::Scroll => {
            let req = DaemonRequest::Capture(CaptureCommand {
                delivery: CaptureDelivery::Scroll,
                ..CaptureCommand::default()
            });
            let _ = send_with_autostart(&default_socket_path(), &req)?;
        }
        Commands::Record(args) => {
            let sock = default_socket_path();
            match args.action {
                Some(RecordSubcommand::Stop) => {
                    match RpcClient::send_request(&sock, &DaemonRequest::RecordStop) {
                        Ok(_) => println!("Stopping screen recording..."),
                        Err(RpcError::DaemonNotRunning(_)) => {
                            println!("Scene daemon is not running.");
                        }
                        Err(err) => return Err(Box::new(err)),
                    }
                }
                Some(RecordSubcommand::Pause) => {
                    match RpcClient::send_request(&sock, &DaemonRequest::RecordPauseToggle) {
                        Ok(val) => {
                            if val.get("paused").and_then(Value::as_bool) == Some(true) {
                                println!("Recording paused.");
                            } else {
                                println!("Recording resumed.");
                            }
                        }
                        Err(RpcError::DaemonNotRunning(_)) => {
                            println!("Scene daemon is not running.");
                        }
                        Err(err) => return Err(Box::new(err)),
                    }
                }
                Some(RecordSubcommand::Cancel) => {
                    match RpcClient::send_request(&sock, &DaemonRequest::RecordCancel) {
                        Ok(_) => println!("Cancelled screen recording."),
                        Err(RpcError::DaemonNotRunning(_)) => {
                            println!("Scene daemon is not running.");
                        }
                        Err(err) => return Err(Box::new(err)),
                    }
                }
                None => {
                    let mode = if args.screen {
                        CaptureMode::Screen
                    } else {
                        let _ = args.region;
                        CaptureMode::Region
                    };
                    let show_cursor = if args.cursor {
                        Some(true)
                    } else if args.no_cursor {
                        Some(false)
                    } else {
                        None
                    };
                    let out = args.out.as_deref().map(resolve_cli_path).transpose()?;
                    let cmd = RecordCommand {
                        mode,
                        format: args.format.map(Into::into),
                        fps: args.fps,
                        audio: args.audio.map(Into::into),
                        show_cursor,
                        out,
                    };
                    let val = send_with_autostart(&sock, &DaemonRequest::RecordStart(cmd))?;
                    if let Some(path) = val.get("path").and_then(Value::as_str) {
                        println!("Recording to {path}");
                    }
                }
            }
        }
        Commands::Annotate(args) => {
            let source = if let Some(id) = args.history {
                AnnotateSource::History(id)
            } else if let Some(src) = args.source {
                if src == "-" {
                    let mut bytes = Vec::new();
                    io::stdin().read_to_end(&mut bytes)?;
                    if bytes.is_empty() {
                        return Err("stdin is empty; expected PNG bytes".into());
                    }
                    AnnotateSource::PngBase64(base64_encode(&bytes))
                } else {
                    AnnotateSource::File(resolve_cli_path(Path::new(&src))?)
                }
            } else {
                return Err("provide a PNG file path, `-` for stdin, or `--history <ID>`".into());
            };

            let delivery = if args.copy {
                CaptureDelivery::Copy
            } else if args.pin {
                CaptureDelivery::Pin
            } else if let Some(path) = args.save {
                CaptureDelivery::Save(resolve_cli_path(&path)?)
            } else {
                CaptureDelivery::Interactive
            };

            let sock = default_socket_path();
            let _ = send_with_autostart(&sock, &DaemonRequest::Annotate { source, delivery })?;
        }
        Commands::Pin(args) => {
            let source = if args.last {
                PinSource::Last
            } else if let Some(id) = args.history {
                PinSource::History(id)
            } else if let Some(path) = args.file {
                PinSource::File(resolve_cli_path(&path)?)
            } else if let Some(text) = args.text {
                PinSource::Text(text)
            } else {
                let _ = args.clipboard;
                PinSource::Clipboard
            };
            let sock = default_socket_path();
            let val = send_with_autostart(&sock, &DaemonRequest::Pin(source))?;
            if let Some(pin_id) = val.get("pin_id").and_then(Value::as_u64) {
                println!("Pinned #{pin_id}");
            }
        }
        Commands::Pins(args) => {
            let sock = default_socket_path();
            let req = match args.action {
                PinsCommand::List => DaemonRequest::PinsList,
                PinsCommand::Hide => DaemonRequest::PinsHide,
                PinsCommand::Show => DaemonRequest::PinsShow,
                PinsCommand::Toggle => DaemonRequest::PinsToggle,
                PinsCommand::Clear => DaemonRequest::PinsClear,
                PinsCommand::Unghost => DaemonRequest::PinsUnghost,
            };
            let val = send_with_autostart(&sock, &req)?;
            if args.json {
                println!("{}", serde_json::to_string_pretty(&val)?);
            } else if matches!(args.action, PinsCommand::List) {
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
            } else {
                let status: DaemonStatus = serde_json::from_value(val)?;
                println!(
                    "pins={} ghost={} hidden={} history={}",
                    status.pin_count, status.ghost_count, status.hidden, status.history_count
                );
            }
        }
        Commands::Trigger { action_id } => {
            let Some(action) = Action::from_id(&action_id) else {
                return Err(format!(
                    "unknown action id '{action_id}'. Run `scene actions` to list valid IDs."
                )
                .into());
            };
            let sock = default_socket_path();
            let _ = send_with_autostart(&sock, &DaemonRequest::Trigger(action))?;
        }
    }
    Ok(())
}

fn resolve_cli_path(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    if let Ok(canon) = fs::canonicalize(path) {
        return Ok(canon);
    }
    Ok(env::current_dir()?.join(path))
}

fn print_actions(as_json: bool) -> Result<(), Box<dyn std::error::Error>> {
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

fn print_history(as_json: bool) -> Result<(), Box<dyn std::error::Error>> {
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

fn print_status(as_json: bool) -> Result<(), Box<dyn std::error::Error>> {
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

fn send_with_autostart(sock: &Path, req: &DaemonRequest) -> Result<Value, RpcError> {
    send_with_autostart_opt(sock, req, None)
}

fn send_with_autostart_timeout(
    sock: &Path,
    req: &DaemonRequest,
    timeout: Duration,
) -> Result<Value, RpcError> {
    send_with_autostart_opt(sock, req, Some(timeout))
}

fn send_with_autostart_opt(
    sock: &Path,
    req: &DaemonRequest,
    timeout: Option<Duration>,
) -> Result<Value, RpcError> {
    let send = || match timeout {
        Some(t) => RpcClient::send_request_with_timeout(sock, req, t),
        None => RpcClient::send_request(sock, req),
    };
    match send() {
        Ok(val) => Ok(val),
        Err(RpcError::DaemonNotRunning(_)) => {
            spawn_daemon_background()?;
            let deadline = Instant::now() + AUTOSTART_TIMEOUT;
            loop {
                match RpcClient::send_request(sock, &DaemonRequest::Status) {
                    Ok(_) => return send(),
                    Err(RpcError::DaemonNotRunning(_)) if Instant::now() < deadline => {
                        thread::sleep(AUTOSTART_POLL);
                    }
                    Err(err) => return Err(err),
                }
            }
        }
        Err(err) => Err(err),
    }
}

fn spawn_daemon_background() -> std::io::Result<()> {
    let exe = env::current_exe()?;
    let log_path = scene::diagnostics::default_log_path();
    let (stdout_cfg, stderr_cfg) = match scene::diagnostics::open_rotating_log_file(
        &log_path,
        scene::diagnostics::DEFAULT_LOG_MAX_BYTES,
    ) {
        Ok(err_file) => {
            let out_cfg = err_file
                .try_clone()
                .map(Stdio::from)
                .unwrap_or_else(|_| Stdio::null());
            (out_cfg, Stdio::from(err_file))
        }
        Err(_) => (Stdio::null(), Stdio::null()),
    };
    Command::new(exe)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(stdout_cfg)
        .stderr(stderr_cfg)
        .spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_reauth_and_reauth_action_trigger() {
        let parsed = Cli::try_parse_from(["scene", "reauth"]).unwrap();
        assert!(matches!(parsed.command, Commands::Reauth));

        let trig = Cli::try_parse_from(["scene", "trigger", "session.reauth_displays"]).unwrap();
        match trig.command {
            Commands::Trigger { action_id } => {
                assert_eq!(Action::from_id(&action_id), Some(Action::ReauthDisplays));
            }
            other => panic!("expected Trigger command, got {other:?}"),
        }
    }

    #[test]
    fn cli_parses_record_flags_subcommands_and_capture_cursor() {
        // Default `scene record` -> region mode, no overrides.
        let rec_def = Cli::try_parse_from(["scene", "record"]).unwrap();
        match rec_def.command {
            Commands::Record(a) => {
                assert!(a.action.is_none());
                assert!(!a.screen);
                assert!(a.format.is_none());
                assert!(a.fps.is_none());
                assert!(a.audio.is_none());
                assert!(!a.cursor && !a.no_cursor);
                assert!(a.out.is_none());
            }
            other => panic!("expected Record, got {other:?}"),
        }

        // Full flags.
        let rec_full = Cli::try_parse_from([
            "scene",
            "record",
            "--screen",
            "--format",
            "gif",
            "--fps",
            "24",
            "--audio",
            "both",
            "--no-cursor",
            "-o",
            "/tmp/clip.gif",
        ])
        .unwrap();
        match rec_full.command {
            Commands::Record(a) => {
                assert!(a.action.is_none());
                assert!(a.screen);
                assert!(matches!(a.format, Some(CliRecordFormat::Gif)));
                assert_eq!(a.fps, Some(24));
                assert!(matches!(a.audio, Some(CliAudioMode::Both)));
                assert!(a.no_cursor && !a.cursor);
                assert_eq!(a.out, Some(PathBuf::from("/tmp/clip.gif")));
            }
            other => panic!("expected Record, got {other:?}"),
        }

        // Control subcommands: stop, pause, cancel.
        assert!(matches!(
            Cli::try_parse_from(["scene", "record", "stop"])
                .unwrap()
                .command,
            Commands::Record(RecordArgs {
                action: Some(RecordSubcommand::Stop),
                ..
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["scene", "record", "pause"])
                .unwrap()
                .command,
            Commands::Record(RecordArgs {
                action: Some(RecordSubcommand::Pause),
                ..
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["scene", "record", "cancel"])
                .unwrap()
                .command,
            Commands::Record(RecordArgs {
                action: Some(RecordSubcommand::Cancel),
                ..
            })
        ));

        // Capture --cursor / --no-cursor (mutually exclusive).
        let cap_on = Cli::try_parse_from(["scene", "capture", "--cursor"]).unwrap();
        assert!(matches!(
            cap_on.command,
            Commands::Capture(CaptureArgs {
                cursor: true,
                no_cursor: false,
                ..
            })
        ));
        let cap_off = Cli::try_parse_from(["scene", "capture", "--no-cursor"]).unwrap();
        assert!(matches!(
            cap_off.command,
            Commands::Capture(CaptureArgs {
                cursor: false,
                no_cursor: true,
                ..
            })
        ));
        assert!(Cli::try_parse_from(["scene", "capture", "--cursor", "--no-cursor"]).is_err());
        assert!(Cli::try_parse_from(["scene", "record", "--cursor", "--no-cursor"]).is_err());
        assert!(Cli::try_parse_from(["scene", "record", "--region", "--screen"]).is_err());

        // Scroll capture entrypoints (`scene capture --scroll` & `scene scroll`).
        let cap_scroll = Cli::try_parse_from(["scene", "capture", "--scroll"]).unwrap();
        assert!(matches!(
            cap_scroll.command,
            Commands::Capture(CaptureArgs { scroll: true, .. })
        ));
        assert!(Cli::try_parse_from(["scene", "capture", "--scroll", "--copy"]).is_err());
        let scroll_alias = Cli::try_parse_from(["scene", "scroll"]).unwrap();
        assert!(matches!(scroll_alias.command, Commands::Scroll));
    }
}
