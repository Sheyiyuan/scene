//! Fcitx5 `zwp_text_input_v3` IME lifecycle bridge and protocol dispatch.

use wayland_client::{Connection, Dispatch, QueueHandle, protocol::wl_surface};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::{
    self, ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3,
};

use crate::ime::{CaretRectLogical, TextInputState};

use super::{ActiveTextTarget, DaemonState};

impl DaemonState {
    // ── Fcitx5 `zwp_text_input_v3` IME lifecycle ─────────────────────────────

    pub(super) fn active_text_target(&self) -> Option<ActiveTextTarget> {
        if let Some(ov) = &self.overlay
            && let Some(mon_idx) = ov.selected_monitor_idx()
        {
            if ov.editor.is_font_picker_open() {
                return Some(ActiveTextTarget::OverlayFontSearch(mon_idx));
            }
            if ov.editor.is_text_editing() {
                return Some(ActiveTextTarget::Overlay(mon_idx));
            }
        }
        if let Some(rec) = &self.active_recording
            && rec.hud.annotating
            && !rec.finalizing
        {
            if rec.hud.editor.is_font_picker_open() {
                return Some(ActiveTextTarget::RecordHudFontSearch);
            }
            if rec.hud.editor.is_text_editing() {
                return Some(ActiveTextTarget::RecordHud);
            }
        }
        for pin in &self.pins {
            if !pin.annotating {
                continue;
            }
            if pin.editor.is_font_picker_open() {
                return Some(ActiveTextTarget::PinFontSearch(pin.id));
            }
            if pin.editor.is_text_editing() {
                return Some(ActiveTextTarget::Pin(pin.id));
            }
        }
        None
    }

    pub(super) fn surface_for_text_target(
        &self,
        target: ActiveTextTarget,
    ) -> Option<wl_surface::WlSurface> {
        match target {
            ActiveTextTarget::OverlayFontSearch(idx) | ActiveTextTarget::Overlay(idx) => self
                .overlay
                .as_ref()
                .and_then(|ov| ov.monitors.get(idx))
                .map(|m| m.wl_surface().clone()),
            ActiveTextTarget::PinFontSearch(pin_id) => self
                .pin_toolbar
                .as_ref()
                .filter(|tb| tb.pin_id == pin_id)
                .map(|tb| tb.wl_surface().clone()),
            ActiveTextTarget::Pin(pin_id) => self
                .pins
                .iter()
                .find(|p| p.id == pin_id)
                .and_then(|p| p.wl_surface().cloned()),
            ActiveTextTarget::RecordHudFontSearch | ActiveTextTarget::RecordHud => self
                .active_recording
                .as_ref()
                .map(|rec| rec.hud.wl_surface().clone()),
        }
    }

    pub(super) fn active_text_input(&self) -> Option<&TextInputState> {
        match self.active_text_target()? {
            ActiveTextTarget::OverlayFontSearch(_) => self
                .overlay
                .as_ref()
                .map(|ov| &ov.editor.font_picker.search),
            ActiveTextTarget::PinFontSearch(pin_id) => self
                .pins
                .iter()
                .find(|p| p.id == pin_id)
                .map(|p| &p.editor.font_picker.search),
            ActiveTextTarget::Overlay(_) => self
                .overlay
                .as_ref()
                .and_then(|ov| ov.editor.text_session.as_ref().map(|ts| &ts.ime)),
            ActiveTextTarget::Pin(pin_id) => self
                .pins
                .iter()
                .find(|p| p.id == pin_id)
                .and_then(|p| p.editor.text_session.as_ref().map(|ts| &ts.ime)),
            ActiveTextTarget::RecordHudFontSearch => self
                .active_recording
                .as_ref()
                .map(|rec| &rec.hud.editor.font_picker.search),
            ActiveTextTarget::RecordHud => self
                .active_recording
                .as_ref()
                .and_then(|rec| rec.hud.editor.text_session.as_ref().map(|ts| &ts.ime)),
        }
    }

