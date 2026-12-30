//! `CaptureDeck` interactive controls for [`CaptureOverlay`]: shared Cursor & Delay Timer
//! toggles, compact Delay & Record Settings popovers, custom numeric duration keyboard input,
//! split-wheel Format/FPS quick-adjust, and pre-record countdown triggers.

use std::time::Instant;

use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};

use crate::wayland::toolbar::{DeckMode, ToolbarHit};

use super::{CaptureOverlay, OverlayPhase, OverlayPointerOutcome};

const DELAY_CARET_BLINK_MS: u128 = 530;

impl CaptureOverlay {
    /// Scroll the open font picker popover or quick-adjust `CaptureDeck` wheel controls
    /// (Delay Timer `0–15s`, Record Format circular wrap, Record FPS clamped).
    pub fn on_pointer_axis(&mut self, monitor_idx: usize, pos: (f64, f64), steps: f32) -> bool {
        let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
        else {
            return false;
        };
        if sel_mon != monitor_idx {
            return false;
        }
        let layout = self.toolbar_layout(monitor_idx, rect);
        if self.editor.is_font_picker_open() {
            let over_panel = layout.font_picker_rect.is_some_and(|(x, y, w, h)| {
                let px = pos.0 as f32;
                let py = pos.1 as f32;
                px >= x && px <= x + w && py >= y && py <= y + h
            });
            if over_panel {
                if self.editor.scroll_font_picker(steps) {
                    self.update_hover_state(monitor_idx, pos);
                    self.mark_dirty(monitor_idx);
                }
                return true;
            }
        }
        if let Some(hit) = layout.wheel_hit_test(pos.0, pos.1)
            && self.handle_deck_wheel(hit, steps)
        {
            self.update_hover_state(monitor_idx, pos);
            return true;
        }
        if !layout.contains_any_capsule(pos.0, pos.1)
            && self.hit_test_qr_pill(monitor_idx, rect, pos).is_some()
            && self.cycle_active_qr(steps)
        {
            self.update_hover_state(monitor_idx, pos);
            return true;
        }
        false
    }
    /// Return `true` when the Delay Timer Popover's custom numeric input currently has focus.
    pub fn delay_input_focused(&self) -> bool {
        !self.standalone
            && !self.live_mode
            && self.delay_popover.open
            && self.delay_popover.input_focused
    }

    /// Return current caret visibility for the Delay custom numeric input box (530ms blink).
    pub fn delay_caret_visible_now(&self) -> bool {
        if !self.delay_input_focused() {
            return false;
        }
        (self.delay_caret_epoch.elapsed().as_millis() / DELAY_CARET_BLINK_MS).is_multiple_of(2)
    }

    pub(crate) fn reset_delay_caret_blink(&mut self) {
        self.delay_caret_epoch = Instant::now();
        self.delay_last_caret_visible = true;
    }

    /// Close both compact `CaptureDeck` popovers and unfocus custom delay input.
    /// Returns `true` if either popover was open.
    pub fn close_deck_popovers(&mut self) -> bool {
        let mut changed = false;
        if self.delay_popover.input_focused {
            self.delay_popover.commit_and_unfocus();
            changed = true;
        }
        if self.delay_popover.open {
            self.delay_popover.open = false;
            changed = true;
        }
        if self.record_popover.open {
            self.record_popover.open = false;
            changed = true;
        }
        changed
    }

    /// Close Delay Timer Popover only (committing any typed custom duration).
    pub fn close_delay_popover(&mut self) -> bool {
        let mut changed = false;
        if self.delay_popover.input_focused {
            self.delay_popover.commit_and_unfocus();
            changed = true;
        }
        if self.delay_popover.open {
            self.delay_popover.open = false;
            changed = true;
        }
        changed
    }

    /// Close Record Settings Popover only.
    pub fn close_record_popover(&mut self) -> bool {
        if self.record_popover.open {
            self.record_popover.open = false;
            true
        } else {
            false
        }
    }

