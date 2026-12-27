//! Shared interactive vector annotation editor and multiline Fcitx5 text session.
//!
//! Embedded by both [`super::overlay::CaptureOverlay`] and [`super::pin::PinWindow`] so all 9
//! non-destructive primitives, Loupe in-place/callout manipulation, Select dragging, Undo/Redo,
//! and `zwp_text_input_v3` inline text editing behave identically everywhere.

use std::time::{Duration, Instant};

use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};
use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::{
    annotate::{
        self, Annotation, AnnotationDoc, AnnotationKind, AnnotationStyle, AnnotationTool,
        LOUPE_SRC_MAX_HALF, LOUPE_SRC_MIN_HALF, LoupePart, LoupeShape, PICKER_PRESETS,
        PreviewViewport, StrokePreset, record_recent_font,
    },
    image_io::RgbaImage,
    ime::{CaretRectLogical, TextInputState},
    text::TextEngine,
    theme::{self, ACCENT_LIME},
};

use super::toolbar::{
    ColorChannel, FONT_VISIBLE_ROWS, FontPickerEntry, RecordPopoverState, SliderKind, ToolbarDrag,
    ToolbarHit, ToolbarLayout, ToolbarState, hsv_to_rgb, rgb_to_hsv,
};

const DOUBLE_CLICK_MAX_MS: u64 = 320;
const DOUBLE_CLICK_MAX_DIST: f32 = 8.0;
const DEFAULT_LOUPE_CIRCLE_SRC_R: f32 = 28.0;
const DEFAULT_LOUPE_RECT_SRC_RX: f32 = 36.0;
const DEFAULT_LOUPE_RECT_SRC_RY: f32 = 22.0;
const LOUPE_CLICK_DRAG_THRESHOLD: f32 = 6.0;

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

    /// Render the live multiline text editor box, lime-underlined Fcitx5 preedit, and caret,
    /// returning the updated surface-logical [`CaretRectLogical`] for `set_cursor_rectangle`.
    pub fn draw_on_pixmap(
        &mut self,
        pixmap: &mut Pixmap,
        vp: &PreviewViewport,
        text: &mut TextEngine,
    ) -> CaretRectLogical {
        let zoom = if vp.zoom.is_finite() && vp.zoom > 0.01 {
            vp.zoom
        } else {
            1.0
        };
        let scale = if vp.scale.is_finite() && vp.scale > 0.01 {
            vp.scale
        } else {
            1.0
        };
        let eff = zoom * scale;
        let font_size = self.style.font_size.max(8.0);
        let font_family = self.style.font_family.as_deref();
        let line_height = (font_size * 1.35).max(font_size + 2.0);
        let composed = self.ime.composed_view();
        let caret_visible = self.caret_visible_now();
        self.last_caret_visible = caret_visible;

        // Compute line metrics & caret position in base-image logical coordinates.
        let mut line_starts = Vec::new();
        let mut line_slices = Vec::new();
        let mut offset = 0usize;
        for part in composed.full_text.split('\n') {
            line_starts.push(offset);
            line_slices.push(part);
            offset += part.len() + 1;
        }
        if line_slices.is_empty() {
            line_starts.push(0);
            line_slices.push("");
        }

        let mut max_line_w = font_size * 3.0;
        let mut caret_line_idx = 0usize;
        let mut caret_x_in_line = 0.0_f32;

        for (i, (&start, &line)) in line_starts.iter().zip(line_slices.iter()).enumerate() {
            let end = start + line.len();
            if !line.is_empty() {
                let (lw, _) = text.measure_annotation_text(line, font_size, font_family);
                max_line_w = max_line_w.max(lw);
            }
            if composed.caret_byte_index >= start && composed.caret_byte_index <= end {
                caret_line_idx = i;
                let rel = composed.caret_byte_index - start;
                let prefix = &line[..rel.min(line.len())];
                if !prefix.is_empty() {
                    caret_x_in_line = text
                        .measure_annotation_text(prefix, font_size, font_family)
                        .0;
                } else {
                    caret_x_in_line = 0.0;
                }
            }
        }

        let total_h = (line_slices.len().max(1) as f32) * line_height;
        let pad_x = 8.0_f32;
        let pad_y = 5.0_f32;

        // Map anchor from base-image logical space to surface logical space.
        let anchor_cx = if vp.flip_h {
            vp.base_logical_w - self.canvas_x
        } else {
            self.canvas_x
        };
        let surf_x = vp.dst_x + anchor_cx * zoom;
        let surf_y = vp.dst_y + self.canvas_y * zoom;

        let box_x = surf_x - pad_x * zoom;
        let box_y = surf_y - pad_y * zoom;
        let box_w = (max_line_w + pad_x * 2.0 + 6.0) * zoom;
        let box_h = (total_h + pad_y * 2.0) * zoom;
        let xf = Transform::from_scale(scale, scale);

        // 1. Translucent dark backing box + crisp lime focus outline.
        if let Some(bg_path) = theme::rounded_rect_path(box_x, box_y, box_w, box_h, 6.0 * zoom) {
            let mut bg = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            bg.set_color_rgba8(18, 20, 24, 210);
            pixmap.fill_path(&bg_path, &bg, FillRule::Winding, xf, None);

            let mut border = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            border.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 235);
            let st = Stroke {
                width: 1.5,
                ..Stroke::default()
            };
            pixmap.stroke_path(&bg_path, &border, &st, xf, None);
        }

        // 2. Render each line, plus preedit lime underline & optional selection tint.
        let base_draw_x = surf_x / zoom;
        let base_draw_y = surf_y / zoom;
        let shadow_alpha = ((u16::from(self.style.color[3]) * 165 + 127) / 255) as u8;

        for (i, (&start, &line)) in line_starts.iter().zip(line_slices.iter()).enumerate() {
            let end = start + line.len();
            let ly = base_draw_y + i as f32 * line_height;

            // Highlight selected sub-range inside preedit if Fcitx5 provides one.
            if let Some((sel_s, sel_e)) = composed.preedit_selection_range {
                let ov_s = sel_s.max(start);
                let ov_e = sel_e.min(end);
                if ov_s < ov_e {
                    let pre_w = text
                        .measure_annotation_text(&line[..ov_s - start], font_size, font_family)
                        .0;
                    let seg_w = text
                        .measure_annotation_text(
                            &line[ov_s - start..ov_e - start],
                            font_size,
                            font_family,
                        )
                        .0;
                    if let Some(hl) = Rect::from_xywh(
                        surf_x + pre_w * zoom,
                        surf_y + (i as f32 * line_height) * zoom,
                        seg_w.max(2.0) * zoom,
                        line_height * zoom,
                    ) {
                        let mut hl_paint = Paint::default();
                        hl_paint.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 62);
                        pixmap.fill_rect(hl, &hl_paint, xf, None);
                    }
                }
            }

            if !line.is_empty() {
                text.draw_annotation_text(
                    pixmap,
                    line,
                    base_draw_x + 1.0,
                    ly + 1.2,
                    0.0,
                    font_size,
                    font_family,
                    (10, 12, 16, shadow_alpha),
                    eff,
                );
                text.draw_annotation_text(
                    pixmap,
                    line,
                    base_draw_x,
                    ly,
                    0.0,
                    font_size,
                    font_family,
                    (
                        self.style.color[0],
                        self.style.color[1],
                        self.style.color[2],
                        self.style.color[3],
                    ),
                    eff,
                );
            }

            // Crisp lime underline beneath active Fcitx5 preedit string.
            if let Some((pre_s, pre_e)) = composed.preedit_range {
                let ov_s = pre_s.max(start);
                let ov_e = pre_e.min(end);
                if ov_s < ov_e {
                    let pre_w = text
                        .measure_annotation_text(&line[..ov_s - start], font_size, font_family)
                        .0;
                    let seg_w = text
                        .measure_annotation_text(
                            &line[ov_s - start..ov_e - start],
                            font_size,
                            font_family,
                        )
                        .0;
                    let ux0 = surf_x + pre_w * zoom;
                    let ux1 = ux0 + seg_w.max(4.0) * zoom;
                    let uy = surf_y + ((i as f32 + 1.0) * line_height - 2.0) * zoom;
                    let mut pb = PathBuilder::new();
                    pb.move_to(ux0, uy);
                    pb.line_to(ux1, uy);
                    if let Some(ul) = pb.finish() {
                        let mut ul_paint = Paint {
                            anti_alias: true,
                            ..Paint::default()
                        };
                        ul_paint.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 255);
                        let st = Stroke {
                            width: (2.0 * zoom).clamp(1.2, 3.0),
                            line_cap: LineCap::Round,
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(&ul, &ul_paint, &st, xf, None);
                    }
                }
            }
        }

        // 3. Draw blinking vertical caret and compute exact surface-logical CaretRectLogical.
        let caret_surf_x = surf_x + caret_x_in_line * zoom;
        let caret_surf_y = surf_y + (caret_line_idx as f32 * line_height) * zoom;
        let caret_surf_h = (line_height * zoom).max(14.0);

        if caret_visible
            && !composed.caret_hidden
            && let Some(caret_r) = Rect::from_xywh(
                caret_surf_x,
                caret_surf_y + 1.0,
                (2.0 * zoom).clamp(1.5, 3.0),
                (caret_surf_h - 2.0).max(10.0),
            )
        {
            let mut cp = Paint::default();
            cp.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 255);
            pixmap.fill_rect(caret_r, &cp, xf, None);
        }

        let caret_rect = CaretRectLogical::new(
            caret_surf_x.round() as i32,
            caret_surf_y.round() as i32,
            2,
            caret_surf_h.round().max(14.0) as i32,
        );
        self.last_caret_rect = Some(caret_rect);
        caret_rect
    }
}

