//! Active scrolling capture session lifecycle, 100ms status polling timer, click-through HUD
//! pointer dispatch, direct Copy/Save/Pin delivery, and pre-scroll countdown timer.

use std::path::{Path, PathBuf};
use std::time::Duration;

use calloop::{
    RegistrationToken,
    timer::{TimeoutAction, Timer},
};
use skypath_core::ScreenRect;
use smithay_client_toolkit::seat::pointer::{BTN_LEFT, PointerEvent, PointerEventKind};
use wayland_client::protocol::wl_output;

use crate::{
    annotate::AnnotationDoc,
    diagnostics,
    geometry::{MonitorRect, RectI},
    history::HistoryKind,
    protocol::{CaptureCommand, CaptureDelivery, CaptureMode},
    record::RecordRegion,
    scroll::ScrollHandle,
    session::captures_cover_monitors,
};

use super::{
    DaemonState,
    multi_monitor::{OutputDescriptor, monitor_topology_key, resolve_recording_stream_target},
    pin::PIN_SHADOW_PAD,
    scroll_hud::{ScrollHud, ScrollHudAction},
    toolbar::DeckMode,
};

const SCROLL_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Live background scroll-stitching session paired with its click-through [`ScrollHud`].
pub(super) struct ActiveScrollSession {
    pub(super) session_id: u64,
    pub(super) handle: ScrollHandle,
    pub(super) hud: ScrollHud,
    pub(super) timer_token: Option<RegistrationToken>,
    pub(super) output: Option<wl_output::WlOutput>,
    pub(super) monitor_rect: MonitorRect,
    pub(super) monitor_scale: Option<f64>,
    pub(super) scroll_rect: RectI,
}

impl DaemonState {
    /// Entrypoint for tray menu ("滚动长截图") to enter Scroll selection mode cleanly.
    pub(super) fn trigger_scroll_capture(&mut self, serial: Option<u32>) {
        if self.active_recording.is_some() {
            diagnostics::report_error("无法开始长截图", "正在录屏，请先停止录屏");
            return;
        }
        if self.scroll_session.is_some() {
            return;
        }
        if let Some(ov) = &mut self.overlay
            && !ov.standalone
            && ov.selected_monitor_idx().is_some()
        {
            let outcome = ov.set_deck_mode(DeckMode::Scroll);
            self.handle_overlay_pointer_outcome(outcome, serial);
            self.refresh_cursor_at_last_pointer();
            return;
        }
        if let Err(err) = self.start_capture(
            CaptureCommand {
                mode: CaptureMode::Region,
                delay_secs: 0,
                delivery: CaptureDelivery::Scroll,
                show_cursor: None,
            },
            serial,
        ) {
            diagnostics::report_error("无法开始长截图", &err);
        }
    }

