//! Screen capture and standalone annotate workflows.

use std::fs;
use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use serde_json::json;
use skypath_core::{DisplayInfo, ScreenRect};
use smithay_client_toolkit::shell::wlr_layer::KeyboardInteractivity;
use wayland_client::protocol::wl_output;

use crate::{
    action::Action,
    annotate::{self, AnnotationDoc, AnnotationStyle},
    diagnostics,
    geometry::{MonitorRect, RectI},
    history::HistoryKind,
    image_io::RgbaImage,
    protocol::{AnnotateSource, CaptureCommand, CaptureDelivery, CaptureMode, base64_decode},
};

struct PendingDelayRecapture {
    token: u64,
    delivery: CaptureDelivery,
    selection: Option<(usize, RectI)>,
    doc: AnnotationDoc,
    style: AnnotationStyle,
    recent_fonts: Vec<String>,
    show_cursor: bool,
    delay_secs: u8,
    annotate_open: bool,
    photo_annotate_pref: bool,
    deck_offset: (f32, f32),
    toolbar_offset: (f32, f32),
}

use super::{
    DaemonState,
    multi_monitor::{
        OutputDescriptor, PreparedDisplay, best_display_for_rect, monitor_topology_key,
        prepare_display_slices,
    },
    overlay::{CaptureOverlay, OverlayMonitor},
    pin::PIN_SHADOW_PAD,
};

/// Return `true` when a frame sliced from a combined workspace stream is significantly below
/// a HiDPI display's expected physical pixel dimensions (`scale_factor > 1.05` and either axis
/// `< 90%` of expected physical size).
pub fn is_low_res_combined_stream(
    captured_w: u32,
    captured_h: u32,
    expected_phys_w: u32,
    expected_phys_h: u32,
    scale_factor: f64,
) -> bool {
    if !scale_factor.is_finite() || scale_factor <= 1.05 {
        return false;
    }
    if expected_phys_w == 0 || expected_phys_h == 0 {
        return false;
    }
    u64::from(captured_w) * 10 < u64::from(expected_phys_w) * 9
        || u64::from(captured_h) * 10 < u64::from(expected_phys_h) * 9
}

impl DaemonState {
    // ── Capture & Standalone Annotate workflows ──────────────────────────────

    pub(super) fn reauthorize_displays(&mut self) -> Result<usize, String> {
        self.pending_delay_recapture_token = None;
        self.cancel_scroll_session();
        self.close_overlay();
        self.reauth_attempted_topology = None;
        self.low_res_stream_notified = false;
        self.session.reset_all(true);
        match self.session.reauthorize() {
            Ok(displays) => {
                let count = displays.len();
                eprintln!("scene: re-authorized ScreenCast session ({count} display stream(s))");
                Ok(count)
            }
            Err(err) => {
                self.session.reset_all(false);
                Err(format!("re-authorization failed: {err}"))
            }
        }
    }

    pub(super) fn start_capture(
        &mut self,
        cmd: CaptureCommand,
        serial: Option<u32>,
    ) -> Result<serde_json::Value, String> {
        if cmd.delay_secs > 0 {
            let delay = cmd.delay_secs;
            let delayed_cmd = CaptureCommand {
                delay_secs: 0,
                ..cmd
            };
            let _ = self.loop_handle.insert_source(
                Timer::from_duration(Duration::from_secs(delay)),
                move |_, _, state| {
                    if let Err(err) = state.execute_capture(delayed_cmd.clone(), None) {
                        diagnostics::report_error("延时截屏失败", &err);
                    }
                    TimeoutAction::Drop
                },
            );
            return Ok(json!({ "scheduled": true, "delay_secs": delay }));
        }
        self.execute_capture(cmd, serial)
    }