    pub(super) fn active_text_input_mut(&mut self) -> Option<&mut TextInputState> {
        match self.active_text_target()? {
            ActiveTextTarget::OverlayFontSearch(_) => self
                .overlay
                .as_mut()
                .map(|ov| &mut ov.editor.font_picker.search),
            ActiveTextTarget::PinFontSearch(pin_id) => self
                .pins
                .iter_mut()
                .find(|p| p.id == pin_id)
                .map(|p| &mut p.editor.font_picker.search),
            ActiveTextTarget::Overlay(_) => self
                .overlay
                .as_mut()
                .and_then(|ov| ov.editor.text_session.as_mut().map(|ts| &mut ts.ime)),
            ActiveTextTarget::Pin(pin_id) => self
                .pins
                .iter_mut()
                .find(|p| p.id == pin_id)
                .and_then(|p| p.editor.text_session.as_mut().map(|ts| &mut ts.ime)),
            ActiveTextTarget::RecordHudFontSearch => self
                .active_recording
                .as_mut()
                .map(|rec| &mut rec.hud.editor.font_picker.search),
            ActiveTextTarget::RecordHud => self
                .active_recording
                .as_mut()
                .and_then(|rec| rec.hud.editor.text_session.as_mut().map(|ts| &mut ts.ime)),
        }
    }

    pub(super) fn current_caret_rect_fallback(&self, target: ActiveTextTarget) -> CaretRectLogical {
        match target {
            ActiveTextTarget::OverlayFontSearch(idx) => {
                if let Some(ov) = &self.overlay {
                    if let Some(rect) = ov.editor.font_picker.last_caret_rect {
                        return rect;
                    }
                    if let Some((sel_idx, sel_rect)) = ov.active_selection()
                        && sel_idx == idx
                        && let Some((sx, sy, _, sh)) =
                            ov.toolbar_layout(idx, sel_rect).font_search_rect()
                    {
                        return CaretRectLogical::new(
                            (sx + 24.0).round() as i32,
                            sy.round() as i32,
                            2,
                            sh.round().max(18.0) as i32,
                        );
                    }
                }
            }
            ActiveTextTarget::PinFontSearch(pin_id) => {
                if let Some(pin) = self.pins.iter().find(|p| p.id == pin_id) {
                    if let Some(rect) = pin.editor.font_picker.last_caret_rect {
                        return rect;
                    }
                    if let Some(tb) = &self.pin_toolbar
                        && tb.pin_id == pin_id
                    {
                        let st = pin.editor.toolbar_state();
                        if let Some((sx, sy, _, sh)) = tb.layout(&st).font_search_rect() {
                            return CaretRectLogical::new(
                                (sx + 24.0).round() as i32,
                                sy.round() as i32,
                                2,
                                sh.round().max(18.0) as i32,
                            );
                        }
                    }
                }
            }
            ActiveTextTarget::Overlay(_) => {
                if let Some(ov) = &self.overlay
                    && let Some(ts) = &ov.editor.text_session
                {
                    if let Some(rect) = ts.last_caret_rect {
                        return rect;
                    }
                    if let Some((_, rect)) = ov.active_selection() {
                        let h = (ts.style.font_size * 1.35).round().max(16.0) as i32;
                        return CaretRectLogical::new(
                            rect.x + ts.canvas_x.round() as i32,
                            rect.y + ts.canvas_y.round() as i32,
                            2,
                            h,
                        );
                    }
                }
            }
            ActiveTextTarget::Pin(pin_id) => {
                if let Some(pin) = self.pins.iter().find(|p| p.id == pin_id)
                    && let Some(ts) = &pin.editor.text_session
                {
                    if let Some(rect) = ts.last_caret_rect {
                        return rect;
                    }
                    let pad = pin.transform.shadow_pad as f32;
                    let zoom = pin.transform.zoom;
                    let h = (ts.style.font_size * 1.35 * zoom).round().max(16.0) as i32;
                    return CaretRectLogical::new(
                        (pad + ts.canvas_x * zoom).round() as i32,
                        (pad + ts.canvas_y * zoom).round() as i32,
                        2,
                        h,
                    );
                }
            }
            ActiveTextTarget::RecordHudFontSearch => {
                if let Some(rec) = &self.active_recording {
                    if let Some(rect) = rec.hud.editor.font_picker.last_caret_rect {
                        return rect;
                    }
                    if let Some((sx, sy, _, sh)) = rec.hud.toolbar_layout().font_search_rect() {
                        return CaretRectLogical::new(
                            (sx + 24.0).round() as i32,
                            sy.round() as i32,
                            2,
                            sh.round().max(18.0) as i32,
                        );
                    }
                }
            }
            ActiveTextTarget::RecordHud => {
                if let Some(rec) = &self.active_recording
                    && let Some(ts) = &rec.hud.editor.text_session
                {
                    if let Some(rect) = ts.last_caret_rect {
                        return rect;
                    }
                    let h = (ts.style.font_size * 1.35).round().max(16.0) as i32;
                    return CaretRectLogical::new(
                        rec.hud.record_rect.x + ts.canvas_x.round() as i32,
                        rec.hud.record_rect.y + ts.canvas_y.round() as i32,
                        2,
                        h,
                    );
                }
            }
        }
        CaretRectLogical::new(16, 16, 2, 22)
    }

