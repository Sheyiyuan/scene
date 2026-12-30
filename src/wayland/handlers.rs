//! Core SCTK compositor, output, layer-shell, and seat protocol handlers + surface redraw loop.

use std::time::Instant;

use smithay_client_toolkit::{
    compositor::CompositorHandler,
    output::{OutputHandler, OutputState},
    seat::{Capability, SeatHandler, SeatState},
    shell::{
        WaylandSurface,
        wlr_layer::{LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
    },
};
use wayland_client::{
    Connection, QueueHandle,
    protocol::{wl_output, wl_seat, wl_surface},
};

use super::{ActiveTextTarget, DaemonState};

impl DaemonState {
    pub(super) fn redraw_dirty_surfaces(&mut self) {
        let mut drew_active_text = false;
        let active_text = self.active_text_target();

        if let Some(ov) = &mut self.overlay {
            for idx in 0..ov.monitors.len() {
                if ov.monitors[idx].configured
                    && ov.monitors[idx].needs_redraw
                    && !ov.monitors[idx].frame_pending
                {
                    ov.draw_monitor(idx, &self.keymap, &mut self.text_engine, &self.qh);
                    if active_text == Some(ActiveTextTarget::Overlay(idx))
                        || active_text == Some(ActiveTextTarget::OverlayFontSearch(idx))
                    {
                        drew_active_text = true;
                    }
                }
            }
        }

        for pin in &mut self.pins {
            let should_draw = pin
                .surface
                .as_ref()
                .is_some_and(|s| s.configured && s.needs_redraw && !s.frame_pending);
            if should_draw {
                pin.draw(&self.keymap, &mut self.text_engine, &self.qh);
                if active_text == Some(ActiveTextTarget::Pin(pin.id)) {
                    drew_active_text = true;
                }
            }
        }

        if let Some(tb) = &mut self.pin_toolbar
            && tb.configured
            && tb.needs_redraw
            && !tb.frame_pending
            && let Some(pin_idx) = self.pins.iter().position(|p| p.id == tb.pin_id)
        {
            let tb_state = self.pins[pin_idx].editor.toolbar_state();
            let caret = tb.draw(&tb_state, &self.keymap, &mut self.text_engine, &self.qh);
            if let Some(rect) = caret {
                self.pins[pin_idx].editor.font_picker.last_caret_rect = Some(rect);
            }
            if active_text == Some(ActiveTextTarget::PinFontSearch(tb.pin_id)) {
                drew_active_text = true;
            }
        }

        if let Some(menu) = &mut self.context_menu
            && menu.configured
            && menu.needs_redraw
            && !menu.frame_pending
        {
            menu.draw(&mut self.text_engine, &self.qh);
        }

        if let Some(rec) = &mut self.active_recording
            && rec.hud.configured
            && rec.hud.needs_redraw
            && !rec.hud.frame_pending
        {
            rec.hud.draw(&self.keymap, &mut self.text_engine, &self.qh);
            if active_text == Some(ActiveTextTarget::RecordHud)
                || active_text == Some(ActiveTextTarget::RecordHudFontSearch)
            {
                drew_active_text = true;
            }
        }

        if let Some(sess) = &mut self.scroll_session
            && sess.hud.configured
            && sess.hud.needs_redraw
            && !sess.hud.frame_pending
        {
            sess.hud.draw(&mut self.text_engine, &self.qh);
        }

        if drew_active_text {
            self.sync_ime_state(None, true);
        }
    }
}

// ── SCTK & Wayland Protocol Handlers ─────────────────────────────────────────

impl CompositorHandler for DaemonState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let scale = new_factor.max(1);
        if let Some(ov) = &mut self.overlay
            && let Some(idx) = ov.monitor_index_for_surface(surface)
        {
            ov.monitors[idx].integer_scale = scale;
            ov.monitors[idx].needs_redraw = true;
            return;
        }
        for pin in &mut self.pins {
            if pin.matches_surface(surface)
                && let Some(surf) = &mut pin.surface
            {
                surf.integer_scale = scale;
                surf.needs_redraw = true;
                return;
            }
        }
        if let Some(tb) = &mut self.pin_toolbar
            && tb.wl_surface() == surface
        {
            tb.integer_scale = scale;
            tb.needs_redraw = true;
            return;
        }
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.integer_scale = scale;
            menu.needs_redraw = true;
            return;
        }
        if let Some(rec) = &mut self.active_recording
            && rec.hud.wl_surface() == surface
        {
            rec.hud.integer_scale = scale;
            rec.hud.needs_redraw = true;
            return;
        }
        if let Some(sess) = &mut self.scroll_session
            && sess.hud.wl_surface() == surface
        {
            sess.hud.integer_scale = scale;
            sess.hud.needs_redraw = true;
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        if let Some(ov) = &mut self.overlay
            && let Some(idx) = ov.monitor_index_for_surface(surface)
        {
            ov.monitors[idx].frame_pending = false;
            let anim_dirty =
                ov.selected_monitor_idx() == Some(idx) && ov.has_active_animations(Instant::now());
            if ov.monitors[idx].configured && (ov.monitors[idx].needs_redraw || anim_dirty) {
                ov.draw_monitor(idx, &self.keymap, &mut self.text_engine, &self.qh);
            }
            return;
        }
        for pin in &mut self.pins {
            if pin.matches_surface(surface) {
                if let Some(surf) = &mut pin.surface {
                    surf.frame_pending = false;
                    if surf.configured && surf.needs_redraw {
                        pin.draw(&self.keymap, &mut self.text_engine, &self.qh);
                    }
                }
                return;
            }
        }
        if let Some(tb) = &mut self.pin_toolbar
            && tb.wl_surface() == surface
        {
            tb.frame_pending = false;
            let anim_dirty = tb.has_active_animations(Instant::now());
            if tb.configured
                && (tb.needs_redraw || anim_dirty)
                && let Some(pin_idx) = self.pins.iter().position(|p| p.id == tb.pin_id)
            {
                let st = self.pins[pin_idx].editor.toolbar_state();
                if let Some(rect) = tb.draw(&st, &self.keymap, &mut self.text_engine, &self.qh) {
                    self.pins[pin_idx].editor.font_picker.last_caret_rect = Some(rect);
                }
            }
            return;
        }
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.frame_pending = false;
            if menu.configured && menu.needs_redraw {
                menu.draw(&mut self.text_engine, &self.qh);
            }
            return;
        }
        if let Some(rec) = &mut self.active_recording
            && rec.hud.wl_surface() == surface
        {
            rec.hud.frame_pending = false;
            let anim_dirty = rec.hud.has_active_animations(Instant::now());
            if rec.hud.configured && (rec.hud.needs_redraw || anim_dirty) {
                rec.hud.draw(&self.keymap, &mut self.text_engine, &self.qh);
            }
            return;
        }
        if let Some(sess) = &mut self.scroll_session
            && sess.hud.wl_surface() == surface
        {
            sess.hud.frame_pending = false;
            if sess.hud.configured && sess.hud.needs_redraw {
                sess.hud.draw(&mut self.text_engine, &self.qh);
            }
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        for pin in &mut self.pins {
            if pin.matches_surface(surface) && pin.output.is_none() {
                pin.output = Some(output.clone());
                break;
            }
        }
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for DaemonState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
        if self.initial_outputs_seen {
            eprintln!("scene: display added; resetting cached ScreenCast streams");
            self.session.reset_all(false);
            self.reauth_attempted_topology = None;
        }
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        output: wl_output::WlOutput,
    ) {
        for pin in &mut self.pins {
            if pin.output.as_ref() == Some(&output) {
                pin.output = None;
            }
        }
        if self.initial_outputs_seen {
            eprintln!("scene: display removed; resetting cached ScreenCast streams");
            self.session.reset_all(false);
            self.reauth_attempted_topology = None;
        }
    }
}