    pub(super) fn execute_capture(
        &mut self,
        cmd: CaptureCommand,
        serial: Option<u32>,
    ) -> Result<serde_json::Value, String> {
        self.pending_delay_recapture_token = None;
        self.cancel_scroll_session();
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.close_overlay();

        self.initial_outputs_seen = true;
        let show_cursor = cmd.show_cursor.unwrap_or(self.capture_show_cursor);
        let (prepared, total_outputs, was_sliced) = self.capture_prepared_displays(show_cursor)?;

        let visible_windows = self.session.list_windows();
        let window_rects: Vec<ScreenRect> =
            visible_windows.iter().filter_map(|w| w.bounds).collect();

        if !matches!(
            cmd.delivery,
            CaptureDelivery::Interactive
                | CaptureDelivery::Record(_)
                | CaptureDelivery::Scroll
                | CaptureDelivery::Ocr
                | CaptureDelivery::Qr
        ) && cmd.mode != CaptureMode::Region
        {
            return match cmd.mode {
                CaptureMode::Screen => {
                    let cap = prepared
                        .iter()
                        .find(|c| c.display.primary)
                        .or_else(|| prepared.first())
                        .ok_or_else(|| "no displays captured".to_owned())?;
                    let rect = RectI::new(0, 0, cap.display.rect.width, cap.display.rect.height);
                    self.deliver_direct(
                        cap.image.clone(),
                        rect,
                        cap.output.clone(),
                        &cap.display,
                        cmd.delivery,
                        serial,
                    )
                }
                CaptureMode::Window => {
                    let target_win = visible_windows
                        .iter()
                        .find(|w| w.focused && w.bounds.is_some())
                        .or_else(|| visible_windows.iter().find(|w| w.bounds.is_some()));

                    if let Some(win) = target_win
                        && let Some(bounds) = win.bounds
                        && let Some((_, cap, local_rect)) = best_display_for_rect(&prepared, bounds)
                    {
                        let cropped = cap
                            .image
                            .crop_logical(
                                cap.display.rect.width,
                                cap.display.rect.height,
                                local_rect,
                            )
                            .unwrap_or_else(|| cap.image.clone());
                        return self.deliver_direct(
                            cropped,
                            local_rect,
                            cap.output.clone(),
                            &cap.display,
                            cmd.delivery,
                            serial,
                        );
                    }
                    let cap = prepared
                        .iter()
                        .find(|c| c.display.primary)
                        .or_else(|| prepared.first())
                        .ok_or_else(|| "no displays captured".to_owned())?;
                    let rect = RectI::new(0, 0, cap.display.rect.width, cap.display.rect.height);
                    self.deliver_direct(
                        cap.image.clone(),
                        rect,
                        cap.output.clone(),
                        &cap.display,
                        cmd.delivery,
                        serial,
                    )
                }
                CaptureMode::Region => unreachable!(),
            };
        }

        let session_id = self.next_overlay_session_id;
        self.next_overlay_session_id += 1;

        let initial_selection = match cmd.mode {
            CaptureMode::Screen => {
                let primary_idx = prepared.iter().position(|c| c.display.primary).unwrap_or(0);
                prepared.get(primary_idx).map(|c| {
                    (
                        primary_idx,
                        RectI::new(0, 0, c.display.rect.width, c.display.rect.height),
                    )
                })
            }
            CaptureMode::Window => visible_windows
                .iter()
                .find(|w| w.focused && w.bounds.is_some())
                .or_else(|| visible_windows.iter().find(|w| w.bounds.is_some()))
                .and_then(|w| w.bounds)
                .and_then(|bounds| best_display_for_rect(&prepared, bounds))
                .map(|(idx, _, rect)| (idx, rect)),
            CaptureMode::Region => None,
        };

        let active_monitor_idx = initial_selection
            .map(|(idx, _)| idx)
            .unwrap_or(0)
            .min(prepared.len().saturating_sub(1));

        let (monitors, summary_parts) =
            self.build_overlay_monitors(session_id, prepared, active_monitor_idx)?;

        if total_outputs > 1 {
            if monitors.len() < total_outputs {
                eprintln!(
                    "scene: warning: overlay opened across {}/{} displays [{}] (run `scene reauth` or tray \"重新选择截屏显示器\" to include all displays)",
                    monitors.len(),
                    total_outputs,
                    summary_parts.join(", "),
                );
            } else {
                let mode_note = if was_sliced {
                    " (sliced from combined workspace stream)"
                } else {
                    ""
                };
                eprintln!(
                    "scene: overlay opened across {}/{} displays [{}]{mode_note}",
                    monitors.len(),
                    total_outputs,
                    summary_parts.join(", "),
                );
            }
        }

        self.overlay = Some(CaptureOverlay::new(
            session_id,
            cmd.delivery,
            monitors,
            window_rects,
            initial_selection,
            self.persisted_style.style.clone(),
            self.persisted_style.recent_fonts.clone(),
            &self.app_config.record,
            show_cursor,
            self.app_config.ocr.auto_detect_qr,
        ));
        let _ = self.conn.flush();
        Ok(json!({ "overlay_active": true }))
    }

