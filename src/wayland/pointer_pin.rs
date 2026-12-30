//! Wayland pointer handling for floating pin windows and the pin annotation toolbar.

use smithay_client_toolkit::seat::pointer::{
    BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind,
};

use super::{
    ActiveTextTarget, DaemonState, editor::EditorPointerEvent, pin::scroll_steps,
    toolbar::ToolbarHit,
};

impl DaemonState {
    pub(super) fn handle_pin_toolbar_pointer(&mut self, event: &PointerEvent, is_leave: bool) {
        let surface = &event.surface;
        let pin_id = self.pin_toolbar.as_ref().map(|tb| tb.pin_id);
        let tb_state = pin_id.and_then(|id| {
            self.pins
                .iter()
                .find(|p| p.id == id)
                .map(|p| p.editor.toolbar_state())
        });
        match event.kind {
            PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                if let Some(tb) = &mut self.pin_toolbar {
                    tb.latest_pointer_pos = event.position;
                }
                if self.pin_toolbar.as_ref().is_some_and(|tb| tb.dragging) {
                    if self.relative_pointer.is_none()
                        && let Some(id) = pin_id
                        && let Some(grab) = self
                            .pin_toolbar
                            .as_ref()
                            .and_then(|tb| tb.fallback_grab_local)
                    {
                        let dx = event.position.0 - grab.0;
                        let dy = event.position.1 - grab.1;
                        if dx.abs() >= 0.5 || dy.abs() >= 0.5 {
                            let mon_bounds = self
                                .pins
                                .iter()
                                .find(|p| p.id == id)
                                .and_then(|p| self.monitor_for_output(p.output.as_ref()));
                            if let (Some(pin), Some(tb)) =
                                (self.pins.iter().find(|p| p.id == id), &mut self.pin_toolbar)
                                && tb.apply_drag_step(pin, mon_bounds, dx, dy)
                            {
                                let _ = self.conn.flush();
                            }
                        }
                    }
                } else {
                    let is_tb_dragging = pin_id.is_some_and(|id| {
                        self.pins
                            .iter()
                            .find(|p| p.id == id)
                            .is_some_and(|p| p.editor.is_toolbar_dragging())
                    });
                    if is_tb_dragging {
                        if let (Some(id), Some(st), Some(tb)) =
                            (pin_id, tb_state.as_ref(), &mut self.pin_toolbar)
                        {
                            let layout = tb.layout(st);
                            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == id)
                                && pin.editor.update_toolbar_drag(&layout, event.position)
                            {
                                pin.mark_dirty();
                                tb.needs_redraw = true;
                            }
                        }
                    } else if let (Some(tb), Some(st)) = (&mut self.pin_toolbar, tb_state.as_ref())
                    {
                        let hit = tb.hit_test(st, event.position);
                        if tb.hovered != hit {
                            tb.hovered = hit;
                            tb.needs_redraw = true;
                        }
                    }
                }
            }
            PointerEventKind::Leave { .. } => {
                if let Some(tb) = &mut self.pin_toolbar
                    && !tb.dragging
                    && tb.hovered.is_some()
                {
                    tb.hovered = None;
                    tb.needs_redraw = true;
                }
            }
            PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                self.close_context_menu();
                if let (Some(id), Some(st)) = (pin_id, tb_state.as_ref())
                    && let Some(layout) = self.pin_toolbar.as_ref().map(|tb| tb.layout(st))
                {
                    let hit = layout.hit_test(event.position.0, event.position.1);
                    let is_drag_zone = hit == Some(ToolbarHit::DragHandle)
                        || (hit.is_none()
                            && layout.contains_primary_capsule(event.position.0, event.position.1));
                    if is_drag_zone {
                        let did_reset = self
                            .pin_toolbar
                            .as_mut()
                            .is_some_and(|tb| tb.register_grip_click(event.position));
                        if did_reset {
                            self.sync_pin_toolbar_if_active(id);
                        } else if let Some(tb) = &mut self.pin_toolbar {
                            tb.start_drag(event.position);
                        }
                    } else if let Some(hit) = hit {
                        if let Some(tb) = &mut self.pin_toolbar {
                            tb.clear_grip_double_click();
                        }
                        if matches!(
                            hit,
                            ToolbarHit::Slider(_) | ToolbarHit::PickerSv | ToolbarHit::PickerHue
                        ) {
                            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == id)
                                && pin.editor.begin_toolbar_drag(&layout, hit, event.position)
                            {
                                pin.mark_dirty();
                            }
                            if let Some(tb) = &mut self.pin_toolbar {
                                tb.needs_redraw = true;
                            }
                        } else {
                            self.handle_pin_toolbar_hit(id, hit, Some(serial));
                        }
                    }
                }
            }
            PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                let mut ended_style = None;
                if let Some(id) = pin_id
                    && let Some(pin) = self.pins.iter_mut().find(|p| p.id == id)
                    && pin.editor.end_toolbar_drag()
                {
                    ended_style = Some((pin.editor.style.clone(), pin.editor.recent_fonts.clone()));
                    if let Some(tb) = &mut self.pin_toolbar {
                        tb.needs_redraw = true;
                    }
                }
                if let Some((style, recents)) = ended_style {
                    self.persist_style_if_changed(style, recents);
                }
            }
            PointerEventKind::Axis { vertical, .. } => {
                if let (Some(id), Some(st)) = (pin_id, tb_state.as_ref())
                    && let Some(steps) =
                        scroll_steps(vertical.value120, vertical.discrete, vertical.absolute)
                    && let Some(layout) = self.pin_toolbar.as_ref().map(|tb| tb.layout(st))
                    && layout.font_picker_rect.is_some_and(|(x, y, w, h)| {
                        let px = event.position.0 as f32;
                        let py = event.position.1 as f32;
                        px >= x && px <= x + w && py >= y && py <= y + h
                    })
                {
                    let mut scrolled = false;
                    let mut next_st = None;
                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == id)
                        && pin.editor.scroll_font_picker(steps)
                    {
                        scrolled = true;
                        next_st = Some(pin.editor.toolbar_state());
                    }
                    if scrolled
                        && let (Some(tb), Some(nst)) = (&mut self.pin_toolbar, next_st.as_ref())
                    {
                        tb.hovered = tb.hit_test(nst, event.position);
                        tb.needs_redraw = true;
                    }
                }
            }
            _ => {}
        }
        if !is_leave {
            self.refresh_cursor_shape_for(surface, event.position);
        }
    }

    pub(super) fn handle_pin_pointer(
        &mut self,
        pin_idx: usize,
        event: &PointerEvent,
        is_leave: bool,
        fallback_motion_pin: &mut Option<usize>,
    ) {
        let surface = &event.surface;
        let pin_id = self.pins[pin_idx].id;
        let annotating = self.pins[pin_idx].annotating;

        if annotating {
            match event.kind {
                PointerEventKind::Enter { .. } => {
                    let pin = &mut self.pins[pin_idx];
                    pin.latest_pointer_pos = event.position;
                    if !pin.hovered {
                        pin.hovered = true;
                        pin.mark_dirty();
                    }
                }
                PointerEventKind::Leave { .. } => {
                    let pin = &mut self.pins[pin_idx];
                    if pin.hovered {
                        pin.hovered = false;
                        pin.mark_dirty();
                    }
                }
                PointerEventKind::Motion { .. } => {
                    let shift = self.modifiers.shift;
                    let pin = &mut self.pins[pin_idx];
                    pin.latest_pointer_pos = event.position;
                    if pin.editor.is_dragging() {
                        let (cx, cy) = pin.surface_to_canvas(event.position);
                        if pin.editor.on_motion(cx, cy, shift) {
                            pin.mark_dirty();
                        }
                    }
                }
                PointerEventKind::Press { button, .. } if button == BTN_LEFT => {
                    self.close_context_menu();
                    self.focused_pin_id = Some(pin_id);
                    if self.pins[pin_idx].editor.close_font_picker() {
                        self.pins[pin_idx].mark_dirty();
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.retarget_ime_after_font_picker_toggle();
                    } else if self.pins[pin_idx].editor.eyedropper_active {
                        let sampled = self.pins[pin_idx].sample_pixel_at(event.position);
                        if let Some([r, g, b, _]) = sampled {
                            self.pins[pin_idx].editor.apply_eyedropper_rgb(r, g, b);
                        } else {
                            let _ = self.pins[pin_idx].editor.cancel_eyedropper();
                        }
                        let style = self.pins[pin_idx].editor.style.clone();
                        let recents = self.pins[pin_idx].editor.recent_fonts.clone();
                        self.pins[pin_idx].mark_dirty();
                        self.persist_style_if_changed(style, recents);
                        self.sync_pin_toolbar_if_active(pin_id);
                    } else {
                        let (cx, cy) = self.pins[pin_idx].surface_to_canvas(event.position);
                        let bw = self.pins[pin_idx].transform.base_w as f32;
                        let bh = self.pins[pin_idx].transform.base_h as f32;
                        let evt = self.pins[pin_idx].editor.on_press(cx, cy, bw, bh);
                        self.pins[pin_idx].mark_dirty();
                        match evt {
                            EditorPointerEvent::StartedTextEdit => {
                                self.redraw_active_text_surface_now(ActiveTextTarget::Pin(pin_id));
                                self.enable_ime_for_active_editor();
                            }
                            EditorPointerEvent::EndedTextEdit => {
                                self.disable_ime();
                            }
                            _ => {}
                        }
                        self.sync_pin_toolbar_if_active(pin_id);
                    }
                }
                PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                    if self.pins[pin_idx].editor.is_dragging()
                        && self.pins[pin_idx].editor.on_release()
                    {
                        self.pins[pin_idx].mark_dirty();
                        self.sync_pin_toolbar_if_active(pin_id);
                    }
                }
                PointerEventKind::Press { button, .. } if button == BTN_RIGHT => {
                    self.focused_pin_id = Some(pin_id);
                    if self.pins[pin_idx].editor.close_font_picker() {
                        self.pins[pin_idx].mark_dirty();
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.retarget_ime_after_font_picker_toggle();
                    } else if self.pins[pin_idx].editor.cancel_eyedropper() {
                        self.pins[pin_idx].mark_dirty();
                        self.sync_pin_toolbar_if_active(pin_id);
                    } else if self.pins[pin_idx].editor.cancel_text_session() {
                        self.disable_ime();
                        self.pins[pin_idx].mark_dirty();
                    } else {
                        self.open_pin_context_menu(pin_idx, event.position);
                    }
                }
                PointerEventKind::Axis { vertical, .. } => {
                    if let Some(steps) =
                        scroll_steps(vertical.value120, vertical.discrete, vertical.absolute)
                    {
                        if self.modifiers.ctrl {
                            self.pins[pin_idx].adjust_alpha(steps * 0.08);
                        } else {
                            let factor = 1.10_f32.powf(steps);
                            if self.pins[pin_idx].apply_center_zoom(factor, &self.compositor_state)
                            {
                                self.sync_pin_toolbar_if_active(pin_id);
                            }
                        }
                    }
                }
                _ => {}
            }
            if !is_leave {
                self.refresh_cursor_shape_for(surface, event.position);
            }
            return;
        }

        // Non-annotating normal pin mode (preserves smooth zwp_relative_pointer_v1 drag).
        match event.kind {
            PointerEventKind::Enter { .. } => {
                let pin = &mut self.pins[pin_idx];
                pin.latest_pointer_pos = event.position;
                if !pin.dragging {
                    let close_hit = pin.hit_close_badge(event.position);
                    let ocr_hit = if close_hit {
                        None
                    } else {
                        pin.hit_ocr_block(event.position)
                    };
                    let ocr_changed = pin
                        .ocr_overlay
                        .as_mut()
                        .is_some_and(|ov| ov.set_hovered(ocr_hit));
                    if !pin.hovered || pin.close_hovered != close_hit || ocr_changed {
                        pin.hovered = true;
                        pin.close_hovered = close_hit;
                        pin.mark_dirty();
                    }
                }
            }
            PointerEventKind::Leave { .. } => {
                let pin = &mut self.pins[pin_idx];
                let ocr_changed = pin
                    .ocr_overlay
                    .as_mut()
                    .is_some_and(|ov| ov.set_hovered(None));
                if !pin.dragging && (pin.hovered || pin.close_hovered || ocr_changed) {
                    pin.hovered = false;
                    pin.close_hovered = false;
                    pin.mark_dirty();
                }
            }
            PointerEventKind::Motion { .. } => {
                let pin = &mut self.pins[pin_idx];
                pin.latest_pointer_pos = event.position;
                if pin.dragging {
                    *fallback_motion_pin = Some(pin_idx);
                } else {
                    let close_hit = pin.hit_close_badge(event.position);
                    let ocr_hit = if close_hit {
                        None
                    } else {
                        pin.hit_ocr_block(event.position)
                    };
                    let ocr_changed = pin
                        .ocr_overlay
                        .as_mut()
                        .is_some_and(|ov| ov.set_hovered(ocr_hit));
                    if !pin.hovered || pin.close_hovered != close_hit || ocr_changed {
                        pin.hovered = true;
                        pin.close_hovered = close_hit;
                        pin.mark_dirty();
                    }
                }
            }
            PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                self.close_context_menu();
                self.focused_pin_id = Some(pin_id);
                if self.pins[pin_idx].hit_close_badge(event.position) {
                    self.remove_pin(pin_id);
                    return;
                }
                if let Some(block_idx) = self.pins[pin_idx].hit_ocr_block(event.position) {
                    self.copy_pin_ocr_block(pin_idx, block_idx, Some(serial));
                    self.refresh_cursor_shape_for(surface, event.position);
                    return;
                }
                if self.pins[pin_idx].register_left_click(event.position) {
                    self.pins[pin_idx].toggle_collapse(&self.compositor_state);
                    self.refresh_cursor_shape_for(surface, event.position);
                    return;
                }
                self.pins[pin_idx].start_drag(event.position);
            }
            PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                self.flush_pin_drags();
                for pin in &mut self.pins {
                    if pin.dragging {
                        pin.stop_drag();
                    }
                }
            }
            PointerEventKind::Press { button, .. } if button == BTN_MIDDLE => {
                self.close_context_menu();
                self.remove_pin(pin_id);
                return;
            }
            PointerEventKind::Press { button, .. } if button == BTN_RIGHT => {
                self.focused_pin_id = Some(pin_id);
                self.open_pin_context_menu(pin_idx, event.position);
            }
            PointerEventKind::Axis { vertical, .. } => {
                if let Some(steps) =
                    scroll_steps(vertical.value120, vertical.discrete, vertical.absolute)
                {
                    if self.modifiers.ctrl {
                        self.pins[pin_idx].adjust_alpha(steps * 0.08);
                    } else {
                        let factor = 1.10_f32.powf(steps);
                        self.pins[pin_idx].apply_center_zoom(factor, &self.compositor_state);
                    }
                }
            }
            _ => {}
        }
        if !is_leave {
            self.refresh_cursor_shape_for(surface, event.position);
        }
    }
}