    pub(super) fn enable_ime_for_active_editor(&mut self) {
        let Some(target) = self.active_text_target() else {
            return;
        };
        let Some(target_surface) = self.surface_for_text_target(target) else {
            return;
        };
        if self.ime_entered_surface.as_ref() != Some(&target_surface) {
            return;
        }
        let Some(ti) = self.text_input.clone() else {
            return;
        };

        let caret = self.current_caret_rect_fallback(target);
        let surrounding = match self.active_text_input_mut() {
            Some(ime) => {
                ime.ime_entered = true;
                ime.ime_enabled = true;
                ime.surrounding_text_window()
            }
            None => return,
        };

        ti.enable();
        ti.set_content_type(ContentHint::None, ContentPurpose::Normal);
        ti.set_surrounding_text(surrounding.0.clone(), surrounding.1, surrounding.2);
        ti.set_cursor_rectangle(caret.x, caret.y, caret.w, caret.h);
        ti.commit();

        if let Some(ime) = self.active_text_input_mut() {
            ime.record_client_commit();
        }
        self.ime_enabled_surface = Some(target_surface.clone());
        self.last_sent_surrounding = Some(surrounding);
        self.last_sent_cursor_rect = Some(caret);

        // Required by text-input-v3 v2 so committed cursor_rectangle applies on the surface.
        target_surface.commit();
        let _ = self.conn.flush();
    }

    pub(super) fn disable_ime(&mut self) {
        if let Some(ov) = &mut self.overlay {
            let _ = ov.editor.font_picker.search.on_disable();
            if let Some(ts) = &mut ov.editor.text_session {
                let _ = ts.ime.on_disable();
            }
        }
        for pin in &mut self.pins {
            let _ = pin.editor.font_picker.search.on_disable();
            if let Some(ts) = &mut pin.editor.text_session {
                let _ = ts.ime.on_disable();
            }
        }
        if let Some(rec) = &mut self.active_recording {
            let _ = rec.hud.editor.font_picker.search.on_disable();
            if let Some(ts) = &mut rec.hud.editor.text_session {
                let _ = ts.ime.on_disable();
            }
        }
        self.last_sent_cursor_rect = None;
        self.last_sent_surrounding = None;

        if let Some(prev_surface) = self.ime_enabled_surface.take() {
            if let Some(ti) = &self.text_input {
                ti.disable();
                ti.commit();
                if let Some(ime) = self.active_text_input_mut() {
                    ime.record_client_commit();
                }
            }
            prev_surface.commit();
            let _ = self.conn.flush();
        }
    }

