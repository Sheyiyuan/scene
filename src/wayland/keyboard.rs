//! Wayland keyboard protocol handler, text/font-picker key routing, and key-stroke conversion.

use std::time::Duration;

use calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::seat::keyboard::{
    KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers,
};
use wayland_client::{
    Connection, QueueHandle,
    protocol::{wl_keyboard, wl_surface},
};
use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::ChangeCause;

use crate::action::{Action, ActionScope, KeyStroke};

use super::{
    ActiveTextTarget, DaemonState,
    editor::{FontKeyOutcome, TextKeyOutcome},
};

impl DaemonState {
    pub(super) fn handle_key_press(&mut self, event: &KeyEvent, serial: u32) {
        // 1. If context menu is open, Escape dismisses it immediately.
        if self.context_menu.is_some() {
            if event.keysym == Keysym::Escape {
                self.close_context_menu();
            }
            return;
        }

        // 2. Active capture overlay / standalone annotate window handles keyboard input.
        if self.overlay.is_some() {
            if self
                .overlay
                .as_ref()
                .is_some_and(|ov| ov.live_mode || ov.capturing_live_frame)
            {
                return;
            }
            if self
                .overlay
                .as_ref()
                .is_some_and(super::overlay::CaptureOverlay::delay_input_focused)
            {
                if let Some(ov) = &mut self.overlay {
                    let _ = ov.handle_delay_input_key(event, &self.modifiers);
                }
                self.refresh_cursor_at_last_pointer();
                return;
            }
            let font_picker_open = self
                .overlay
                .as_ref()
                .is_some_and(|ov| ov.editor.is_font_picker_open());
            if font_picker_open {
                let outcome = self.overlay.as_mut().map_or(FontKeyOutcome::Ignored, |ov| {
                    ov.editor
                        .handle_font_picker_key(event, &self.modifiers, &self.text_engine)
                });
                match outcome {
                    FontKeyOutcome::Updated { query_changed } => {
                        if let Some(idx) =
                            self.overlay.as_ref().and_then(|o| o.selected_monitor_idx())
                        {
                            self.redraw_active_text_surface_now(
                                ActiveTextTarget::OverlayFontSearch(idx),
                            );
                            self.sync_ime_state(query_changed.then_some(ChangeCause::Other), true);
                        }
                    }
                    FontKeyOutcome::Applied => {
                        if let Some((style, recents)) = self
                            .overlay
                            .as_ref()
                            .map(|ov| (ov.editor.style.clone(), ov.editor.recent_fonts.clone()))
                        {
                            self.persist_style_if_changed(style, recents);
                        }
                        if let Some(ov) = &mut self.overlay {
                            ov.mark_all_dirty();
                        }
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Closed => {
                        if let Some(ov) = &mut self.overlay {
                            ov.mark_all_dirty();
                        }
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Ignored => {}
                }
                return;
            }

            let text_editing = self
                .overlay
                .as_ref()
                .is_some_and(|ov| ov.editor.is_text_editing());
            if text_editing {
                let outcome = self.overlay.as_mut().map_or(TextKeyOutcome::Ignored, |ov| {
                    ov.editor.handle_text_key(event, &self.modifiers)
                });
                match outcome {
                    TextKeyOutcome::Edited => {
                        if let Some(idx) =
                            self.overlay.as_ref().and_then(|o| o.selected_monitor_idx())
                        {
                            self.redraw_active_text_surface_now(ActiveTextTarget::Overlay(idx));
                            self.sync_ime_state(Some(ChangeCause::Other), true);
                        }
                    }
                    TextKeyOutcome::Committed | TextKeyOutcome::Cancelled => {
                        self.disable_ime();
                        if let Some(ov) = &mut self.overlay {
                            ov.mark_all_dirty();
                        }
                    }
                    TextKeyOutcome::Ignored => {}
                }
                return;
            }

            let standalone = self.overlay.as_ref().is_some_and(|ov| ov.standalone);
            let in_selected = self
                .overlay
                .as_ref()
                .is_some_and(|ov| ov.selected_monitor_idx().is_some());

            // Shift + Arrow keys resize selection by 1px in capture mode.
            if !standalone
                && self.modifiers.shift
                && !self.modifiers.ctrl
                && !self.modifiers.alt
                && !self.modifiers.logo
            {
                let resize_delta = match event.keysym {
                    Keysym::Up => Some((0, -1)),
                    Keysym::Down => Some((0, 1)),
                    Keysym::Left => Some((-1, 0)),
                    Keysym::Right => Some((1, 0)),
                    _ => None,
                };
                if let Some((dx, dy)) = resize_delta {
                    if let Some(ov) = &mut self.overlay {
                        ov.nudge(dx, dy, true);
                    }
                    return;
                }
            }

            if let Some(stroke) = key_event_to_stroke(event, &self.modifiers) {
                if !standalone
                    && in_selected
                    && (self.keymap.resolve(ActionScope::Global, &stroke, false)
                        == Some(Action::RecordRegion)
                        || (!stroke.ctrl
                            && !stroke.alt
                            && !stroke.shift
                            && !stroke.logo
                            && stroke.key == "R"))
                {
                    if let Some(ov) = &mut self.overlay {
                        let outcome = ov.set_deck_mode(super::toolbar::DeckMode::Record);
                        self.handle_overlay_pointer_outcome(outcome, Some(serial));
                        self.refresh_cursor_at_last_pointer();
                    }
                    return;
                }
                if in_selected
                    && let Some(action) = self.keymap.resolve(ActionScope::Annotate, &stroke, false)
                {
                    self.dispatch_action(action, Some(serial));
                    return;
                }
                if let Some(action) = self.keymap.resolve(ActionScope::Overlay, &stroke, false) {
                    if action == Action::OverlayCopy
                        && matches!(event.keysym, Keysym::Return | Keysym::KP_Enter)
                    {
                        self.deliver_overlay_selection(Some(serial));
                    } else {
                        self.dispatch_action(action, Some(serial));
                    }
                }
            }
            return;
        }

        // 2a. Active scrolling capture HUD handles Return (finish/copy) and Escape (cancel).
        if self.scroll_session.is_some() {
            if let Some(stroke) = key_event_to_stroke(event, &self.modifiers)
                && let Some(action) = self.keymap.resolve(ActionScope::Scroll, &stroke, false)
            {
                self.dispatch_action(action, Some(serial));
            }
            return;
        }

        // 2b. Active recording HUD in live annotation mode handles keyboard input.
        if self
            .active_recording
            .as_ref()
            .is_some_and(|rec| rec.hud.annotating && !rec.finalizing)
        {
            let font_picker_open = self
                .active_recording
                .as_ref()
                .is_some_and(|rec| rec.hud.editor.is_font_picker_open());
            if font_picker_open {
                let outcome =
                    self.active_recording
                        .as_mut()
                        .map_or(FontKeyOutcome::Ignored, |rec| {
                            rec.hud.editor.handle_font_picker_key(
                                event,
                                &self.modifiers,
                                &self.text_engine,
                            )
                        });
                match outcome {
                    FontKeyOutcome::Updated { query_changed } => {
                        self.redraw_active_text_surface_now(ActiveTextTarget::RecordHudFontSearch);
                        self.sync_ime_state(query_changed.then_some(ChangeCause::Other), true);
                    }
                    FontKeyOutcome::Applied => {
                        let persisted = self.active_recording.as_mut().map(|rec| {
                            rec.hud.needs_redraw = true;
                            (
                                rec.hud.editor.style.clone(),
                                rec.hud.editor.recent_fonts.clone(),
                            )
                        });
                        if let Some((style, recents)) = persisted {
                            self.persist_style_if_changed(style, recents);
                        }
                        self.sync_recording_hud_layer();
                        if let Some(rec) = &self.active_recording {
                            rec.hud.apply_input_region(&self.compositor_state);
                        }
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Closed => {
                        if let Some(rec) = &mut self.active_recording {
                            rec.hud.needs_redraw = true;
                        }
                        self.sync_recording_hud_layer();
                        if let Some(rec) = &self.active_recording {
                            rec.hud.apply_input_region(&self.compositor_state);
                        }
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Ignored => {}
                }
                return;
            }

            let text_editing = self
                .active_recording
                .as_ref()
                .is_some_and(|rec| rec.hud.editor.is_text_editing());
            if text_editing {
                let outcome = self
                    .active_recording
                    .as_mut()
                    .map_or(TextKeyOutcome::Ignored, |rec| {
                        rec.hud.editor.handle_text_key(event, &self.modifiers)
                    });
                match outcome {
                    TextKeyOutcome::Edited => {
                        self.redraw_active_text_surface_now(ActiveTextTarget::RecordHud);
                        self.sync_ime_state(Some(ChangeCause::Other), true);
                    }
                    TextKeyOutcome::Committed | TextKeyOutcome::Cancelled => {
                        self.disable_ime();
                        if let Some(rec) = &mut self.active_recording {
                            rec.hud.needs_redraw = true;
                        }
                        self.sync_recording_hud_layer();
                        if let Some(rec) = &self.active_recording {
                            rec.hud.apply_input_region(&self.compositor_state);
                            let _ = self.conn.flush();
                        }
                    }
                    TextKeyOutcome::Ignored => {}
                }
                return;
            }

            if event.keysym == Keysym::Escape {
                let closed_color = self.active_recording.as_mut().is_some_and(|rec| {
                    if rec.hud.editor.color_picker_open {
                        rec.hud.editor.color_picker_open = false;
                        rec.hud.needs_redraw = true;
                        true
                    } else {
                        false
                    }
                });
                if closed_color {
                    if let Some(rec) = &self.active_recording {
                        rec.hud.apply_input_region(&self.compositor_state);
                        let _ = self.conn.flush();
                    }
                } else {
                    self.set_recording_annotating(false);
                }
                return;
            }

            if let Some(stroke) = key_event_to_stroke(event, &self.modifiers)
                && let Some(action) = self.keymap.resolve(ActionScope::Annotate, &stroke, false)
            {
                self.dispatch_action(action, Some(serial));
            }
            return;
        }

        // 3. Focused pin window (or active pin toolbar font picker) routes keyboard input.
        let active_pin_id = self.focused_pin_id.or_else(|| self.annotating_pin_id());
        if let Some(pin_id) = active_pin_id {
            let (annotating, font_picker_open, text_editing) = self
                .pins
                .iter()
                .find(|p| p.id == pin_id)
                .map_or((false, false, false), |p| {
                    (
                        p.annotating,
                        p.editor.is_font_picker_open(),
                        p.editor.is_text_editing(),
                    )
                });

            if annotating && font_picker_open {
                let outcome = self.pins.iter_mut().find(|p| p.id == pin_id).map_or(
                    FontKeyOutcome::Ignored,
                    |p| {
                        p.editor
                            .handle_font_picker_key(event, &self.modifiers, &self.text_engine)
                    },
                );
                match outcome {
                    FontKeyOutcome::Updated { query_changed } => {
                        self.redraw_active_text_surface_now(ActiveTextTarget::PinFontSearch(
                            pin_id,
                        ));
                        self.sync_ime_state(query_changed.then_some(ChangeCause::Other), true);
                    }
                    FontKeyOutcome::Applied => {
                        let persisted = self.pins.iter_mut().find(|p| p.id == pin_id).map(|p| {
                            p.mark_dirty();
                            (p.editor.style.clone(), p.editor.recent_fonts.clone())
                        });
                        if let Some((style, recents)) = persisted {
                            self.persist_style_if_changed(style, recents);
                        }
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Closed => {
                        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                            pin.mark_dirty();
                        }
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Ignored => {}
                }
                return;
            }

            if annotating && text_editing {
                let outcome = self
                    .pins
                    .iter_mut()
                    .find(|p| p.id == pin_id)
                    .map_or(TextKeyOutcome::Ignored, |p| {
                        p.editor.handle_text_key(event, &self.modifiers)
                    });
                match outcome {
                    TextKeyOutcome::Edited => {
                        self.redraw_active_text_surface_now(ActiveTextTarget::Pin(pin_id));
                        self.sync_ime_state(Some(ChangeCause::Other), true);
                    }
                    TextKeyOutcome::Committed | TextKeyOutcome::Cancelled => {
                        self.disable_ime();
                        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                            pin.mark_dirty();
                        }
                        self.sync_pin_toolbar_if_active(pin_id);
                    }
                    TextKeyOutcome::Ignored => {}
                }
                return;
            }

            if let Some(stroke) = key_event_to_stroke(event, &self.modifiers) {
                if annotating {
                    if event.keysym == Keysym::Escape {
                        self.exit_pin_annotate(pin_id);
                        return;
                    }
                    if let Some(action) = self.keymap.resolve(ActionScope::Annotate, &stroke, false)
                    {
                        self.dispatch_action(action, Some(serial));
                        return;
                    }
                }
                if let Some(action) = self.keymap.resolve(ActionScope::Pin, &stroke, false) {
                    self.active_pin_target = Some(pin_id);
                    self.dispatch_action(action, Some(serial));
                    self.active_pin_target = None;
                }
            }
        }
    }
}

impl KeyboardHandler for DaemonState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.keyboard_focused = true;
            return;
        }
        if let Some(tb) = &self.pin_toolbar
            && tb.wl_surface() == surface
        {
            self.focused_pin_id = Some(tb.pin_id);
            return;
        }
        if let Some(pin) = self.pins.iter().find(|p| p.matches_surface(surface)) {
            self.focused_pin_id = Some(pin.id);
        }
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
        if let Some(menu) = &self.context_menu
            && menu.wl_surface() == surface
        {
            self.close_context_menu();
            return;
        }
        if let Some(rec) = &mut self.active_recording
            && rec.hud.wl_surface() == surface
        {
            if rec.hud.annotating && rec.hud.editor.close_font_picker() {
                rec.hud.needs_redraw = true;
                self.sync_recording_hud_layer();
                if let Some(rec) = &self.active_recording {
                    rec.hud.apply_input_region(&self.compositor_state);
                }
                self.retarget_ime_after_font_picker_toggle();
            }
            return;
        }
        if let Some(tb_pin_id) = self
            .pin_toolbar
            .as_ref()
            .filter(|tb| tb.wl_surface() == surface)
            .map(|tb| tb.pin_id)
        {
            let closed = self
                .pins
                .iter_mut()
                .find(|p| p.id == tb_pin_id)
                .is_some_and(|p| p.editor.close_font_picker());
            if closed {
                self.sync_pin_toolbar_if_active(tb_pin_id);
                self.retarget_ime_after_font_picker_toggle();
            }
            return;
        }
        if let Some(pin_id) = self
            .pins
            .iter()
            .find(|p| p.matches_surface(surface))
            .map(|p| p.id)
        {
            if self.focused_pin_id == Some(pin_id) {
                self.focused_pin_id = None;
            }
            if let Some(menu_id) = self
                .context_menu
                .as_ref()
                .filter(|m| m.pin_id == pin_id && !m.keyboard_focused)
                .map(|m| m.id)
            {
                // Wayland sends `wl_keyboard::leave(pin)` immediately before
                // `wl_keyboard::enter(context_menu)` during focus handoff to the newly
                // mapped menu. Defer dismissal briefly so that handoff does not kill the
                // menu right as it appears, while still closing if focus moved elsewhere.
                let _ = self.loop_handle.insert_source(
                    Timer::from_duration(Duration::from_millis(60)),
                    move |_, _, state| {
                        if state
                            .context_menu
                            .as_ref()
                            .is_some_and(|m| m.id == menu_id && !m.keyboard_focused)
                        {
                            state.close_context_menu();
                        }
                        TimeoutAction::Drop
                    },
                );
            }
        }
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.handle_key_press(&event, serial);
    }

    fn repeat_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.handle_key_press(&event, serial);
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        _event: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _raw_modifiers: RawModifiers,
        _layout: u32,
    ) {
        self.modifiers = modifiers;
        let shift = modifiers.shift;
        if let Some(ov) = &mut self.overlay {
            ov.on_shift_changed(shift);
        } else if let Some(rec) = &mut self.active_recording
            && rec.hud.annotating
            && rec.hud.editor.update_shift_modifier(shift)
        {
            rec.hud.needs_redraw = true;
        } else if let Some(pin_id) = self.annotating_pin_id()
            && let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id)
            && pin.editor.update_shift_modifier(shift)
        {
            pin.mark_dirty();
        }
    }
}

