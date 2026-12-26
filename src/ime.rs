//! Pure-Rust multiline text editor state and `zwp_text_input_v3` double-buffered state machine.
//!
//! Designed for Fcitx5 / Wayland `text-input-unstable-v3` on KDE Plasma 6 and other compositors,
//! supporting multiline text annotations (`Shift+Enter`), CJK/Emoji UTF-8 char-boundary safety,
//! cursor-rectangle deduplication, and 4000-byte surrounding-text windowing.

/// Logical cursor rectangle reported to `zwp_text_input_v3::set_cursor_rectangle`.
///
/// Derives `PartialEq` and `Eq` so callers can deduplicate unchanged rectangles and avoid
/// `commit -> done -> commit` feedback loops with compositors/Fcitx5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CaretRectLogical {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl CaretRectLogical {
    /// Construct a logical caret rectangle.
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
}

/// Current IME composition (preedit) state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreeditState {
    pub text: String,
    /// Byte offset of cursor start within `text`, or `-1` if cursor is hidden.
    pub cursor_begin: i32,
    /// Byte offset of cursor end within `text`, or `-1` if cursor is hidden.
    pub cursor_end: i32,
}

/// Pending double-buffered events received before `zwp_text_input_v3::Event::Done`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PendingImeEvents {
    pub preedit: Option<PreeditState>,
    pub commit: Option<String>,
    pub delete_surrounding: Option<(u32, u32)>,
}

/// Result of atomically applying pending events on `zwp_text_input_v3::Event::Done`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoneOutcome {
    /// Whether either committed text or preedit visual state changed.
    pub changed: bool,
    /// Whether the committed text buffer or cursor changed.
    pub text_changed: bool,
    /// Whether the `done` serial matched the client's committed serial counter.
    pub serial_matched: bool,
}

/// Snapshot of text + inline preedit ready for layout and rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposedView {
    pub full_text: String,
    /// Byte range `[start, end)` of the active preedit inside `full_text`.
    pub preedit_range: Option<(usize, usize)>,
    /// Byte range `[start, end)` of selected segment inside preedit (when `cursor_begin != cursor_end`).
    pub preedit_selection_range: Option<(usize, usize)>,
    /// Caret byte offset inside `full_text`.
    pub caret_byte_index: usize,
    /// True when the IME explicitly requested hiding the caret (`cursor_begin == -1 && cursor_end == -1`).
    pub caret_hidden: bool,
}

/// Manages a multiline UTF-8 text buffer and the `zwp_text_input_v3` double-buffered state machine.
#[derive(Debug, Default, Clone)]
pub struct TextInputState {
    text: String,
    cursor: usize,
    preedit: Option<PreeditState>,
    pending: PendingImeEvents,
    pub ime_entered: bool,
    pub ime_enabled: bool,
    commit_serial: u32,
    last_done_serial: Option<u32>,
}

impl TextInputState {
    /// Create an empty text input state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Committed text buffer (excluding transient IME preedit).
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Current caret byte offset within `text()` (always on a valid UTF-8 char boundary).
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Returns `true` when there is a non-empty active IME preedit string.
    pub fn has_preedit(&self) -> bool {
        self.preedit.as_ref().is_some_and(|p| !p.text.is_empty())
    }

    /// Active IME preedit state, if any.
    pub fn preedit(&self) -> Option<&PreeditState> {
        self.preedit.as_ref()
    }

    /// Latest client commit serial sent via `zwp_text_input_v3::commit`.
    pub fn commit_serial(&self) -> u32 {
        self.commit_serial
    }

    /// Serial of the most recently processed `zwp_text_input_v3::Event::Done`.
    pub fn last_done_serial(&self) -> Option<u32> {
        self.last_done_serial
    }

    /// Increment local commit serial whenever the client sends `zwp_text_input_v3.commit()`.
    pub fn record_client_commit(&mut self) -> u32 {
        self.commit_serial = self.commit_serial.wrapping_add(1);
        self.commit_serial
    }

    /// Mark surface focus entered when `zwp_text_input_v3::Event::Enter` arrives.
    pub fn on_enter(&mut self) {
        self.ime_entered = true;
        self.pending = PendingImeEvents::default();
    }

    /// Reset transient IME state when `zwp_text_input_v3::Event::Leave` arrives.
    ///
    /// Returns `true` if an active preedit was cleared.
    pub fn on_leave(&mut self) -> bool {
        self.ime_entered = false;
        self.ime_enabled = false;
        self.pending = PendingImeEvents::default();
        self.preedit.take().is_some()
    }