    /// Cleanly disable IME on the previous target and re-enable it on the newly active target
    /// (font search input when font picker opens, or active [`TextEditSession`] when it closes).
    pub(super) fn retarget_ime_after_font_picker_toggle(&mut self) {
        self.disable_ime();
        if let Some(target) = self.active_text_target() {
            self.redraw_active_text_surface_now(target);
            self.enable_ime_for_active_editor();
        }
    }

    pub(super) fn sync_ime_state(
        &mut self,
        change_cause: Option<ChangeCause>,
        force_surface_commit: bool,
    ) {
        let Some(target) = self.active_text_target() else {
            return;
        };
        let Some(target_surface) = self.surface_for_text_target(target) else {
            return;
        };
        if self.ime_entered_surface.as_ref() != Some(&target_surface)
            || self.ime_enabled_surface.as_ref() != Some(&target_surface)
        {
            return;
        }
        let Some(ti) = self.text_input.clone() else {
            return;
        };

        let caret = self.current_caret_rect_fallback(target);
        let surrounding = match self.active_text_input() {
            Some(ime) if ime.ime_enabled => ime.surrounding_text_window(),
            _ => return,
        };

        let surrounding_changed = self.last_sent_surrounding.as_ref() != Some(&surrounding);
        let caret_changed = self.last_sent_cursor_rect != Some(caret);
        if !surrounding_changed && !caret_changed && change_cause.is_none() {
            return;
        }

        if surrounding_changed {
            ti.set_surrounding_text(surrounding.0.clone(), surrounding.1, surrounding.2);
            self.last_sent_surrounding = Some(surrounding);
        }
        if let Some(cause) = change_cause {
            ti.set_text_change_cause(cause);
        }
        if caret_changed {
            ti.set_cursor_rectangle(caret.x, caret.y, caret.w, caret.h);
            self.last_sent_cursor_rect = Some(caret);
        }
        ti.commit();
        if let Some(ime) = self.active_text_input_mut() {
            ime.record_client_commit();
        }
        if force_surface_commit {
            target_surface.commit();
            let _ = self.conn.flush();
        }
    }

    pub(super) fn on_caret_tick(&mut self) {
        self.tick_vision_timers();
        if let Some(ov) = &mut self.overlay {
            let mut dirty = false;
            if let Some(ts) = &mut ov.editor.text_session {
                let vis = ts.caret_visible_now();
                if vis != ts.last_caret_visible {
                    ts.last_caret_visible = vis;
                    dirty = true;
                }
            }
            if ov.editor.font_picker.open {
                let vis = ov.editor.font_picker.caret_visible_now();
                if vis != ov.editor.font_picker.last_caret_visible {
                    ov.editor.font_picker.last_caret_visible = vis;
                    dirty = true;
                }
            }
            if ov.delay_input_focused() {
                let vis = ov.delay_caret_visible_now();
                if vis != ov.delay_last_caret_visible {
                    ov.delay_last_caret_visible = vis;
                    dirty = true;
                }
            }
            if dirty && let Some(idx) = ov.selected_monitor_idx() {
                ov.mark_dirty(idx);
            }
        }
        let mut dirty_toolbar_pin: Option<u64> = None;
        for pin in &mut self.pins {
            if !pin.annotating {
                continue;
            }
            if let Some(ts) = &mut pin.editor.text_session {
                let vis = ts.caret_visible_now();
                if vis != ts.last_caret_visible {
                    ts.last_caret_visible = vis;
                    pin.mark_dirty();
                }
            }
            if pin.editor.font_picker.open {
                let vis = pin.editor.font_picker.caret_visible_now();
                if vis != pin.editor.font_picker.last_caret_visible {
                    pin.editor.font_picker.last_caret_visible = vis;
                    dirty_toolbar_pin = Some(pin.id);
                }
            }
        }
        if let Some(pid) = dirty_toolbar_pin
            && let Some(tb) = &mut self.pin_toolbar
            && tb.pin_id == pid
        {
            tb.needs_redraw = true;
        }
        let mut need_tray_sync = false;
        if let Some(rec) = &mut self.active_recording {
            if rec.hud.annotating {
                if let Some(ts) = &mut rec.hud.editor.text_session {
                    let vis = ts.caret_visible_now();
                    if vis != ts.last_caret_visible {
                        ts.last_caret_visible = vis;
                        rec.hud.needs_redraw = true;
                    }
                }
                if rec.hud.editor.font_picker.open {
                    let vis = rec.hud.editor.font_picker.caret_visible_now();
                    if vis != rec.hud.editor.font_picker.last_caret_visible {
                        rec.hud.editor.font_picker.last_caret_visible = vis;
                        rec.hud.needs_redraw = true;
                    }
                }
            }
            let status = rec.recorder.status();
            rec.hud
                .update_status(status.elapsed, status.paused, rec.finalizing);
            let secs = status.elapsed.as_secs();
            if secs != rec.last_synced_secs || status.paused != rec.last_synced_paused {
                rec.last_synced_secs = secs;
                rec.last_synced_paused = status.paused;
                need_tray_sync = true;
            }
        }
        if need_tray_sync {
            self.sync_tray();
        }
    }

