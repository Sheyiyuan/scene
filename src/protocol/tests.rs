use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use calloop::EventLoop;
use serde_json::{Value, json};

use super::*;
use crate::action::Action;
use crate::record::{AudioMode, RecordFormat, RecordOptions};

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
                            scrolling: false,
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

    // OCR, QR, and CopyText protocol roundtrip.
    for (req, expected_method) in [
        (DaemonRequest::Ocr, "ocr"),
        (DaemonRequest::Qr, "qr"),
        (
            DaemonRequest::CopyText {
                text: "识别结果".to_owned(),
            },
            "clipboard.copy_text",
        ),
    ] {
        let (method, params) = req.to_method_params();
        assert_eq!(method, expected_method);
        assert_eq!(
            DaemonRequest::from_method_params(method, params).unwrap(),
            req
        );
    }
}