    fn warn_if_low_res_combined_stream(&mut self, prepared: &[PreparedDisplay]) {
        let mut detected_low_res = false;
        for cap in prepared {
            let scale = cap.display.scale;
            let expected_w = (f64::from(cap.display.rect.width) * scale).round().max(0.0) as u32;
            let expected_h = (f64::from(cap.display.rect.height) * scale)
                .round()
                .max(0.0) as u32;
            if is_low_res_combined_stream(
                cap.image.width,
                cap.image.height,
                expected_w,
                expected_h,
                scale,
            ) {
                detected_low_res = true;
                diagnostics::log_warning(
                    "低分辨率合并桌面流",
                    &format!(
                        "显示器 #{} 实际捕获 {}x{}，预期物理分辨率 {}x{}（缩放 {:.2}x）；建议运行 `scene reauth` 单独勾选各显示器以获得清晰 HiDPI 画质",
                        cap.display.index,
                        cap.image.width,
                        cap.image.height,
                        expected_w,
                        expected_h,
                        scale,
                    ),
                );
            }
        }
        if detected_low_res && !self.low_res_stream_notified {
            self.low_res_stream_notified = true;
            diagnostics::notify_desktop(
                "Scene · 检测到低分辨率合并桌面流",
                "当前截屏流来自低分辨率合并工作区，HiDPI 画面可能模糊。建议运行 `scene reauth`（或托盘菜单“重新选择截屏显示器”）并单独勾选各显示器以获得清晰输出。",
                "dialog-warning",
            );
        }
    }

