//! `scene` first-class CLI and Wayland daemon entrypoint.

mod cli;

use std::env;
use std::fs;
use std::io::{self, Read};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use clap::Parser;
use serde_json::{Value, json};

use crate::cli::{
    Cli, Commands, OcrArgs, PinsCommand, QrArgs, RecordSubcommand, print_actions, print_history,
    print_pins_list, print_status, resolve_cli_path,
};
use scene::action::Action;
use scene::config::AppConfig;
use scene::image_io::RgbaImage;
use scene::protocol::{
    AnnotateSource, CaptureCommand, CaptureDelivery, CaptureMode, DaemonRequest, DaemonStatus,
    PinSource, RecordCommand, RpcClient, RpcError, base64_encode, default_socket_path,
};

const AUTOSTART_TIMEOUT: Duration = Duration::from_millis(2500);
const AUTOSTART_POLL: Duration = Duration::from_millis(50);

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
        Commands::Ocr(args) => run_ocr(args)?,
        Commands::Qr(args) => run_qr(args)?,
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
                print_pins_list(val)?;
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

fn run_ocr(args: OcrArgs) -> Result<(), Box<dyn std::error::Error>> {
    if args.download_models {
        let cfg = AppConfig::load_default_path();
        let paths = scene::vision::ocr::download_models(&cfg.ocr)?;
        let model_dir = paths
            .dir()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({
                    "model_dir": model_dir,
                    "det": paths.det,
                    "cls": paths.cls,
                    "rec": paths.rec,
                }))?
            );
        } else {
            println!("{model_dir}");
        }
        return Ok(());
    }

    if let Some(path) = args.path {
        let cfg = AppConfig::load_default_path();
        let resolved = resolve_cli_path(&path)?;
        let bytes = fs::read(&resolved)?;
        let img = RgbaImage::decode_png(&bytes)?;
        let result = scene::vision::ocr::recognize_rgba_blocking(&img, &cfg.ocr)?;
        if args.copy && !result.text.is_empty() {
            let _ = send_with_autostart(
                &default_socket_path(),
                &DaemonRequest::CopyText {
                    text: result.text.clone(),
                },
            )?;
        }
        if args.json {
            println!("{}", serde_json::to_string_pretty(&result)?);
        } else if !result.text.is_empty() {
            println!("{}", result.text);
        }
        return Ok(());
    }

    let _ = send_with_autostart(&default_socket_path(), &DaemonRequest::Ocr)?;
    Ok(())
}

fn run_qr(args: QrArgs) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = args.path {
        let resolved = resolve_cli_path(&path)?;
        let bytes = fs::read(&resolved)?;
        let img = RgbaImage::decode_png(&bytes)?;
        let hits = scene::vision::qr::decode_qr_rgba(&img);
        if args.copy && !hits.is_empty() {
            let joined = hits
                .iter()
                .map(|h| h.content.as_str())
                .collect::<Vec<_>>()
                .join("\n");
            let _ = send_with_autostart(
                &default_socket_path(),
                &DaemonRequest::CopyText { text: joined },
            )?;
        }
        if args.json {
            println!(
                "{}",
                serde_json::to_string_pretty(&json!({ "hits": hits }))?
            );
        } else {
            for hit in hits {
                println!("{}", hit.content);
            }
        }
        return Ok(());
    }

    let _ = send_with_autostart(&default_socket_path(), &DaemonRequest::Qr)?;
    Ok(())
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
    use std::path::PathBuf;

    use super::*;
    use crate::cli::{CaptureArgs, CliAudioMode, CliRecordFormat, RecordArgs};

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

    #[test]
    fn cli_parses_ocr_and_qr_subcommands_and_flags() {
        // Interactive `scene ocr`.
        let ocr_interactive = Cli::try_parse_from(["scene", "ocr"]).unwrap();
        assert!(matches!(
            ocr_interactive.command,
            Commands::Ocr(OcrArgs {
                path: None,
                json: false,
                copy: false,
                download_models: false,
            })
        ));

        // Offline file OCR with `--json --copy`.
        let ocr_file =
            Cli::try_parse_from(["scene", "ocr", "shot.png", "--json", "--copy"]).unwrap();
        match ocr_file.command {
            Commands::Ocr(a) => {
                assert_eq!(a.path, Some(PathBuf::from("shot.png")));
                assert!(a.json);
                assert!(a.copy);
                assert!(!a.download_models);
            }
            other => panic!("expected Ocr, got {other:?}"),
        }

        // Explicit model download.
        let ocr_dl = Cli::try_parse_from(["scene", "ocr", "--download-models", "--json"]).unwrap();
        assert!(matches!(
            ocr_dl.command,
            Commands::Ocr(OcrArgs {
                path: None,
                json: true,
                copy: false,
                download_models: true,
            })
        ));
        assert!(Cli::try_parse_from(["scene", "ocr", "shot.png", "--download-models"]).is_err());

        // Interactive `scene qr`.
        let qr_interactive = Cli::try_parse_from(["scene", "qr"]).unwrap();
        assert!(matches!(
            qr_interactive.command,
            Commands::Qr(QrArgs {
                path: None,
                json: false,
                copy: false,
            })
        ));

        // Offline file QR decode with `--json`.
        let qr_file = Cli::try_parse_from(["scene", "qr", "code.png", "--json"]).unwrap();
        match qr_file.command {
            Commands::Qr(a) => {
                assert_eq!(a.path, Some(PathBuf::from("code.png")));
                assert!(a.json);
                assert!(!a.copy);
            }
            other => panic!("expected Qr, got {other:?}"),
        }
    }
}
