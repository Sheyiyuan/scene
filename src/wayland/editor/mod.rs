//! Shared interactive vector annotation editor and multiline Fcitx5 text session.
//!
//! Embedded by both [`super::overlay::CaptureOverlay`] and [`super::pin::PinWindow`] so all 9
//! non-destructive primitives, Loupe in-place/callout manipulation, Select dragging, Undo/Redo,
//! and `zwp_text_input_v3` inline text editing behave identically everywhere.

mod font_picker;
mod pointer;
mod render;
mod text_session;
mod toolbar_dispatch;

#[cfg(test)]
mod tests;

use std::time::Instant;

use crate::annotate::{
    Annotation, AnnotationDoc, AnnotationKind, AnnotationStyle, AnnotationTool, LoupePart,
    LoupeShape, StrokePreset,
};

use super::toolbar::{
    ColorChannel, DeckMode, DelayPopoverState, RecordPopoverState, SliderKind, ToolbarDrag,
    ToolbarState, rgb_to_hsv,
};

pub use font_picker::{FontKeyOutcome, FontPickerState};
pub use pointer::EditorPointerEvent;
pub use text_session::{TextEditSession, TextKeyOutcome};
pub use toolbar_dispatch::ToolbarHitOutcome;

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

    /// Return `true` when the annotation color Eyedropper tool is explicitly active.
    #[inline]
    pub const fn eyedropper_active(&self) -> bool {
        self.eyedropper_active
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
            has_annotations: !self.doc.is_empty(),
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
            deck_mode: DeckMode::Photo,
            annotate_open: true,
            capture_show_cursor: false,
            delay: DelayPopoverState::default(),
            record: RecordPopoverState::default(),
            record_countdown_remaining: None,
            scroll_countdown_remaining: None,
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

    /// Shift all committed annotations, undo/redo history, active draft, text session, and click state
    /// by `(dx, dy)` when the selection canvas origin moves so annotations stay anchored to screen pixels.
    pub fn shift_origin(&mut self, dx: f32, dy: f32) {
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return;
        }
        self.doc.translate_all_no_undo(dx, dy);
        if let Some(draft) = &mut self.draft {
            crate::annotate::translate_annotation(draft, dx, dy, None);
        }
        if let Some(ts) = &mut self.text_session {
            ts.canvas_x += dx;
            ts.canvas_y += dy;
        }
        if let Some((_, lx, ly)) = &mut self.last_click {
            *lx += dx;
            *ly += dy;
        }
    }

    /// Clear all annotations as a single undoable step and cancel any active transient state.
    pub fn clear_all(&mut self) -> bool {
        let _ = self.close_font_picker();
        let _ = self.cancel_text_session();
        self.draft = None;
        self.drag = None;
        self.selected_item = None;
        self.color_picker_open = false;
        self.doc.clear_all()
    }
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
