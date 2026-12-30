//! Wayland pointer protocol dispatch for recording HUD, capture overlay, and context menu.

use smithay_client_toolkit::seat::pointer::{
    BTN_LEFT, BTN_RIGHT, PointerEvent, PointerEventKind, PointerHandler,
};
use wayland_client::{Connection, QueueHandle, protocol::wl_pointer};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::ChangeCause;

use super::{
    ActiveTextTarget, DaemonState,
    overlay::{CaptureOverlay, OverlayPointerOutcome},
    pin::scroll_steps,
    record_hud::RecordHudAction,
};

impl PointerHandler for DaemonState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let mut fallback_motion_pin: Option<usize> = None;

        for event in events {
            let surface = &event.surface;
            let is_leave = matches!(event.kind, PointerEventKind::Leave { .. });

            match event.kind {
                PointerEventKind::Enter { serial, .. } => {
                    self.pointer_enter_serial = Some(serial);
                    // Force a fresh `set_shape` so we never inherit the previous client's cursor.
                    self.current_cursor_shape = None;
                    self.last_pointer_surface = Some((surface.clone(), event.position));
                }
                PointerEventKind::Motion { .. } => {
                    self.last_pointer_surface = Some((surface.clone(), event.position));
                }
                PointerEventKind::Leave { .. } => {
                    if self
                        .current_cursor_shape
                        .as_ref()
                        .is_some_and(|(s, _)| s == surface)
                    {
                        self.current_cursor_shape = None;
                    }
                    if self
                        .last_pointer_surface
                        .as_ref()
                        .is_some_and(|(s, _)| s == surface)
                    {
                        self.last_pointer_surface = None;
                    }
                }
                _ => {}
            }

            // Always stop any active cross-monitor pin or pin-toolbar drag when BTN_LEFT is released,
            // even if the release lands outside the surface.
            if matches!(event.kind, PointerEventKind::Release { button, .. } if button == BTN_LEFT)
            {
                if self.pin_toolbar.as_ref().is_some_and(|tb| tb.dragging) {
                    self.flush_pin_drags();
                    if let Some(tb) = &mut self.pin_toolbar {
                        tb.stop_drag();
                        tb.needs_redraw = true;
                    }
                }
                if self.pins.iter().any(|p| p.dragging) {
                    self.flush_pin_drags();
                    for pin in &mut self.pins {
                        if pin.dragging {
                            pin.stop_drag();
                        }
                    }
                }
                if self
                    .scroll_session
                    .as_ref()
                    .is_some_and(|sess| sess.hud.is_dragging())
                {
                    if let Some(sess) = &mut self.scroll_session {
                        let _ = sess.hud.on_left_release(event.position);
                        sess.hud.apply_input_region(&self.compositor_state);
                    }
                    let _ = self.conn.flush();
                }
                if self
                    .active_recording
                    .as_ref()
                    .is_some_and(|rec| rec.hud.is_dragging())
                {
                    let mut persisted = None;
                    if let Some(rec) = &mut self.active_recording {
                        let _ = rec.hud.on_left_release(event.position);
                        if rec.hud.annotating {
                            persisted = Some((
                                rec.hud.editor.style.clone(),
                                rec.hud.editor.recent_fonts.clone(),
                            ));
                        }
                        rec.hud.apply_input_region(&self.compositor_state);
                    }
                    if let Some((style, recents)) = persisted {
                        self.persist_style_if_changed(style, recents);
                    }
                    let _ = self.conn.flush();
                }
            }

            // 0a. Active scrolling capture HUD pointer handling.
            if self
                .scroll_session
                .as_ref()
                .is_some_and(|sess| sess.hud.wl_surface() == surface)
            {
                self.handle_scroll_hud_pointer(event, is_leave);
                continue;
            }

            // 0. Active screen recording HUD pointer handling.
            if self
                .active_recording
                .as_ref()
                .is_some_and(|rec| rec.hud.wl_surface() == surface)
            {
                self.handle_record_hud_pointer(event, is_leave);
                continue;
            }

            // 1. Capture overlay / standalone annotate pointer handling.
            if let Some(mon_idx) = self
                .overlay
                .as_ref()
                .and_then(|ov| ov.monitor_index_for_surface(surface))
            {
                self.handle_overlay_pointer(mon_idx, event, is_leave);
                continue;
            }

            // 2. Pin floating annotation toolbar pointer handling.
            if self
                .pin_toolbar
                .as_ref()
                .is_some_and(|tb| tb.wl_surface() == surface)
            {
                self.handle_pin_toolbar_pointer(event, is_leave);
                continue;
            }

            // 3. Context menu pointer handling.
            if self
                .context_menu
                .as_ref()
                .is_some_and(|m| m.wl_surface() == surface)
            {
                self.handle_context_menu_pointer(event, is_leave);
                continue;
            }

            // 4. Pin window pointer handling.
            if let Some(pin_idx) = self.pins.iter().position(|p| p.matches_surface(surface)) {
                self.handle_pin_pointer(pin_idx, event, is_leave, &mut fallback_motion_pin);
            }
        }

        // Fallback surface-local drag when zwp_relative_pointer_v1 is unavailable.
        if let Some(pin_idx) = fallback_motion_pin
            && self.relative_pointer.is_none()
            && pin_idx < self.pins.len()
        {
            let pin = &self.pins[pin_idx];
            if pin.dragging
                && !pin.fallback_sync_pending
                && let Some((gx, gy)) = pin.fallback_grab_local
            {
                let dx = pin.latest_pointer_pos.0 - gx;
                let dy = pin.latest_pointer_pos.1 - gy;
                if dx.abs() >= 0.5 || dy.abs() >= 0.5 {
                    self.apply_pin_drag_step(pin_idx, dx, dy, true);
                }
            }
        }
    }
}