    /// Clear preedit & pending state when disabling text input (e.g. clicking outside text box).
    ///
    /// Returns `true` if an active preedit was cleared.
    pub fn on_disable(&mut self) -> bool {
        self.ime_enabled = false;
        self.pending = PendingImeEvents::default();
        self.preedit.take().is_some()
    }

    /// Buffer `preedit_string` event until `done`.
    pub fn queue_preedit(&mut self, text: Option<String>, cursor_begin: i32, cursor_end: i32) {
        self.pending.preedit = text.filter(|s| !s.is_empty()).map(|text| PreeditState {
            text,
            cursor_begin,
            cursor_end,
        });
    }

    /// Buffer `commit_string` event until `done`.
    pub fn queue_commit(&mut self, text: Option<String>) {
        self.pending.commit = text.filter(|s| !s.is_empty());
    }

    /// Buffer `delete_surrounding_text` event until `done`.
    pub fn queue_delete_surrounding(&mut self, before_length: u32, after_length: u32) {
        self.pending.delete_surrounding = Some((before_length, after_length));
    }

    /// Atomically apply pending `text-input-v3` events upon receiving `Event::Done { serial }`.
    ///
    /// Follows the exact order specified by `text-input-unstable-v3.xml`:
    /// 1. Replace existing preedit string with cursor.
    /// 2. Delete requested surrounding text around cursor (clamped to UTF-8 char boundaries).
    /// 3. Insert commit string with cursor at its end.
    /// 4. Install new preedit string (or clear it if none was queued before `done`).
    /// 5. Clear all pending double-buffered events.
    pub fn on_done(&mut self, serial: u32) -> DoneOutcome {
        let pending = std::mem::take(&mut self.pending);
        let prev_preedit = self.preedit.take();
        let mut text_changed = false;

        // Step 2: Delete surrounding text safely on UTF-8 char boundaries.
        if let Some((before, after)) = pending.delete_surrounding {
            let start =
                clamp_floor_char_boundary(&self.text, self.cursor.saturating_sub(before as usize));
            let end = clamp_ceil_char_boundary(
                &self.text,
                self.cursor
                    .saturating_add(after as usize)
                    .min(self.text.len()),
            );
            if start < end {
                self.text.drain(start..end);
                self.cursor = start;
                text_changed = true;
            }
        }

        // Step 3: Insert committed text at cursor and advance cursor to its end.
        if let Some(commit) = pending.commit
            && !commit.is_empty()
        {
            self.text.insert_str(self.cursor, &commit);
            self.cursor += commit.len();
            text_changed = true;
        }

        // Step 4: Replace preedit (if no PreeditString was queued, preedit stays cleared).
        self.preedit = pending.preedit.filter(|p| !p.text.is_empty()).map(|mut p| {
            normalize_preedit_cursors(&mut p);
            p
        });

        let preedit_changed = prev_preedit != self.preedit;
        self.last_done_serial = Some(serial);
        let serial_matched = serial == self.commit_serial;

        DoneOutcome {
            changed: text_changed || preedit_changed,
            text_changed,
            serial_matched,
        }
    }

    /// Insert direct keyboard UTF-8 text at cursor (used when IME is not handling the key).
    pub fn insert_text(&mut self, s: &str) -> bool {
        if s.is_empty() {
            return false;
        }
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
        true
    }

    /// Insert a newline (`'\n'`) at the cursor for multiline text annotations (`Shift+Enter`).
    pub fn insert_newline(&mut self) -> bool {
        self.insert_text("\n")
    }

    /// Delete one UTF-8 scalar value immediately before the cursor.
    pub fn backspace(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        let prev = prev_char_boundary(&self.text, self.cursor);
        self.text.drain(prev..self.cursor);
        self.cursor = prev;
        true
    }

    /// Delete one UTF-8 scalar value immediately after the cursor.
    pub fn delete(&mut self) -> bool {
        if self.cursor >= self.text.len() {
            return false;
        }
        let next = next_char_boundary(&self.text, self.cursor);
        self.text.drain(self.cursor..next);
        true
    }

    /// Move cursor left by one UTF-8 scalar value.
    pub fn move_left(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor = prev_char_boundary(&self.text, self.cursor);
        true
    }

    /// Move cursor right by one UTF-8 scalar value.
    pub fn move_right(&mut self) -> bool {
        if self.cursor >= self.text.len() {
            return false;
        }
        self.cursor = next_char_boundary(&self.text, self.cursor);
        true
    }

    /// Move cursor to the start of the buffer (byte 0).
    pub fn move_home(&mut self) -> bool {
        if self.cursor == 0 {
            return false;
        }
        self.cursor = 0;
        true
    }