/// Active drag gesture inside [`CanvasEditor`].
#[derive(Debug, Clone)]
enum EditorDrag {
    DrawShape {
        tool: AnnotationTool,
        start_x: f32,
        start_y: f32,
        cur_x: f32,
        cur_y: f32,
    },
    MoveItem {
        idx: usize,
        loupe_part: Option<LoupePart>,
        last_x: f32,
        last_y: f32,
        snapshot_pushed: bool,
    },
}

/// Event returned by [`CanvasEditor::on_press`] to inform the Wayland host about IME lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorPointerEvent {
    /// Pointer press was not consumed (e.g., `active_tool == None` in overlay selection mode).
    NotHandled,
    /// Press handled normally; redraw needed.
    Handled,
    /// A [`TextEditSession`] was started; host should enable `zwp_text_input_v3`.
    StartedTextEdit,
    /// An active [`TextEditSession`] was committed/closed by clicking outside; host should disable IME.
    EndedTextEdit,
}

/// Result returned by [`CanvasEditor::handle_text_key`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKeyOutcome {
    Ignored,
    Edited,
    Committed,
    Cancelled,
}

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

/// Result returned by [`CanvasEditor::apply_toolbar_hit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToolbarHitOutcome {
    pub handled: bool,
    pub ended_text_session: bool,
    /// Font picker opened or closed, requiring the host to retarget `zwp_text_input_v3`.
    pub ime_retarget: bool,
    /// Font search query was cleared via the `×` button while the picker stayed open.
    pub font_search_cleared: bool,
    /// Style or recent font list may have changed and should be persisted.
    pub style_changed: bool,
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

/// Reusable non-destructive canvas annotation editor shared by Overlay and Pin windows.
#[derive(Debug, Clone)]
pub struct CanvasEditor {
    pub doc: AnnotationDoc,
    pub active_tool: Option<AnnotationTool>,
    pub style: AnnotationStyle,
    pub recent_fonts: Vec<String>,
    pub draft: Option<Annotation>,
    pub selected_item: Option<usize>,
    pub text_session: Option<TextEditSession>,
    pub active_color_channel: ColorChannel,
    pub color_picker_open: bool,
    pub font_picker: FontPickerState,
    pub eyedropper_active: bool,
    pub picker_hsv: (f32, f32, f32),
    pub toolbar_drag: Option<ToolbarDrag>,
    toolbar_drag_snapshot_pushed: bool,
    last_shift: bool,
    allow_none_tool: bool,
    drag: Option<EditorDrag>,
    last_click: Option<(Instant, f32, f32)>,
}

impl CanvasEditor {
    /// Create a fresh editor.
    ///
    /// - `allow_none_tool = true`: used in `CaptureOverlay` screenshot mode (`None` = selection adjust).
    /// - `allow_none_tool = false`: used in `PinWindow` annotation mode and standalone `scene annotate`.
    pub fn new(allow_none_tool: bool, initial_tool: Option<AnnotationTool>) -> Self {
        Self::new_with_style_and_recent(
            allow_none_tool,
            initial_tool,
            AnnotationStyle::default(),
            Vec::new(),
        )
    }

    /// Create a fresh editor pre-seeded with a remembered [`AnnotationStyle`].
    pub fn new_with_style(
        allow_none_tool: bool,
        initial_tool: Option<AnnotationTool>,
        style: AnnotationStyle,
    ) -> Self {
        Self::new_with_style_and_recent(allow_none_tool, initial_tool, style, Vec::new())
    }

    /// Create a fresh editor pre-seeded with a remembered [`AnnotationStyle`] and recent fonts list.
    pub fn new_with_style_and_recent(
        allow_none_tool: bool,
        initial_tool: Option<AnnotationTool>,
        style: AnnotationStyle,
        recent_fonts: Vec<String>,
    ) -> Self {
        let style = style.sanitized();
        let picker_hsv = rgb_to_hsv(style.color[0], style.color[1], style.color[2]);
        Self {
            doc: AnnotationDoc::new(),
            active_tool: initial_tool,
            style,
            recent_fonts,
            draft: None,
            selected_item: None,
            text_session: None,
            active_color_channel: ColorChannel::Stroke,
            color_picker_open: false,
            font_picker: FontPickerState::new(),
            eyedropper_active: false,
            picker_hsv,
            toolbar_drag: None,
            toolbar_drag_snapshot_pushed: false,
            last_shift: false,
            allow_none_tool,
            drag: None,
            last_click: None,
        }
    }

    /// Create an editor pre-populated with an existing [`AnnotationDoc`].
    pub fn with_doc(
        doc: AnnotationDoc,
        allow_none_tool: bool,
        initial_tool: Option<AnnotationTool>,
    ) -> Self {
        Self::with_doc_style_and_recent(
            doc,
            allow_none_tool,
            initial_tool,
            AnnotationStyle::default(),
            Vec::new(),
        )
    }

    /// Create an editor pre-populated with an existing [`AnnotationDoc`] and remembered [`AnnotationStyle`].
    pub fn with_doc_and_style(
        doc: AnnotationDoc,
        allow_none_tool: bool,
        initial_tool: Option<AnnotationTool>,
        style: AnnotationStyle,
    ) -> Self {
        Self::with_doc_style_and_recent(doc, allow_none_tool, initial_tool, style, Vec::new())
    }

    /// Create an editor pre-populated with an existing [`AnnotationDoc`], remembered style, and recent fonts.
    pub fn with_doc_style_and_recent(
        doc: AnnotationDoc,
        allow_none_tool: bool,
        initial_tool: Option<AnnotationTool>,
        style: AnnotationStyle,
        recent_fonts: Vec<String>,
    ) -> Self {
        let mut editor =
            Self::new_with_style_and_recent(allow_none_tool, initial_tool, style, recent_fonts);
        editor.doc = doc;
        editor
    }

    /// Update the editor's default style (e.g. when entering Pin annotation with latest persisted style).
    pub fn set_default_style(&mut self, style: AnnotationStyle) {
        self.style = style.sanitized();
        self.sync_picker_hsv_from_current_channel();
    }

    /// Update the editor's default style and MRU recent fonts list together.
    pub fn set_default_style_and_recent(
        &mut self,
        style: AnnotationStyle,
        recent_fonts: Vec<String>,
    ) {
        self.style = style.sanitized();
        self.recent_fonts = recent_fonts;
        self.sync_picker_hsv_from_current_channel();
    }

    pub fn is_text_editing(&self) -> bool {
        self.text_session.is_some()
    }

