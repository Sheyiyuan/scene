//! Daemon RPC request dispatch and clipboard / file I/O helpers.

use std::path::{Path, PathBuf};

use serde_json::json;

use crate::{
    action::{Action, KeyStroke},
    clipboard::{self, ClipboardContent},
    image_io::{self, RgbaImage},
    protocol::{DaemonRequest, ERR_INTERNAL_ERROR, IncomingRpc, PinSummary, RpcResult},
};

use super::{DaemonState, pin::PinWindow};

impl DaemonState {
    // ── Clipboard & File I/O ─────────────────────────────────────────────────

    pub(super) fn write_clipboard(&mut self, content: ClipboardContent, serial: Option<u32>) {
        if let (Some(serial), Some(data_device)) = (serial, self.data_device.as_ref()) {
            self.clipboard.offer_selection(
                &self.data_device_mgr,
                data_device,
                &self.qh,
                serial,
                content,
            );
            let _ = self.conn.flush();
        } else if let Err(err) = clipboard::write_external(&content) {
            eprintln!("scene: external clipboard write failed: {err}");
        }
    }

    pub(super) fn copy_image_to_clipboard(&mut self, image: &RgbaImage, serial: Option<u32>) {
        match image.encode_png() {
            Ok(bytes) => self.write_clipboard(ClipboardContent::Png(bytes), serial),
            Err(err) => eprintln!("scene: failed to encode PNG for clipboard: {err}"),
        }
    }

    pub(super) fn copy_file_uri_to_clipboard(&mut self, path: &Path, serial: Option<u32>) {
        if let (Some(serial), Some(data_device)) = (serial, self.data_device.as_ref()) {
            self.clipboard
                .set_file_uri(&self.data_device_mgr, data_device, &self.qh, serial, path);
            let _ = self.conn.flush();
        } else if let Err(err) = clipboard::copy_file_uri(path) {
            eprintln!("scene: external file URI clipboard write failed: {err}");
        }
    }

    pub(super) fn save_image_silent(
        &self,
        image: &RgbaImage,
        explicit_path: Option<PathBuf>,
    ) -> Result<PathBuf, String> {
        let path = explicit_path.unwrap_or_else(image_io::default_save_path);
        image_io::save_png(&path, image).map_err(|e| format!("failed to save PNG: {e}"))
    }

    pub(super) fn save_image_as(&self, image: &RgbaImage) {
        match image.encode_png() {
            Ok(bytes) => {
                let suggested = image_io::suggested_save_filename();
                image_io::save_as_dialog(&suggested, bytes);
            }
            Err(err) => eprintln!("scene: failed to encode PNG for save-as: {err}"),
        }
    }

    pub(super) fn handle_rpc(&mut self, rpc: IncomingRpc) {
        let result = match rpc.request.clone() {
            DaemonRequest::Status => RpcResult::ok(self.status()),
            DaemonRequest::ListActions => {
                let items: Vec<serde_json::Value> = Action::all()
                    .iter()
                    .map(|&a| {
                        let shortcuts: Vec<String> = self
                            .keymap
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
                RpcResult::ok(items)
            }
            DaemonRequest::Trigger(action) => {
                self.dispatch_action(action, None);
                RpcResult::ok(json!({ "triggered": action.id() }))
            }
            DaemonRequest::Capture(cmd) => match self.start_capture(cmd, None) {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::RecordStart(cmd) => match self.start_record_command(cmd) {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::RecordStop => match self.stop_recording(None) {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::RecordPauseToggle => match self.toggle_pause_recording() {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::RecordCancel => match self.cancel_recording() {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::Pin(src) => match self.pin_from_source(src) {
                Ok(pin_id) => RpcResult::ok(json!({ "pin_id": pin_id })),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::Annotate { source, delivery } => {
                match self.start_annotate(source, delivery) {
                    Ok(v) => RpcResult::ok(v),
                    Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
                }
            }
            DaemonRequest::HistoryList => RpcResult::ok(self.history.list_summaries()),
            DaemonRequest::PinsList => {
                let list: Vec<PinSummary> = self.pins.iter().map(PinWindow::summary).collect();
                RpcResult::ok(list)
            }
            DaemonRequest::PinsHide => {
                self.hide_all_pins();
                RpcResult::ok(self.status())
            }
            DaemonRequest::PinsShow => {
                self.show_all_pins();
                RpcResult::ok(self.status())
            }
            DaemonRequest::PinsToggle => {
                if self.pins_hidden {
                    self.show_all_pins();
                } else {
                    self.hide_all_pins();
                }
                RpcResult::ok(self.status())
            }
            DaemonRequest::PinsClear => {
                self.clear_all_pins();
                RpcResult::ok(self.status())
            }
            DaemonRequest::PinsUnghost => {
                self.unghost_all_pins();
                RpcResult::ok(self.status())
            }
            DaemonRequest::Ocr => {
                match self.start_vision_capture(crate::protocol::CaptureDelivery::Ocr, None) {
                    Ok(v) => RpcResult::ok(v),
                    Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
                }
            }
            DaemonRequest::Qr => {
                match self.start_vision_capture(crate::protocol::CaptureDelivery::Qr, None) {
                    Ok(v) => RpcResult::ok(v),
                    Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
                }
            }
            DaemonRequest::CopyText { text } => {
                self.write_clipboard(ClipboardContent::Text(text), None);
                RpcResult::ok(json!({ "ok": true }))
            }
            DaemonRequest::Reauth => match self.reauthorize_displays() {
                Ok(count) => RpcResult::ok(json!({ "reauthorized": true, "displays": count })),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::Quit => {
                self.exit = true;
                RpcResult::ok(json!({ "quitting": true }))
            }
        };
        rpc.respond(result);
    }
}