    /// Start an active scrolling capture session from the current overlay selection.
    pub(super) fn start_scroll_from_overlay(&mut self) -> Result<(), String> {
        if self.active_recording.is_some() {
            return Err("a screen recording is already in progress".to_owned());
        }
        if self.scroll_session.is_some() {
            self.cancel_scroll_session();
        }

        let Some((
            rect_logical,
            target_output,
            target_monitor_rect,
            target_scale,
            deck_offset,
            show_cursor,
            initial_crop,
            mon_img_dims,
        )) = self.overlay.as_ref().and_then(|ov| {
            let (mon_idx, rect) = ov.active_selection()?;
            if rect.is_empty() {
                return None;
            }
            let mon = ov.monitors.get(mon_idx)?;
            let mon_rect = MonitorRect::new(
                mon.display.rect.x,
                mon.display.rect.y,
                mon.logical_w as i32,
                mon.logical_h as i32,
            );
            let crop = mon.image.crop_logical(mon.logical_w, mon.logical_h, rect);
            Some((
                rect,
                mon.output.clone(),
                mon_rect,
                Some(mon.effective_scale()),
                ov.deck_offset(),
                ov.capture_show_cursor,
                crop,
                (mon.image.width, mon.image.height),
            ))
        })
        else {
            return Err("no active selection for scroll capture".to_owned());
        };

        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.close_overlay();
        let _ = self.conn.flush();

        let output_entries = self.collect_output_descriptors();
        let output_descs: Vec<OutputDescriptor> = output_entries.iter().map(|(_, d)| *d).collect();
        let monitor_rects: Vec<MonitorRect> = output_descs.iter().map(|d| d.rect).collect();
        let topology_key = monitor_topology_key(&monitor_rects);

        let had_token = self.session.has_restore_token_cursor(show_cursor);
        let backend = self
            .session
            .ensure_connected_cursor(show_cursor)
            .map_err(|e| format!("scroll ScreenCast connect failed: {e}"))?;
        let mut displays = backend
            .list_displays()
            .map_err(|e| format!("failed to list displays for scroll capture: {e}"))?;
        let display_rects: Vec<ScreenRect> = displays.iter().map(|d| d.rect).collect();
        let allow_reauth = self.reauth_attempted_topology.as_ref() != Some(&topology_key);
        if allow_reauth
            && monitor_rects.len() > 1
            && had_token
            && !captures_cover_monitors(&display_rects, &monitor_rects)
        {
            self.reauth_attempted_topology = Some(topology_key);
            displays = self
                .session
                .reauthorize_cursor(show_cursor)
                .map_err(|e| format!("scroll display re-authorization failed: {e}"))?;
        }
        if displays.is_empty() {
            return Err("no displays available for scroll capture".to_owned());
        }

        let target_output_idx = target_output
            .as_ref()
            .and_then(|out| output_entries.iter().position(|(o, _)| o == out));
        let target = resolve_recording_stream_target(
            &displays,
            &output_descs,
            target_output_idx,
            target_monitor_rect,
            rect_logical,
        )
        .ok_or_else(|| "failed to map scroll region onto PipeWire display stream".to_owned())?;

        let (stream_phys_w, stream_phys_h) = displays
            .iter()
            .find(|d| d.index == target.display_index)
            .filter(|d| d.pixel_width > 0 && d.pixel_height > 0)
            .map(|d| (d.pixel_width, d.pixel_height))
            .unwrap_or(mon_img_dims);

        let rec_region = RecordRegion::from_logical_rect(
            stream_phys_w,
            stream_phys_h,
            target.stream_logical_size.0,
            target.stream_logical_size.1,
            target.stream_rect,
            false,
        )
        .ok_or_else(|| "scroll capture region is outside display bounds".to_owned())?;
        let crop_phys = RectI::new(
            rec_region.x as i32,
            rec_region.y as i32,
            rec_region.width,
            rec_region.height,
        );

        let sub = self
            .session
            .subscribe_frames_unthrottled(target.display_index, show_cursor)
            .map_err(|e| format!("failed to subscribe to scroll frames: {e}"))?;

        let handle = ScrollHandle::start(sub, crop_phys, initial_crop)?;
        let initial_status = handle.status();

        let session_id = self.next_scroll_session_id;
        self.next_scroll_session_id += 1;

        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        let hud = match ScrollHud::new(
            session_id,
            rect_logical,
            target_monitor_rect,
            target_output.clone(),
            target_scale,
            deck_offset,
            initial_status,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        ) {
            Ok(hud) => hud,
            Err(err) => {
                handle.cancel();
                return Err(err);
            }
        };

        let timer_token = self
            .loop_handle
            .insert_source(
                Timer::from_duration(SCROLL_POLL_INTERVAL),
                move |_, _, state| state.on_scroll_poll_tick(session_id),
            )
            .ok();

        self.scroll_session = Some(ActiveScrollSession {
            session_id,
            handle,
            hud,
            timer_token,
            output: target_output,
            monitor_rect: target_monitor_rect,
            monitor_scale: target_scale,
            scroll_rect: rect_logical,
        });
        self.sync_tray();
        let _ = self.conn.flush();
        eprintln!(
            "scene: started scroll capture ({}×{} physical)",
            crop_phys.w, crop_phys.h
        );
        Ok(())
    }

    fn on_scroll_poll_tick(&mut self, session_id: u64) -> TimeoutAction {
        let Some(sess) = &mut self.scroll_session else {
            return TimeoutAction::Drop;
        };
        if sess.session_id != session_id {
            return TimeoutAction::Drop;
        }
        let status = sess.handle.status();
        sess.hud.update_status(status);
        TimeoutAction::ToDuration(SCROLL_POLL_INTERVAL)
    }