fn key_event_to_stroke(event: &KeyEvent, mods: &Modifiers) -> Option<KeyStroke> {
    let key = match event.keysym {
        Keysym::Escape => "Escape".to_owned(),
        Keysym::Return | Keysym::KP_Enter => "Return".to_owned(),
        Keysym::space => "Space".to_owned(),
        Keysym::Tab => "Tab".to_owned(),
        Keysym::BackSpace => "BackSpace".to_owned(),
        Keysym::Delete => "Delete".to_owned(),
        Keysym::Insert => "Insert".to_owned(),
        Keysym::Home => "Home".to_owned(),
        Keysym::End => "End".to_owned(),
        Keysym::Page_Up => "PageUp".to_owned(),
        Keysym::Page_Down => "PageDown".to_owned(),
        Keysym::Up => "Up".to_owned(),
        Keysym::Down => "Down".to_owned(),
        Keysym::Left => "Left".to_owned(),
        Keysym::Right => "Right".to_owned(),
        Keysym::plus | Keysym::KP_Add => "+".to_owned(),
        Keysym::minus | Keysym::KP_Subtract => "-".to_owned(),
        other => {
            let raw = other.raw();
            if (0x0041..=0x005a).contains(&raw) {
                ((raw as u8) as char).to_string()
            } else if (0x0061..=0x007a).contains(&raw) {
                ((raw as u8) as char).to_ascii_uppercase().to_string()
            } else if (0x0030..=0x0039).contains(&raw) {
                ((raw as u8) as char).to_string()
            } else if (0xffbe..=0xffc9).contains(&raw) {
                format!("F{}", raw - 0xffbe + 1)
            } else {
                return None;
            }
        }
    };

    Some(KeyStroke {
        ctrl: mods.ctrl,
        alt: mods.alt,
        shift: mods.shift,
        logo: mods.logo,
        key,
    })
}