impl LayerShellHandler for DaemonState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let surface = layer.wl_surface();
        if self
            .scroll_session
            .as_ref()
            .is_some_and(|sess| sess.hud.wl_surface() == surface)
        {
            eprintln!("scene: compositor closed scroll HUD surface");
            self.cancel_scroll_session();
            return;
        }
        if self
            .active_recording
            .as_ref()
            .is_some_and(|rec| rec.hud.wl_surface() == surface)
        {
            eprintln!("scene: compositor closed recording HUD surface");
            let _ = self.stop_recording(None);
            return;
        }
        if self
            .overlay
            .as_ref()
            .is_some_and(|ov| ov.monitor_index_for_surface(surface).is_some())
        {
            eprintln!("scene: compositor closed overlay surface");
            self.close_overlay();
            return;
        }
        if self
            .pin_toolbar
            .as_ref()
            .is_some_and(|tb| tb.wl_surface() == surface)
        {
            if let Some(pin_id) = self.pin_toolbar.as_ref().map(|tb| tb.pin_id) {
                self.exit_pin_annotate(pin_id);
            } else {
                self.close_pin_toolbar();
            }
            return;
        }
        if self
            .context_menu
            .as_ref()
            .is_some_and(|m| m.wl_surface() == surface)
        {
            self.close_context_menu();
            return;
        }
        if let Some(pin_id) = self
            .pins
            .iter()
            .find(|p| p.matches_surface(surface))
            .map(|p| p.id)
        {
            self.remove_pin(pin_id);
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let surface = layer.wl_surface();

        // 0a. Scroll HUD configure.
        if let Some(sess) = &mut self.scroll_session
            && sess.hud.wl_surface() == surface
        {
            let first_configure = !sess.hud.configured;
            if configure.new_size.0 > 0 && configure.new_size.1 > 0 {
                sess.hud.logical_w = configure.new_size.0;
                sess.hud.logical_h = configure.new_size.1;
            }
            sess.hud.configured = true;
            sess.hud.needs_redraw = true;
            if first_configure {
                sess.hud.apply_input_region(&self.compositor_state);
            }
            if !sess.hud.frame_pending {
                sess.hud.draw(&mut self.text_engine, &self.qh);
            }
            return;
        }

        // 0. Recording HUD configure.
        if let Some(rec) = &mut self.active_recording
            && rec.hud.wl_surface() == surface
        {
            let first_configure = !rec.hud.configured;
            if configure.new_size.0 > 0 && configure.new_size.1 > 0 {
                rec.hud.logical_w = configure.new_size.0;
                rec.hud.logical_h = configure.new_size.1;
            }
            rec.hud.configured = true;
            rec.hud.needs_redraw = true;
            if first_configure {
                rec.hud.apply_input_region(&self.compositor_state);
            }
            if !rec.hud.frame_pending {
                rec.hud.draw(&self.keymap, &mut self.text_engine, &self.qh);
            }
            return;
        }

        // 1. Overlay monitor configure.
        if let Some(ov) = &mut self.overlay
            && let Some(idx) = ov.monitor_index_for_surface(surface)
        {
            let mon = &mut ov.monitors[idx];
            if configure.new_size.0 > 0 && configure.new_size.1 > 0 {
                mon.logical_w = configure.new_size.0;
                mon.logical_h = configure.new_size.1;
            }
            mon.configured = true;
            mon.needs_redraw = true;
            if !mon.frame_pending {
                ov.draw_monitor(idx, &self.keymap, &mut self.text_engine, &self.qh);
            }
            return;
        }

        // 2. Pin floating annotation toolbar configure.
        if let Some(tb) = &mut self.pin_toolbar
            && tb.wl_surface() == surface
        {
            let first_configure = !tb.configured;
            tb.configured = true;
            tb.needs_redraw = true;
            if let Some(pin_idx) = self.pins.iter().position(|p| p.id == tb.pin_id) {
                let st = self.pins[pin_idx].editor.toolbar_state();
                if first_configure {
                    tb.apply_input_region(&st, &self.compositor_state);
                }
                if !tb.frame_pending
                    && let Some(rect) = tb.draw(&st, &self.keymap, &mut self.text_engine, &self.qh)
                {
                    self.pins[pin_idx].editor.font_picker.last_caret_rect = Some(rect);
                }
            }
            return;
        }

        // 3. Context menu configure.
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.configured = true;
            menu.needs_redraw = true;
            if !menu.frame_pending {
                menu.draw(&mut self.text_engine, &self.qh);
            }
            return;
        }

        // 4. Pin window configure.
        let mut handoff_done = false;
        for pin in &mut self.pins {
            if pin.matches_surface(surface) {
                let first_configure = pin.surface.as_ref().is_some_and(|s| !s.configured);
                if let Some(surf) = &mut pin.surface {
                    surf.configured = true;
                    surf.needs_redraw = true;
                }
                if first_configure {
                    pin.apply_input_region(&self.compositor_state);
                }
                let can_draw = pin.surface.as_ref().is_some_and(|s| !s.frame_pending);
                if can_draw {
                    pin.draw(&self.keymap, &mut self.text_engine, &self.qh);
                }
                if self.pending_close_overlay_on_pin == Some(pin.id) {
                    handoff_done = true;
                }
                break;
            }
        }
        if handoff_done {
            self.close_overlay();
        }
    }
}