    /// Move cursor to the end of the buffer.
    pub fn move_end(&mut self) -> bool {
        if self.cursor == self.text.len() {
            return false;
        }
        self.cursor = self.text.len();
        true
    }

    /// Clear committed text, preedit, and pending IME state.
    pub fn clear(&mut self) -> bool {
        if self.text.is_empty() && self.preedit.is_none() {
            self.pending = PendingImeEvents::default();
            return false;
        }
        self.text.clear();
        self.cursor = 0;
        self.preedit = None;
        self.pending = PendingImeEvents::default();
        true
    }

    /// Pre-fill the buffer (e.g. when double-clicking an existing `Text` annotation),
    /// placing the cursor at the end and clearing any transient preedit/pending state.
    pub fn set_text(&mut self, s: String) {
        self.cursor = s.len();
        self.text = s;
        self.preedit = None;
        self.pending = PendingImeEvents::default();
    }

    /// Produce a combined text view (`before + preedit + after`) for rendering and caret measurement.
    pub fn composed_view(&self) -> ComposedView {
        let Some(preedit) = &self.preedit else {
            return ComposedView {
                full_text: self.text.clone(),
                preedit_range: None,
                preedit_selection_range: None,
                caret_byte_index: self.cursor,
                caret_hidden: false,
            };
        };

        let mut full_text = String::with_capacity(self.text.len() + preedit.text.len());
        full_text.push_str(&self.text[..self.cursor]);
        let preedit_start = full_text.len();
        full_text.push_str(&preedit.text);
        let preedit_end = full_text.len();
        full_text.push_str(&self.text[self.cursor..]);

        let caret_hidden = preedit.cursor_begin < 0 && preedit.cursor_end < 0;
        let (caret_byte_index, preedit_selection_range) = if caret_hidden {
            (preedit_end, None)
        } else {
            let b = clamp_floor_char_boundary(&preedit.text, preedit.cursor_begin.max(0) as usize);
            let e = clamp_floor_char_boundary(&preedit.text, preedit.cursor_end.max(0) as usize);
            let sel = if b != e {
                Some((preedit_start + b.min(e), preedit_start + b.max(e)))
            } else {
                None
            };
            (preedit_start + e, sel)
        };

        ComposedView {
            full_text,
            preedit_range: Some((preedit_start, preedit_end)),
            preedit_selection_range,
            caret_byte_index,
            caret_hidden,
        }
    }

    /// Return a surrounding-text window `(text, cursor_bytes, anchor_bytes)` strictly within
    /// Wayland's 4000-byte message limit and aligned on UTF-8 char boundaries.
    pub fn surrounding_text_window(&self) -> (String, i32, i32) {
        const MAX_BYTES: usize = 3500;
        if self.text.len() <= MAX_BYTES {
            let pos = self.cursor as i32;
            return (self.text.clone(), pos, pos);
        }

        let half = MAX_BYTES / 2;
        let mut start = self.cursor.saturating_sub(half);
        let mut end = (start + MAX_BYTES).min(self.text.len());
        if end - start < MAX_BYTES {
            start = end.saturating_sub(MAX_BYTES);
        }
        start = clamp_ceil_char_boundary(&self.text, start);
        end = clamp_floor_char_boundary(&self.text, end);
        let slice = &self.text[start..end];
        let rel_cursor = self.cursor.saturating_sub(start).min(slice.len()) as i32;
        (slice.to_owned(), rel_cursor, rel_cursor)
    }
}