    /// Finalize the active scrolling capture session, push into history, and deliver directly.
    pub(super) fn finish_scroll_session(&mut self, delivery: CaptureDelivery, serial: Option<u32>) {
        let Some(mut sess) = self.scroll_session.take() else {
            return;
        };
        if let Some(tok) = sess.timer_token.take() {
            self.loop_handle.remove(tok);
        }
        sess.hud.destroy();
        let _ = self.conn.flush();

        let result = sess.handle.finish();
        self.sync_tray();

        let image = match result {
            Ok(img) => img,
            Err(err) => {
                diagnostics::report_error("长截图失败", &err);
                return;
            }
        };

        let scale = sess
            .monitor_scale
            .filter(|s| s.is_finite() && *s > 0.1)
            .unwrap_or(1.0);
        let logical_w = ((image.width as f64) / scale).round().max(1.0) as u32;
        let logical_h = ((image.height as f64) / scale).round().max(1.0) as u32;
        let label = format!("Scroll {}×{}", image.width, image.height);
        let empty_doc = AnnotationDoc::new();

        self.push_history(
            HistoryKind::Capture,
            label.clone(),
            image.clone(),
            &empty_doc,
            (logical_w, logical_h),
        );

        match delivery {
            CaptureDelivery::Pin => {
                let mon_w = sess.monitor_rect.width.max(320) as f32;
                let mon_h = sess.monitor_rect.height.max(240) as f32;
                let fit_zoom = ((mon_w * 0.80) / logical_w.max(1) as f32)
                    .min((mon_h * 0.80) / logical_h.max(1) as f32)
                    .min(1.0)
                    .clamp(0.15, 1.0);
                let disp_w = (logical_w as f32 * fit_zoom).round() as i32;
                let disp_h = (logical_h as f32 * fit_zoom).round() as i32;
                let x = sess
                    .scroll_rect
                    .x
                    .clamp(16, (sess.monitor_rect.width - disp_w - 16).max(16))
                    - PIN_SHADOW_PAD;
                let y = sess
                    .scroll_rect
                    .y
                    .clamp(16, (sess.monitor_rect.height - disp_h - 16).max(16))
                    - PIN_SHADOW_PAD;
                if let Err(err) = self.spawn_pin_exact(
                    label,
                    image,
                    empty_doc,
                    x as f64,
                    y as f64,
                    logical_w,
                    logical_h,
                    fit_zoom,
                    sess.output,
                    sess.monitor_scale,
                ) {
                    diagnostics::report_error("长截图贴图失败", &err);
                }
            }
            CaptureDelivery::Save(path) => {
                let explicit = (!path.as_os_str().is_empty()).then_some(path);
                match self.save_image_silent(&image, explicit) {
                    Ok(saved) => {
                        self.copy_image_to_clipboard(&image, serial);
                        notify_scroll_saved(&saved);
                    }
                    Err(err) => {
                        diagnostics::report_error("长截图保存失败", &err);
                    }
                }
            }
            CaptureDelivery::Copy
            | CaptureDelivery::Interactive
            | CaptureDelivery::Scroll
            | CaptureDelivery::Ocr
            | CaptureDelivery::Qr
            | CaptureDelivery::Record(_) => {
                let (w, h) = (image.width, image.height);
                self.copy_image_to_clipboard(&image, serial);
                diagnostics::notify_desktop("长截图已复制", &format!("{w}×{h} px"), "camera-photo");
            }
        }
    }

    /// Cancel the active scrolling capture session cleanly and tear down its HUD.
    pub(super) fn cancel_scroll_session(&mut self) {
        let Some(mut sess) = self.scroll_session.take() else {
            return;
        };
        if let Some(tok) = sess.timer_token.take() {
            self.loop_handle.remove(tok);
        }
        sess.hud.destroy();
        sess.handle.cancel();
        self.sync_tray();
        let _ = self.conn.flush();
    }

