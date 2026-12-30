//! Daemon-level OCR and QR workflow orchestration across Overlay, Pin, Tray, and RPC.

use std::time::{Duration, Instant};

use serde_json::json;

use crate::{
    action::Action,
    annotate,
    clipboard::ClipboardContent,
    diagnostics,
    protocol::{CaptureCommand, CaptureDelivery, CaptureMode},
    vision::{self, QrKind},
};

use super::{
    PinOcrOverlay, QrPillHit, TransientStatus, VisionOcrCompletion, VisionTarget,
    ocr_error_message, open_url_detached,
};
use crate::wayland::{DaemonState, LiveFreezeAction, overlay::CaptureOverlay};

const STATUS_SHORT: Duration = Duration::from_millis(1200);
const STATUS_MEDIUM: Duration = Duration::from_millis(1800);
const STATUS_ERROR: Duration = Duration::from_millis(2400);

impl DaemonState {
    /// Start an interactive region capture overlay with `CaptureDelivery::Ocr` or `CaptureDelivery::Qr`.
    pub(crate) fn start_vision_capture(
        &mut self,
        delivery: CaptureDelivery,
        serial: Option<u32>,
    ) -> Result<serde_json::Value, String> {
        self.start_capture(
            CaptureCommand {
                mode: CaptureMode::Region,
                delay_secs: 0,
                delivery,
                show_cursor: None,
            },
            serial,
        )?;
        Ok(json!({ "ok": true }))
    }

    /// Tray entry `"文字识别"` handler.
    pub(crate) fn trigger_ocr_capture_from_tray(&mut self, serial: Option<u32>) {
        if self.active_recording.is_some() || self.scroll_session.is_some() {
            return;
        }
        if let Err(err) = self.start_vision_capture(CaptureDelivery::Ocr, serial) {
            diagnostics::report_error("文字识别失败", &err);
        }
    }

    /// Trigger non-blocking offline OCR on the active overlay selection.
    pub(crate) fn trigger_overlay_ocr(&mut self, serial: Option<u32>) {
        if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
            self.begin_live_freeze(LiveFreezeAction::Deliver(Action::OverlayOcr, serial));
            return;
        }
        if !vision::OCR_COMPILED_IN {
            if let Some(ov) = &mut self.overlay {
                ov.ocr_status = Some(TransientStatus::timed(
                    "当前构建未启用文字识别",
                    STATUS_ERROR,
                ));
                ov.mark_all_dirty();
            }
            return;
        }
        let Some(session_id) = self.overlay.as_ref().map(|ov| ov.session_id) else {
            return;
        };
        let Some(sel) = self
            .overlay
            .as_mut()
            .and_then(CaptureOverlay::extract_selection)
        else {
            return;
        };

