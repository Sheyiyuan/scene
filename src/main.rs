//! `scene` first-class CLI and Wayland daemon entrypoint.

use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::{Value, json};

use scene::action::{Action, KeyStroke, Keymap};
use scene::protocol::{
    CaptureCommand, CaptureDelivery, CaptureMode, DaemonRequest, DaemonStatus, PinSource,
    PinSummary, RpcClient, RpcError, default_socket_path,
};

const AUTOSTART_TIMEOUT: Duration = Duration::from_millis(2500);
const AUTOSTART_POLL: Duration = Duration::from_millis(50);

#[derive(Debug, Parser)]
#[command(
    name = "scene",
    version,
    about = "Wayland-native screenshot, screen-pinning, and color-picking tool built on skypath-core"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Run the resident Wayland daemon (tray, GlobalShortcuts, Unix RPC, pins)
    Daemon,
    /// Capture screen region, active window, or full display
    Capture(CaptureArgs),
    /// Pin an image or text card onto the desktop
    Pin(PinArgs),
    /// Manage active floating pin windows
    Pins(PinsArgs),
    /// Trigger any semantic action by ID (see `scene actions`)
    Trigger {
        /// Semantic action identifier (e.g. `capture.region`, `pin.clipboard`)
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
            } else if let Some(path) = args.save {
                CaptureDelivery::Save(path)
            } else {
                CaptureDelivery::Interactive
            };
            let req = DaemonRequest::Capture(CaptureCommand {
                mode: args.mode.into(),
                delay_secs: args.delay,
                delivery,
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
        Commands::Pin(args) => {
            let source = if let Some(path) = args.file {
                PinSource::File(path)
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
                    "pins={} ghost={} hidden={}",
                    status.pin_count, status.ghost_count, status.hidden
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
            "{:<28} {:<9} {:<20} DESCRIPTION",
            "ACTION ID", "SCOPE", "SHORTCUTS"
        );
        for &a in Action::all() {
            let scope = match a.scope() {
                scene::action::ActionScope::Global => "global",
                scene::action::ActionScope::Overlay => "overlay",
                scene::action::ActionScope::Pin => "pin",
                scene::action::ActionScope::Scroll => "scroll",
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
            println!("{:<28} {:<9} {:<20} {}", a.id(), scope, sc, a.description());
        }
    }
    Ok(())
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
                    "running: true (pid {})\npins: {} (ghost: {}, hidden: {})\noverlay_active: {}",
                    status.pid,
                    status.pin_count,
                    status.ghost_count,
                    status.hidden,
                    status.overlay_active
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
    match RpcClient::send_request(sock, req) {
        Ok(val) => Ok(val),
        Err(RpcError::DaemonNotRunning(_)) => {
            spawn_daemon_background()?;
            let deadline = Instant::now() + AUTOSTART_TIMEOUT;
            loop {
                match RpcClient::send_request(sock, &DaemonRequest::Status) {
                    Ok(_) => return RpcClient::send_request(sock, req),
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
    Command::new(exe)
        .arg("daemon")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    Ok(())
}
