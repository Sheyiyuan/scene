//! Live-searchable system font picker popover state machine and keyboard/scroll handling.

use std::time::Instant;

use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};

use crate::{
    annotate::record_recent_font,
    ime::{CaretRectLogical, TextInputState},
    text::TextEngine,
    wayland::toolbar::{FONT_VISIBLE_ROWS, FontPickerEntry},
};

use super::CanvasEditor;

/// Result returned by [`CanvasEditor::handle_font_picker_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontKeyOutcome {
    /// Key was ignored (e.g. while Fcitx5 preedit is active).
    Ignored,
    /// Search query, highlight, or scroll state changed.
    Updated { query_changed: bool },
    /// User pressed Enter and applied the highlighted font.
    Applied,
    /// User pressed Escape and closed the popover without discarding active text edit.
    Closed,
}

/// Interactive state for the live-searchable system font picker popover.
#[derive(Debug, Clone)]
pub struct FontPickerState {
    pub open: bool,
    pub search: TextInputState,
    pub entries: Vec<FontPickerEntry>,
    pub highlighted: usize,
    pub scroll_offset: usize,
    scroll_accum: f32,
    /// Most recently rendered search input caret rect in Wayland surface logical coordinates.
    pub last_caret_rect: Option<CaretRectLogical>,
    pub caret_blink_epoch: Instant,
    pub last_caret_visible: bool,
}

impl Default for FontPickerState {
    fn default() -> Self {
        Self::new()
    }
}

impl FontPickerState {
    pub fn new() -> Self {
        Self {
            open: false,
            search: TextInputState::new(),
            entries: Vec::new(),
            highlighted: 0,
            scroll_offset: 0,
            scroll_accum: 0.0,
            last_caret_rect: None,
            caret_blink_epoch: Instant::now(),
            last_caret_visible: true,
        }
    }

    pub fn caret_visible_now(&self) -> bool {
        if self.search.has_preedit() {
            return true;
        }
        let elapsed_ms = self.caret_blink_epoch.elapsed().as_millis();
        (elapsed_ms / 550).is_multiple_of(2)
    }

    pub fn reset_caret_blink(&mut self) {
        self.caret_blink_epoch = Instant::now();
        self.last_caret_visible = true;
    }

    fn max_scroll(&self) -> usize {
        self.entries.len().saturating_sub(FONT_VISIBLE_ROWS)
    }

    fn ensure_highlighted_visible(&mut self) {
        if self.entries.is_empty() {
            self.highlighted = 0;
            self.scroll_offset = 0;
            return;
        }
        self.highlighted = self.highlighted.min(self.entries.len() - 1);
        if self.highlighted < self.scroll_offset {
            self.scroll_offset = self.highlighted;
        } else if self.highlighted >= self.scroll_offset + FONT_VISIBLE_ROWS {
            self.scroll_offset = self.highlighted + 1 - FONT_VISIBLE_ROWS;
        }
        self.scroll_offset = self.scroll_offset.min(self.max_scroll());
    }

    /// Scroll list by signed wheel steps (`> 0.0` = scroll up, `< 0.0` = scroll down).
    pub fn scroll_by_steps(&mut self, steps: f32) -> bool {
        if !steps.is_finite() || steps.abs() < 1e-4 {
            return false;
        }
        let max_scroll = self.max_scroll();
        if max_scroll == 0 {
            self.scroll_offset = 0;
            self.scroll_accum = 0.0;
            return false;
        }
        // Standard mouse wheel detent (`steps = ±1.0`) advances 2 rows smoothly.
        self.scroll_accum -= steps * 2.0;
        let delta = self.scroll_accum.trunc() as isize;
        if delta == 0 {
            return false;
        }
        self.scroll_accum -= delta as f32;
        let next = (self.scroll_offset as isize + delta).clamp(0, max_scroll as isize) as usize;
        if next != self.scroll_offset {
            self.scroll_offset = next;
            true
        } else {
            self.scroll_accum = 0.0;
            false
        }
    }
}

