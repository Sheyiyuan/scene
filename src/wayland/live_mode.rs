//! Live Playback Mode (Scheme A: Play / Pause) state machine and overlay pointer outcome dispatch.

use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use skypath_core::DisplayInfo;
use smithay_client_toolkit::{
    compositor::Region,
    shell::{
        WaylandSurface,
        wlr_layer::{KeyboardInteractivity, Layer, LayerSurface, SurfaceKind},
    },
};
use wayland_client::Proxy;
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::ChangeCause;

use crate::{diagnostics, geometry::MonitorRect, image_io::RgbaImage};

use super::{
    ActiveTextTarget, DaemonState, LiveFreezeAction,
    multi_monitor::{OutputDescriptor, prepare_display_slices},
    overlay::OverlayPointerOutcome,
};

/// Update a layer surface's `zwlr_layer_shell_v1` layer when the bound global supports v2+.
pub(super) fn set_layer_if_supported(layer_surf: &LayerSurface, target: Layer) {
    match layer_surf.kind() {
        SurfaceKind::Wlr(wlr) if wlr.version() >= 2 => {
            layer_surf.set_layer(target);
        }
        _ => {}
    }
}

impl DaemonState {
    // ── Live Playback Mode (Scheme A: Play / Pause) ──────────────────────────

    pub(super) fn sync_overlay_live_input_regions(&mut self) {
        let Some(ov) = &mut self.overlay else {
            return;
        };
        if ov.live_mode {
            let sel = ov.active_selection();
            let dragging_toolbar = ov.is_toolbar_dragging();
            for (idx, mon) in ov.monitors.iter().enumerate() {
                // Live Mode has no text input / IME, so elevate to Layer::Overlay to stay above
                // fullscreen and keep-above windows when focus moves to underlying applications.
                set_layer_if_supported(&mon.layer, Layer::Overlay);
                mon.layer
                    .set_keyboard_interactivity(KeyboardInteractivity::None);
                let wl_surf = mon.layer.wl_surface();
                match sel {
                    Some((sel_mon, rect)) if idx == sel_mon => {
                        if dragging_toolbar {
                            // Full-surface input while actively dragging so fast pointer motion
                            // never leaves the capsule and drops the drag.
                            wl_surf.set_input_region(None);
                        } else if let Ok(region) = Region::new(&self.compositor_state) {
                            let layout = ov.toolbar_layout(idx, rect);
                            let (px, py, pw, ph) = layout.primary_rect();
                            let pad = 4.0_f32;
                            let rx = (px - pad).floor().max(0.0) as i32;
                            let ry = (py - pad).floor().max(0.0) as i32;
                            let rw = (pw + pad * 2.0).ceil().max(1.0) as i32;
                            let rh = (ph + pad * 2.0).ceil().max(1.0) as i32;
                            region.add(rx, ry, rw, rh);
                            wl_surf.set_input_region(Some(region.wl_region()));
                        }
                    }
                    _ => {
                        // Empty input region on sibling monitors -> 100% click-through.
                        if let Ok(region) = Region::new(&self.compositor_state) {
                            wl_surf.set_input_region(Some(region.wl_region()));
                        }
                    }
                }
                mon.layer.commit();
            }
        } else {
            let sel_mon = ov
                .selected_monitor_idx()
                .or(ov.focused_monitor)
                .unwrap_or(0)
                .min(ov.monitors.len().saturating_sub(1));
            for (idx, mon) in ov.monitors.iter().enumerate() {
                // Return to Layer::Top in frozen edit mode so Fcitx5 IME popups stay on top.
                set_layer_if_supported(&mon.layer, Layer::Top);
                let interactivity = if idx == sel_mon {
                    KeyboardInteractivity::Exclusive
                } else {
                    KeyboardInteractivity::OnDemand
                };
                mon.layer.set_keyboard_interactivity(interactivity);
                mon.layer.wl_surface().set_input_region(None);
                mon.layer.commit();
            }
            ov.focused_monitor = Some(sel_mon);
        }
        let _ = self.conn.flush();
    }

