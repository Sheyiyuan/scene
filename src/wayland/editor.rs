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
        LOUPE_MAX_HALF, LOUPE_MIN_HALF, LoupePart, LoupeShape, PALETTE, PreviewViewport, ShapeFill,
        StrokePreset,
    },
    image_io::RgbaImage,
    ime::{CaretRectLogical, TextInputState},
    text::TextEngine,
    theme::{self, ACCENT_LIME},
};

use super::toolbar::{ToolbarHit, ToolbarState};

const DOUBLE_CLICK_MAX_MS: u64 = 320;
const DOUBLE_CLICK_MAX_DIST: f32 = 8.0;
const DEFAULT_LOUPE_CIRCLE_RADIUS: f32 = 68.0;
const DEFAULT_LOUPE_RECT_HALF_W: f32 = 80.0;
const DEFAULT_LOUPE_RECT_HALF_H: f32 = 50.0;
const LOUPE_CLICK_DRAG_THRESHOLD: f32 = 8.0;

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
                let (lw, _) = text.measure_label(line, font_size, false);
                max_line_w = max_line_w.max(lw);
            }
            if composed.caret_byte_index >= start && composed.caret_byte_index <= end {
                caret_line_idx = i;
                let rel = composed.caret_byte_index - start;
                let prefix = &line[..rel.min(line.len())];
                if !prefix.is_empty() {
                    caret_x_in_line = text.measure_label(prefix, font_size, false).0;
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
                        .measure_label(&line[..ov_s - start], font_size, false)
                        .0;
                    let seg_w = text
                        .measure_label(&line[ov_s - start..ov_e - start], font_size, false)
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
                text.draw_label(
                    pixmap,
                    line,
                    base_draw_x + 1.0,
                    ly + 1.2,
                    0.0,
                    font_size,
                    false,
                    (10, 12, 16, shadow_alpha),
                    eff,
                );
                text.draw_label(
                    pixmap,
                    line,
                    base_draw_x,
                    ly,
                    0.0,
                    font_size,
                    false,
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
                        .measure_label(&line[..ov_s - start], font_size, false)
                        .0;
                    let seg_w = text
                        .measure_label(&line[ov_s - start..ov_e - start], font_size, false)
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

/// Reusable non-destructive canvas annotation editor shared by Overlay and Pin windows.
#[derive(Debug, Clone)]
pub struct CanvasEditor {
    pub doc: AnnotationDoc,
    pub active_tool: Option<AnnotationTool>,
    pub style: AnnotationStyle,
    pub draft: Option<Annotation>,
    pub selected_item: Option<usize>,
    pub text_session: Option<TextEditSession>,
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
        Self {
            doc: AnnotationDoc::new(),
            active_tool: initial_tool,
            style: AnnotationStyle::default(),
            draft: None,
            selected_item: None,
            text_session: None,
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
        let mut editor = Self::new(allow_none_tool, initial_tool);
        editor.doc = doc;
        editor
    }

    pub fn is_text_editing(&self) -> bool {
        self.text_session.is_some()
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

    pub fn toolbar_state(&self) -> ToolbarState {
        let selected_item = self.selected_item.and_then(|idx| self.doc.get(idx));
        let selected_item_is_shape = matches!(
            selected_item.map(|a| &a.kind),
            Some(AnnotationKind::Rect { .. } | AnnotationKind::Ellipse { .. })
        );
        let selected_item_is_loupe = matches!(
            selected_item.map(|a| &a.kind),
            Some(AnnotationKind::Loupe { .. })
        );
        let style = selected_item
            .map(|a| a.style)
            .or_else(|| self.text_session.as_ref().map(|t| t.style))
            .unwrap_or(self.style);
        ToolbarState {
            active_tool: self.active_tool,
            style,
            can_undo: self.doc.can_undo(),
            can_redo: self.doc.can_redo(),
            selected_item_active: selected_item.is_some(),
            selected_item_is_shape,
            selected_item_is_loupe,
        }
    }

    /// Select a tool. Clicking an already-active drawing tool toggles back to `Select` (or `None`
    /// when `allow_none_tool` is true and `toggle_off` is true) so users can adjust the selection
    /// or move annotations effortlessly.
    pub fn select_tool(&mut self, tool: AnnotationTool, toggle_off: bool) -> bool {
        let ended_text = self.commit_text_session();
        self.draft = None;
        self.drag = None;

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
        ended_text
    }

    /// Apply a toolbar click hit (tool/undo/redo/color/stroke/loupe-zoom).
    ///
    /// Returns `(handled, ended_text_session)`. Action buttons are left for the host to execute.
    pub fn apply_toolbar_hit(&mut self, hit: ToolbarHit) -> (bool, bool) {
        match hit {
            ToolbarHit::Tool(tool) => {
                let ended = self.select_tool(tool, true);
                (true, ended)
            }
            ToolbarHit::Undo => {
                let ended = self.commit_text_session();
                self.undo();
                (true, ended)
            }
            ToolbarHit::Redo => {
                let ended = self.commit_text_session();
                self.redo();
                (true, ended)
            }
            ToolbarHit::Color(idx) => {
                if let Some(&color) = PALETTE.get(idx) {
                    self.set_color(color);
                }
                (true, false)
            }
            ToolbarHit::Stroke(preset) => {
                self.set_stroke_preset(preset);
                (true, false)
            }
            ToolbarHit::ShapeFill(fill) => {
                self.set_shape_fill(fill);
                (true, false)
            }
            ToolbarHit::LoupeShape(shape) => {
                self.set_loupe_shape(shape);
                (true, false)
            }
            ToolbarHit::LoupeZoom(zoom) => {
                self.set_loupe_zoom(zoom);
                (true, false)
            }
            ToolbarHit::Action(_) => (false, false),
        }
    }

    pub fn set_color(&mut self, color: [u8; 4]) {
        self.style.color = color;
        if let Some(ts) = &mut self.text_session {
            ts.style.color = color;
        }
        if let Some(idx) = self.selected_item
            && let Some(item) = self.doc.get(idx)
        {
            let mut next = item.style;
            next.color = color;
            self.doc.set_item_style(idx, next);
        }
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
            let mut next = item.style;
            next.apply_preset(preset);
            next.mosaic_block = self.style.mosaic_block;
            self.doc.set_item_style(idx, next);
        }
    }

    pub fn set_shape_fill(&mut self, fill: ShapeFill) {
        self.style = self.style.with_shape_fill(fill);
        if let Some(idx) = self.selected_item
            && let Some(item) = self.doc.get(idx)
        {
            let next = item.style.with_shape_fill(fill);
            self.doc.set_item_style(idx, next);
        }
    }

    pub fn set_loupe_shape(&mut self, shape: LoupeShape) {
        self.style = self.style.with_loupe_shape(shape);
        if let Some(idx) = self.selected_item
            && let Some(item) = self.doc.get(idx)
        {
            let next = item.style.with_loupe_shape(shape);
            self.doc.set_item_style(idx, next);
        }
    }

    pub fn set_loupe_zoom(&mut self, zoom: f32) {
        self.style = self.style.with_loupe_zoom(zoom);
        if let Some(idx) = self.selected_item
            && let Some(item) = self.doc.get(idx)
        {
            let next = item.style.with_loupe_zoom(zoom);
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
        ok
    }

    pub fn redo(&mut self) -> bool {
        self.draft = None;
        self.drag = None;
        let ok = self.doc.redo();
        if self.selected_item.is_some_and(|i| i >= self.doc.len()) {
            self.selected_item = None;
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
            let idx = self.doc.add(
                session.style,
                AnnotationKind::Text {
                    x: session.canvas_x,
                    y: session.canvas_y,
                    content,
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
        // 1. If currently editing text, clicking elsewhere commits the text first.
        if self.text_session.is_some() {
            self.commit_text_session();
            // If Text tool is still active, start a brand new text session where the user clicked.
            if self.active_tool == Some(AnnotationTool::Text) {
                let clamped_x = cx.clamp(4.0, (canvas_w - 8.0).max(4.0));
                let clamped_y = cy.clamp(4.0, (canvas_h - 8.0).max(4.0));
                self.text_session = Some(TextEditSession::new_at(clamped_x, clamped_y, self.style));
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
                        && let AnnotationKind::Text { x, y, content } = &item.kind
                    {
                        self.selected_item = Some(idx);
                        self.drag = None;
                        self.text_session = Some(TextEditSession::edit_existing(
                            idx,
                            *x,
                            *y,
                            content.clone(),
                            item.style,
                        ));
                        return EditorPointerEvent::StartedTextEdit;
                    }
                    self.selected_item = Some(idx);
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
                    self.style,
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
                    && let AnnotationKind::Text { x, y, content } = &item.kind
                {
                    self.selected_item = Some(idx);
                    self.text_session = Some(TextEditSession::edit_existing(
                        idx,
                        *x,
                        *y,
                        content.clone(),
                        item.style,
                    ));
                    return EditorPointerEvent::StartedTextEdit;
                }
                let clamped_x = cx.clamp(4.0, (canvas_w - 8.0).max(4.0));
                let clamped_y = cy.clamp(4.0, (canvas_h - 8.0).max(4.0));
                self.selected_item = None;
                self.text_session = Some(TextEditSession::new_at(clamped_x, clamped_y, self.style));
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
                    style: self.style,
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
                    style: self.style,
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

    /// Update an active shape drag or item translation. Returns `true` if visuals changed.
    pub fn on_motion(&mut self, cx: f32, cy: f32) -> bool {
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
                    let dx = (cx - sx).abs();
                    let dy = (cy - sy).abs();
                    if dx.max(dy) < 1.0 {
                        return false;
                    }
                    let vcx = (sx + cx) * 0.5;
                    let vcy = (sy + cy) * 0.5;
                    let (vrx, vry) = match self.style.loupe_shape {
                        LoupeShape::Circle => {
                            let r = (dx.max(dy) * 0.5).clamp(4.0, LOUPE_MAX_HALF);
                            (r, r)
                        }
                        LoupeShape::RoundedRect => (
                            (dx * 0.5).clamp(4.0, LOUPE_MAX_HALF),
                            (dy * 0.5).clamp(4.0, LOUPE_MAX_HALF),
                        ),
                    };
                    self.draft = Some(Annotation {
                        id: 0,
                        style: self.style,
                        kind: AnnotationKind::Loupe {
                            shape: self.style.loupe_shape,
                            src_cx: vcx,
                            src_cy: vcy,
                            view_cx: vcx,
                            view_cy: vcy,
                            view_rx: vrx,
                            view_ry: vry,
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
                        *x = sx;
                        *y = sy;
                        *w = cx - sx;
                        *h = cy - sy;
                    }
                    (AnnotationKind::Arrow { x0, y0, x1, y1 }, _) => {
                        *x0 = sx;
                        *y0 = sy;
                        *x1 = cx;
                        *y1 = cy;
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
                    self.doc.resize_loupe(idx_copy, cx, cy);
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
                    let (vrx, vry) = match shape {
                        LoupeShape::Circle => {
                            (DEFAULT_LOUPE_CIRCLE_RADIUS, DEFAULT_LOUPE_CIRCLE_RADIUS)
                        }
                        LoupeShape::RoundedRect => {
                            (DEFAULT_LOUPE_RECT_HALF_W, DEFAULT_LOUPE_RECT_HALF_H)
                        }
                    };
                    AnnotationKind::loupe_in_place_shaped(
                        shape,
                        start_x,
                        start_y,
                        vrx,
                        vry,
                        self.style.loupe_zoom,
                    )
                } else {
                    let vcx = (start_x + cur_x) * 0.5;
                    let vcy = (start_y + cur_y) * 0.5;
                    let dx = (cur_x - start_x).abs();
                    let dy = (cur_y - start_y).abs();
                    let (vrx, vry) = match shape {
                        LoupeShape::Circle => {
                            let r = (dx.max(dy) * 0.5).clamp(LOUPE_MIN_HALF, LOUPE_MAX_HALF);
                            (r, r)
                        }
                        LoupeShape::RoundedRect => (
                            (dx * 0.5).clamp(LOUPE_MIN_HALF, LOUPE_MAX_HALF),
                            (dy * 0.5).clamp(LOUPE_MIN_HALF, LOUPE_MAX_HALF),
                        ),
                    };
                    AnnotationKind::loupe_in_place_shaped(
                        shape,
                        vcx,
                        vcy,
                        vrx,
                        vry,
                        self.style.loupe_zoom,
                    )
                };
                let idx = self.doc.add(self.style, kind);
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
            annotate::render_doc_on_pixmap(
                pixmap,
                base,
                vp,
                &filtered,
                self.draft.as_ref(),
                None,
                text,
            );
        } else {
            annotate::render_doc_on_pixmap(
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

fn is_commitable_draft(kind: &AnnotationKind) -> bool {
    match kind {
        AnnotationKind::Rect { w, h, .. }
        | AnnotationKind::Ellipse { w, h, .. }
        | AnnotationKind::Mosaic { w, h, .. } => w.abs() >= 3.0 && h.abs() >= 3.0,
        AnnotationKind::Arrow { x0, y0, x1, y1 } => (x1 - x0).hypot(y1 - y0) >= 4.0,
        AnnotationKind::Freehand { points } | AnnotationKind::Highlighter { points } => {
            !points.is_empty()
        }
        AnnotationKind::Loupe { .. }
        | AnnotationKind::StepBadge { .. }
        | AnnotationKind::Text { .. } => true,
    }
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
        assert!(ed.on_motion(220.0, 140.0));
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
    fn loupe_rounded_rect_drag_create_quick_click_and_large_resize() {
        let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Loupe));
        ed.set_loupe_shape(LoupeShape::RoundedRect);

        // 1. Press does not pop up an intrusive draft immediately.
        assert_eq!(
            ed.on_press(100.0, 80.0, 2000.0, 1200.0),
            EditorPointerEvent::Handled
        );
        assert!(ed.draft.is_none());

        // 2. Dragging grows a RoundedRect Loupe smoothly across the diagonal box.
        assert!(ed.on_motion(360.0, 220.0));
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
            view_cx,
            view_cy,
            view_rx,
            view_ry,
            ..
        } = ed.doc.get(0).unwrap().kind
        else {
            panic!("expected loupe");
        };
        assert_eq!(shape, LoupeShape::RoundedRect);
        assert!((view_cx - 230.0).abs() < 0.1);
        assert!((view_cy - 150.0).abs() < 0.1);
        assert!((view_rx - 130.0).abs() < 0.1);
        assert!((view_ry - 70.0).abs() < 0.1);

        // 3. Grab the bottom-right ResizeHandle at (360, 220) and stretch past 500px half-width!
        assert_eq!(
            ed.on_press(360.0, 220.0, 2000.0, 1200.0),
            EditorPointerEvent::Handled
        );
        assert!(ed.is_resizing_loupe());
        assert!(ed.on_motion(830.0, 510.0));
        assert!(ed.on_release());
        assert!(!ed.is_resizing_loupe());

        let AnnotationKind::Loupe {
            view_rx: rx2,
            view_ry: ry2,
            ..
        } = ed.doc.get(0).unwrap().kind
        else {
            panic!("expected loupe");
        };
        assert!((rx2 - 600.0).abs() < 0.5);
        assert!((ry2 - 360.0).abs() < 0.5);

        // 4. Quick click without drag creates a 160x100 default RoundedRect loupe.
        let mut ed2 = CanvasEditor::new(false, Some(AnnotationTool::Loupe));
        ed2.set_loupe_shape(LoupeShape::RoundedRect);
        ed2.on_press(400.0, 300.0, 1000.0, 800.0);
        ed2.on_release();
        let AnnotationKind::Loupe {
            shape: s2,
            view_rx: qrx,
            view_ry: qry,
            ..
        } = ed2.doc.get(0).unwrap().kind
        else {
            panic!("expected loupe");
        };
        assert_eq!(s2, LoupeShape::RoundedRect);
        assert!((qrx - 80.0).abs() < 0.1);
        assert!((qry - 50.0).abs() < 0.1);
    }

    #[test]
    fn shape_fill_toolbar_hit_updates_selected_rect_with_undo() {
        let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Rect));
        ed.on_press(20.0, 20.0, 400.0, 300.0);
        ed.on_motion(120.0, 90.0);
        ed.on_release();
        assert_eq!(ed.doc.len(), 1);
        assert_eq!(ed.doc.get(0).unwrap().style.shape_fill, ShapeFill::Outline);

        ed.select_tool(AnnotationTool::Select, false);
        // Click on top edge of outline rect to select it.
        ed.on_press(70.0, 20.0, 400.0, 300.0);
        ed.on_release();
        assert_eq!(ed.selected_item, Some(0));
        assert!(ed.toolbar_state().show_shape_fill());

        let (handled, _) = ed.apply_toolbar_hit(ToolbarHit::ShapeFill(ShapeFill::Solid));
        assert!(handled);
        assert_eq!(ed.doc.get(0).unwrap().style.shape_fill, ShapeFill::Solid);

        // Undo reverts fill mode back to Outline.
        assert!(ed.undo());
        assert_eq!(ed.doc.get(0).unwrap().style.shape_fill, ShapeFill::Outline);
    }
}