    pub fn is_font_picker_open(&self) -> bool {
        self.font_picker.open
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// Return `true` when actively translating an existing annotation or Loupe lens/source.
    pub fn is_moving_item(&self) -> bool {
        matches!(self.drag, Some(EditorDrag::MoveItem { .. }))
    }

    /// Return `true` when actively dragging a Loupe's bottom-right resize handle.
    pub fn is_resizing_loupe(&self) -> bool {
        matches!(
            self.drag,
            Some(EditorDrag::MoveItem {
                loupe_part: Some(LoupePart::ResizeHandle),
                ..
            })
        )
    }

    /// Return `true` when actively dragging a toolbar slider or HSV color picker widget.
    pub fn is_toolbar_dragging(&self) -> bool {
        self.toolbar_drag.is_some()
    }

    pub fn toolbar_state(&self) -> ToolbarState {
        let selected_item = self.selected_item.and_then(|idx| self.doc.get(idx));
        let selected_item_tool = selected_item.map(|a| annotation_tool_for_kind(&a.kind));
        let style = selected_item
            .map(|a| a.style.clone())
            .or_else(|| self.text_session.as_ref().map(|t| t.style.clone()))
            .unwrap_or_else(|| self.style.clone());
        ToolbarState {
            active_tool: self.active_tool,
            selected_item_tool,
            style,
            can_undo: self.doc.can_undo(),
            can_redo: self.doc.can_redo(),
            active_color_channel: self.active_color_channel,
            color_picker_open: self.color_picker_open,
            font_picker_open: self.font_picker.open,
            font_search_view: self.font_picker.search.composed_view(),
            font_entries: self.font_picker.entries.clone(),
            font_highlighted: self.font_picker.highlighted,
            font_scroll_offset: self.font_picker.scroll_offset,
            font_caret_visible: self.font_picker.caret_visible_now(),
            eyedropper_active: self.eyedropper_active,
            picker_hsv: self.picker_hsv,
            live_mode: false,
            record: RecordPopoverState::default(),
        }
    }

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

    /// Close the font picker popover without discarding an active [`TextEditSession`].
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

    /// Apply a chosen font family (`None` = `"默认字体"`) to default style, active [`TextEditSession`],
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

    fn effective_color_channel(&self) -> ColorChannel {
        if self.toolbar_state().has_dual_color_slots() {
            self.active_color_channel
        } else {
            ColorChannel::Stroke
        }
    }

    fn sync_picker_hsv_from_current_channel(&mut self) {
        let rgba = self.toolbar_state().active_channel_rgba();
        let (h, s, v) = rgb_to_hsv(rgba[0], rgba[1], rgba[2]);
        // Preserve previous hue when color is near achromatic so the Hue slider doesn't jump.
        let keep_h = if s < 0.01 { self.picker_hsv.0 } else { h };
        self.picker_hsv = (keep_h, s, v);
    }

    /// Select a tool. Clicking an already-active drawing tool toggles back to `Select` (or `None`
    /// when `allow_none_tool` is true and `toggle_off` is true) so users can adjust the selection
    /// or move annotations effortlessly.
    pub fn select_tool(&mut self, tool: AnnotationTool, toggle_off: bool) -> bool {
        let _ = self.close_font_picker();
        let ended_text = self.commit_text_session();
        self.draft = None;
        self.drag = None;
        self.toolbar_drag = None;
        self.toolbar_drag_snapshot_pushed = false;
        self.color_picker_open = false;
        self.eyedropper_active = false;

        if toggle_off && self.active_tool == Some(tool) {
            if self.allow_none_tool {
                self.active_tool = if tool == AnnotationTool::Select {
                    None
                } else {
                    Some(AnnotationTool::Select)
                };
            } else {
                self.active_tool = Some(AnnotationTool::Select);
            }
        } else {
            self.active_tool = Some(tool);
        }

        if self.active_tool != Some(AnnotationTool::Select) {
            self.selected_item = None;
        }
        if !self.toolbar_state().has_dual_color_slots() {
            self.active_color_channel = ColorChannel::Stroke;
        }
        self.sync_picker_hsv_from_current_channel();
        ended_text
    }

    /// Begin a continuous drag on a [`SnapSlider`], HSV SV square, or Hue bar.
    ///
    /// Returns `true` if `hit` started a toolbar drag and immediately updated state.
    pub fn begin_toolbar_drag(
        &mut self,
        layout: &ToolbarLayout,
        hit: ToolbarHit,
        pos: (f64, f64),
    ) -> bool {
        let drag = match hit {
            ToolbarHit::Slider(kind) => ToolbarDrag::Slider(kind),
            ToolbarHit::PickerSv => ToolbarDrag::SvSquare,
            ToolbarHit::PickerHue => ToolbarDrag::HueBar,
            _ => return false,
        };
        self.toolbar_drag = Some(drag);
        self.toolbar_drag_snapshot_pushed = false;
        let _ = self.update_toolbar_drag(layout, pos);
        true
    }

    /// Continue an active toolbar slider or HSV picker drag at surface-local `pos`.
    pub fn update_toolbar_drag(&mut self, layout: &ToolbarLayout, pos: (f64, f64)) -> bool {
        let Some(drag) = self.toolbar_drag else {
            return false;
        };
        match drag {
            ToolbarDrag::Slider(kind) => {
                let Some(slider) = layout.slider(kind) else {
                    return false;
                };
                let value = slider.value_from_x(pos.0 as f32);
                self.apply_slider_value(kind, value, true)
            }
            ToolbarDrag::SvSquare => {
                let Some((rx, ry, rw, rh)) = layout.sv_rect() else {
                    return false;
                };
                let s = ((pos.0 as f32 - rx) / rw.max(1.0)).clamp(0.0, 1.0);
                let v = (1.0 - (pos.1 as f32 - ry) / rh.max(1.0)).clamp(0.0, 1.0);
                self.picker_hsv.1 = s;
                self.picker_hsv.2 = v;
                let rgb = hsv_to_rgb(self.picker_hsv.0, s, v);
                self.apply_active_channel_rgb(rgb, true)
            }
            ToolbarDrag::HueBar => {
                let Some((rx, _ry, rw, _rh)) = layout.hue_rect() else {
                    return false;
                };
                let h = (((pos.0 as f32 - rx) / rw.max(1.0)).clamp(0.0, 1.0)) * 360.0;
                self.picker_hsv.0 = h;
                let rgb = hsv_to_rgb(h, self.picker_hsv.1, self.picker_hsv.2);
                self.apply_active_channel_rgb(rgb, true)
            }
        }
    }

    /// End an active toolbar slider or HSV picker drag. Returns `true` if a drag was active.
    pub fn end_toolbar_drag(&mut self) -> bool {
        self.toolbar_drag_snapshot_pushed = false;
        self.toolbar_drag.take().is_some()
    }

    /// Apply a discrete toolbar click hit (tool/undo/redo/color-slot/font-picker/preset/loupe-shape).
    ///
    /// Action buttons are left for the host to execute; slider/SV/Hue drags should be routed via
    /// [`Self::begin_toolbar_drag`].
    pub fn apply_toolbar_hit(
        &mut self,
        hit: ToolbarHit,
        text_engine: &TextEngine,
    ) -> ToolbarHitOutcome {
        match hit {
            ToolbarHit::Tool(tool) => {
                let was_font_open = self.font_picker.open;
                let ended = self.select_tool(tool, true);
                ToolbarHitOutcome {
                    handled: true,
                    ended_text_session: ended,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::Undo => {
                let was_font_open = self.close_font_picker();
                let ended = self.commit_text_session();
                self.undo();
                self.sync_picker_hsv_from_current_channel();
                ToolbarHitOutcome {
                    handled: true,
                    ended_text_session: ended,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::Redo => {
                let was_font_open = self.close_font_picker();
                let ended = self.commit_text_session();
                self.redo();
                self.sync_picker_hsv_from_current_channel();
                ToolbarHitOutcome {
                    handled: true,
                    ended_text_session: ended,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::ColorSlot(channel) => {
                let was_font_open = self.close_font_picker();
                self.eyedropper_active = false;
                if self.effective_color_channel() == channel {
                    self.color_picker_open = !self.color_picker_open;
                } else {
                    self.active_color_channel = channel;
                    self.color_picker_open = true;
                }
                self.sync_picker_hsv_from_current_channel();
                ToolbarHitOutcome {
                    handled: true,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::LinkFillColor => {
                self.toggle_link_fill_color();
                ToolbarHitOutcome {
                    handled: true,
                    style_changed: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::Eyedropper => {
                let was_font_open = self.close_font_picker();
                let ended = if !self.eyedropper_active {
                    self.color_picker_open = false;
                    self.commit_text_session()
                } else {
                    false
                };
                self.eyedropper_active = !self.eyedropper_active;
                ToolbarHitOutcome {
                    handled: true,
                    ended_text_session: ended,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::FontButton => {
                if self.font_picker.open {
                    self.close_font_picker();
                } else {
                    self.open_font_picker(text_engine);
                }
                ToolbarHitOutcome {
                    handled: true,
                    ime_retarget: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::FontPickerPanel => ToolbarHitOutcome {
                handled: true,
                ..ToolbarHitOutcome::default()
            },
            ToolbarHit::FontSearchInput => {
                self.font_picker.reset_caret_blink();
                ToolbarHitOutcome {
                    handled: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::FontSearchClear => {
                let cleared = self.font_picker.search.clear();
                if cleared {
                    self.rebuild_font_entries(text_engine);
                    self.font_picker.reset_caret_blink();
                }
                ToolbarHitOutcome {
                    handled: true,
                    font_search_cleared: cleared,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::FontListItem(idx) => {
                let mut changed = false;
                if let Some(entry) = self.font_picker.entries.get(idx).cloned() {
                    self.set_font_family(entry.family);
                    changed = true;
                }
                let was_open = self.close_font_picker();
                ToolbarHitOutcome {
                    handled: true,
                    ime_retarget: was_open,
                    style_changed: changed,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::PickerPreset(idx) => {
                let mut changed = false;
                if let Some(&preset) = PICKER_PRESETS.get(idx) {
                    let (h, s, v) = rgb_to_hsv(preset[0], preset[1], preset[2]);
                    self.picker_hsv = (h, s, v);
                    changed =
                        self.apply_active_channel_rgb([preset[0], preset[1], preset[2]], false);
                }
                ToolbarHitOutcome {
                    handled: true,
                    style_changed: changed,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::LoupeShape(shape) => {
                self.set_loupe_shape(shape);
                ToolbarHitOutcome {
                    handled: true,
                    style_changed: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::LoupeBadgeToggle => {
                self.toggle_loupe_show_badge();
                ToolbarHitOutcome {
                    handled: true,
                    style_changed: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::Slider(_) | ToolbarHit::PickerSv | ToolbarHit::PickerHue => {
                ToolbarHitOutcome {
                    handled: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::DragHandle
            | ToolbarHit::Action(_)
            | ToolbarHit::RecordPopoverPanel
            | ToolbarHit::RecordFormat(_)
            | ToolbarHit::RecordFps(_)
            | ToolbarHit::RecordSystemAudio
            | ToolbarHit::RecordMicAudio
            | ToolbarHit::RecordCursor
            | ToolbarHit::RecordStart => ToolbarHitOutcome::default(),
        }
    }

    fn apply_style_change(
        &mut self,
        is_drag: bool,
        mutator: impl Fn(&mut AnnotationStyle),
    ) -> bool {
        let mut next_default = self.style.clone();
        mutator(&mut next_default);
        let default_changed = next_default != self.style;
        self.style = next_default;

        if let Some(ts) = &mut self.text_session {
            mutator(&mut ts.style);
        }

        let mut item_changed = false;
        if let Some(idx) = self.selected_item
            && let Some(item) = self.doc.get(idx)
        {
            let mut next_item = item.style.clone();
            mutator(&mut next_item);
            if next_item != item.style {
                let push = if is_drag {
                    if !self.toolbar_drag_snapshot_pushed {
                        self.toolbar_drag_snapshot_pushed = true;
                        true
                    } else {
                        false
                    }
                } else {
                    true
                };
                self.doc.set_item_style_with_snapshot(idx, next_item, push);
                item_changed = true;
            }
        }
        default_changed || item_changed
    }

    fn apply_active_channel_rgb(&mut self, rgb: [u8; 3], is_drag: bool) -> bool {
        let channel = self.effective_color_channel();
        self.apply_style_change(is_drag, |st| match channel {
            ColorChannel::Stroke => {
                st.set_stroke_rgb(rgb[0], rgb[1], rgb[2]);
            }
            ColorChannel::Fill => {
                st.set_fill_rgb(rgb[0], rgb[1], rgb[2]);
            }
        })
    }

    fn apply_slider_value(&mut self, kind: SliderKind, value: f32, is_drag: bool) -> bool {
        self.apply_style_change(is_drag, |st| match kind {
            SliderKind::StrokeWidth => {
                *st = st.clone().with_stroke_width(value);
            }
            SliderKind::StrokeOpacity => {
                let alpha = (value.clamp(0.0, 100.0) * 255.0 / 100.0).round() as u8;
                st.set_stroke_alpha(alpha);
            }
            SliderKind::FillOpacity => {
                let alpha = (value.clamp(0.0, 100.0) * 255.0 / 100.0).round() as u8;
                st.set_fill_alpha(alpha);
            }
            SliderKind::FontSize => {
                *st = st.clone().with_font_size(value);
            }
            SliderKind::MosaicBlock => {
                *st = st.clone().with_mosaic_block(value.round().max(4.0) as u32);
            }
            SliderKind::LoupeZoom => {
                *st = st.clone().with_loupe_zoom(value);
            }
        })
    }

    pub fn toggle_link_fill_color(&mut self) {
        self.apply_style_change(false, AnnotationStyle::toggle_link_fill_color);
        self.sync_picker_hsv_from_current_channel();
    }

    /// Apply a sampled pixel RGB from the Eyedropper tool into the active color channel,
    /// recording a single Undo step if an item is selected, and exit Eyedropper mode cleanly.
    pub fn apply_eyedropper_rgb(&mut self, r: u8, g: u8, b: u8) -> bool {
        let (h, s, v) = rgb_to_hsv(r, g, b);
        self.picker_hsv = (h, s, v);
        let _ = self.apply_active_channel_rgb([r, g, b], false);
        self.eyedropper_active = false;
        true
    }

    /// Exit Eyedropper mode without altering colors. Returns `true` if Eyedropper was active.
    pub fn cancel_eyedropper(&mut self) -> bool {
        if self.eyedropper_active {
            self.eyedropper_active = false;
            true
        } else {
            false
        }
    }

    pub fn set_color(&mut self, color: [u8; 4]) {
        let (h, s, v) = rgb_to_hsv(color[0], color[1], color[2]);
        self.picker_hsv = (h, s, v);
        let _ = self.apply_style_change(false, |st| {
            st.set_stroke_rgb(color[0], color[1], color[2]);
            st.set_stroke_alpha(color[3]);
        });
    }

    pub fn set_fill_color(&mut self, fill_color: [u8; 4]) {
        let _ = self.apply_style_change(false, |st| {
            st.set_fill_rgb(fill_color[0], fill_color[1], fill_color[2]);
            st.set_fill_alpha(fill_color[3]);
        });
    }

    pub fn set_stroke_preset(&mut self, preset: StrokePreset) {
        self.style.apply_preset(preset);
        self.style.mosaic_block = match preset {
            StrokePreset::Small => 8,
            StrokePreset::Medium => 12,
            StrokePreset::Large => 18,
        };
        if let Some(ts) = &mut self.text_session {
            ts.style.apply_preset(preset);
        }
        if let Some(idx) = self.selected_item
            && let Some(item) = self.doc.get(idx)
        {
            let mut next = item.style.clone();
            next.apply_preset(preset);
            next.mosaic_block = self.style.mosaic_block;
            self.doc.set_item_style(idx, next);
        }
    }

    pub fn set_loupe_shape(&mut self, shape: LoupeShape) {
        self.style = self.style.clone().with_loupe_shape(shape);
        if let Some(idx) = self.selected_item
            && let Some(item) = self.doc.get(idx)
        {
            let next = item.style.clone().with_loupe_shape(shape);
            self.doc.set_item_style(idx, next);
        }
    }

    pub fn set_loupe_zoom(&mut self, zoom: f32) {
        self.style = self.style.clone().with_loupe_zoom(zoom);
        if let Some(idx) = self.selected_item
            && let Some(item) = self.doc.get(idx)
        {
            let next = item.style.clone().with_loupe_zoom(zoom);
            self.doc.set_item_style(idx, next);
        }
    }

    pub fn toggle_loupe_show_badge(&mut self) {
        let current = self
            .selected_item
            .and_then(|idx| self.doc.get(idx))
            .map_or(self.style.loupe_show_badge, |item| {
                item.style.loupe_show_badge
            });
        let next_show = !current;
        self.style = self.style.clone().with_loupe_show_badge(next_show);
        if let Some(idx) = self.selected_item
            && let Some(item) = self.doc.get(idx)
        {
            let next = item.style.clone().with_loupe_show_badge(next_show);
            self.doc.set_item_style(idx, next);
        }
    }

    pub fn undo(&mut self) -> bool {
        self.draft = None;
        self.drag = None;
        let ok = self.doc.undo();
        if self.selected_item.is_some_and(|i| i >= self.doc.len()) {
            self.selected_item = None;
        }
        if ok {
            self.sync_picker_hsv_from_current_channel();
        }
        ok
    }

    pub fn redo(&mut self) -> bool {
        self.draft = None;
        self.drag = None;
        let ok = self.doc.redo();
        if self.selected_item.is_some_and(|i| i >= self.doc.len()) {
            self.selected_item = None;
        }
        if ok {
            self.sync_picker_hsv_from_current_channel();
        }
        ok
    }

    pub fn delete_selected(&mut self) -> bool {
        let Some(idx) = self.selected_item.take() else {
            return false;
        };
        self.drag = None;
        self.doc.remove(idx)
    }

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

    /// Handle a left mouse press at base-image logical coordinate `(cx, cy)`.
    pub fn on_press(
        &mut self,
        cx: f32,
        cy: f32,
        canvas_w: f32,
        canvas_h: f32,
    ) -> EditorPointerEvent {
        // Close any open popovers as soon as the user interacts with the canvas.
        self.color_picker_open = false;
        let _ = self.close_font_picker();

        // 1. If currently editing text, clicking elsewhere commits the text first.
        if self.text_session.is_some() {
            self.commit_text_session();
            // If Text tool is still active, start a brand new text session where the user clicked.
            if self.active_tool == Some(AnnotationTool::Text) {
                let clamped_x = cx.clamp(4.0, (canvas_w - 8.0).max(4.0));
                let clamped_y = cy.clamp(4.0, (canvas_h - 8.0).max(4.0));
                self.text_session = Some(TextEditSession::new_at(
                    clamped_x,
                    clamped_y,
                    self.style.clone(),
                ));
                return EditorPointerEvent::StartedTextEdit;
            }
            return EditorPointerEvent::EndedTextEdit;
        }

        let Some(tool) = self.active_tool else {
            return EditorPointerEvent::NotHandled;
        };

        let now = Instant::now();
        let is_double_click = self.last_click.is_some_and(|(t, lx, ly)| {
            now.duration_since(t) <= Duration::from_millis(DOUBLE_CLICK_MAX_MS)
                && (cx - lx).hypot(cy - ly) <= DOUBLE_CLICK_MAX_DIST
        });
        if is_double_click {
            self.last_click = None;
        } else {
            self.last_click = Some((now, cx, cy));
        }

        match tool {
            AnnotationTool::Select => {
                if let Some((idx, loupe_part)) = self.doc.hit_test(cx, cy, 8.0) {
                    // Double-clicking an existing Text item re-opens it in Fcitx5 TextEditSession!
                    if is_double_click
                        && let Some(item) = self.doc.get(idx)
                        && let AnnotationKind::Text {
                            x,
                            y,
                            content,
                            font_family,
                        } = &item.kind
                    {
                        self.selected_item = Some(idx);
                        self.drag = None;
                        let mut edit_style = item.style.clone();
                        if edit_style.font_family.is_none() && font_family.is_some() {
                            edit_style.font_family = font_family.clone();
                        }
                        self.text_session = Some(TextEditSession::edit_existing(
                            idx,
                            *x,
                            *y,
                            content.clone(),
                            edit_style,
                        ));
                        return EditorPointerEvent::StartedTextEdit;
                    }
                    self.selected_item = Some(idx);
                    self.sync_picker_hsv_from_current_channel();
                    self.drag = Some(EditorDrag::MoveItem {
                        idx,
                        loupe_part,
                        last_x: cx,
                        last_y: cy,
                        snapshot_pushed: false,
                    });
                    EditorPointerEvent::Handled
                } else {
                    self.selected_item = None;
                    self.drag = None;
                    EditorPointerEvent::Handled
                }
            }
            AnnotationTool::StepBadge => {
                let num = self.doc.next_step_number();
                let idx = self.doc.add(
                    self.style.clone(),
                    AnnotationKind::StepBadge {
                        cx,
                        cy,
                        number: num,
                    },
                );
                self.selected_item = Some(idx);
                EditorPointerEvent::Handled
            }
            AnnotationTool::Text => {
                // Clicking an existing Text item with Text tool edits it directly.
                if let Some((idx, _)) = self.doc.hit_test(cx, cy, 8.0)
                    && let Some(item) = self.doc.get(idx)
                    && let AnnotationKind::Text {
                        x,
                        y,
                        content,
                        font_family,
                    } = &item.kind
                {
                    self.selected_item = Some(idx);
                    let mut edit_style = item.style.clone();
                    if edit_style.font_family.is_none() && font_family.is_some() {
                        edit_style.font_family = font_family.clone();
                    }
                    self.text_session = Some(TextEditSession::edit_existing(
                        idx,
                        *x,
                        *y,
                        content.clone(),
                        edit_style,
                    ));
                    return EditorPointerEvent::StartedTextEdit;
                }
                let clamped_x = cx.clamp(4.0, (canvas_w - 8.0).max(4.0));
                let clamped_y = cy.clamp(4.0, (canvas_h - 8.0).max(4.0));
                self.selected_item = None;
                self.text_session = Some(TextEditSession::new_at(
                    clamped_x,
                    clamped_y,
                    self.style.clone(),
                ));
                EditorPointerEvent::StartedTextEdit
            }
            AnnotationTool::Loupe => {
                // Even while Loupe tool is active, grabbing an existing Loupe's resize handle,
                // lens, or source ring directly manipulates it (so users can immediately pull
                // a newly drawn Loupe into Callout mode or resize it!).
                if let Some((idx, Some(part))) = self.doc.hit_test(cx, cy, 8.0)
                    && matches!(
                        self.doc.get(idx).map(|a| &a.kind),
                        Some(AnnotationKind::Loupe { .. })
                    )
                {
                    self.selected_item = Some(idx);
                    self.drag = Some(EditorDrag::MoveItem {
                        idx,
                        loupe_part: Some(part),
                        last_x: cx,
                        last_y: cy,
                        snapshot_pushed: false,
                    });
                    return EditorPointerEvent::Handled;
                }

                // Start clean without popping up a fixed lens immediately: dragging grows the
                // lens smoothly like Rect/Ellipse, while a quick click creates a default lens.
                self.selected_item = None;
                self.draft = None;
                self.drag = Some(EditorDrag::DrawShape {
                    tool: AnnotationTool::Loupe,
                    start_x: cx,
                    start_y: cy,
                    cur_x: cx,
                    cur_y: cy,
                });
                EditorPointerEvent::Handled
            }
            AnnotationTool::Rect
            | AnnotationTool::Ellipse
            | AnnotationTool::Line
            | AnnotationTool::Arrow
            | AnnotationTool::Mosaic => {
                self.selected_item = None;
                let kind = match tool {
                    AnnotationTool::Rect => AnnotationKind::Rect {
                        x: cx,
                        y: cy,
                        w: 0.0,
                        h: 0.0,
                    },
                    AnnotationTool::Ellipse => AnnotationKind::Ellipse {
                        x: cx,
                        y: cy,
                        w: 0.0,
                        h: 0.0,
                    },
                    AnnotationTool::Line => AnnotationKind::Line {
                        x0: cx,
                        y0: cy,
                        x1: cx,
                        y1: cy,
                    },
                    AnnotationTool::Arrow => AnnotationKind::Arrow {
                        x0: cx,
                        y0: cy,
                        x1: cx,
                        y1: cy,
                    },
                    AnnotationTool::Mosaic => AnnotationKind::Mosaic {
                        x: cx,
                        y: cy,
                        w: 0.0,
                        h: 0.0,
                        block_size: self.style.mosaic_block.max(2),
                    },
                    _ => unreachable!(),
                };
                self.draft = Some(Annotation {
                    id: 0,
                    style: self.style.clone(),
                    kind,
                });
                self.drag = Some(EditorDrag::DrawShape {
                    tool,
                    start_x: cx,
                    start_y: cy,
                    cur_x: cx,
                    cur_y: cy,
                });
                EditorPointerEvent::Handled
            }
            AnnotationTool::Freehand | AnnotationTool::Highlighter => {
                self.selected_item = None;
                let kind = if tool == AnnotationTool::Freehand {
                    AnnotationKind::Freehand {
                        points: vec![(cx, cy)],
                    }
                } else {
                    AnnotationKind::Highlighter {
                        points: vec![(cx, cy)],
                    }
                };
                self.draft = Some(Annotation {
                    id: 0,
                    style: self.style.clone(),
                    kind,
                });
                self.drag = Some(EditorDrag::DrawShape {
                    tool,
                    start_x: cx,
                    start_y: cy,
                    cur_x: cx,
                    cur_y: cy,
                });
                EditorPointerEvent::Handled
            }
        }
    }

    /// React immediately when the user presses or releases `Shift` mid-drag, snapping/unsnapping
    /// squares, circles, 45° arrows, and Loupe resize handles without waiting for pointer movement.
    pub fn update_shift_modifier(&mut self, shift: bool) -> bool {
        if self.last_shift == shift {
            return false;
        }
        self.last_shift = shift;
        let Some(drag) = self.drag.clone() else {
            return false;
        };
        match drag {
            EditorDrag::DrawShape { cur_x, cur_y, .. } => self.on_motion(cur_x, cur_y, shift),
            EditorDrag::MoveItem {
                idx,
                loupe_part: Some(LoupePart::ResizeHandle),
                last_x,
                last_y,
                ..
            } => {
                self.doc.resize_loupe(idx, last_x, last_y, shift);
                true
            }
            EditorDrag::MoveItem { .. } => false,
        }
    }

    /// Update an active shape drag or item translation. Returns `true` if visuals changed.
    pub fn on_motion(&mut self, cx: f32, cy: f32, shift: bool) -> bool {
        self.last_shift = shift;
        let Some(drag) = &mut self.drag else {
            return false;
        };

        match drag {
            EditorDrag::DrawShape {
                tool,
                start_x,
                start_y,
                cur_x,
                cur_y,
            } => {
                let sx = *start_x;
                let sy = *start_y;
                let tool = *tool;
                *cur_x = cx;
                *cur_y = cy;

                if tool == AnnotationTool::Loupe {
                    let (dw, dh) = constrain_box_delta(cx - sx, cy - sy, shift);
                    if dw.abs().max(dh.abs()) < 1.0 {
                        return false;
                    }
                    let scx = sx + dw * 0.5;
                    let scy = sy + dh * 0.5;
                    let srx = (dw.abs() * 0.5).clamp(2.0, LOUPE_SRC_MAX_HALF);
                    let sry = (dh.abs() * 0.5).clamp(2.0, LOUPE_SRC_MAX_HALF);
                    self.draft = Some(Annotation {
                        id: 0,
                        style: self.style.clone(),
                        kind: AnnotationKind::Loupe {
                            shape: self.style.loupe_shape,
                            src_cx: scx,
                            src_cy: scy,
                            src_rx: srx,
                            src_ry: sry,
                            view_cx: scx,
                            view_cy: scy,
                            zoom: self.style.loupe_zoom,
                        },
                    });
                    return true;
                }

                let Some(draft) = &mut self.draft else {
                    return false;
                };
                match (&mut draft.kind, tool) {
                    (AnnotationKind::Rect { x, y, w, h }, _)
                    | (AnnotationKind::Ellipse { x, y, w, h }, _)
                    | (AnnotationKind::Mosaic { x, y, w, h, .. }, _) => {
                        let (dw, dh) = constrain_box_delta(cx - sx, cy - sy, shift);
                        *x = sx;
                        *y = sy;
                        *w = dw;
                        *h = dh;
                    }
                    (AnnotationKind::Line { x0, y0, x1, y1 }, _)
                    | (AnnotationKind::Arrow { x0, y0, x1, y1 }, _) => {
                        let (ex, ey) = constrain_arrow_end(sx, sy, cx, cy, shift);
                        *x0 = sx;
                        *y0 = sy;
                        *x1 = ex;
                        *y1 = ey;
                    }
                    (AnnotationKind::Freehand { points }, _)
                    | (AnnotationKind::Highlighter { points }, _) => {
                        let far_enough = points
                            .last()
                            .is_none_or(|&(lx, ly)| (cx - lx).hypot(cy - ly) >= 1.5);
                        if far_enough {
                            points.push((cx, cy));
                        }
                    }
                    _ => {}
                }
                true
            }
            EditorDrag::MoveItem {
                idx,
                loupe_part,
                last_x,
                last_y,
                snapshot_pushed,
            } => {
                let dx = cx - *last_x;
                let dy = cy - *last_y;
                if dx.abs() < 0.1 && dy.abs() < 0.1 {
                    return false;
                }
                if !*snapshot_pushed {
                    self.doc.push_snapshot();
                    *snapshot_pushed = true;
                }
                let idx_copy = *idx;
                let part_copy = *loupe_part;
                *last_x = cx;
                *last_y = cy;
                if part_copy == Some(LoupePart::ResizeHandle) {
                    self.doc.resize_loupe(idx_copy, cx, cy, shift);
                } else {
                    self.doc.translate(idx_copy, dx, dy, part_copy);
                }
                true
            }
        }
    }

    /// Finish an active drag, committing the draft into `self.doc` if valid. Returns `true` if changed.
    pub fn on_release(&mut self) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };

        match drag {
            EditorDrag::DrawShape {
                tool: AnnotationTool::Loupe,
                start_x,
                start_y,
                cur_x,
                cur_y,
            } => {
                self.draft = None;
                let diag = (cur_x - start_x).hypot(cur_y - start_y);
                let shape = self.style.loupe_shape;
                let kind = if diag < LOUPE_CLICK_DRAG_THRESHOLD {
                    let (srx, sry) = match shape {
                        LoupeShape::Ellipse => {
                            (DEFAULT_LOUPE_CIRCLE_SRC_R, DEFAULT_LOUPE_CIRCLE_SRC_R)
                        }
                        LoupeShape::RoundedRect => {
                            (DEFAULT_LOUPE_RECT_SRC_RX, DEFAULT_LOUPE_RECT_SRC_RY)
                        }
                    };
                    AnnotationKind::loupe_in_place_shaped(
                        shape,
                        start_x,
                        start_y,
                        srx,
                        sry,
                        self.style.loupe_zoom,
                    )
                } else {
                    let (dw, dh) =
                        constrain_box_delta(cur_x - start_x, cur_y - start_y, self.last_shift);
                    let scx = start_x + dw * 0.5;
                    let scy = start_y + dh * 0.5;
                    let srx = (dw.abs() * 0.5).clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
                    let sry = (dh.abs() * 0.5).clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
                    AnnotationKind::loupe_in_place_shaped(
                        shape,
                        scx,
                        scy,
                        srx,
                        sry,
                        self.style.loupe_zoom,
                    )
                };
                let idx = self.doc.add(self.style.clone(), kind);
                // Auto-select freshly placed Loupe so users see the resize handle & attribute bar.
                self.selected_item = Some(idx);
                true
            }
            EditorDrag::DrawShape { .. } => {
                let Some(draft) = self.draft.take() else {
                    return false;
                };
                if is_commitable_draft(&draft.kind) {
                    let _ = self.doc.add(draft.style, draft.kind);
                }
                true
            }
            EditorDrag::MoveItem { .. } => true,
        }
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

    /// Render committed annotations, live draft, selection highlight, and active text editor onto `pixmap`.
    ///
    /// Returns the updated surface-logical [`CaretRectLogical`] if a [`TextEditSession`] is active.
    pub fn render_on_pixmap(
        &mut self,
        pixmap: &mut Pixmap,
        base: &RgbaImage,
        vp: &PreviewViewport,
        show_selection: bool,
        text: &mut TextEngine,
    ) -> Option<CaretRectLogical> {
        self.render_on_pixmap_opt_base(pixmap, Some(base), vp, show_selection, text)
    }

    /// Render committed annotations, live draft, selection highlight, and active text editor onto
    /// `pixmap`, supporting `base == None` for Live Playback Mode wireframe previews.
    pub fn render_on_pixmap_opt_base(
        &mut self,
        pixmap: &mut Pixmap,
        base: Option<&RgbaImage>,
        vp: &PreviewViewport,
        show_selection: bool,
        text: &mut TextEngine,
    ) -> Option<CaretRectLogical> {
        let sel = if show_selection && self.text_session.is_none() {
            self.selected_item
        } else {
            None
        };

        // When re-editing an existing Text annotation, hide the old committed copy while typing
        // so the live editor box does not draw on top of stale text.
        if let Some(editing_idx) = self.text_session.as_ref().and_then(|t| t.editing_item_idx) {
            let mut filtered = self.doc.clone();
            let _ = filtered.remove(editing_idx);
            annotate::render_doc_on_pixmap_opt_base(
                pixmap,
                base,
                vp,
                &filtered,
                self.draft.as_ref(),
                None,
                text,
            );
        } else {
            annotate::render_doc_on_pixmap_opt_base(
                pixmap,
                base,
                vp,
                &self.doc,
                self.draft.as_ref(),
                sel,
                text,
            );
        }

        self.text_session
            .as_mut()
            .map(|session| session.draw_on_pixmap(pixmap, vp, text))
    }
}

#[inline]
fn constrain_box_delta(dx: f32, dy: f32, shift: bool) -> (f32, f32) {
    if !shift {
        return (dx, dy);
    }
    let side = dx.abs().max(dy.abs());
    (
        if dx < 0.0 { -side } else { side },
        if dy < 0.0 { -side } else { side },
    )
}

#[inline]
fn constrain_arrow_end(sx: f32, sy: f32, cx: f32, cy: f32, shift: bool) -> (f32, f32) {
    if !shift {
        return (cx, cy);
    }
    let dx = cx - sx;
    let dy = cy - sy;
    let len = dx.hypot(dy);
    if len < 1e-3 {
        return (cx, cy);
    }
    let step = std::f32::consts::FRAC_PI_4;
    let angle = (dy.atan2(dx) / step).round() * step;
    (sx + len * angle.cos(), sy + len * angle.sin())
}

fn annotation_tool_for_kind(kind: &AnnotationKind) -> AnnotationTool {
    match kind {
        AnnotationKind::Rect { .. } => AnnotationTool::Rect,
        AnnotationKind::Ellipse { .. } => AnnotationTool::Ellipse,
        AnnotationKind::Line { .. } => AnnotationTool::Line,
        AnnotationKind::Arrow { .. } => AnnotationTool::Arrow,
        AnnotationKind::Freehand { .. } => AnnotationTool::Freehand,
        AnnotationKind::Highlighter { .. } => AnnotationTool::Highlighter,
        AnnotationKind::StepBadge { .. } => AnnotationTool::StepBadge,
        AnnotationKind::Mosaic { .. } => AnnotationTool::Mosaic,
        AnnotationKind::Loupe { .. } => AnnotationTool::Loupe,
        AnnotationKind::Text { .. } => AnnotationTool::Text,
    }
}

fn is_commitable_draft(kind: &AnnotationKind) -> bool {
    match kind {
        AnnotationKind::Rect { w, h, .. }
        | AnnotationKind::Ellipse { w, h, .. }
        | AnnotationKind::Mosaic { w, h, .. } => w.abs() >= 3.0 && h.abs() >= 3.0,
        AnnotationKind::Line { x0, y0, x1, y1 } | AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            (x1 - x0).hypot(y1 - y0) >= 4.0
        }
        AnnotationKind::Freehand { points } | AnnotationKind::Highlighter { points } => {
            !points.is_empty()
        }
        AnnotationKind::Loupe { .. }
        | AnnotationKind::StepBadge { .. }
        | AnnotationKind::Text { .. } => true,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotate::{COLOR_CYAN, is_loupe_callout};

    #[test]
    fn draw_loupe_then_pull_into_callout_and_update_zoom() {
        let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Loupe));

        // 1. Click to place in-place Loupe at (100, 100).
        assert_eq!(
            ed.on_press(100.0, 100.0, 400.0, 300.0),
            EditorPointerEvent::Handled
        );
        assert!(ed.on_release());
        assert_eq!(ed.doc.len(), 1);
        assert_eq!(ed.selected_item, Some(0));

        // 2. Immediately grab the lens and drag it to (220, 140) -> converts to Callout mode!
        assert_eq!(
            ed.on_press(100.0, 100.0, 400.0, 300.0),
            EditorPointerEvent::Handled
        );
        assert!(ed.on_motion(220.0, 140.0, false));
        assert!(ed.on_release());

        let AnnotationKind::Loupe {
            src_cx,
            src_cy,
            view_cx,
            view_cy,
            zoom,
            ..
        } = ed.doc.get(0).unwrap().kind
        else {
            panic!("expected loupe");
        };
        assert!((src_cx - 100.0).abs() < 0.1);
        assert!((src_cy - 100.0).abs() < 0.1);
        assert!((view_cx - 220.0).abs() < 0.1);
        assert!((view_cy - 140.0).abs() < 0.1);
        assert!(is_loupe_callout(src_cx, src_cy, view_cx, view_cy));
        assert!((zoom - 2.5).abs() < 0.01);

        // 3. Change magnification to 4.0x via attribute pill -> updates selected Loupe live.
        ed.set_loupe_zoom(4.0);
        let AnnotationKind::Loupe { zoom: z2, .. } = ed.doc.get(0).unwrap().kind else {
            panic!("expected loupe");
        };
        assert!((z2 - 4.0).abs() < 0.01);

        // 4. Undo collapses zoom, then drag, then creation cleanly.
        assert!(ed.undo());
        assert!(ed.undo());
        assert!(ed.undo());
        assert!(ed.doc.is_empty());
    }

    #[test]
    fn text_session_ime_commit_reedit_and_render_caret() {
        let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Text));
        assert_eq!(
            ed.on_press(50.0, 60.0, 400.0, 300.0),
            EditorPointerEvent::StartedTextEdit
        );
        assert!(ed.is_text_editing());

        // Simulate Fcitx5 preedit + commit.
        {
            let ts = ed.text_session.as_mut().unwrap();
            ts.ime.queue_preedit(Some("nihao".to_string()), 5, 5);
            ts.ime.on_done(1);
        }

        // Render with active preedit onto a pixmap and verify CaretRectLogical is computed.
        let base = RgbaImage::new(400, 300, vec![40u8; 400 * 300 * 4]).unwrap();
        let mut pix = Pixmap::new(400, 300).unwrap();
        let mut text_engine = TextEngine::new();
        let vp = PreviewViewport {
            dst_x: 10.0,
            dst_y: 20.0,
            base_logical_w: 400.0,
            base_logical_h: 300.0,
            zoom: 1.0,
            scale: 1.0,
            flip_h: false,
        };
        let caret = ed
            .render_on_pixmap(&mut pix, &base, &vp, true, &mut text_engine)
            .expect("caret rect expected");
        assert!(caret.x >= 60);
        assert_eq!(caret.y, 80);
        assert!(caret.h >= 14);

        // Commit text from IME and finish session.
        {
            let ts = ed.text_session.as_mut().unwrap();
            ts.ime.queue_commit(Some("你好\n世界".to_string()));
            ts.ime.on_done(2);
        }
        assert!(ed.commit_text_session());
        assert!(!ed.is_text_editing());
        assert_eq!(ed.doc.len(), 1);

        // Update color of selected text item live.
        ed.set_color(COLOR_CYAN);
        assert_eq!(ed.doc.get(0).unwrap().style.color, COLOR_CYAN);
    }

    #[test]
    fn step_badge_increments_and_delete_works() {
        let mut ed = CanvasEditor::new(false, Some(AnnotationTool::StepBadge));
        ed.on_press(20.0, 20.0, 200.0, 200.0);
        ed.on_press(60.0, 20.0, 200.0, 200.0);
        assert_eq!(ed.doc.len(), 2);
        assert!(matches!(
            ed.doc.get(0).unwrap().kind,
            AnnotationKind::StepBadge { number: 1, .. }
        ));
        assert!(matches!(
            ed.doc.get(1).unwrap().kind,
            AnnotationKind::StepBadge { number: 2, .. }
        ));
        assert!(ed.delete_selected());
        assert_eq!(ed.doc.len(), 1);
    }

    #[test]
    fn loupe_source_first_drag_create_quick_click_zoom_and_resize() {
        use crate::annotate::loupe_view_radii;

        let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Loupe));
        ed.set_loupe_shape(LoupeShape::RoundedRect);

        // 1. Press does not pop up an intrusive draft immediately.
        assert_eq!(
            ed.on_press(100.0, 80.0, 2000.0, 1200.0),
            EditorPointerEvent::Handled
        );
        assert!(ed.draft.is_none());

        // 2. Dragging across (100,80)..(180,140) defines the exact SOURCE region:
        //    src_cx=140, src_cy=110, src_rx=40, src_ry=30 -> at 2.5x, view=(100, 75)!
        assert!(ed.on_motion(180.0, 140.0, false));
        assert!(matches!(
            ed.draft.as_ref().map(|a| &a.kind),
            Some(AnnotationKind::Loupe {
                shape: LoupeShape::RoundedRect,
                ..
            })
        ));
        assert!(ed.on_release());
        assert_eq!(ed.doc.len(), 1);
        assert_eq!(ed.selected_item, Some(0));

        let AnnotationKind::Loupe {
            shape,
            src_cx,
            src_cy,
            src_rx,
            src_ry,
            view_cx,
            view_cy,
            zoom,
        } = ed.doc.get(0).unwrap().kind
        else {
            panic!("expected loupe");
        };
        assert_eq!(shape, LoupeShape::RoundedRect);
        assert!((src_cx - 140.0).abs() < 0.1);
        assert!((src_cy - 110.0).abs() < 0.1);
        assert!((src_rx - 40.0).abs() < 0.1);
        assert!((src_ry - 30.0).abs() < 0.1);
        assert!((view_cx - 140.0).abs() < 0.1);
        assert!((view_cy - 110.0).abs() < 0.1);
        let (vx, vy) = loupe_view_radii(src_rx, src_ry, zoom);
        assert!((vx - 100.0).abs() < 0.1);
        assert!((vy - 75.0).abs() < 0.1);

        // 3. Changing zoom to 4.0x keeps src_rx/src_ry untouched while scaling view to (160, 120).
        ed.set_loupe_zoom(4.0);
        let AnnotationKind::Loupe {
            src_rx: srx_after_zoom,
            src_ry: sry_after_zoom,
            zoom: z2,
            ..
        } = ed.doc.get(0).unwrap().kind
        else {
            panic!("expected loupe");
        };
        assert!((srx_after_zoom - 40.0).abs() < 0.1);
        assert!((sry_after_zoom - 30.0).abs() < 0.1);
        let (vx2, vy2) = loupe_view_radii(srx_after_zoom, sry_after_zoom, z2);
        assert!((vx2 - 160.0).abs() < 0.1);
        assert!((vy2 - 120.0).abs() < 0.1);

        // 4. Grab the bottom-right ResizeHandle at (140+160, 110+120) = (300, 230) and drag to (740, 510):
        //    view half-extents become (600, 400) -> src half-extents become (150, 100) at 4x!
        assert_eq!(
            ed.on_press(300.0, 230.0, 2000.0, 1200.0),
            EditorPointerEvent::Handled
        );
        assert!(ed.is_resizing_loupe());
        assert!(ed.on_motion(740.0, 510.0, false));
        assert!(ed.on_release());
        assert!(!ed.is_resizing_loupe());

        let AnnotationKind::Loupe {
            src_rx: srx3,
            src_ry: sry3,
            ..
        } = ed.doc.get(0).unwrap().kind
        else {
            panic!("expected loupe");
        };
        assert!((srx3 - 150.0).abs() < 0.5);
        assert!((sry3 - 100.0).abs() < 0.5);

        // 5. Quick click without drag creates default RoundedRect source (36, 22) -> 180x110 view at 2.5x.
        let mut ed2 = CanvasEditor::new(false, Some(AnnotationTool::Loupe));
        ed2.set_loupe_shape(LoupeShape::RoundedRect);
        ed2.on_press(400.0, 300.0, 1000.0, 800.0);
        ed2.on_release();
        let AnnotationKind::Loupe {
            shape: s2,
            src_rx: qrx,
            src_ry: qry,
            ..
        } = ed2.doc.get(0).unwrap().kind
        else {
            panic!("expected loupe");
        };
        assert_eq!(s2, LoupeShape::RoundedRect);
        assert!((qrx - 36.0).abs() < 0.1);
        assert!((qry - 22.0).abs() < 0.1);
    }

    #[test]
    fn independent_stroke_fill_channel_and_picker_drag_collapse_to_single_undo() {
        use crate::geometry::RectI;
        use crate::wayland::toolbar::{ToolbarLayout, ToolbarMode};

        let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Rect));
        ed.on_press(20.0, 20.0, 400.0, 300.0);
        ed.on_motion(120.0, 90.0, false);
        ed.on_release();
        assert_eq!(ed.doc.len(), 1);
        assert_eq!(ed.doc.get(0).unwrap().style.fill_color[3], 0);

        ed.select_tool(AnnotationTool::Select, false);
        ed.on_press(70.0, 20.0, 400.0, 300.0);
        ed.on_release();
        assert_eq!(ed.selected_item, Some(0));

        let text_engine = TextEngine::new();

        // Clicking inactive Fill slot immediately switches to Fill AND opens HSV picker!
        ed.apply_toolbar_hit(ToolbarHit::ColorSlot(ColorChannel::Fill), &text_engine);
        assert_eq!(ed.active_color_channel, ColorChannel::Fill);
        assert!(ed.color_picker_open);
        ed.apply_toolbar_hit(ToolbarHit::PickerPreset(4), &text_engine); // Cyan
        let fill_after = ed.doc.get(0).unwrap().style.effective_fill_color();
        assert_eq!(&fill_after[..3], &[56, 189, 248]);
        assert_eq!(fill_after[3], 0);
        // Stroke color must remain untouched (Scene lime) when editing Fill!
        assert_eq!(&ed.doc.get(0).unwrap().style.color[..3], &[200, 245, 38]);
        assert!(!ed.doc.get(0).unwrap().style.link_fill_color);

        // Clicking active Fill slot again toggles the picker closed.
        ed.apply_toolbar_hit(ToolbarHit::ColorSlot(ColorChannel::Fill), &text_engine);
        assert!(!ed.color_picker_open);

        // Eyedropper samples into active Fill channel, auto-exits eyedropper, and supports Undo!
        ed.apply_toolbar_hit(ToolbarHit::Eyedropper, &text_engine);
        assert!(ed.eyedropper_active);
        assert!(ed.apply_eyedropper_rgb(0xF5, 0xB8, 0x2E));
        assert!(!ed.eyedropper_active);
        assert_eq!(
            &ed.doc.get(0).unwrap().style.effective_fill_color()[..3],
            &[0xF5, 0xB8, 0x2E]
        );
        assert_eq!(&ed.doc.get(0).unwrap().style.color[..3], &[200, 245, 38]);
        assert!(ed.undo());
        assert_eq!(
            &ed.doc.get(0).unwrap().style.effective_fill_color()[..3],
            &[56, 189, 248]
        );

        // Adjust independent FillOpacity slider to 50% (128).
        let tb_state = ed.toolbar_state();
        let layout = ToolbarLayout::compute_for_overlay(
            RectI::new(20, 20, 400, 300),
            1280,
            720,
            ToolbarMode::Overlay,
            &tb_state,
        );
        let fop = layout.slider(SliderKind::FillOpacity).unwrap();
        assert!(ed.begin_toolbar_drag(
            &layout,
            ToolbarHit::Slider(SliderKind::FillOpacity),
            (fop.x_from_value(50.0) as f64, fop.center_y as f64),
        ));
        assert!(ed.end_toolbar_drag());
        assert_eq!(ed.doc.get(0).unwrap().style.fill_color[3], 128);
        assert_eq!(ed.doc.get(0).unwrap().style.color[3], 255);

        // Toggling LinkFillColor on syncs fill RGB to stroke RGB; toggling off restores Cyan!
        ed.apply_toolbar_hit(ToolbarHit::LinkFillColor, &text_engine);
        assert!(ed.doc.get(0).unwrap().style.link_fill_color);
        assert_eq!(
            &ed.doc.get(0).unwrap().style.effective_fill_color()[..3],
            &ed.doc.get(0).unwrap().style.color[..3]
        );
        ed.apply_toolbar_hit(ToolbarHit::LinkFillColor, &text_engine);
        assert!(!ed.doc.get(0).unwrap().style.link_fill_color);
        assert_eq!(
            &ed.doc.get(0).unwrap().style.effective_fill_color()[..3],
            &[56, 189, 248]
        );

        // Dragging the StrokeWidth slider across multiple motion steps collapses into a single undo!
        let sl = layout.slider(SliderKind::StrokeWidth).unwrap();
        let x0 = sl.x_from_value(0.0);
        assert!(ed.begin_toolbar_drag(
            &layout,
            ToolbarHit::Slider(SliderKind::StrokeWidth),
            (sl.x_from_value(8.0) as f64, sl.center_y as f64),
        ));
        assert!(ed.update_toolbar_drag(&layout, (x0 as f64, sl.center_y as f64)));
        assert!(ed.end_toolbar_drag());
        assert_eq!(ed.doc.get(0).unwrap().style.stroke_width, 0.0);

        // Single undo restores stroke_width from before the entire slider drag.
        assert!(ed.undo());
        assert!((ed.doc.get(0).unwrap().style.stroke_width - 3.5).abs() < 0.01);
    }

    #[test]
    fn shift_constrains_square_circle_45deg_arrow_and_loupe_resize() {
        // 1. Shift constrains Rect to exact square (even when toggling Shift mid-drag!).
        let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Rect));
        ed.on_press(10.0, 20.0, 500.0, 500.0);
        ed.on_motion(110.0, 60.0, false);
        assert!(ed.update_shift_modifier(true));
        ed.on_release();
        match ed.doc.get(0).unwrap().kind {
            AnnotationKind::Rect { w, h, .. } => {
                assert!((w - 100.0).abs() < 0.1);
                assert!((h - 100.0).abs() < 0.1);
            }
            _ => panic!("expected rect"),
        }

        // 2. Shift snaps Arrow to 45° multiples while preserving length.
        ed.select_tool(AnnotationTool::Arrow, false);
        ed.on_press(100.0, 100.0, 500.0, 500.0);
        ed.on_motion(200.0, 110.0, true);
        ed.on_release();
        match ed.doc.get(1).unwrap().kind {
            AnnotationKind::Arrow { x0, y0, x1, y1 } => {
                assert!((y1 - y0).abs() < 0.1);
                assert!((x1 - x0 - 100.0_f32.hypot(10.0)).abs() < 0.2);
            }
            _ => panic!("expected arrow"),
        }

        // 3. Free-aspect Ellipse Loupe without Shift vs Circle with Shift.
        ed.select_tool(AnnotationTool::Loupe, false);
        ed.set_loupe_shape(LoupeShape::Ellipse);
        ed.on_press(50.0, 50.0, 800.0, 600.0);
        ed.on_motion(170.0, 110.0, false);
        ed.on_release();
        match ed.doc.get(2).unwrap().kind {
            AnnotationKind::Loupe {
                shape,
                src_rx,
                src_ry,
                ..
            } => {
                assert_eq!(shape, LoupeShape::Ellipse);
                assert!((src_rx - 60.0).abs() < 0.1);
                assert!((src_ry - 30.0).abs() < 0.1);
            }
            _ => panic!("expected ellipse loupe"),
        }

        // Constrain to circle with Shift while dragging new Ellipse Loupe.
        ed.on_press(200.0, 200.0, 800.0, 600.0);
        ed.on_motion(320.0, 240.0, true);
        ed.on_release();
        match ed.doc.get(3).unwrap().kind {
            AnnotationKind::Loupe {
                shape,
                src_rx,
                src_ry,
                ..
            } => {
                assert_eq!(shape, LoupeShape::Ellipse);
                assert!((src_rx - 60.0).abs() < 0.1);
                assert!((src_ry - 60.0).abs() < 0.1);
            }
            _ => panic!("expected circle loupe"),
        }

        // 4. Toggle loupe magnification badge via toolbar hit and undo.
        let text_engine = TextEngine::new();
        assert!(ed.doc.get(3).unwrap().style.loupe_show_badge);
        let out = ed.apply_toolbar_hit(ToolbarHit::LoupeBadgeToggle, &text_engine);
        assert!(out.handled);
        assert!(!ed.doc.get(3).unwrap().style.loupe_show_badge);
        assert!(ed.undo());
        assert!(ed.doc.get(3).unwrap().style.loupe_show_badge);

        // 5. Line tool draws straight segment with Shift 45° snap and hit-tests cleanly.
        ed.select_tool(AnnotationTool::Line, false);
        ed.on_press(20.0, 20.0, 500.0, 500.0);
        ed.on_motion(120.0, 112.0, true); // ~42.6° -> snaps cleanly to 45° diagonal
        ed.on_release();
        match ed.doc.get(4).unwrap().kind {
            AnnotationKind::Line { x0, y0, x1, y1 } => {
                assert!(((x1 - x0) - (y1 - y0)).abs() < 0.2);
                assert_eq!(
                    ed.doc.hit_test((x0 + x1) * 0.5, (y0 + y1) * 0.5, 4.0),
                    Some((4, None))
                );
            }
            _ => panic!("expected line"),
        }
    }

    fn key_evt(keysym: Keysym, utf8: Option<&str>) -> KeyEvent {
        KeyEvent {
            time: 0,
            raw_code: 0,
            keysym,
            utf8: utf8.map(str::to_owned),
        }
    }

    #[test]
    fn font_picker_keyboard_navigation_search_scrolling_mutual_exclusivity_and_undo() {
        let text_engine = TextEngine::new();
        let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Text));
        let mods = Modifiers::default();

        // Start a live TextEditSession so we can verify Escape on font picker does NOT discard it.
        assert_eq!(
            ed.on_press(40.0, 50.0, 400.0, 300.0),
            EditorPointerEvent::StartedTextEdit
        );
        ed.text_session
            .as_mut()
            .unwrap()
            .ime
            .insert_text("示例文字");

        // Open HSV color picker first, then click FontButton -> HSV color picker must close!
        ed.apply_toolbar_hit(ToolbarHit::ColorSlot(ColorChannel::Stroke), &text_engine);
        assert!(ed.color_picker_open);
        assert!(!ed.is_font_picker_open());

        let open_out = ed.apply_toolbar_hit(ToolbarHit::FontButton, &text_engine);
        assert!(open_out.handled && open_out.ime_retarget);
        assert!(ed.is_font_picker_open());
        assert!(!ed.color_picker_open);
        // Row 0 is always "默认字体" (None) when query is empty.
        assert_eq!(ed.font_picker.entries[0].family, None);

        // Escape closes font picker WITHOUT discarding the active TextEditSession!
        assert_eq!(
            ed.handle_font_picker_key(&key_evt(Keysym::Escape, None), &mods, &text_engine),
            FontKeyOutcome::Closed
        );
        assert!(!ed.is_font_picker_open());
        assert!(ed.is_text_editing());
        assert_eq!(ed.text_session.as_ref().unwrap().ime.text(), "示例文字");

        // Re-open font picker; opening HSV ColorSlot closes font picker mutually exclusively.
        ed.apply_toolbar_hit(ToolbarHit::FontButton, &text_engine);
        assert!(ed.is_font_picker_open());
        ed.apply_toolbar_hit(ToolbarHit::ColorSlot(ColorChannel::Stroke), &text_engine);
        assert!(ed.color_picker_open);
        assert!(!ed.is_font_picker_open());

        // Re-open font picker and test Down / Up / Enter / Search / Scrolling.
        ed.apply_toolbar_hit(ToolbarHit::FontButton, &text_engine);
        assert!(ed.is_font_picker_open());

        // Populate a deterministic list to verify scroll & keyboard navigation independent of host fonts.
        ed.font_picker.entries = (0..16)
            .map(|i| FontPickerEntry {
                family: if i == 0 {
                    None
                } else {
                    Some(format!("MockFont {i:02}"))
                },
                is_recent: false,
            })
            .collect();
        ed.font_picker.highlighted = 0;
        ed.font_picker.scroll_offset = 0;

        // Scroll down with mouse wheel (`steps < 0.0` scrolls down by 2 rows per detent).
        assert!(ed.scroll_font_picker(-1.0));
        assert_eq!(ed.font_picker.scroll_offset, 2);
        assert!(ed.scroll_font_picker(1.0));
        assert_eq!(ed.font_picker.scroll_offset, 0);

        // PageDown moves highlight by FONT_VISIBLE_ROWS and auto-scrolls into view.
        assert_eq!(
            ed.handle_font_picker_key(&key_evt(Keysym::Page_Down, None), &mods, &text_engine),
            FontKeyOutcome::Updated {
                query_changed: false
            }
        );
        assert_eq!(ed.font_picker.highlighted, FONT_VISIBLE_ROWS);
        assert!(ed.font_picker.scroll_offset >= 1);

        // Up moves highlight back by 1, Enter applies it to live TextEditSession + default style + recents.
        assert_eq!(
            ed.handle_font_picker_key(&key_evt(Keysym::Up, None), &mods, &text_engine),
            FontKeyOutcome::Updated {
                query_changed: false
            }
        );
        let expected_fam = ed.font_picker.entries[ed.font_picker.highlighted]
            .family
            .clone();
        assert_eq!(
            ed.handle_font_picker_key(&key_evt(Keysym::Return, None), &mods, &text_engine),
            FontKeyOutcome::Applied
        );
        assert!(!ed.is_font_picker_open());
        assert_eq!(ed.style.font_family, expected_fam);
        assert_eq!(
            ed.text_session.as_ref().unwrap().style.font_family,
            expected_fam
        );
        assert_eq!(ed.recent_fonts.first().cloned(), expected_fam);

        // Commit text session -> Text annotation keeps the chosen font_family.
        assert!(ed.commit_text_session());
        assert_eq!(ed.selected_item, Some(0));
        assert_eq!(ed.doc.get(0).unwrap().style.font_family, expected_fam);
        assert!(matches!(
            &ed.doc.get(0).unwrap().kind,
            AnnotationKind::Text { font_family, .. } if *font_family == expected_fam
        ));

        // Change font on committed selected Text item -> Undo restores previous font!
        ed.set_font_family(Some("AnotherFont".to_owned()));
        assert_eq!(
            ed.doc.get(0).unwrap().style.font_family.as_deref(),
            Some("AnotherFont")
        );
        assert_eq!(ed.recent_fonts[0], "AnotherFont");
        assert!(ed.undo());
        assert_eq!(ed.doc.get(0).unwrap().style.font_family, expected_fam);
        assert!(ed.redo());
        assert_eq!(
            ed.doc.get(0).unwrap().style.font_family.as_deref(),
            Some("AnotherFont")
        );

        // Search typing & Ctrl+U clear work cleanly and filter "默认" / nonexistent queries.
        ed.apply_toolbar_hit(ToolbarHit::FontButton, &text_engine);
        assert_eq!(
            ed.handle_font_picker_key(
                &key_evt(Keysym::z, Some("zzz_no_such_font")),
                &mods,
                &text_engine
            ),
            FontKeyOutcome::Updated {
                query_changed: true
            }
        );
        assert!(ed.font_picker.entries.is_empty());

        let ctrl_mods = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        assert_eq!(
            ed.handle_font_picker_key(&key_evt(Keysym::u, None), &ctrl_mods, &text_engine),
            FontKeyOutcome::Updated {
                query_changed: true
            }
        );
        assert!(ed.font_picker.search.text().is_empty());
        assert_eq!(ed.font_picker.entries[0].family, None);

        // Searching "默认" retains the "默认字体" row!
        assert_eq!(
            ed.handle_font_picker_key(&key_evt(Keysym::d, Some("默认")), &mods, &text_engine),
            FontKeyOutcome::Updated {
                query_changed: true
            }
        );
        assert_eq!(ed.font_picker.entries[0].family, None);
    }
}