impl SeatHandler for DaemonState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.data_device.is_none() {
            self.data_device = Some(self.data_device_mgr.get_data_device(qh, &seat));
        }
        if self.text_input.is_none()
            && let Some(mgr) = self.text_input_mgr.as_ref().and_then(|g| g.get().ok())
        {
            self.text_input = Some(mgr.get_text_input(&seat, qh, ()));
        }
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if self.data_device.is_none() {
            self.data_device = Some(self.data_device_mgr.get_data_device(qh, &seat));
        }

        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|state, _wl_kbd, event| {
                    state.handle_key_press(&event, 0);
                }),
            ) {
                Ok(kbd) => self.keyboard = Some(kbd),
                Err(err) => eprintln!("scene: failed to create wl_keyboard: {err}"),
            }
        }

        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(pointer) => {
                    if let Some(mgr) = self
                        .relative_pointer_mgr
                        .as_ref()
                        .and_then(|g| g.get().ok())
                    {
                        self.relative_pointer = Some(mgr.get_relative_pointer(&pointer, qh, ()));
                    }
                    if let Some(mgr) = self.cursor_shape_mgr.as_ref().and_then(|g| g.get().ok()) {
                        self.cursor_shape_device = Some(mgr.get_pointer(&pointer, qh, ()));
                    }
                    self.pointer = Some(pointer);
                }
                Err(err) => eprintln!("scene: failed to create wl_pointer: {err}"),
            }
        }

        if self.text_input.is_none()
            && let Some(mgr) = self.text_input_mgr.as_ref().and_then(|g| g.get().ok())
        {
            self.text_input = Some(mgr.get_text_input(&seat, qh, ()));
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(kbd) = self.keyboard.take()
        {
            kbd.release();
        }
        if capability == Capability::Pointer {
            if let Some(csd) = self.cursor_shape_device.take() {
                csd.destroy();
            }
            self.pointer_enter_serial = None;
            self.current_cursor_shape = None;
            self.last_pointer_surface = None;
            if let Some(rp) = self.relative_pointer.take() {
                rp.destroy();
            }
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}