    pub(super) fn enter_overlay_live_mode(&mut self) {
        let can_enter = self.overlay.as_ref().is_some_and(|ov| {
            !ov.standalone
                && !ov.live_mode
                && !ov.capturing_live_frame
                && ov.selected_monitor_idx().is_some()
        });
        if !can_enter {
            return;
        }
        if let Some(ov) = &mut self.overlay {
            let _ = ov.editor.commit_text_session();
            let _ = ov.editor.close_font_picker();
            ov.editor.color_picker_open = false;
            let _ = ov.editor.cancel_eyedropper();
            ov.editor.draft = None;
            ov.editor.active_tool = None;
            ov.editor.selected_item = None;
            ov.deck_mode = super::toolbar::DeckMode::Photo;
            ov.close_deck_popovers();
            ov.record_countdown_remaining = None;
            ov.scroll_countdown_remaining = None;
            ov.annotate_open = false;
            ov.live_mode = true;
            ov.hovered_toolbar = None;
        }
        self.active_record_countdown = None;
        self.active_scroll_countdown = None;
        self.disable_ime();
        self.sync_overlay_live_input_regions();
        if let Some(ov) = &mut self.overlay {
            ov.mark_all_dirty();
        }
        self.refresh_cursor_at_last_pointer();
    }

    pub(super) fn begin_live_freeze(&mut self, next: LiveFreezeAction) {
        let Some(session_id) = self
            .overlay
            .as_ref()
            .and_then(|ov| (ov.live_mode && !ov.capturing_live_frame).then_some(ov.session_id))
        else {
            return;
        };
        if let Some(ov) = &mut self.overlay {
            ov.capturing_live_frame = true;
            ov.hovered_toolbar = None;
            ov.force_draw_transparent_all(&self.qh);
        }
        let _ = self.conn.flush();

        let _ = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(65)),
            move |_, _, state| {
                state.finish_live_freeze(session_id, next);
                TimeoutAction::Drop
            },
        );
    }

    pub(super) fn finish_live_freeze(&mut self, expected_session_id: u64, next: LiveFreezeAction) {
        let still_waiting = self
            .overlay
            .as_ref()
            .is_some_and(|ov| ov.session_id == expected_session_id && ov.capturing_live_frame);
        if !still_waiting {
            return;
        }

        let output_entries = self.collect_output_descriptors();
        let output_descs: Vec<OutputDescriptor> = output_entries.iter().map(|(_, d)| *d).collect();
        let monitor_rects: Vec<MonitorRect> = output_descs.iter().map(|d| d.rect).collect();

        let show_cursor = self
            .overlay
            .as_ref()
            .map_or(self.capture_show_cursor, |ov| ov.capture_show_cursor);
        let captures =
            match self
                .session
                .capture_all_displays_with_cursor(&monitor_rects, false, show_cursor)
            {
                Ok((caps, _)) => caps,
                Err(err) => {
                    eprintln!("scene: live frame capture failed: {err}");
                    if let Some(ov) = &mut self.overlay
                        && ov.session_id == expected_session_id
                    {
                        ov.capturing_live_frame = false;
                        ov.live_mode = false;
                        ov.mark_all_dirty();
                    }
                    self.sync_overlay_live_input_regions();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
            };

        let raw_displays: Vec<(DisplayInfo, RgbaImage)> = captures
            .into_iter()
            .map(|cap| {
                let img = RgbaImage::from_raw_frame(&cap.frame);
                (cap.display, img)
            })
            .collect();
        let (slices, _) = prepare_display_slices(raw_displays, &output_descs);

        if let Some(ov) = &mut self.overlay
            && ov.session_id == expected_session_id
        {
            let mut updated = vec![false; ov.monitors.len()];
            for (slice_idx, slice) in slices.into_iter().enumerate() {
                let target_output = slice
                    .output_index
                    .and_then(|i| output_entries.get(i).map(|(o, _)| o));
                let target_idx = target_output
                    .and_then(|out| {
                        ov.monitors
                            .iter()
                            .enumerate()
                            .position(|(i, m)| !updated[i] && m.output.as_ref() == Some(out))
                    })
                    .or_else(|| {
                        ov.monitors
                            .iter()
                            .enumerate()
                            .position(|(i, m)| !updated[i] && m.display.rect == slice.display.rect)
                    })
                    .or_else(|| {
                        (slice_idx < ov.monitors.len() && !updated[slice_idx]).then_some(slice_idx)
                    });
                if let Some(idx) = target_idx {
                    ov.replace_monitor_image(idx, slice.image);
                    updated[idx] = true;
                }
            }
            ov.live_mode = false;
            ov.capturing_live_frame = false;
        } else {
            return;
        }

        match next {
            LiveFreezeAction::ResumeEdit => {
                if let Some(ov) = &mut self.overlay {
                    ov.refresh_auto_qr();
                    ov.mark_all_dirty();
                }
                self.sync_overlay_live_input_regions();
                self.refresh_cursor_at_last_pointer();
            }
            LiveFreezeAction::Deliver(action, serial) => {
                self.dispatch_action(action, serial);
            }
        }
    }

    pub(super) fn handle_overlay_pointer_outcome(
        &mut self,
        outcome: OverlayPointerOutcome,
        serial: Option<u32>,
    ) {
        match outcome {
            OverlayPointerOutcome::None => {}
            OverlayPointerOutcome::TriggerAction(action) => {
                self.dispatch_action(action, serial);
            }
            OverlayPointerOutcome::AutoDeliver => {
                self.deliver_overlay_selection(serial);
            }
            OverlayPointerOutcome::ImeEnable(mon_idx) => {
                self.redraw_active_text_surface_now(ActiveTextTarget::Overlay(mon_idx));
                self.enable_ime_for_active_editor();
            }
            OverlayPointerOutcome::ImeDisable => {
                self.disable_ime();
            }
            OverlayPointerOutcome::ImeRetarget => {
                self.retarget_ime_after_font_picker_toggle();
            }
            OverlayPointerOutcome::ImeSyncSearch => {
                if let Some(idx) = self.overlay.as_ref().and_then(|o| o.selected_monitor_idx()) {
                    self.redraw_active_text_surface_now(ActiveTextTarget::OverlayFontSearch(idx));
                }
                self.sync_ime_state(Some(ChangeCause::Other), true);
            }
            OverlayPointerOutcome::ToggleLiveMode => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::ResumeEdit);
                } else {
                    self.enter_overlay_live_mode();
                }
            }
            OverlayPointerOutcome::SyncLiveInputRegion => {
                self.sync_overlay_live_input_regions();
            }
            OverlayPointerOutcome::StartRecording(options) => {
                self.active_record_countdown = None;
                if let Err(err) = self.start_recording_from_overlay(options) {
                    eprintln!("scene: {err}");
                }
            }
            OverlayPointerOutcome::TogglePhotoCursor => {
                self.toggle_overlay_photo_cursor();
            }
            OverlayPointerOutcome::ScheduleDelayRecapture(secs) => {
                self.schedule_delay_recapture(secs);
            }
            OverlayPointerOutcome::StartRecordCountdown(secs) => {
                self.start_record_countdown(secs);
            }
            OverlayPointerOutcome::CancelRecordCountdown => {
                self.cancel_record_countdown();
            }
            OverlayPointerOutcome::StartScroll => {
                self.active_scroll_countdown = None;
                if let Err(err) = self.start_scroll_from_overlay() {
                    diagnostics::report_error("无法开始长截图", &err);
                }
            }
            OverlayPointerOutcome::StartScrollCountdown(secs) => {
                self.start_scroll_countdown(secs);
            }
            OverlayPointerOutcome::CancelScrollCountdown => {
                self.cancel_scroll_countdown();
            }
            OverlayPointerOutcome::SyncCaptureCursor(show) => {
                self.capture_show_cursor = show;
                self.sync_tray();
            }
            OverlayPointerOutcome::QrPillClick(hit) => {
                self.handle_overlay_qr_pill_click(hit, serial);
            }
        }
    }

    /// Toggle Photo-mode cursor inclusion live by briefly hiding the overlay, recapturing all
    /// displays with the toggled `show_cursor` flag, and replacing monitor images while preserving
    /// selection, annotations, and panel offsets.
    pub(super) fn toggle_overlay_photo_cursor(&mut self) {
        let Some((session_id, is_live, next_show_cursor)) = self.overlay.as_ref().and_then(|ov| {
            (!ov.standalone && !ov.capturing_live_frame).then_some((
                ov.session_id,
                ov.live_mode,
                !ov.capture_show_cursor,
            ))
        }) else {
            return;
        };

        if is_live {
            self.capture_show_cursor = next_show_cursor;
            if let Some(ov) = &mut self.overlay {
                ov.capture_show_cursor = next_show_cursor;
                ov.mark_all_dirty();
            }
            self.sync_tray();
            return;
        }

        if let Some(ov) = &mut self.overlay {
            ov.capturing_live_frame = true;
            ov.hovered_toolbar = None;
            ov.force_draw_transparent_all(&self.qh);
        }
        let _ = self.conn.flush();

        let _ = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(65)),
            move |_, _, state| {
                state.finish_photo_cursor_recapture(session_id, next_show_cursor);
                TimeoutAction::Drop
            },
        );
    }

    fn finish_photo_cursor_recapture(&mut self, expected_session_id: u64, next_show_cursor: bool) {
        let still_waiting = self
            .overlay
            .as_ref()
            .is_some_and(|ov| ov.session_id == expected_session_id && ov.capturing_live_frame);
        if !still_waiting {
            return;
        }

        let output_entries = self.collect_output_descriptors();
        let output_descs: Vec<OutputDescriptor> = output_entries.iter().map(|(_, d)| *d).collect();
        let monitor_rects: Vec<MonitorRect> = output_descs.iter().map(|d| d.rect).collect();

        let captures = match self.session.capture_all_displays_with_cursor(
            &monitor_rects,
            false,
            next_show_cursor,
        ) {
            Ok((caps, _)) => caps,
            Err(err) => {
                // Revert gracefully without closing the overlay (e.g. user cancelled portal auth).
                eprintln!("scene: photo cursor toggle recapture failed: {err}");
                if let Some(ov) = &mut self.overlay
                    && ov.session_id == expected_session_id
                {
                    ov.capturing_live_frame = false;
                    ov.mark_all_dirty();
                }
                self.refresh_cursor_at_last_pointer();
                return;
            }
        };

        let raw_displays: Vec<(DisplayInfo, RgbaImage)> = captures
            .into_iter()
            .map(|cap| {
                let img = RgbaImage::from_raw_frame(&cap.frame);
                (cap.display, img)
            })
            .collect();
        let (slices, _) = prepare_display_slices(raw_displays, &output_descs);

        if let Some(ov) = &mut self.overlay
            && ov.session_id == expected_session_id
        {
            let mut updated = vec![false; ov.monitors.len()];
            for (slice_idx, slice) in slices.into_iter().enumerate() {
                let target_output = slice
                    .output_index
                    .and_then(|i| output_entries.get(i).map(|(o, _)| o));
                let target_idx = target_output
                    .and_then(|out| {
                        ov.monitors
                            .iter()
                            .enumerate()
                            .position(|(i, m)| !updated[i] && m.output.as_ref() == Some(out))
                    })
                    .or_else(|| {
                        ov.monitors
                            .iter()
                            .enumerate()
                            .position(|(i, m)| !updated[i] && m.display.rect == slice.display.rect)
                    })
                    .or_else(|| {
                        (slice_idx < ov.monitors.len() && !updated[slice_idx]).then_some(slice_idx)
                    });
                if let Some(idx) = target_idx {
                    ov.replace_monitor_image(idx, slice.image);
                    updated[idx] = true;
                }
            }
            ov.capture_show_cursor = next_show_cursor;
            ov.capturing_live_frame = false;
            ov.refresh_auto_qr();
            ov.mark_all_dirty();
            self.capture_show_cursor = next_show_cursor;
            self.sync_tray();
            self.refresh_cursor_at_last_pointer();
        }
    }

    /// Start a 1-second-per-tick pre-record countdown on the active overlay's coral CTA.
    pub(super) fn start_record_countdown(&mut self, delay_secs: u8) {
        let Some(session_id) = self.overlay.as_ref().map(|ov| ov.session_id) else {
            return;
        };
        if delay_secs == 0 {
            if let Some(opts) = self
                .overlay
                .as_ref()
                .map(super::overlay::CaptureOverlay::current_record_options)
                && let Err(err) = self.start_recording_from_overlay(opts)
            {
                diagnostics::report_error("无法开始录屏", &err);
            }
            return;
        }

        let token = self.next_record_countdown_token;
        self.next_record_countdown_token += 1;
        self.active_record_countdown = Some((token, session_id));
        if let Some(ov) = &mut self.overlay {
            ov.record_countdown_remaining = Some(delay_secs);
            ov.mark_all_dirty();
        }

        let _ = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_secs(1)),
            move |_, _, state| state.on_record_countdown_tick(token, session_id),
        );
    }

    fn on_record_countdown_tick(&mut self, token: u64, session_id: u64) -> TimeoutAction {
        if self.active_record_countdown != Some((token, session_id)) {
            return TimeoutAction::Drop;
        }
        let next_rem = self.overlay.as_mut().and_then(|ov| {
            if ov.session_id != session_id {
                return None;
            }
            let rem = ov.record_countdown_remaining?;
            if rem > 1 {
                ov.record_countdown_remaining = Some(rem - 1);
                ov.mark_all_dirty();
                Some(rem - 1)
            } else {
                ov.record_countdown_remaining = None;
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
                self.active_record_countdown = None;
                if let Some(opts) = self
                    .overlay
                    .as_ref()
                    .map(super::overlay::CaptureOverlay::current_record_options)
                    && let Err(err) = self.start_recording_from_overlay(opts)
                {
                    diagnostics::report_error("无法开始录屏", &err);
                }
                TimeoutAction::Drop
            }
            None => {
                self.active_record_countdown = None;
                TimeoutAction::Drop
            }
        }
    }

    /// Cancel an active pre-record countdown cleanly without starting recording.
    pub(super) fn cancel_record_countdown(&mut self) {
        self.active_record_countdown = None;
        if let Some(ov) = &mut self.overlay
            && ov.record_countdown_remaining.take().is_some()
        {
            ov.mark_all_dirty();
        }
    }
}