impl DaemonState {
    fn handle_record_hud_pointer(&mut self, event: &PointerEvent, is_leave: bool) {
        let surface = &event.surface;
        let mut hud_action = RecordHudAction::None;
        let mut hud_serial = None;
        let mut maybe_persist = false;
        let shift = self.modifiers.shift;
        if let Some(rec) = &mut self.active_recording {
            match event.kind {
                PointerEventKind::Enter { .. } => rec.hud.on_pointer_enter(event.position),
                PointerEventKind::Leave { .. } => rec.hud.on_pointer_leave(),
                PointerEventKind::Motion { .. } => rec.hud.on_pointer_motion(event.position, shift),
                PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                    hud_action = rec.hud.on_left_press(event.position, &self.text_engine);
                    hud_serial = Some(serial);
                    maybe_persist = rec.hud.annotating;
                }
                PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                    hud_action = rec.hud.on_left_release(event.position);
                    maybe_persist = rec.hud.annotating;
                }
                PointerEventKind::Press { button, .. } if button == BTN_RIGHT => {
                    hud_action = rec.hud.on_right_press();
                }
                PointerEventKind::Axis { vertical, .. } => {
                    if let Some(steps) =
                        scroll_steps(vertical.value120, vertical.discrete, vertical.absolute)
                    {
                        let _ = rec.hud.on_pointer_axis(event.position, steps);
                    }
                }
                _ => {}
            }
        }
        if maybe_persist
            && let Some((style, recents)) = self.active_recording.as_ref().map(|rec| {
                (
                    rec.hud.editor.style.clone(),
                    rec.hud.editor.recent_fonts.clone(),
                )
            })
        {
            self.persist_style_if_changed(style, recents);
        }
        match hud_action {
            RecordHudAction::None => {}
            RecordHudAction::ToggleAnnotate => {
                let next = self
                    .active_recording
                    .as_ref()
                    .is_some_and(|rec| !rec.hud.annotating);
                self.set_recording_annotating(next);
            }
            RecordHudAction::Snapshot => {
                self.snapshot_recording(hud_serial);
            }
            RecordHudAction::TogglePause => {
                let _ = self.toggle_pause_recording();
            }
            RecordHudAction::Stop => {
                let _ = self.stop_recording(hud_serial);
            }
            RecordHudAction::Cancel => {
                let _ = self.cancel_recording();
            }
            RecordHudAction::SyncInputRegion => {
                self.sync_recording_hud_layer();
                if let Some(rec) = &self.active_recording {
                    rec.hud.apply_input_region(&self.compositor_state);
                    let _ = self.conn.flush();
                }
            }
            RecordHudAction::ImeEnable => {
                self.sync_recording_hud_layer();
                if let Some(rec) = &self.active_recording {
                    rec.hud.apply_input_region(&self.compositor_state);
                }
                self.redraw_active_text_surface_now(ActiveTextTarget::RecordHud);
                self.enable_ime_for_active_editor();
            }
            RecordHudAction::ImeDisable => {
                self.disable_ime();
                self.sync_recording_hud_layer();
                if let Some(rec) = &self.active_recording {
                    rec.hud.apply_input_region(&self.compositor_state);
                    let _ = self.conn.flush();
                }
            }
            RecordHudAction::ImeRetarget => {
                self.sync_recording_hud_layer();
                if let Some(rec) = &self.active_recording {
                    rec.hud.apply_input_region(&self.compositor_state);
                }
                self.retarget_ime_after_font_picker_toggle();
            }
            RecordHudAction::ImeSyncSearch => {
                self.redraw_active_text_surface_now(ActiveTextTarget::RecordHudFontSearch);
                self.sync_ime_state(Some(ChangeCause::Other), true);
            }
        }
        if !is_leave {
            self.refresh_cursor_shape_for(surface, event.position);
        }
    }

    fn handle_overlay_pointer(&mut self, mon_idx: usize, event: &PointerEvent, is_leave: bool) {
        let surface = &event.surface;
        match event.kind {
            PointerEventKind::Enter { .. } => {
                let keep_ime_on_other_monitor = self.overlay.as_ref().is_some_and(|ov| {
                    ov.selected_monitor_idx().is_some_and(|sel| sel != mon_idx)
                        && (ov.editor.is_text_editing() || ov.editor.is_font_picker_open())
                });
                if !keep_ime_on_other_monitor
                    && self
                        .overlay
                        .as_mut()
                        .is_some_and(|ov| ov.focus_monitor(mon_idx))
                {
                    let _ = self.conn.flush();
                }
                if let Some(ov) = &mut self.overlay {
                    ov.on_pointer_enter(mon_idx, event.position);
                }
            }
            PointerEventKind::Leave { .. } => {
                if let Some(ov) = &mut self.overlay {
                    ov.on_pointer_leave(mon_idx);
                }
            }
            PointerEventKind::Motion { .. } => {
                let shift = self.modifiers.shift;
                if let Some(ov) = &mut self.overlay {
                    ov.on_pointer_motion(mon_idx, event.position, shift);
                }
            }
            PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                let had_other_monitor_ime = self.overlay.as_ref().is_some_and(|ov| {
                    ov.selected_monitor_idx().is_some_and(|sel| sel != mon_idx)
                        && (ov.editor.is_text_editing() || ov.editor.is_font_picker_open())
                });
                if !had_other_monitor_ime
                    && self
                        .overlay
                        .as_mut()
                        .is_some_and(|ov| ov.focus_monitor(mon_idx))
                {
                    let _ = self.conn.flush();
                }
                let outcome = self
                    .overlay
                    .as_mut()
                    .map_or(OverlayPointerOutcome::None, |ov| {
                        ov.on_left_press(mon_idx, event.position, &self.text_engine)
                    });
                if let Some((style, recents)) = self
                    .overlay
                    .as_ref()
                    .map(|ov| (ov.editor.style.clone(), ov.editor.recent_fonts.clone()))
                {
                    self.persist_style_if_changed(style, recents);
                }
                self.handle_overlay_pointer_outcome(outcome, Some(serial));
                if had_other_monitor_ime
                    && self
                        .overlay
                        .as_mut()
                        .is_some_and(|ov| ov.focus_monitor(mon_idx))
                {
                    let _ = self.conn.flush();
                }
            }
            PointerEventKind::Release { button, serial, .. } if button == BTN_LEFT => {
                let outcome = self
                    .overlay
                    .as_mut()
                    .map_or(OverlayPointerOutcome::None, |ov| {
                        ov.on_left_release(mon_idx, event.position)
                    });
                if let Some((style, recents)) = self
                    .overlay
                    .as_ref()
                    .map(|ov| (ov.editor.style.clone(), ov.editor.recent_fonts.clone()))
                {
                    self.persist_style_if_changed(style, recents);
                }
                self.handle_overlay_pointer_outcome(outcome, Some(serial));
            }
            PointerEventKind::Press { button, serial, .. } if button == BTN_RIGHT => {
                let outcome = self
                    .overlay
                    .as_mut()
                    .map_or(OverlayPointerOutcome::None, CaptureOverlay::on_right_press);
                self.handle_overlay_pointer_outcome(outcome, Some(serial));
                if self
                    .overlay
                    .as_mut()
                    .is_some_and(|ov| ov.focus_monitor(mon_idx))
                {
                    let _ = self.conn.flush();
                }
            }
            PointerEventKind::Axis { vertical, .. } => {
                if let Some(steps) =
                    scroll_steps(vertical.value120, vertical.discrete, vertical.absolute)
                    && let Some(ov) = &mut self.overlay
                {
                    let _ = ov.on_pointer_axis(mon_idx, event.position, steps);
                }
            }
            _ => {}
        }
        if !is_leave {
            self.refresh_cursor_shape_for(surface, event.position);
        }
    }

    fn handle_context_menu_pointer(&mut self, event: &PointerEvent, is_leave: bool) {
        let surface = &event.surface;
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                if let Some(menu) = &mut self.context_menu {
                    let hit = menu.hit_test(event.position);
                    if menu.hovered_index != hit {
                        menu.hovered_index = hit;
                        menu.needs_redraw = true;
                    }
                }
            }
            PointerEventKind::Leave { .. } => {
                if let Some(menu) = &mut self.context_menu
                    && menu.hovered_index.is_some()
                {
                    menu.hovered_index = None;
                    menu.needs_redraw = true;
                }
            }
            PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                let clicked = self.context_menu.as_ref().and_then(|menu| {
                    menu.hit_test(event.position)
                        .map(|idx| (menu.pin_id, menu.entries[idx].action))
                });
                self.close_context_menu();
                if let Some((pin_id, action)) = clicked {
                    self.active_pin_target = Some(pin_id);
                    self.dispatch_action(action, Some(serial));
                    self.active_pin_target = None;
                }
            }
            PointerEventKind::Press { button, .. } if button == BTN_RIGHT => {
                self.close_context_menu();
            }
            _ => {}
        }
        if !is_leave {
            self.refresh_cursor_shape_for(surface, event.position);
        }
    }
}