        let rendered = annotate::render_onto_rgba(
            &sel.image,
            sel.logical_rect.w as f32,
            sel.logical_rect.h as f32,
            &sel.doc,
            &mut self.text_engine,
        );
        let ocr_cfg = self.app_config.ocr.clone();
        let Some(job_id) = self
            .vision_worker
            .submit_overlay_ocr(session_id, rendered, ocr_cfg)
        else {
            if let Some(ov) = &mut self.overlay {
                ov.ocr_status = Some(TransientStatus::timed("文字识别失败", STATUS_ERROR));
                ov.mark_all_dirty();
            }
            return;
        };
        if let Some(ov) = &mut self.overlay {
            ov.active_ocr_job = Some(job_id);
            ov.ocr_trigger_serial = serial;
            ov.ocr_status = Some(TransientStatus::loading("识别中..."));
            ov.mark_all_dirty();
        }
    }

    /// Decode QR codes on demand from the active overlay selection (`Q` or `scene qr`).
    pub(crate) fn trigger_overlay_qr(&mut self, serial: Option<u32>) {
        if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
            self.begin_live_freeze(LiveFreezeAction::Deliver(Action::OverlayQr, serial));
            return;
        }
        let Some(sel) = self
            .overlay
            .as_mut()
            .and_then(CaptureOverlay::extract_selection)
        else {
            return;
        };
        let rendered = annotate::render_onto_rgba(
            &sel.image,
            sel.logical_rect.w as f32,
            sel.logical_rect.h as f32,
            &sel.doc,
            &mut self.text_engine,
        );
        let hits = vision::qr::decode_qr_rgba(&rendered);
        if hits.is_empty() {
            if let Some(ov) = &mut self.overlay {
                ov.ocr_status = Some(TransientStatus::timed("未检测到二维码", STATUS_MEDIUM));
                ov.mark_all_dirty();
            }
            return;
        }
        let payload = hits
            .iter()
            .map(|h| h.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let is_single_url = hits.len() == 1 && hits[0].kind == QrKind::Url;
        self.write_clipboard(ClipboardContent::Text(payload), serial);
        eprintln!("scene: decoded {} QR hit(s) from overlay", hits.len());
        diagnostics::notify_desktop(
            "Scene · 二维码识别",
            if is_single_url {
                "已复制链接到剪贴板"
            } else {
                "已复制二维码内容到剪贴板"
            },
            "edit-copy",
        );
        self.close_overlay();
    }

    /// Handle a left-click on the overlay's floating auto-QR pill.
    pub(crate) fn handle_overlay_qr_pill_click(&mut self, hit: QrPillHit, serial: Option<u32>) {
        let Some(primary) = self
            .overlay
            .as_ref()
            .and_then(|ov| ov.qr_hits.first().cloned())
        else {
            return;
        };
        match hit {
            QrPillHit::Copy => {
                let is_url = primary.kind == QrKind::Url;
                self.write_clipboard(ClipboardContent::Text(primary.content), serial);
                eprintln!("scene: copied QR payload from auto-QR pill");
                diagnostics::notify_desktop(
                    "Scene · 二维码识别",
                    if is_url {
                        "已复制链接到剪贴板"
                    } else {
                        "已复制二维码内容到剪贴板"
                    },
                    "edit-copy",
                );
                self.close_overlay();
            }
            QrPillHit::OpenUrl => match open_url_detached(&primary.content) {
                Ok(()) => {
                    eprintln!("scene: opened QR URL via xdg-open");
                    self.close_overlay();
                }
                Err(err) => {
                    eprintln!("scene: refused to open QR URL: {err}");
                    if let Some(ov) = &mut self.overlay {
                        ov.ocr_status =
                            Some(TransientStatus::timed("不支持的链接协议", STATUS_ERROR));
                        ov.mark_all_dirty();
                    }
                }
            },
        }
    }

    /// Trigger or dismiss interactive OCR text-box overlay on a floating pin (`O` or menu).
    pub(crate) fn trigger_pin_ocr(&mut self, pin_id: u64, serial: Option<u32>) {
        let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) else {
            return;
        };
        if self.pins[idx].ocr_overlay.is_some() || self.pins[idx].active_ocr_job.is_some() {
            let pin = &mut self.pins[idx];
            pin.ocr_overlay = None;
            pin.active_ocr_job = None;
            pin.vision_status = None;
            pin.mark_dirty();
            self.refresh_cursor_at_last_pointer();
            return;
        }
        if !vision::OCR_COMPILED_IN {
            let pin = &mut self.pins[idx];
            pin.vision_status = Some(TransientStatus::timed(
                "当前构建未启用文字识别",
                STATUS_ERROR,
            ));
            pin.mark_dirty();
            return;
        }
        let exported = self.pins[idx].export_image(&mut self.text_engine);
        let flipped_h = self.pins[idx].transform.flipped_h;
        let ocr_cfg = self.app_config.ocr.clone();
        let Some(job_id) = self.vision_worker.submit_pin_ocr(pin_id, exported, ocr_cfg) else {
            let pin = &mut self.pins[idx];
            pin.vision_status = Some(TransientStatus::timed("文字识别失败", STATUS_ERROR));
            pin.mark_dirty();
            return;
        };
        let pin = &mut self.pins[idx];
        pin.active_ocr_job = Some(job_id);
        pin.ocr_trigger_serial = serial;
        pin.ocr_job_flipped_h = flipped_h;
        pin.vision_status = Some(TransientStatus::loading("识别中..."));
        pin.mark_dirty();
    }

    /// Decode QR codes on a floating pin and copy payloads to clipboard (`Q` or menu).
    pub(crate) fn trigger_pin_qr(&mut self, pin_id: u64, serial: Option<u32>) {
        let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) else {
            return;
        };
        let exported = self.pins[idx].export_image(&mut self.text_engine);
        let hits = vision::qr::decode_qr_rgba(&exported);
        if hits.is_empty() {
            let pin = &mut self.pins[idx];
            pin.vision_status = Some(TransientStatus::timed("未检测到二维码", STATUS_MEDIUM));
            pin.mark_dirty();
            return;
        }
        let payload = hits
            .iter()
            .map(|h| h.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let label = if hits.len() == 1 && hits[0].kind == QrKind::Url {
            "已复制链接"
        } else {
            "已复制二维码"
        };
        self.write_clipboard(ClipboardContent::Text(payload), serial);
        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
            pin.vision_status = Some(TransientStatus::timed(label, STATUS_MEDIUM));
            pin.mark_dirty();
        }
    }

    /// Copy a single clicked OCR text block from a pin's interactive OCR overlay.
    pub(crate) fn copy_pin_ocr_block(
        &mut self,
        pin_idx: usize,
        block_idx: usize,
        serial: Option<u32>,
    ) {
        let Some(text) = self
            .pins
            .get(pin_idx)
            .and_then(|p| p.ocr_overlay.as_ref())
            .and_then(|ov| ov.block_text(block_idx))
            .map(str::to_owned)
        else {
            return;
        };
        self.write_clipboard(ClipboardContent::Text(text), serial);
        if let Some(pin) = self.pins.get_mut(pin_idx) {
            if let Some(ov) = &mut pin.ocr_overlay {
                ov.mark_copied(block_idx, Instant::now());
            }
            pin.vision_status = Some(TransientStatus::timed("已复制", STATUS_SHORT));
            pin.mark_dirty();
        }
    }

    /// Deliver an asynchronous background OCR result back to the Overlay or Pin that requested it.
    pub(crate) fn on_vision_ocr_done(&mut self, completion: VisionOcrCompletion) {
        match completion.target {
            VisionTarget::Overlay { session_id, job_id } => {
                let Some(serial) = self.overlay.as_mut().and_then(|ov| {
                    if ov.session_id == session_id && ov.active_ocr_job == Some(job_id) {
                        ov.active_ocr_job = None;
                        Some(ov.ocr_trigger_serial.take())
                    } else {
                        None
                    }
                }) else {
                    return;
                };
                match completion.result {
                    Ok(res) if !res.text.trim().is_empty() => {
                        let chars = res.text.chars().count();
                        self.write_clipboard(ClipboardContent::Text(res.text), serial);
                        eprintln!("scene: overlay OCR copied {chars} char(s)");
                        diagnostics::notify_desktop(
                            "Scene · 文字识别",
                            "已复制识别文字到剪贴板",
                            "edit-copy",
                        );
                        self.close_overlay();
                    }
                    Ok(_) => {
                        if let Some(ov) = &mut self.overlay {
                            ov.ocr_status =
                                Some(TransientStatus::timed("未识别到文字", STATUS_MEDIUM));
                            ov.mark_all_dirty();
                        }
                    }
                    Err(err) => {
                        eprintln!("scene: overlay OCR failed: {err}");
                        if let Some(ov) = &mut self.overlay {
                            ov.ocr_status = Some(TransientStatus::timed(
                                ocr_error_message(&err),
                                STATUS_ERROR,
                            ));
                            ov.mark_all_dirty();
                        }
                    }
                }
            }
            VisionTarget::Pin { pin_id, job_id } => {
                let Some(idx) = self
                    .pins
                    .iter()
                    .position(|p| p.id == pin_id && p.active_ocr_job == Some(job_id))
                else {
                    return;
                };
                let serial = self.pins[idx].ocr_trigger_serial.take();
                let flipped_h = self.pins[idx].ocr_job_flipped_h;
                self.pins[idx].active_ocr_job = None;

                match completion.result {
                    Ok(res) if !res.blocks.is_empty() && !res.text.trim().is_empty() => {
                        let chars = res.text.chars().count();
                        self.write_clipboard(ClipboardContent::Text(res.text), serial);
                        eprintln!("scene: pin #{pin_id} OCR copied {chars} char(s)");
                        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                            pin.ocr_overlay = Some(PinOcrOverlay::new(
                                res.blocks,
                                completion.image_size,
                                flipped_h,
                            ));
                            pin.vision_status =
                                Some(TransientStatus::timed("已复制全部文字", STATUS_MEDIUM));
                            pin.mark_dirty();
                        }
                        self.refresh_cursor_at_last_pointer();
                    }
                    Ok(_) => {
                        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                            pin.vision_status =
                                Some(TransientStatus::timed("未识别到文字", STATUS_MEDIUM));
                            pin.mark_dirty();
                        }
                    }
                    Err(err) => {
                        eprintln!("scene: pin #{pin_id} OCR failed: {err}");
                        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                            pin.vision_status = Some(TransientStatus::timed(
                                ocr_error_message(&err),
                                STATUS_ERROR,
                            ));
                            pin.mark_dirty();
                        }
                    }
                }
            }
        }
    }

    /// Expire timed OCR/QR status pills and pin copied-block highlight flashes.
    pub(crate) fn tick_vision_timers(&mut self) {
        let now = Instant::now();
        if let Some(ov) = &mut self.overlay
            && ov.ocr_status.as_ref().is_some_and(|st| st.is_expired(now))
        {
            ov.ocr_status = None;
            ov.mark_all_dirty();
        }
        for pin in &mut self.pins {
            let mut dirty = false;
            if pin
                .vision_status
                .as_ref()
                .is_some_and(|st| st.is_expired(now))
            {
                pin.vision_status = None;
                dirty = true;
            }
            if let Some(ov) = &mut pin.ocr_overlay
                && ov.clear_expired_flash(now)
            {
                dirty = true;
            }
            if dirty {
                pin.mark_dirty();
            }
        }
    }
}