    /// Toggle the compact Delay Timer Popover (mutually exclusive with Record/Color/Font popovers).
    pub fn toggle_delay_popover(&mut self) -> OverlayPointerOutcome {
        if self.standalone || self.live_mode {
            return OverlayPointerOutcome::None;
        }
        if self.delay_popover.open {
            self.close_delay_popover();
            return OverlayPointerOutcome::None;
        }
        self.record_popover.open = false;
        self.editor.color_picker_open = false;
        let _ = self.editor.cancel_eyedropper();
        let was_font_open = self.editor.close_font_picker();
        let ended_text = self.editor.commit_text_session();
        self.delay_popover.open = true;
        self.delay_popover.input_focused = false;
        self.delay_popover.input_text = self.delay_popover.delay_secs.to_string();
        if was_font_open {
            OverlayPointerOutcome::ImeRetarget
        } else if ended_text {
            OverlayPointerOutcome::ImeDisable
        } else {
            OverlayPointerOutcome::None
        }
    }

    /// Toggle the compact Record Settings Popover (mutually exclusive with Delay/Color/Font).
    pub fn toggle_record_popover(&mut self) -> OverlayPointerOutcome {
        if self.standalone || self.live_mode || self.deck_mode != DeckMode::Record {
            return OverlayPointerOutcome::None;
        }
        if self.record_popover.open {
            self.record_popover.open = false;
            return OverlayPointerOutcome::None;
        }
        self.close_delay_popover();
        self.editor.color_picker_open = false;
        let _ = self.editor.cancel_eyedropper();
        let was_font_open = self.editor.close_font_picker();
        let ended_text = self.editor.commit_text_session();
        self.record_popover.open = true;
        if was_font_open {
            OverlayPointerOutcome::ImeRetarget
        } else if ended_text {
            OverlayPointerOutcome::ImeDisable
        } else {
            OverlayPointerOutcome::None
        }
    }

    /// Handle keyboard input while the Delay Timer Popover's custom numeric input is focused.
    ///
    /// Returns `true` when the key event was consumed (suppressing single-key tool shortcuts).
    pub fn handle_delay_input_key(&mut self, event: &KeyEvent, mods: &Modifiers) -> bool {
        if !self.delay_input_focused() {
            return false;
        }
        if mods.ctrl || mods.alt || mods.logo {
            return true;
        }
        match event.keysym {
            Keysym::Escape => {
                self.close_delay_popover();
                if let Some(idx) = self.selected_monitor_idx() {
                    self.mark_dirty(idx);
                }
            }
            Keysym::Return | Keysym::KP_Enter => {
                self.delay_popover.commit_and_unfocus();
                if let Some(idx) = self.selected_monitor_idx() {
                    self.mark_dirty(idx);
                }
            }
            Keysym::BackSpace => {
                if self.delay_popover.backspace() {
                    self.reset_delay_caret_blink();
                    if let Some(idx) = self.selected_monitor_idx() {
                        self.mark_dirty(idx);
                    }
                }
            }
            Keysym::Delete => {
                self.delay_popover.input_text.clear();
                self.delay_popover.delay_secs = 0;
                self.reset_delay_caret_blink();
                if let Some(idx) = self.selected_monitor_idx() {
                    self.mark_dirty(idx);
                }
            }
            Keysym::Up => {
                self.delay_popover.step(1);
                self.reset_delay_caret_blink();
                if let Some(idx) = self.selected_monitor_idx() {
                    self.mark_dirty(idx);
                }
            }
            Keysym::Down => {
                self.delay_popover.step(-1);
                self.reset_delay_caret_blink();
                if let Some(idx) = self.selected_monitor_idx() {
                    self.mark_dirty(idx);
                }
            }
            other => {
                if let Some(digit) = keysym_to_ascii_digit(other)
                    && self.delay_popover.push_digit(digit)
                {
                    self.reset_delay_caret_blink();
                    if let Some(idx) = self.selected_monitor_idx() {
                        self.mark_dirty(idx);
                    }
                }
            }
        }
        true
    }