    pub(super) fn redraw_active_text_surface_now(&mut self, target: ActiveTextTarget) {
        match target {
            ActiveTextTarget::OverlayFontSearch(idx) | ActiveTextTarget::Overlay(idx) => {
                if let Some(ov) = &mut self.overlay
                    && let Some(mon) = ov.monitors.get_mut(idx)
                {
                    mon.needs_redraw = true;
                    if mon.configured && !mon.frame_pending {
                        ov.draw_monitor(idx, &self.keymap, &mut self.text_engine, &self.qh);
                    }
                }
            }
            ActiveTextTarget::PinFontSearch(pin_id) => {
                if let Some(tb) = &mut self.pin_toolbar
                    && tb.pin_id == pin_id
                {
                    tb.needs_redraw = true;
                    if tb.configured
                        && !tb.frame_pending
                        && let Some(pin_idx) = self.pins.iter().position(|p| p.id == pin_id)
                    {
                        let st = self.pins[pin_idx].editor.toolbar_state();
                        let caret = tb.draw(&st, &self.keymap, &mut self.text_engine, &self.qh);
                        if let Some(rect) = caret {
                            self.pins[pin_idx].editor.font_picker.last_caret_rect = Some(rect);
                        }
                    }
                }
            }
            ActiveTextTarget::Pin(pin_id) => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                    pin.mark_dirty();
                    let can_draw = pin
                        .surface
                        .as_ref()
                        .is_some_and(|s| s.configured && !s.frame_pending);
                    if can_draw {
                        pin.draw(&self.keymap, &mut self.text_engine, &self.qh);
                    }
                }
            }
            ActiveTextTarget::RecordHudFontSearch | ActiveTextTarget::RecordHud => {
                if let Some(rec) = &mut self.active_recording {
                    rec.hud.needs_redraw = true;
                    if rec.hud.configured && !rec.hud.frame_pending {
                        rec.hud.draw(&self.keymap, &mut self.text_engine, &self.qh);
                    }
                }
            }
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for DaemonState {
    fn event(
        state: &mut Self,
        _proxy: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                state.ime_entered_surface = Some(surface);
                state.last_sent_cursor_rect = None;
                state.last_sent_surrounding = None;
                if let Some(ime) = state.active_text_input_mut() {
                    ime.on_enter();
                }
                state.enable_ime_for_active_editor();
            }
            zwp_text_input_v3::Event::Leave { surface } => {
                if state.ime_entered_surface.as_ref() == Some(&surface) {
                    state.ime_entered_surface = None;
                    state.ime_enabled_surface = None;
                    state.last_sent_cursor_rect = None;
                    state.last_sent_surrounding = None;
                    let target = state.active_text_target();
                    if let Some(ime) = state.active_text_input_mut() {
                        let _ = ime.on_leave();
                    }
                    if let Some(t) = target {
                        match t {
                            ActiveTextTarget::OverlayFontSearch(idx)
                            | ActiveTextTarget::Overlay(idx) => {
                                if let Some(ov) = &mut state.overlay {
                                    ov.mark_dirty(idx);
                                }
                            }
                            ActiveTextTarget::PinFontSearch(pin_id) => {
                                if let Some(tb) = &mut state.pin_toolbar
                                    && tb.pin_id == pin_id
                                {
                                    tb.needs_redraw = true;
                                }
                            }
                            ActiveTextTarget::Pin(pin_id) => {
                                if let Some(pin) = state.pins.iter_mut().find(|p| p.id == pin_id) {
                                    pin.mark_dirty();
                                }
                            }
                            ActiveTextTarget::RecordHudFontSearch | ActiveTextTarget::RecordHud => {
                                if let Some(rec) = &mut state.active_recording {
                                    rec.hud.needs_redraw = true;
                                }
                            }
                        }
                    }
                }
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                if let Some(ime) = state.active_text_input_mut() {
                    ime.queue_preedit(text, cursor_begin, cursor_end);
                }
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                if let Some(ime) = state.active_text_input_mut() {
                    ime.queue_commit(text);
                }
            }
            zwp_text_input_v3::Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                if let Some(ime) = state.active_text_input_mut() {
                    ime.queue_delete_surrounding(before_length, after_length);
                }
            }
            zwp_text_input_v3::Event::Done { serial } => {
                let Some(target) = state.active_text_target() else {
                    return;
                };
                let outcome = match state.active_text_input_mut() {
                    Some(ime) => ime.on_done(serial),
                    None => return,
                };
                if outcome.changed {
                    match target {
                        ActiveTextTarget::OverlayFontSearch(_) => {
                            if let Some(ov) = &mut state.overlay {
                                ov.editor.font_picker.reset_caret_blink();
                                if outcome.text_changed {
                                    ov.editor.rebuild_font_entries(&state.text_engine);
                                }
                            }
                        }
                        ActiveTextTarget::PinFontSearch(pin_id) => {
                            if let Some(pin) = state.pins.iter_mut().find(|p| p.id == pin_id) {
                                pin.editor.font_picker.reset_caret_blink();
                                if outcome.text_changed {
                                    pin.editor.rebuild_font_entries(&state.text_engine);
                                }
                            }
                        }
                        ActiveTextTarget::Overlay(_) => {
                            if let Some(ov) = &mut state.overlay
                                && let Some(ts) = &mut ov.editor.text_session
                            {
                                ts.reset_caret_blink();
                            }
                        }
                        ActiveTextTarget::Pin(pin_id) => {
                            if let Some(pin) = state.pins.iter_mut().find(|p| p.id == pin_id)
                                && let Some(ts) = &mut pin.editor.text_session
                            {
                                ts.reset_caret_blink();
                            }
                        }
                        ActiveTextTarget::RecordHudFontSearch => {
                            if let Some(rec) = &mut state.active_recording {
                                rec.hud.editor.font_picker.reset_caret_blink();
                                if outcome.text_changed {
                                    rec.hud.editor.rebuild_font_entries(&state.text_engine);
                                }
                            }
                        }
                        ActiveTextTarget::RecordHud => {
                            if let Some(rec) = &mut state.active_recording
                                && let Some(ts) = &mut rec.hud.editor.text_session
                            {
                                ts.reset_caret_blink();
                            }
                        }
                    }
                    state.redraw_active_text_surface_now(target);
                    state.sync_ime_state(None, true);
                } else if outcome.serial_matched {
                    state.sync_ime_state(None, true);
                }
            }
            _ => {}
        }
    }
}
