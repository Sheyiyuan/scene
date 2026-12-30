//! In-place pin second-pass annotation lifecycle, floating toolbar dispatch, and context menu.

use wayland_protocols::wp::text_input::zv3::client::zwp_text_input_v3::ChangeCause;

use crate::{action::Action, annotate::AnnotationTool};

use super::{
    ActiveTextTarget, DaemonState,
    pin::{ContextMenu, PinToolbarSurface},
    toolbar::{ToolbarAction, ToolbarHit},
};

impl DaemonState {
    pub(super) fn annotating_pin_id(&self) -> Option<u64> {
        self.pins.iter().find(|p| p.annotating).map(|p| p.id)
    }

    pub(super) fn toggle_pin_annotate(&mut self, pin_id: u64) {
        let already = self
            .pins
            .iter()
            .find(|p| p.id == pin_id)
            .is_some_and(|p| p.annotating);
        if already {
            self.exit_pin_annotate(pin_id);
        } else {
            self.enter_pin_annotate(pin_id);
        }
    }

    pub(super) fn enter_pin_annotate(&mut self, pin_id: u64) {
        self.close_context_menu();
        if let Some(prev_id) = self.annotating_pin_id() {
            if prev_id == pin_id {
                return;
            }
            self.exit_pin_annotate(prev_id);
        }

        let Some(pin_idx) = self.pins.iter().position(|p| p.id == pin_id) else {
            return;
        };
        {
            let pin = &mut self.pins[pin_idx];
            if pin.transform.ghost {
                pin.set_ghost(false, &self.compositor_state);
            }
            if pin.transform.collapsed {
                pin.toggle_collapse(&self.compositor_state);
            }
            pin.stop_drag();
            pin.annotating = true;
            pin.editor.set_default_style_and_recent(
                self.persisted_style.style.clone(),
                self.persisted_style.recent_fonts.clone(),
            );
            if pin.editor.active_tool.is_none() {
                pin.editor.active_tool = Some(AnnotationTool::Arrow);
            }
            pin.mark_dirty();
        }
        self.focused_pin_id = Some(pin_id);

        let mon_bounds = self.monitor_for_output(self.pins[pin_idx].output.as_ref());
        let tb_id = self.next_toolbar_id;
        self.next_toolbar_id += 1;
        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        match PinToolbarSurface::open_for_pin(
            tb_id,
            &self.pins[pin_idx],
            mon_bounds,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        ) {
            Ok(tb) => {
                self.pin_toolbar = Some(tb);
                let _ = self.conn.flush();
            }
            Err(err) => eprintln!("scene: failed to open pin annotation toolbar: {err}"),
        }
        self.sync_tray();
        self.refresh_cursor_at_last_pointer();
    }

    pub(super) fn exit_pin_annotate(&mut self, pin_id: u64) {
        let mut ended_ime = false;
        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
            let closed_font = pin.editor.close_font_picker();
            let ended_text = pin.editor.commit_text_session();
            ended_ime = closed_font || ended_text;
            pin.annotating = false;
            pin.editor.draft = None;
            pin.editor.selected_item = None;
            pin.mark_dirty();
        }
        if ended_ime {
            self.disable_ime();
        }
        if self
            .pin_toolbar
            .as_ref()
            .is_some_and(|tb| tb.pin_id == pin_id)
        {
            self.close_pin_toolbar();
        }
        self.refresh_cursor_at_last_pointer();
    }

    pub(super) fn sync_pin_toolbar_if_active(&mut self, pin_id: u64) {
        if !self
            .pin_toolbar
            .as_ref()
            .is_some_and(|tb| tb.pin_id == pin_id)
        {
            return;
        }
        let Some(pin_idx) = self.pins.iter().position(|p| p.id == pin_id) else {
            self.close_pin_toolbar();
            return;
        };
        let mon_bounds = self.monitor_for_output(self.pins[pin_idx].output.as_ref());
        if let Some(tb) = &mut self.pin_toolbar {
            tb.sync_geometry(&self.pins[pin_idx], mon_bounds, &self.compositor_state);
            let _ = self.conn.flush();
        }
    }

    pub(super) fn handle_pin_toolbar_hit(
        &mut self,
        pin_id: u64,
        hit: ToolbarHit,
        serial: Option<u32>,
    ) {
        match hit {
            ToolbarHit::Action(act) => match act {
                ToolbarAction::Save => {
                    self.active_pin_target = Some(pin_id);
                    self.dispatch_action(Action::PinSave, serial);
                    self.active_pin_target = None;
                }
                ToolbarAction::Copy => {
                    self.active_pin_target = Some(pin_id);
                    self.dispatch_action(Action::PinCopy, serial);
                    self.active_pin_target = None;
                }
                ToolbarAction::Done | ToolbarAction::Cancel => {
                    self.exit_pin_annotate(pin_id);
                }
                ToolbarAction::Pin
                | ToolbarAction::Ocr
                | ToolbarAction::LiveToggle
                | ToolbarAction::ToggleAnnotate
                | ToolbarAction::ClearAll => {}
            },
            other => {
                let mut outcome = Default::default();
                let mut next_persisted = None;
                if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                    outcome = pin.editor.apply_toolbar_hit(other, &self.text_engine);
                    if outcome.style_changed {
                        next_persisted =
                            Some((pin.editor.style.clone(), pin.editor.recent_fonts.clone()));
                    }
                    pin.mark_dirty();
                }
                if let Some((style, recents)) = next_persisted {
                    self.persist_style_if_changed(style, recents);
                }
                self.sync_pin_toolbar_if_active(pin_id);
                if outcome.ime_retarget {
                    self.retarget_ime_after_font_picker_toggle();
                } else if outcome.font_search_cleared {
                    self.redraw_active_text_surface_now(ActiveTextTarget::PinFontSearch(pin_id));
                    self.sync_ime_state(Some(ChangeCause::Other), true);
                } else if outcome.ended_text_session {
                    self.disable_ime();
                }
            }
        }
    }

    pub(super) fn open_pin_context_menu(&mut self, pin_idx: usize, pos_in_pin: (f64, f64)) {
        self.close_context_menu();
        let Some(pin) = self.pins.get(pin_idx) else {
            return;
        };
        let mon_bounds = self.monitor_for_output(pin.output.as_ref());
        let cursor_on_mon = (
            pin.transform.margin_x.round() as i32 + pos_in_pin.0.round() as i32,
            pin.transform.margin_y.round() as i32 + pos_in_pin.1.round() as i32,
        );
        let menu_id = self.next_menu_id;
        self.next_menu_id += 1;

        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        match ContextMenu::open_for_pin(
            menu_id,
            pin,
            cursor_on_mon,
            mon_bounds,
            &self.keymap,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        ) {
            Ok(menu) => {
                self.context_menu = Some(menu);
                let _ = self.conn.flush();
            }
            Err(err) => eprintln!("scene: failed to open context menu: {err}"),
        }
    }
}