    /// Apply a scroll-wheel delta over `CaptureDeck` & Delay Popover quick-adjust targets
    /// (`DeckTimerToggle`, `DelayCustomInput`, `DelayStep`, `RecordSummaryFormat`,
    /// `RecordSummaryFps`).
    ///
    /// Accumulates fractional axis steps and emits at most one discrete step per notch to prevent
    /// runaway multi-step jumps.
    pub(super) fn handle_deck_wheel(&mut self, hit: ToolbarHit, steps: f32) -> bool {
        if self.standalone || self.live_mode || !steps.is_finite() || steps.abs() < 1e-4 {
            return false;
        }
        if !matches!(
            hit,
            ToolbarHit::DeckTimerToggle
                | ToolbarHit::DelayCustomInput
                | ToolbarHit::DelayStep(_)
                | ToolbarHit::RecordSummaryFormat
                | ToolbarHit::RecordSummaryFps
        ) {
            return false;
        }
        let (prev_hit, accum) = &mut self.deck_scroll_accum;
        if *prev_hit != Some(hit) {
            *prev_hit = Some(hit);
            *accum = 0.0;
        }
        *accum += steps;
        if accum.abs() < 1.0 {
            return true;
        }
        let delta = if *accum > 0.0 { 1 } else { -1 };
        *accum = 0.0;

        let changed = match hit {
            ToolbarHit::DeckTimerToggle
            | ToolbarHit::DelayCustomInput
            | ToolbarHit::DelayStep(_) => {
                let keep_focus =
                    hit == ToolbarHit::DelayCustomInput && self.delay_popover.input_focused;
                let changed = self.delay_popover.step(delta);
                if keep_focus {
                    self.reset_delay_caret_blink();
                } else {
                    self.delay_popover.input_focused = false;
                }
                changed
            }
            ToolbarHit::RecordSummaryFormat => self.record_popover.cycle_format(delta),
            ToolbarHit::RecordSummaryFps => self.record_popover.step_fps(delta),
            _ => false,
        };
        if changed && let Some(idx) = self.selected_monitor_idx() {
            self.mark_dirty(idx);
        }
        true
    }