impl CanvasEditor {
    /// Open the searchable system font picker popover, closing HSV color picker & eyedropper.
    pub fn open_font_picker(&mut self, text_engine: &TextEngine) {
        self.color_picker_open = false;
        self.eyedropper_active = false;
        self.font_picker.open = true;
        self.font_picker.search.clear();
        self.font_picker.scroll_accum = 0.0;
        self.font_picker.last_caret_rect = None;
        self.font_picker.reset_caret_blink();
        self.rebuild_font_entries(text_engine);

        // Pre-highlight the currently active font family so keyboard navigation starts right on it.
        let current_font = self.toolbar_state().style.font_family;
        if let Some(idx) =
            self.font_picker
                .entries
                .iter()
                .position(|entry| match (&entry.family, &current_font) {
                    (None, None) => true,
                    (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                    _ => false,
                })
        {
            self.font_picker.highlighted = idx;
            self.font_picker.ensure_highlighted_visible();
        }
    }

    /// Close the font picker popover without discarding an active [`super::TextEditSession`].
    pub fn close_font_picker(&mut self) -> bool {
        if !self.font_picker.open {
            return false;
        }
        self.font_picker.open = false;
        let _ = self.font_picker.search.on_disable();
        self.font_picker.search.clear();
        self.font_picker.last_caret_rect = None;
        self.font_picker.scroll_accum = 0.0;
        true
    }

    /// Rebuild the filtered font entry list from the current search query and `recent_fonts`.
    pub fn rebuild_font_entries(&mut self, text_engine: &TextEngine) {
        let query = self.font_picker.search.text();
        let cfg_default = text_engine.font_config().annotation_family();
        let mut entries = Vec::new();
        if matches_default_font_row(query, cfg_default) {
            entries.push(FontPickerEntry {
                family: None,
                is_recent: false,
            });
        }
        for fam in text_engine.filter_font_families(query, &self.recent_fonts) {
            let is_recent = self
                .recent_fonts
                .iter()
                .any(|r| r.eq_ignore_ascii_case(&fam));
            entries.push(FontPickerEntry {
                family: Some(fam),
                is_recent,
            });
        }
        self.font_picker.entries = entries;
        self.font_picker.highlighted = 0;
        self.font_picker.scroll_offset = 0;
        self.font_picker.scroll_accum = 0.0;
    }

    /// Scroll the open font picker list by signed wheel steps (`> 0.0` = up, `< 0.0` = down).
    pub fn scroll_font_picker(&mut self, steps: f32) -> bool {
        if !self.font_picker.open {
            return false;
        }
        self.font_picker.scroll_by_steps(steps)
    }

    /// Apply a chosen font family (`None` = `"默认字体"`) to default style, active [`super::TextEditSession`],
    /// and any selected `AnnotationKind::Text` (pushing an Undo snapshot), updating `recent_fonts`.
    pub fn set_font_family(&mut self, font_family: Option<String>) {
        let normalized = font_family.and_then(|s| {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        });
        if let Some(ref fam) = normalized {
            record_recent_font(&mut self.recent_fonts, fam);
        }
        let _ = self.apply_style_change(false, |st| {
            st.set_font_family(normalized.clone());
        });
        if let Some(ts) = &mut self.text_session {
            ts.last_caret_rect = None;
            ts.reset_caret_blink();
        }
    }

    /// Handle keyboard typing, arrow/PageUp/PageDown navigation, Enter, and Escape while the font
    /// picker popover is open.
    pub fn handle_font_picker_key(
        &mut self,
        event: &KeyEvent,
        mods: &Modifiers,
        text_engine: &TextEngine,
    ) -> FontKeyOutcome {
        if !self.font_picker.open {
            return FontKeyOutcome::Ignored;
        }
        // While Fcitx5 preedit is active, let the IME consume navigation / selection / Esc / Enter.
        if self.font_picker.search.has_preedit() {
            return FontKeyOutcome::Ignored;
        }

        if event.keysym == Keysym::Escape {
            self.close_font_picker();
            return FontKeyOutcome::Closed;
        }

        if matches!(event.keysym, Keysym::Return | Keysym::KP_Enter) {
            if let Some(entry) = self
                .font_picker
                .entries
                .get(self.font_picker.highlighted)
                .cloned()
            {
                self.set_font_family(entry.family);
                self.close_font_picker();
                return FontKeyOutcome::Applied;
            }
            self.close_font_picker();
            return FontKeyOutcome::Closed;
        }

        match event.keysym {
            Keysym::Up => {
                if !self.font_picker.entries.is_empty() && self.font_picker.highlighted > 0 {
                    self.font_picker.highlighted -= 1;
                    self.font_picker.ensure_highlighted_visible();
                    return FontKeyOutcome::Updated {
                        query_changed: false,
                    };
                }
                return FontKeyOutcome::Ignored;
            }
            Keysym::Down => {
                if !self.font_picker.entries.is_empty()
                    && self.font_picker.highlighted + 1 < self.font_picker.entries.len()
                {
                    self.font_picker.highlighted += 1;
                    self.font_picker.ensure_highlighted_visible();
                    return FontKeyOutcome::Updated {
                        query_changed: false,
                    };
                }
                return FontKeyOutcome::Ignored;
            }
            Keysym::Page_Up => {
                if !self.font_picker.entries.is_empty() && self.font_picker.highlighted > 0 {
                    self.font_picker.highlighted = self
                        .font_picker
                        .highlighted
                        .saturating_sub(FONT_VISIBLE_ROWS);
                    self.font_picker.ensure_highlighted_visible();
                    return FontKeyOutcome::Updated {
                        query_changed: false,
                    };
                }
                return FontKeyOutcome::Ignored;
            }
            Keysym::Page_Down => {
                if !self.font_picker.entries.is_empty() {
                    let max_idx = self.font_picker.entries.len() - 1;
                    if self.font_picker.highlighted < max_idx {
                        self.font_picker.highlighted =
                            (self.font_picker.highlighted + FONT_VISIBLE_ROWS).min(max_idx);
                        self.font_picker.ensure_highlighted_visible();
                        return FontKeyOutcome::Updated {
                            query_changed: false,
                        };
                    }
                }
                return FontKeyOutcome::Ignored;
            }
            _ => {}
        }

        let mut query_changed = false;
        let mut cursor_moved = false;
        if mods.ctrl {
            if matches!(event.keysym, Keysym::a | Keysym::A | Keysym::u | Keysym::U) {
                query_changed = self.font_picker.search.clear();
            }
        } else {
            match event.keysym {
                Keysym::BackSpace => query_changed = self.font_picker.search.backspace(),
                Keysym::Delete => query_changed = self.font_picker.search.delete(),
                Keysym::Left => cursor_moved = self.font_picker.search.move_left(),
                Keysym::Right => cursor_moved = self.font_picker.search.move_right(),
                Keysym::Home => cursor_moved = self.font_picker.search.move_home(),
                Keysym::End => cursor_moved = self.font_picker.search.move_end(),
                _ => {
                    if !mods.alt
                        && !mods.logo
                        && let Some(utf8) = &event.utf8
                        && !utf8.is_empty()
                        && utf8.chars().all(|c| !c.is_control())
                    {
                        query_changed = self.font_picker.search.insert_text(utf8);
                    }
                }
            }
        }

        if query_changed {
            self.rebuild_font_entries(text_engine);
            self.font_picker.reset_caret_blink();
            FontKeyOutcome::Updated {
                query_changed: true,
            }
        } else if cursor_moved {
            self.font_picker.reset_caret_blink();
            FontKeyOutcome::Updated {
                query_changed: false,
            }
        } else {
            FontKeyOutcome::Ignored
        }
    }
}

fn matches_default_font_row(query: &str, config_default: Option<&str>) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(|tok| tok.to_lowercase())
        .collect();
    let cfg_lower = config_default.map(str::to_lowercase);
    tokens.iter().all(|tok| {
        "默认字体".contains(tok.as_str())
            || "default".contains(tok.as_str())
            || cfg_lower
                .as_deref()
                .is_some_and(|cfg| cfg.contains(tok.as_str()))
    })
}
