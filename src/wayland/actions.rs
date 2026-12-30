//! Unified semantic action router shared across tray, shortcuts, CLI, overlay, and pins.

use crate::{
    action::Action,
    annotate::{self, AnnotationTool},
    clipboard::ClipboardContent,
    diagnostics,
    history::HistoryKind,
    protocol::{CaptureCommand, CaptureDelivery, CaptureMode, PinSource, RecordCommand},
};

use super::{
    DaemonState, LiveFreezeAction, overlay::CaptureOverlay, pin::PIN_SHADOW_PAD,
    record_hud::is_record_tool_supported,
};

impl DaemonState {
    // ── Unified semantic action router ───────────────────────────────────────

    /// Unified semantic action router shared across tray, global shortcuts, CLI, overlay, and pins.
    pub fn dispatch_action(&mut self, action: Action, serial: Option<u32>) {
        match action {
            // ── Global actions ───────────────────────────────────────────────
            Action::CaptureRegion => {
                if let Err(err) = self.start_capture(
                    CaptureCommand {
                        mode: CaptureMode::Region,
                        delay_secs: 0,
                        delivery: CaptureDelivery::Interactive,
                        show_cursor: None,
                    },
                    serial,
                ) {
                    diagnostics::report_error("截屏失败", &err);
                }
            }
            Action::CaptureWindow => {
                if let Err(err) = self.start_capture(
                    CaptureCommand {
                        mode: CaptureMode::Window,
                        delay_secs: 0,
                        delivery: CaptureDelivery::Interactive,
                        show_cursor: None,
                    },
                    serial,
                ) {
                    diagnostics::report_error("窗口截屏失败", &err);
                }
            }
            Action::CaptureScreen => {
                if let Err(err) = self.start_capture(
                    CaptureCommand {
                        mode: CaptureMode::Screen,
                        delay_secs: 0,
                        delivery: CaptureDelivery::Interactive,
                        show_cursor: None,
                    },
                    serial,
                ) {
                    diagnostics::report_error("全屏截屏失败", &err);
                }
            }
            Action::CaptureDelay3s => {
                if let Err(err) = self.start_capture(
                    CaptureCommand {
                        mode: CaptureMode::Region,
                        delay_secs: 3,
                        delivery: CaptureDelivery::Interactive,
                        show_cursor: None,
                    },
                    serial,
                ) {
                    diagnostics::report_error("延时截屏失败", &err);
                }
            }
            Action::CaptureCursorToggle => {
                self.capture_show_cursor = !self.capture_show_cursor;
                eprintln!(
                    "scene: screenshot cursor capture {}",
                    if self.capture_show_cursor {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                self.sync_tray();
            }
            Action::RecordRegion => {
                if let Some(ov) = &mut self.overlay
                    && !ov.standalone
                    && ov.selected_monitor_idx().is_some()
                {
                    let outcome = ov.set_deck_mode(super::toolbar::DeckMode::Record);
                    self.handle_overlay_pointer_outcome(outcome, serial);
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                if let Err(err) = self.start_record_command(RecordCommand {
                    mode: CaptureMode::Region,
                    ..RecordCommand::default()
                }) {
                    diagnostics::report_error("无法开始录屏", &err);
                }
            }
            Action::RecordScreen => {
                if let Err(err) = self.start_record_command(RecordCommand {
                    mode: CaptureMode::Screen,
                    ..RecordCommand::default()
                }) {
                    diagnostics::report_error("无法开始录屏", &err);
                }
            }
            Action::RecordStop => {
                if let Err(err) = self.stop_recording(serial) {
                    eprintln!("scene: {err}");
                }
            }
            Action::RecordPauseToggle => {
                if let Err(err) = self.toggle_pause_recording() {
                    eprintln!("scene: {err}");
                }
            }
            Action::RecordCancel => {
                if let Err(err) = self.cancel_recording() {
                    eprintln!("scene: {err}");
                }
            }
            Action::PinClipboard => {
                if let Err(err) = self.pin_from_source(PinSource::Clipboard) {
                    diagnostics::report_error("剪贴板贴图失败", &err);
                }
            }
            Action::PinReopenLast => {
                if let Err(err) = self.pin_from_source(PinSource::Last) {
                    diagnostics::report_error("恢复历史失败", &err);
                }
            }
            Action::PinsToggle => {
                if self.pins_hidden {
                    self.show_all_pins();
                } else {
                    self.hide_all_pins();
                }
            }
            Action::PinsHide => self.hide_all_pins(),
            Action::PinsShow => self.show_all_pins(),
            Action::PinsUnghost => self.unghost_all_pins(),
            Action::PinsClear => self.clear_all_pins(),
            Action::ReauthDisplays => {
                if let Err(err) = self.reauthorize_displays() {
                    diagnostics::report_error("重新授权显示器失败", &err);
                }
            }
            Action::Quit => {
                self.exit = true;
            }

            // ── Overlay actions ──────────────────────────────────────────────
            Action::OverlayCopy => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::Deliver(Action::OverlayCopy, serial));
                    return;
                }
                let selection = self
                    .overlay
                    .as_mut()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let rendered = annotate::render_onto_rgba(
                        &sel.image,
                        sel.logical_rect.w as f32,
                        sel.logical_rect.h as f32,
                        &sel.doc,
                        &mut self.text_engine,
                    );
                    self.copy_image_to_clipboard(&rendered, serial);
                    self.push_history(
                        HistoryKind::Capture,
                        sel.label,
                        sel.image,
                        &sel.doc,
                        (sel.logical_rect.w, sel.logical_rect.h),
                    );
                    self.close_overlay();
                }
            }
            Action::OverlayPin => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::Deliver(Action::OverlayPin, serial));
                    return;
                }
                let selection = self
                    .overlay
                    .as_mut()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let scale = if sel.display.scale.is_finite() && sel.display.scale > 0.1 {
                        Some(sel.display.scale)
                    } else {
                        None
                    };
                    match self.spawn_pin_exact(
                        sel.label,
                        sel.image,
                        sel.doc,
                        (sel.logical_rect.x - PIN_SHADOW_PAD) as f64,
                        (sel.logical_rect.y - PIN_SHADOW_PAD) as f64,
                        sel.logical_rect.w,
                        sel.logical_rect.h,
                        1.0,
                        sel.output,
                        scale,
                    ) {
                        Ok(pin_id) => {
                            self.pending_close_overlay_on_pin = Some(pin_id);
                        }
                        Err(err) => {
                            eprintln!("scene: failed to create pin from overlay: {err}");
                            self.close_overlay();
                        }
                    }
                }
            }
            Action::OverlaySave => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::Deliver(Action::OverlaySave, serial));
                    return;
                }
                let explicit_path = self.overlay.as_ref().and_then(|ov| match &ov.delivery {
                    CaptureDelivery::Save(p) => Some(p.clone()),
                    _ => None,
                });
                let selection = self
                    .overlay
                    .as_mut()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let rendered = annotate::render_onto_rgba(
                        &sel.image,
                        sel.logical_rect.w as f32,
                        sel.logical_rect.h as f32,
                        &sel.doc,
                        &mut self.text_engine,
                    );
                    if let Err(err) = self.save_image_silent(&rendered, explicit_path) {
                        eprintln!("scene: {err}");
                    }
                    self.push_history(
                        HistoryKind::Capture,
                        sel.label,
                        sel.image,
                        &sel.doc,
                        (sel.logical_rect.w, sel.logical_rect.h),
                    );
                    self.close_overlay();
                }
            }
            Action::OverlaySaveAs => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::Deliver(
                        Action::OverlaySaveAs,
                        serial,
                    ));
                    return;
                }
                let selection = self
                    .overlay
                    .as_mut()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let rendered = annotate::render_onto_rgba(
                        &sel.image,
                        sel.logical_rect.w as f32,
                        sel.logical_rect.h as f32,
                        &sel.doc,
                        &mut self.text_engine,
                    );
                    self.save_image_as(&rendered);
                    self.push_history(
                        HistoryKind::Capture,
                        sel.label,
                        sel.image,
                        &sel.doc,
                        (sel.logical_rect.w, sel.logical_rect.h),
                    );
                    self.close_overlay();
                }
            }
            Action::OverlayColorCopy => {
                let color = self
                    .overlay
                    .as_ref()
                    .and_then(CaptureOverlay::current_color_string);
                if let Some(color_str) = color {
                    self.write_clipboard(ClipboardContent::Text(color_str), serial);
                    self.close_overlay();
                }
            }
            Action::OverlayColorFormatToggle => {
                if let Some(ov) = &mut self.overlay {
                    ov.toggle_color_format();
                }
            }
            Action::OverlayCancel => {
                if self.active_record_countdown.is_some()
                    || self
                        .overlay
                        .as_ref()
                        .is_some_and(|ov| ov.record_countdown_remaining.is_some())
                {
                    self.cancel_record_countdown();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                if self.active_scroll_countdown.is_some()
                    || self
                        .overlay
                        .as_ref()
                        .is_some_and(|ov| ov.scroll_countdown_remaining.is_some())
                {
                    self.cancel_scroll_countdown();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                if let Some(ov) = &mut self.overlay
                    && ov.close_deck_popovers()
                {
                    ov.mark_all_dirty();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                if let Some(ov) = &mut self.overlay
                    && ov.editor.close_font_picker()
                {
                    ov.mark_all_dirty();
                    self.retarget_ime_after_font_picker_toggle();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                if let Some(ov) = &mut self.overlay
                    && ov.editor.cancel_eyedropper()
                {
                    ov.mark_all_dirty();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                if let Some(ov) = &mut self.overlay
                    && ov.editor.color_picker_open
                {
                    ov.editor.color_picker_open = false;
                    ov.mark_all_dirty();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                if let Some(ov) = &mut self.overlay
                    && !matches!(
                        ov.delivery,
                        CaptureDelivery::Record(_) | CaptureDelivery::Scroll
                    )
                    && ov.close_record_mode()
                {
                    ov.mark_all_dirty();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                self.close_overlay();
            }
            Action::OverlayNudgeUp => {
                if let Some(ov) = &mut self.overlay {
                    ov.nudge(0, -1, false);
                }
            }
            Action::OverlayNudgeDown => {
                if let Some(ov) = &mut self.overlay {
                    ov.nudge(0, 1, false);
                }
            }
            Action::OverlayNudgeLeft => {
                if let Some(ov) = &mut self.overlay {
                    ov.nudge(-1, 0, false);
                }
            }
            Action::OverlayNudgeRight => {
                if let Some(ov) = &mut self.overlay {
                    ov.nudge(1, 0, false);
                }
            }
            Action::OverlayOcr => self.trigger_overlay_ocr(serial),
            Action::OverlayQr => self.trigger_overlay_qr(serial),

            // ── Pin actions ──────────────────────────────────────────────────
            Action::PinCopy => {
                if let Some(pin_id) = self.target_pin_id() {
                    let committed =
                        self.pins
                            .iter_mut()
                            .find(|p| p.id == pin_id)
                            .is_some_and(|pin| {
                                let c = pin.editor.commit_text_session();
                                if c {
                                    pin.mark_dirty();
                                }
                                c
                            });
                    if committed {
                        self.disable_ime();
                    }
                    if let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) {
                        let img = self.pins[idx].export_image(&mut self.text_engine);
                        self.copy_image_to_clipboard(&img, serial);
                    }
                }
            }
            Action::PinSave => {
                if let Some(pin_id) = self.target_pin_id() {
                    let committed =
                        self.pins
                            .iter_mut()
                            .find(|p| p.id == pin_id)
                            .is_some_and(|pin| {
                                let c = pin.editor.commit_text_session();
                                if c {
                                    pin.mark_dirty();
                                }
                                c
                            });
                    if committed {
                        self.disable_ime();
                    }
                    if let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) {
                        let img = self.pins[idx].export_image(&mut self.text_engine);
                        if let Err(err) = self.save_image_silent(&img, None) {
                            eprintln!("scene: {err}");
                        }
                    }
                }
            }
            Action::PinSaveAs => {
                if let Some(pin_id) = self.target_pin_id() {
                    let committed =
                        self.pins
                            .iter_mut()
                            .find(|p| p.id == pin_id)
                            .is_some_and(|pin| {
                                let c = pin.editor.commit_text_session();
                                if c {
                                    pin.mark_dirty();
                                }
                                c
                            });
                    if committed {
                        self.disable_ime();
                    }
                    if let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) {
                        let img = self.pins[idx].export_image(&mut self.text_engine);
                        self.save_image_as(&img);
                    }
                }
            }
            Action::PinAnnotateToggle => {
                if let Some(pin_id) = self.target_pin_id() {
                    self.toggle_pin_annotate(pin_id);
                }
            }
            Action::PinGhostToggle => {
                if let Some(pin_id) = self.target_pin_id() {
                    let is_ann = self
                        .pins
                        .iter()
                        .find(|p| p.id == pin_id)
                        .is_some_and(|p| p.annotating);
                    if is_ann {
                        self.exit_pin_annotate(pin_id);
                    }
                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                        let next = !pin.transform.ghost;
                        pin.set_ghost(next, &self.compositor_state);
                    }
                    self.sync_tray();
                }
            }
            Action::PinResetZoom => {
                if let Some(pin_id) = self.target_pin_id() {
                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                        pin.reset_zoom(&self.compositor_state);
                    }
                    self.sync_pin_toolbar_if_active(pin_id);
                }
            }
            Action::PinFlipH => {
                if let Some(pin_id) = self.target_pin_id()
                    && let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id)
                {
                    pin.toggle_flip_h();
                }
            }
            Action::PinCollapseToggle => {
                if let Some(pin_id) = self.target_pin_id() {
                    let is_ann = self
                        .pins
                        .iter()
                        .find(|p| p.id == pin_id)
                        .is_some_and(|p| p.annotating);
                    if is_ann {
                        self.exit_pin_annotate(pin_id);
                    }
                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                        pin.toggle_collapse(&self.compositor_state);
                    }
                }
            }
            Action::PinClose => {
                if let Some(pin_id) = self.target_pin_id() {
                    let closed_font_picker = self
                        .pins
                        .iter_mut()
                        .find(|p| p.id == pin_id && p.annotating)
                        .is_some_and(|p| p.editor.close_font_picker());
                    if closed_font_picker {
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                        return;
                    }
                    let cancelled_eyedropper = self
                        .pins
                        .iter_mut()
                        .find(|p| p.id == pin_id && p.annotating)
                        .is_some_and(|p| {
                            let c = p.editor.cancel_eyedropper();
                            if c {
                                p.mark_dirty();
                            }
                            c
                        });
                    if cancelled_eyedropper {
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.refresh_cursor_at_last_pointer();
                        return;
                    }
                    let dismissed_ocr = self
                        .pins
                        .iter_mut()
                        .find(|p| {
                            p.id == pin_id
                                && (p.ocr_overlay.is_some() || p.active_ocr_job.is_some())
                        })
                        .is_some_and(|p| {
                            p.ocr_overlay = None;
                            p.active_ocr_job = None;
                            p.vision_status = None;
                            p.mark_dirty();
                            true
                        });
                    if dismissed_ocr {
                        self.refresh_cursor_at_last_pointer();
                        return;
                    }
                    self.remove_pin(pin_id);
                }
            }
            Action::PinOcr => {
                if let Some(pin_id) = self.target_pin_id() {
                    self.trigger_pin_ocr(pin_id, serial);
                }
            }
            Action::PinQr => {
                if let Some(pin_id) = self.target_pin_id() {
                    self.trigger_pin_qr(pin_id, serial);
                }
            }

            // ── Shared Annotate actions ──────────────────────────────────────
            Action::AnnotateToolSelect => self.dispatch_annotate_tool(AnnotationTool::Select),
            Action::AnnotateToolRect => self.dispatch_annotate_tool(AnnotationTool::Rect),
            Action::AnnotateToolEllipse => self.dispatch_annotate_tool(AnnotationTool::Ellipse),
            Action::AnnotateToolLine => self.dispatch_annotate_tool(AnnotationTool::Line),
            Action::AnnotateToolArrow => self.dispatch_annotate_tool(AnnotationTool::Arrow),
            Action::AnnotateToolPen => self.dispatch_annotate_tool(AnnotationTool::Freehand),
            Action::AnnotateToolHighlighter => {
                self.dispatch_annotate_tool(AnnotationTool::Highlighter)
            }
            Action::AnnotateToolStep => self.dispatch_annotate_tool(AnnotationTool::StepBadge),
            Action::AnnotateToolMosaic => self.dispatch_annotate_tool(AnnotationTool::Mosaic),
            Action::AnnotateToolLoupe => self.dispatch_annotate_tool(AnnotationTool::Loupe),
            Action::AnnotateToolText => self.dispatch_annotate_tool(AnnotationTool::Text),
            Action::AnnotateUndo => self.dispatch_annotate_undo(),
            Action::AnnotateRedo => self.dispatch_annotate_redo(),
            Action::AnnotateDelete => self.dispatch_annotate_delete(),

            Action::ScrollFinish => {
                self.finish_scroll_session(CaptureDelivery::Copy, serial);
            }
            Action::ScrollCancel => {
                self.cancel_scroll_session();
            }
        }
    }

    pub(super) fn dispatch_annotate_tool(&mut self, tool: AnnotationTool) {
        if let Some(ov) = &mut self.overlay {
            if ov.select_tool(tool) {
                self.disable_ime();
            }
            self.refresh_cursor_at_last_pointer();
            return;
        }
        if self
            .active_recording
            .as_ref()
            .is_some_and(|rec| rec.hud.annotating && !rec.finalizing)
        {
            if !is_record_tool_supported(tool) {
                return;
            }
            let ended = self.active_recording.as_mut().is_some_and(|rec| {
                let was_font_open = rec.hud.editor.is_font_picker_open();
                let ended = rec.hud.editor.select_tool(tool, false) || was_font_open;
                rec.hud.needs_redraw = true;
                ended
            });
            if ended {
                self.disable_ime();
            }
            self.sync_recording_hud_layer();
            if let Some(rec) = &self.active_recording {
                rec.hud.apply_input_region(&self.compositor_state);
                let _ = self.conn.flush();
            }
            self.refresh_cursor_at_last_pointer();
            return;
        }
        if let Some(pin_id) = self.annotating_pin_id() {
            let mut ended = false;
            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                let was_font_open = pin.editor.is_font_picker_open();
                ended = pin.editor.select_tool(tool, false) || was_font_open;
                pin.mark_dirty();
            }
            if ended {
                self.disable_ime();
            }
            self.sync_pin_toolbar_if_active(pin_id);
            self.refresh_cursor_at_last_pointer();
        }
    }

    pub(super) fn dispatch_annotate_undo(&mut self) {
        if let Some(ov) = &mut self.overlay {
            let was_font_open = ov.editor.close_font_picker();
            let ended = ov.editor.commit_text_session();
            if ov.editor.undo()
                && let Some(idx) = ov.selected_monitor_idx()
            {
                ov.mark_dirty(idx);
            }
            if ended || was_font_open {
                self.disable_ime();
            }
            return;
        }
        if self
            .active_recording
            .as_ref()
            .is_some_and(|rec| rec.hud.annotating && !rec.finalizing)
        {
            let ended = self.active_recording.as_mut().is_some_and(|rec| {
                let was_font_open = rec.hud.editor.close_font_picker();
                let ended = rec.hud.editor.commit_text_session() || was_font_open;
                if rec.hud.editor.undo() {
                    rec.hud.needs_redraw = true;
                }
                ended
            });
            if ended {
                self.disable_ime();
            }
            self.sync_recording_hud_layer();
            if let Some(rec) = &self.active_recording {
                rec.hud.apply_input_region(&self.compositor_state);
                let _ = self.conn.flush();
            }
            return;
        }
        if let Some(pin_id) = self.annotating_pin_id() {
            let mut ended = false;
            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                let was_font_open = pin.editor.close_font_picker();
                ended = pin.editor.commit_text_session() || was_font_open;
                if pin.editor.undo() {
                    pin.mark_dirty();
                }
            }
            if ended {
                self.disable_ime();
            }
            self.sync_pin_toolbar_if_active(pin_id);
        }
    }

    pub(super) fn dispatch_annotate_redo(&mut self) {
        if let Some(ov) = &mut self.overlay {
            let was_font_open = ov.editor.close_font_picker();
            let ended = ov.editor.commit_text_session();
            if ov.editor.redo()
                && let Some(idx) = ov.selected_monitor_idx()
            {
                ov.mark_dirty(idx);
            }
            if ended || was_font_open {
                self.disable_ime();
            }
            return;
        }
        if self
            .active_recording
            .as_ref()
            .is_some_and(|rec| rec.hud.annotating && !rec.finalizing)
        {
            let ended = self.active_recording.as_mut().is_some_and(|rec| {
                let was_font_open = rec.hud.editor.close_font_picker();
                let ended = rec.hud.editor.commit_text_session() || was_font_open;
                if rec.hud.editor.redo() {
                    rec.hud.needs_redraw = true;
                }
                ended
            });
            if ended {
                self.disable_ime();
            }
            self.sync_recording_hud_layer();
            if let Some(rec) = &self.active_recording {
                rec.hud.apply_input_region(&self.compositor_state);
                let _ = self.conn.flush();
            }
            return;
        }
        if let Some(pin_id) = self.annotating_pin_id() {
            let mut ended = false;
            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                let was_font_open = pin.editor.close_font_picker();
                ended = pin.editor.commit_text_session() || was_font_open;
                if pin.editor.redo() {
                    pin.mark_dirty();
                }
            }
            if ended {
                self.disable_ime();
            }
            self.sync_pin_toolbar_if_active(pin_id);
        }
    }

    pub(super) fn dispatch_annotate_delete(&mut self) {
        if let Some(ov) = &mut self.overlay {
            if ov.editor.delete_selected()
                && let Some(idx) = ov.selected_monitor_idx()
            {
                ov.mark_dirty(idx);
            }
            return;
        }
        if let Some(rec) = &mut self.active_recording
            && rec.hud.annotating
            && !rec.finalizing
        {
            if rec.hud.editor.delete_selected() {
                rec.hud.needs_redraw = true;
            }
            return;
        }
        if let Some(pin_id) = self.annotating_pin_id() {
            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id)
                && pin.editor.delete_selected()
            {
                pin.mark_dirty();
            }
            self.sync_pin_toolbar_if_active(pin_id);
        }
    }
}