    /// Handle clicks on `CaptureDeck` / Delay Popover / Record Popover controls.
    ///
    /// Returns `Some(outcome)` when `hit` was handled by deck logic, or `None` to fall through.
    pub(super) fn handle_deck_hit(
        &mut self,
        monitor_idx: usize,
        pos: (f64, f64),
        hit: ToolbarHit,
    ) -> Option<OverlayPointerOutcome> {
        // Clicking any other control while custom delay input is focused commits & blurs it first.
        if self.delay_popover.input_focused && hit != ToolbarHit::DelayCustomInput {
            self.delay_popover.commit_and_unfocus();
        }
        match hit {
            ToolbarHit::DeckPanel
            | ToolbarHit::DelayPopoverPanel
            | ToolbarHit::RecordPopoverPanel => Some(OverlayPointerOutcome::None),
            ToolbarHit::DeckMode(mode) => {
                let out = self.set_deck_mode(mode);
                self.update_hover_state(monitor_idx, pos);
                Some(out)
            }
            ToolbarHit::DeckCursorToggle => match self.deck_mode {
                DeckMode::Record => {
                    self.record_popover.show_cursor = !self.record_popover.show_cursor;
                    self.mark_dirty(monitor_idx);
                    Some(OverlayPointerOutcome::None)
                }
                DeckMode::Photo => Some(OverlayPointerOutcome::TogglePhotoCursor),
                DeckMode::Scroll => {
                    self.capture_show_cursor = !self.capture_show_cursor;
                    self.mark_dirty(monitor_idx);
                    Some(OverlayPointerOutcome::SyncCaptureCursor(
                        self.capture_show_cursor,
                    ))
                }
            },
            ToolbarHit::DeckTimerToggle => {
                let out = self.toggle_delay_popover();
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
                Some(out)
            }
            ToolbarHit::RecordSummaryFormat | ToolbarHit::RecordSummaryFps => {
                let out = self.toggle_record_popover();
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
                Some(out)
            }
            ToolbarHit::DelayPreset(secs) => {
                self.delay_popover.set_delay(secs);
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
                Some(OverlayPointerOutcome::None)
            }
            ToolbarHit::DelayStep(delta) => {
                self.delay_popover.step(i32::from(delta));
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
                Some(OverlayPointerOutcome::None)
            }
            ToolbarHit::DelayCustomInput => {
                self.delay_popover.focus_input();
                self.reset_delay_caret_blink();
                self.mark_dirty(monitor_idx);
                Some(OverlayPointerOutcome::None)
            }
            ToolbarHit::DelayRecapture => {
                let secs = self.delay_popover.delay_secs;
                if secs == 0 {
                    return Some(OverlayPointerOutcome::None);
                }
                self.close_deck_popovers();
                match self.deck_mode {
                    DeckMode::Photo => {
                        let _ = self.editor.close_font_picker();
                        let _ = self.editor.commit_text_session();
                        Some(OverlayPointerOutcome::ScheduleDelayRecapture(secs))
                    }
                    DeckMode::Record => {
                        self.record_countdown_remaining = Some(secs);
                        self.update_hover_state(monitor_idx, pos);
                        self.mark_dirty(monitor_idx);
                        Some(OverlayPointerOutcome::StartRecordCountdown(secs))
                    }
                    DeckMode::Scroll => {
                        self.scroll_countdown_remaining = Some(secs);
                        self.update_hover_state(monitor_idx, pos);
                        self.mark_dirty(monitor_idx);
                        Some(OverlayPointerOutcome::StartScrollCountdown(secs))
                    }
                }
            }
            ToolbarHit::RecordFormat(fmt) => {
                self.record_popover.select_format(fmt);
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
                Some(OverlayPointerOutcome::None)
            }
            ToolbarHit::RecordFps(fps) => {
                self.record_popover.fps = fps;
                self.mark_dirty(monitor_idx);
                Some(OverlayPointerOutcome::None)
            }
            ToolbarHit::RecordSystemAudio => {
                if self.record_popover.format.supports_audio() {
                    self.record_popover.system_audio = !self.record_popover.system_audio;
                    self.mark_dirty(monitor_idx);
                }
                Some(OverlayPointerOutcome::None)
            }
            ToolbarHit::RecordMicAudio => {
                if self.record_popover.format.supports_audio() {
                    self.record_popover.mic_audio = !self.record_popover.mic_audio;
                    self.mark_dirty(monitor_idx);
                }
                Some(OverlayPointerOutcome::None)
            }
            ToolbarHit::RecordStart => {
                self.close_deck_popovers();
                let _ = self.editor.close_font_picker();
                let _ = self.editor.commit_text_session();
                if self.record_countdown_remaining.is_some() {
                    self.record_countdown_remaining = None;
                    self.mark_dirty(monitor_idx);
                    return Some(OverlayPointerOutcome::CancelRecordCountdown);
                }
                let delay = self.delay_popover.delay_secs;
                if delay > 0 {
                    self.record_countdown_remaining = Some(delay);
                    self.mark_dirty(monitor_idx);
                    Some(OverlayPointerOutcome::StartRecordCountdown(delay))
                } else {
                    Some(OverlayPointerOutcome::StartRecording(
                        self.current_record_options(),
                    ))
                }
            }
            ToolbarHit::ScrollStart => {
                self.close_deck_popovers();
                let _ = self.editor.close_font_picker();
                let _ = self.editor.commit_text_session();
                if self.scroll_countdown_remaining.is_some() {
                    self.scroll_countdown_remaining = None;
                    self.mark_dirty(monitor_idx);
                    return Some(OverlayPointerOutcome::CancelScrollCountdown);
                }
                let delay = self.delay_popover.delay_secs;
                if delay > 0 {
                    self.scroll_countdown_remaining = Some(delay);
                    self.mark_dirty(monitor_idx);
                    Some(OverlayPointerOutcome::StartScrollCountdown(delay))
                } else {
                    Some(OverlayPointerOutcome::StartScroll)
                }
            }
            _ => None,
        }
    }
}

fn keysym_to_ascii_digit(keysym: Keysym) -> Option<char> {
    let raw = keysym.raw();
    if (0x0030..=0x0039).contains(&raw) {
        Some((raw as u8) as char)
    } else if (0xffb0..=0xffb9).contains(&raw) {
        Some(((raw - 0xffb0) as u8 + b'0') as char)
    } else {
        None
    }
}