    /// Option-A delayed recapture: save current selection, annotations, and panel offsets, close
    /// the overlay unobstructed for `delay_secs`, then recapture all displays and restore state.
    pub(super) fn schedule_delay_recapture(&mut self, delay_secs: u8) {
        if delay_secs == 0 {
            return;
        }
        let Some(snap) = self.overlay.as_mut().and_then(|ov| {
            if ov.standalone {
                return None;
            }
            let _ = ov.editor.commit_text_session();
            let _ = ov.editor.close_font_picker();
            let token = self.next_delay_recapture_token;
            self.next_delay_recapture_token += 1;
            Some(PendingDelayRecapture {
                token,
                delivery: ov.delivery.clone(),
                selection: ov.active_selection(),
                doc: ov.editor.doc.clone(),
                style: ov.editor.style.clone(),
                recent_fonts: ov.editor.recent_fonts.clone(),
                show_cursor: ov.capture_show_cursor,
                delay_secs,
                annotate_open: ov.annotate_open,
                photo_annotate_pref: ov.photo_annotate_pref,
                deck_offset: ov.deck_offset(),
                toolbar_offset: ov.toolbar_offset(),
            })
        }) else {
            return;
        };

        let token = snap.token;
        self.pending_delay_recapture_token = Some(token);
        self.close_overlay();
        diagnostics::notify_desktop(
            "Scene · 延时重截",
            &format!("{delay_secs} 秒后将重新截取当前画面"),
            "camera-photo",
        );

        let mut snap_opt = Some(snap);
        let _ = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_secs(u64::from(delay_secs))),
            move |_, _, state| {
                if state.pending_delay_recapture_token == Some(token) {
                    state.pending_delay_recapture_token = None;
                    if let Some(snap) = snap_opt.take()
                        && let Err(err) = state.execute_delayed_recapture(snap)
                    {
                        diagnostics::report_error("延时重截失败", &err);
                    }
                }
                TimeoutAction::Drop
            },
        );
    }

    fn capture_prepared_displays(
        &mut self,
        show_cursor: bool,
    ) -> Result<(Vec<PreparedDisplay>, usize, bool), String> {
        let output_entries = self.collect_output_descriptors();
        let output_descs: Vec<OutputDescriptor> = output_entries.iter().map(|(_, d)| *d).collect();
        let monitor_rects: Vec<MonitorRect> = output_descs.iter().map(|d| d.rect).collect();
        let topology_key = monitor_topology_key(&monitor_rects);
        let allow_reauth = self.reauth_attempted_topology.as_ref() != Some(&topology_key);

        let (captures, reauthed) = self
            .session
            .capture_all_displays_with_cursor(&monitor_rects, allow_reauth, show_cursor)
            .map_err(|e| format!("screen capture failed: {e}"))?;
        if reauthed {
            self.reauth_attempted_topology = Some(topology_key);
        }

        let raw_displays: Vec<(DisplayInfo, RgbaImage)> = captures
            .into_iter()
            .map(|cap| {
                let img = RgbaImage::from_raw_frame(&cap.frame);
                (cap.display, img)
            })
            .collect();
        let (slices, was_sliced) = prepare_display_slices(raw_displays, &output_descs);
        let prepared: Vec<PreparedDisplay> = slices
            .into_iter()
            .map(|slice| PreparedDisplay {
                display: slice.display,
                output: slice
                    .output_index
                    .and_then(|i| output_entries.get(i).map(|(o, _)| o.clone())),
                image: slice.image,
            })
            .collect();
        if was_sliced {
            self.warn_if_low_res_combined_stream(&prepared);
        }
        Ok((prepared, output_entries.len(), was_sliced))
    }

    fn build_overlay_monitors(
        &self,
        session_id: u64,
        prepared: Vec<PreparedDisplay>,
        active_monitor_idx: usize,
    ) -> Result<(Vec<OverlayMonitor>, Vec<String>), String> {
        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        let mut summary_parts = Vec::with_capacity(prepared.len());
        let mut monitors = Vec::with_capacity(prepared.len());
        for (idx, cap) in prepared.into_iter().enumerate() {
            summary_parts.push(format!(
                "{}x{}@{},{}",
                cap.display.rect.width,
                cap.display.rect.height,
                cap.display.rect.x,
                cap.display.rect.y
            ));
            let interactivity = if idx == active_monitor_idx {
                KeyboardInteractivity::Exclusive
            } else {
                KeyboardInteractivity::OnDemand
            };
            monitors.push(OverlayMonitor::new(
                session_id,
                idx,
                cap.display,
                cap.output,
                cap.image,
                false,
                interactivity,
                &self.compositor_state,
                &self.layer_shell,
                &self.shm,
                viewporter.as_ref(),
                frac_mgr.as_ref(),
                &self.qh,
            )?);
        }
        Ok((monitors, summary_parts))
    }

    fn execute_delayed_recapture(&mut self, snap: PendingDelayRecapture) -> Result<(), String> {
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.close_overlay();

        self.initial_outputs_seen = true;
        let (prepared, _, _) = self.capture_prepared_displays(snap.show_cursor)?;
        let visible_windows = self.session.list_windows();
        let window_rects: Vec<ScreenRect> =
            visible_windows.iter().filter_map(|w| w.bounds).collect();

        let restored_selection = snap.selection.and_then(|(idx, rect)| {
            let cap = prepared.get(idx)?;
            let bounds = RectI::new(0, 0, cap.display.rect.width, cap.display.rect.height);
            let clamped = rect.intersection(bounds)?;
            (!clamped.is_empty()).then_some((idx, clamped))
        });
        let active_monitor_idx = restored_selection
            .map(|(idx, _)| idx)
            .unwrap_or(0)
            .min(prepared.len().saturating_sub(1));

        let session_id = self.next_overlay_session_id;
        self.next_overlay_session_id += 1;
        let (monitors, _) =
            self.build_overlay_monitors(session_id, prepared, active_monitor_idx)?;

        let mut ov = CaptureOverlay::new(
            session_id,
            snap.delivery,
            monitors,
            window_rects,
            restored_selection,
            snap.style,
            snap.recent_fonts,
            &self.app_config.record,
            snap.show_cursor,
            self.app_config.ocr.auto_detect_qr,
        );
        ov.editor.doc = snap.doc;
        ov.delay_popover.set_delay(snap.delay_secs);
        ov.annotate_open = snap.annotate_open;
        ov.photo_annotate_pref = snap.photo_annotate_pref;
        ov.restore_panel_offsets(snap.deck_offset, snap.toolbar_offset);
        self.overlay = Some(ov);
        let _ = self.conn.flush();
        Ok(())
    }

    pub(super) fn start_annotate(
        &mut self,
        source: AnnotateSource,
        delivery: CaptureDelivery,
    ) -> Result<serde_json::Value, String> {
        self.pending_delay_recapture_token = None;
        self.cancel_scroll_session();
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.close_overlay();

        let (image, initial_doc, preferred_logical, label) = match source {
            AnnotateSource::File(path) => {
                let bytes = fs::read(&path)
                    .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
                let img = RgbaImage::decode_png(&bytes)
                    .map_err(|e| format!("failed to decode PNG {}: {e}", path.display()))?;
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("image.png");
                (img, AnnotationDoc::new(), None, format!("Annotate {name}"))
            }
            AnnotateSource::PngBase64(b64) => {
                let bytes =
                    base64_decode(&b64).map_err(|e| format!("invalid base64 PNG payload: {e}"))?;
                let img = RgbaImage::decode_png(&bytes)
                    .map_err(|e| format!("failed to decode piped PNG: {e}"))?;
                (img, AnnotationDoc::new(), None, "Annotate stdin".to_owned())
            }
            AnnotateSource::History(id) => {
                let entry = self
                    .history
                    .get(id)
                    .ok_or_else(|| format!("history entry #{id} not found"))?;
                let image = entry
                    .decode_image()
                    .map_err(|e| format!("failed to decode history entry #{id}: {e}"))?;
                let doc = entry
                    .annotations_json
                    .as_deref()
                    .and_then(|s| AnnotationDoc::from_json(s).ok())
                    .unwrap_or_default();
                let logical = self.history_logical_sizes.get(&id).copied();
                (image, doc, logical, entry.label.clone())
            }
        };

        let monitors = self.collect_monitors();
        let (output, mon_rect, mon_scale) = monitors
            .first()
            .map(|(o, r, s)| (Some(o.clone()), *r, *s))
            .unwrap_or((None, MonitorRect::new(0, 0, 1920, 1080), Some(1.0)));

        let mon_w = mon_rect.width.max(320) as u32;
        let mon_h = mon_rect.height.max(240) as u32;
        let max_w = ((mon_w as f32) * 0.84).max(240.0);
        let max_h = (((mon_h as f32) - 140.0).max(180.0) * 0.88).max(180.0);

        let (disp_w, disp_h) = if let Some((lw, lh)) = preferred_logical
            && !initial_doc.is_empty()
            && (lw as f32) <= max_w
            && (lh as f32) <= max_h
        {
            (lw.max(1), lh.max(1))
        } else {
            let base_w = preferred_logical.map_or(image.width, |(w, _)| w).max(1) as f32;
            let base_h = preferred_logical.map_or(image.height, |(_, h)| h).max(1) as f32;
            let fit = (max_w / base_w).min(max_h / base_h).min(1.0);
            (
                (base_w * fit).round().max(1.0) as u32,
                (base_h * fit).round().max(1.0) as u32,
            )
        };

        let cx = ((mon_w as i32 - disp_w as i32) / 2).max(16);
        let cy = (((mon_h as i32 - 96) - disp_h as i32) / 2).max(36);
        let canvas_rect = RectI::new(cx, cy, disp_w, disp_h);

        let eff_scale = mon_scale.unwrap_or(1.0);
        let display = DisplayInfo {
            index: 0,
            rect: ScreenRect {
                x: mon_rect.x,
                y: mon_rect.y,
                width: mon_w,
                height: mon_h,
            },
            pixel_width: ((mon_w as f64) * eff_scale).round().max(1.0) as u32,
            pixel_height: ((mon_h as f64) * eff_scale).round().max(1.0) as u32,
            scale: eff_scale,
            primary: true,
        };

        let session_id = self.next_overlay_session_id;
        self.next_overlay_session_id += 1;

        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        let mon = OverlayMonitor::new(
            session_id,
            0,
            display,
            output,
            image,
            true,
            KeyboardInteractivity::Exclusive,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        )?;

        self.overlay = Some(CaptureOverlay::new_standalone(
            session_id,
            delivery,
            mon,
            canvas_rect,
            initial_doc,
            self.persisted_style.style.clone(),
            self.persisted_style.recent_fonts.clone(),
            label,
        ));
        let _ = self.conn.flush();
        Ok(json!({ "overlay_active": true, "mode": "annotate" }))
    }

    pub(super) fn deliver_direct(
        &mut self,
        image: RgbaImage,
        logical_rect: RectI,
        output: Option<wl_output::WlOutput>,
        display: &DisplayInfo,
        delivery: CaptureDelivery,
        serial: Option<u32>,
    ) -> Result<serde_json::Value, String> {
        let label = format!("Capture {}×{}", image.width, image.height);
        let empty_doc = AnnotationDoc::new();
        match delivery {
            CaptureDelivery::Copy => {
                self.copy_image_to_clipboard(&image, serial);
                let (w, h) = (image.width, image.height);
                self.push_history(
                    HistoryKind::Capture,
                    label,
                    image,
                    &empty_doc,
                    (logical_rect.w, logical_rect.h),
                );
                Ok(json!({ "delivered": "copy", "width": w, "height": h }))
            }
            CaptureDelivery::Pin => {
                let scale = if display.scale.is_finite() && display.scale > 0.1 {
                    Some(display.scale)
                } else {
                    None
                };
                let pin_id = self.spawn_pin_exact(
                    label,
                    image,
                    empty_doc,
                    (logical_rect.x - PIN_SHADOW_PAD) as f64,
                    (logical_rect.y - PIN_SHADOW_PAD) as f64,
                    logical_rect.w,
                    logical_rect.h,
                    1.0,
                    output,
                    scale,
                )?;
                Ok(json!({ "delivered": "pin", "pin_id": pin_id }))
            }
            CaptureDelivery::Save(path) => {
                let saved = self.save_image_silent(&image, Some(path))?;
                self.push_history(
                    HistoryKind::Capture,
                    label,
                    image,
                    &empty_doc,
                    (logical_rect.w, logical_rect.h),
                );
                Ok(json!({ "delivered": "save", "path": saved }))
            }
            CaptureDelivery::Interactive
            | CaptureDelivery::Record(_)
            | CaptureDelivery::Scroll
            | CaptureDelivery::Ocr
            | CaptureDelivery::Qr => Ok(json!({ "ok": true })),
        }
    }

    pub(super) fn deliver_overlay_selection(&mut self, serial: Option<u32>) {
        if let Some((delay_secs, counting_down)) = self.overlay.as_ref().and_then(|ov| {
            (ov.is_scroll_mode() || matches!(ov.delivery, CaptureDelivery::Scroll)).then(|| {
                (
                    ov.delay_popover.delay_secs,
                    ov.scroll_countdown_remaining.is_some(),
                )
            })
        }) {
            if !counting_down {
                if delay_secs > 0 {
                    self.start_scroll_countdown(delay_secs);
                } else if let Err(err) = self.start_scroll_from_overlay() {
                    diagnostics::report_error("无法开始长截图", &err);
                }
            }
            return;
        }
        if let Some((opts, delay_secs, counting_down)) = self.overlay.as_ref().and_then(|ov| {
            (ov.is_record_mode() || matches!(ov.delivery, CaptureDelivery::Record(_))).then(|| {
                (
                    ov.current_record_options(),
                    ov.delay_popover.delay_secs,
                    ov.record_countdown_remaining.is_some(),
                )
            })
        }) {
            if counting_down {
                return;
            }
            if delay_secs > 0 {
                self.start_record_countdown(delay_secs);
                return;
            }
            if let Err(err) = self.start_recording_from_overlay(opts) {
                eprintln!("scene: {err}");
            }
            return;
        }
        let Some(delivery) = self.overlay.as_ref().map(|ov| ov.delivery.clone()) else {
            return;
        };
        match delivery {
            CaptureDelivery::Interactive | CaptureDelivery::Copy => {
                self.dispatch_action(Action::OverlayCopy, serial);
            }
            CaptureDelivery::Pin => {
                self.dispatch_action(Action::OverlayPin, serial);
            }
            CaptureDelivery::Record(opts) => {
                if let Err(err) = self.start_recording_from_overlay(opts) {
                    eprintln!("scene: {err}");
                }
            }
            CaptureDelivery::Scroll => {
                if let Err(err) = self.start_scroll_from_overlay() {
                    diagnostics::report_error("无法开始长截图", &err);
                }
            }
            CaptureDelivery::Ocr => self.trigger_overlay_ocr(serial),
            CaptureDelivery::Qr => self.trigger_overlay_qr(serial),
            CaptureDelivery::Save(path) => {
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
                    if let Err(err) = self.save_image_silent(&rendered, Some(path)) {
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
        }
    }
}
