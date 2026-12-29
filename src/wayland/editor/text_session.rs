//! Multiline inline text editing session (`zwp_text_input_v3`) and keyboard handling.

use std::time::Instant;

use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};

use crate::{
    annotate::{AnnotationKind, AnnotationStyle},
    ime::{CaretRectLogical, TextInputState},
};

use super::CanvasEditor;

/// Live multiline text editing session backed by [`TextInputState`] (`zwp_text_input_v3`).
#[derive(Debug, Clone)]
pub struct TextEditSession {
    /// Anchor X in base-image logical coordinates.
    pub canvas_x: f32,
    /// Anchor Y in base-image logical coordinates.
    pub canvas_y: f32,
    /// Existing `AnnotationKind::Text` index when editing an existing item via double-click.
    pub editing_item_idx: Option<usize>,
    pub style: AnnotationStyle,
    pub ime: TextInputState,
    /// Most recently rendered caret rectangle in Wayland surface logical coordinates.
    pub last_caret_rect: Option<CaretRectLogical>,
    pub caret_blink_epoch: Instant,
    pub last_caret_visible: bool,
}

impl TextEditSession {
    pub fn new_at(canvas_x: f32, canvas_y: f32, style: AnnotationStyle) -> Self {
        Self {
            canvas_x,
            canvas_y,
            editing_item_idx: None,
            style,
            ime: TextInputState::new(),
            last_caret_rect: None,
            caret_blink_epoch: Instant::now(),
            last_caret_visible: true,
        }
    }

    pub fn edit_existing(
        idx: usize,
        canvas_x: f32,
        canvas_y: f32,
        existing_text: String,
        style: AnnotationStyle,
    ) -> Self {
        let mut ime = TextInputState::new();
        ime.set_text(existing_text);
        Self {
            canvas_x,
            canvas_y,
            editing_item_idx: Some(idx),
            style,
            ime,
            last_caret_rect: None,
            caret_blink_epoch: Instant::now(),
            last_caret_visible: true,
        }
    }

    pub fn caret_visible_now(&self) -> bool {
        if self.ime.has_preedit() {
            return true;
        }
        let elapsed_ms = self.caret_blink_epoch.elapsed().as_millis();
        (elapsed_ms / 550).is_multiple_of(2)
    }

    pub fn reset_caret_blink(&mut self) {
        self.caret_blink_epoch = Instant::now();
        self.last_caret_visible = true;
    }
}

/// Result returned by [`CanvasEditor::handle_text_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKeyOutcome {
    Ignored,
    Edited,
    Committed,
    Cancelled,
}

impl CanvasEditor {
    /// Commit any active [`TextEditSession`] into `self.doc`. Returns `true` if a session existed.
    pub fn commit_text_session(&mut self) -> bool {
        let Some(session) = self.text_session.take() else {
            return false;
        };
        let content = session.ime.text().to_owned();
        if let Some(idx) = session.editing_item_idx {
            if content.trim().is_empty() {
                self.doc.remove(idx);
                self.selected_item = None;
            } else {
                self.doc.set_item_style(idx, session.style);
                self.doc.update_text(idx, content);
                self.selected_item = Some(idx);
            }
        } else if !content.trim().is_empty() {
            let font_family = session.style.font_family.clone();
            let idx = self.doc.add(
                session.style,
                AnnotationKind::Text {
                    x: session.canvas_x,
                    y: session.canvas_y,
                    content,
                    font_family,
                },
            );
            self.selected_item = Some(idx);
        }
        true
    }

    /// Cancel any active [`TextEditSession`] without mutating `self.doc`. Returns `true` if a session existed.
    pub fn cancel_text_session(&mut self) -> bool {
        self.text_session.take().is_some()
    }

    /// Handle direct keyboard editing when [`TextEditSession`] is active.
    pub fn handle_text_key(&mut self, event: &KeyEvent, mods: &Modifiers) -> TextKeyOutcome {
        let Some(session) = &mut self.text_session else {
            return TextKeyOutcome::Ignored;
        };

        // While Fcitx5 preedit is active, let the IME consume navigation / selection / Esc / Enter.
        if session.ime.has_preedit() {
            return TextKeyOutcome::Ignored;
        }

        if event.keysym == Keysym::Escape {
            self.cancel_text_session();
            return TextKeyOutcome::Cancelled;
        }

        if matches!(event.keysym, Keysym::Return | Keysym::KP_Enter) {
            if mods.shift {
                if session.ime.insert_newline() {
                    session.reset_caret_blink();
                    return TextKeyOutcome::Edited;
                }
                return TextKeyOutcome::Ignored;
            }
            self.commit_text_session();
            return TextKeyOutcome::Committed;
        }

        let mut edited = false;
        if mods.ctrl {
            if matches!(event.keysym, Keysym::u | Keysym::U) {
                edited = session.ime.clear();
            }
        } else {
            match event.keysym {
                Keysym::BackSpace => edited = session.ime.backspace(),
                Keysym::Delete => edited = session.ime.delete(),
                Keysym::Left => edited = session.ime.move_left(),
                Keysym::Right => edited = session.ime.move_right(),
                Keysym::Home => edited = session.ime.move_home(),
                Keysym::End => edited = session.ime.move_end(),
                _ => {
                    if !mods.alt
                        && !mods.logo
                        && let Some(utf8) = &event.utf8
                        && !utf8.is_empty()
                        && utf8.chars().all(|c| !c.is_control())
                    {
                        edited = session.ime.insert_text(utf8);
                    }
                }
            }
        }

        if edited {
            session.reset_caret_blink();
            TextKeyOutcome::Edited
        } else {
            TextKeyOutcome::Ignored
        }
    }
}