fn normalize_preedit_cursors(preedit: &mut PreeditState) {
    if preedit.cursor_begin < 0 && preedit.cursor_end < 0 {
        preedit.cursor_begin = -1;
        preedit.cursor_end = -1;
        return;
    }
    let len = preedit.text.len();
    let b = clamp_floor_char_boundary(&preedit.text, preedit.cursor_begin.max(0) as usize).min(len);
    let e = clamp_floor_char_boundary(&preedit.text, preedit.cursor_end.max(0) as usize).min(len);
    preedit.cursor_begin = b as i32;
    preedit.cursor_end = e as i32;
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len()).saturating_sub(1);
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    let len = s.len();
    let mut i = idx.min(len).saturating_add(1).min(len);
    while i < len && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn clamp_floor_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn clamp_ceil_char_boundary(s: &str, idx: usize) -> usize {
    let len = s.len();
    let mut i = idx.min(len);
    while i < len && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn done_double_buffer_commit_and_preedit_lifecycle() {
        let mut ime = TextInputState::new();
        ime.on_enter();
        assert!(ime.ime_entered);
        assert_eq!(ime.record_client_commit(), 1);
        assert_eq!(ime.commit_serial(), 1);

        // Queued preedit must NOT mutate visible state before `on_done`.
        ime.queue_preedit(Some("nihao".to_string()), 5, 5);
        assert!(!ime.has_preedit());
        assert_eq!(ime.composed_view().full_text, "");

        let out = ime.on_done(1);
        assert!(out.changed);
        assert!(!out.text_changed);
        assert!(out.serial_matched);
        assert_eq!(ime.last_done_serial(), Some(1));
        assert!(ime.has_preedit());

        let view = ime.composed_view();
        assert_eq!(view.full_text, "nihao");
        assert_eq!(view.preedit_range, Some((0, 5)));
        assert_eq!(view.preedit_selection_range, None);
        assert_eq!(view.caret_byte_index, 5);
        assert!(!view.caret_hidden);

        // Candidate committed without a new preedit clears preedit on `on_done`.
        ime.queue_commit(Some("你好".to_string()));
        assert_eq!(ime.text(), "");
        assert_eq!(ime.composed_view().full_text, "nihao");

        let out = ime.on_done(1);
        assert!(out.changed);
        assert!(out.text_changed);
        assert!(out.serial_matched);
        assert_eq!(ime.text(), "你好");
        assert_eq!(ime.cursor(), "你好".len());
        assert!(!ime.has_preedit());

        // Empty `on_done` is a no-op.
        let out = ime.on_done(1);
        assert!(!out.changed);
        assert!(!out.text_changed);
    }

    #[test]
    fn done_transaction_order_remove_preedit_delete_commit_then_new_preedit() {
        let mut ime = TextInputState::new();
        ime.insert_text("你好世界");
        assert!(ime.move_left());
        assert!(ime.move_left());
        assert_eq!(ime.cursor(), "你好".len());

        // Install an initial preedit.
        ime.queue_preedit(Some("ceshi".to_string()), 0, 5);
        ime.on_done(0);
        assert_eq!(ime.composed_view().full_text, "你好ceshi世界");

        // Atomically: discard old preedit -> delete "好" (3B) & "世" (3B) -> commit "Rust" -> new preedit "zhong".
        ime.queue_delete_surrounding(3, 3);
        ime.queue_commit(Some("Rust".to_string()));
        ime.queue_preedit(Some("zhong".to_string()), 2, 5);
        let out = ime.on_done(0);
        assert!(out.changed);
        assert!(out.text_changed);
        assert_eq!(ime.text(), "你Rust界");
        assert_eq!(ime.cursor(), "你Rust".len());

        let view = ime.composed_view();
        assert_eq!(view.full_text, "你Rustzhong界");
        let start = "你Rust".len();
        assert_eq!(view.preedit_range, Some((start, start + 5)));
        assert_eq!(view.preedit_selection_range, Some((start + 2, start + 5)));
        assert_eq!(view.caret_byte_index, start + 5);
    }

    #[test]
    fn utf8_mixed_cjk_emoji_and_multiline_editing() {
        let mut ime = TextInputState::new();
        assert!(ime.insert_text("第一行Hi中文🎉"));
        assert!(ime.insert_newline());
        assert!(ime.insert_text("第二行"));
        assert_eq!(ime.text(), "第一行Hi中文🎉\n第二行");
        assert_eq!(ime.cursor(), ime.text().len());

        // Move left across "第二行" and '\n' to right after emoji.
        for _ in 0..4 {
            assert!(ime.move_left());
        }
        assert_eq!(ime.cursor(), "第一行Hi中文🎉".len());

        // Backspace deletes 4-byte emoji cleanly.
        assert!(ime.backspace());
        assert_eq!(ime.text(), "第一行Hi中文\n第二行");

        // Delete removes '\n' joining lines.
        assert!(ime.delete());
        assert_eq!(ime.text(), "第一行Hi中文第二行");

        assert!(ime.move_home());
        assert_eq!(ime.cursor(), 0);
        assert!(!ime.move_home());
        assert!(!ime.backspace());

        assert!(ime.move_end());
        assert_eq!(ime.cursor(), ime.text().len());
        assert!(!ime.move_end());
        assert!(!ime.delete());

        // Double-click pre-fill via `set_text` sets cursor to end and clears preedit.
        ime.queue_preedit(Some("abc".to_string()), 3, 3);
        ime.on_done(0);
        assert!(ime.has_preedit());
        ime.set_text("已有批注\n下一行".to_string());
        assert_eq!(ime.text(), "已有批注\n下一行");
        assert_eq!(ime.cursor(), "已有批注\n下一行".len());
        assert!(!ime.has_preedit());

        assert!(ime.clear());
        assert_eq!(ime.text(), "");
        assert_eq!(ime.cursor(), 0);
        assert!(!ime.clear());
    }

    #[test]
    fn illegal_byte_offsets_are_handled_safely_without_panicking() {
        let mut ime = TextInputState::new();
        ime.insert_text("中文测试🎉");
        // Move cursor between "中文" and "测试🎉".
        assert!(ime.move_left());
        assert!(ime.move_left());
        assert!(ime.move_left());
        assert_eq!(ime.cursor(), "中文".len());

        // Mid-codepoint surrounding delete lengths (1 byte before, 2 bytes after in 3-byte chars).
        ime.queue_delete_surrounding(1, 2);
        // Out-of-bounds and mid-codepoint preedit cursor offsets.
        ime.queue_preedit(Some("你好".to_string()), 1, 999);
        let out = ime.on_done(0);
        assert!(out.text_changed);
        assert_eq!(ime.text(), "中试🎉");
        assert_eq!(ime.cursor(), "中".len());

        let view = ime.composed_view();
        assert_eq!(view.full_text, "中你好试🎉");
        let start = "中".len();
        assert_eq!(view.preedit_range, Some((start, start + "你好".len())));
        // cursor_begin=1 floored to 0, cursor_end=999 clamped to "你好".len() (6).
        assert_eq!(
            view.preedit_selection_range,
            Some((start, start + "你好".len()))
        );
        assert_eq!(view.caret_byte_index, start + "你好".len());

        // Huge surrounding delete saturates cleanly to whole buffer.
        ime.queue_delete_surrounding(u32::MAX, u32::MAX);
        ime.on_done(0);
        assert_eq!(ime.text(), "");
        assert_eq!(ime.cursor(), 0);
    }

    #[test]
    fn surrounding_text_window_truncates_safely_under_wayland_limit() {
        let mut ime = TextInputState::new();
        // 2000 CJK chars = 6000 bytes (> 4000 Wayland limit).
        let long = "汉".repeat(2000);
        ime.set_text(long);

        // Cursor at end.
        let (win_end, cur_end, anc_end) = ime.surrounding_text_window();
        assert!(win_end.len() <= 4000);
        assert_eq!(cur_end, anc_end);
        assert_eq!(cur_end as usize, win_end.len());
        assert!(win_end.is_char_boundary(cur_end as usize));

        // Cursor in the middle.
        for _ in 0..1000 {
            ime.move_left();
        }
        let (win_mid, cur_mid, anc_mid) = ime.surrounding_text_window();
        assert!(win_mid.len() <= 4000);
        assert_eq!(cur_mid, anc_mid);
        assert!(cur_mid > 0 && (cur_mid as usize) < win_mid.len());
        assert!(win_mid.is_char_boundary(cur_mid as usize));

        // Cursor at start.
        ime.move_home();
        let (win_start, cur_start, anc_start) = ime.surrounding_text_window();
        assert!(win_start.len() <= 4000);
        assert_eq!(cur_start, 0);
        assert_eq!(anc_start, 0);
    }

    #[test]
    fn leave_and_disable_clear_preedit_and_pending_without_losing_committed_text() {
        let mut ime = TextInputState::new();
        ime.on_enter();
        ime.ime_enabled = true;
        ime.insert_text("abc");
        ime.queue_preedit(Some("pinyin".to_string()), -1, -1);
        ime.on_done(0);

        let view = ime.composed_view();
        assert!(view.caret_hidden);
        assert_eq!(view.full_text, "abcpinyin");

        // Queue pending commit, then disable before done -> must discard pending & preedit.
        ime.queue_commit(Some("dropped".to_string()));
        assert!(ime.on_disable());
        assert!(!ime.ime_enabled);
        assert!(ime.ime_entered);
        assert!(!ime.has_preedit());
        let out = ime.on_done(0);
        assert!(!out.changed);
        assert_eq!(ime.text(), "abc");

        // Re-enable, install preedit, then leave.
        ime.ime_enabled = true;
        ime.queue_preedit(Some("ceshi".to_string()), 0, 5);
        ime.on_done(0);
        assert!(ime.has_preedit());

        assert!(ime.on_leave());
        assert!(!ime.ime_entered);
        assert!(!ime.ime_enabled);
        assert!(!ime.has_preedit());
        assert!(!ime.on_leave());
        assert_eq!(ime.text(), "abc");
    }

    #[test]
    fn caret_rect_logical_dedup_equality() {
        let a = CaretRectLogical::new(120, 240, 2, 22);
        let b = CaretRectLogical {
            x: 120,
            y: 240,
            w: 2,
            h: 22,
        };
        let c = CaretRectLogical::new(124, 240, 2, 22);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