    /// Dispatch Wayland pointer events targeted at the active [`ScrollHud`] surface.
    pub(super) fn handle_scroll_hud_pointer(&mut self, event: &PointerEvent, is_leave: bool) {
        let surface = &event.surface;
        let mut action = ScrollHudAction::None;
        let mut press_serial = None;
        if let Some(sess) = &mut self.scroll_session {
            match event.kind {
                PointerEventKind::Enter { .. } => sess.hud.on_pointer_enter(event.position),
                PointerEventKind::Leave { .. } => sess.hud.on_pointer_leave(),
                PointerEventKind::Motion { .. } => sess.hud.on_pointer_motion(event.position),
                PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                    action = sess.hud.on_left_press(event.position);
                    press_serial = Some(serial);
                }
                PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                    action = sess.hud.on_left_release(event.position);
                }
                _ => {}
            }
        }
        match action {
            ScrollHudAction::None => {}
            ScrollHudAction::Pin => {
                self.finish_scroll_session(CaptureDelivery::Pin, press_serial);
                return;
            }
            ScrollHudAction::Save => {
                self.finish_scroll_session(CaptureDelivery::Save(PathBuf::new()), press_serial);
                return;
            }
            ScrollHudAction::Copy => {
                self.finish_scroll_session(CaptureDelivery::Copy, press_serial);
                return;
            }
            ScrollHudAction::Cancel => {
                self.cancel_scroll_session();
                return;
            }
            ScrollHudAction::SyncInputRegion => {
                if let Some(sess) = &self.scroll_session {
                    sess.hud.apply_input_region(&self.compositor_state);
                    let _ = self.conn.flush();
                }
            }
        }
        if !is_leave {
            self.refresh_cursor_shape_for(surface, event.position);
        }
    }

    /// Start a 1-second-per-tick pre-scroll countdown on the active overlay's accent CTA.
    pub(super) fn start_scroll_countdown(&mut self, delay_secs: u8) {
        let Some(session_id) = self.overlay.as_ref().map(|ov| ov.session_id) else {
            return;
        };
        if delay_secs == 0 {
            if let Err(err) = self.start_scroll_from_overlay() {
                diagnostics::report_error("无法开始长截图", &err);
            }
            return;
        }

        let token = self.next_scroll_countdown_token;
        self.next_scroll_countdown_token += 1;
        self.active_scroll_countdown = Some((token, session_id));
        if let Some(ov) = &mut self.overlay {
            ov.scroll_countdown_remaining = Some(delay_secs);
            ov.mark_all_dirty();
        }

        let _ = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_secs(1)),
            move |_, _, state| state.on_scroll_countdown_tick(token, session_id),
        );
    }

    fn on_scroll_countdown_tick(&mut self, token: u64, session_id: u64) -> TimeoutAction {
        if self.active_scroll_countdown != Some((token, session_id)) {
            return TimeoutAction::Drop;
        }
        let next_rem = self.overlay.as_mut().and_then(|ov| {
            if ov.session_id != session_id {
                return None;
            }
            let rem = ov.scroll_countdown_remaining?;
            if rem > 1 {
                ov.scroll_countdown_remaining = Some(rem - 1);
                ov.mark_all_dirty();
                Some(rem - 1)
            } else {
                ov.scroll_countdown_remaining = None;
                Some(0)
            }
        });
        match next_rem {
            Some(rem) if rem > 0 => {
                self.redraw_dirty_surfaces();
                let _ = self.conn.flush();
                TimeoutAction::ToDuration(Duration::from_secs(1))
            }
            Some(_) => {
                self.active_scroll_countdown = None;
                if let Err(err) = self.start_scroll_from_overlay() {
                    diagnostics::report_error("无法开始长截图", &err);
                }
                TimeoutAction::Drop
            }
            None => {
                self.active_scroll_countdown = None;
                TimeoutAction::Drop
            }
        }
    }

    /// Cancel an active pre-scroll countdown cleanly without starting scrolling capture.
    pub(super) fn cancel_scroll_countdown(&mut self) {
        self.active_scroll_countdown = None;
        if let Some(ov) = &mut self.overlay
            && ov.scroll_countdown_remaining.take().is_some()
        {
            ov.mark_all_dirty();
        }
    }
}

fn notify_scroll_saved(path: &Path) {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("scroll.png");
    let body = format!("{filename}（已复制到剪贴板）");
    diagnostics::notify_desktop("长截图已保存", &body, "camera-photo");
}
