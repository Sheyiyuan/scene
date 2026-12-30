//! Non-destructive vector annotation document model (`AnnotationDoc`).
//!
//! All geometry coordinates are stored in base-image logical coordinates
//! (`0.0..base_logical_w`, `0.0..base_logical_h`), enabling lossless scaling during
//! interactive pin-window zoom and full physical-resolution export.

mod geometry;
mod model;
pub mod render;
mod style;

#[cfg(test)]
mod tests;

pub use geometry::{
    estimate_text_bounds, highlighter_stroke_width, is_loupe_callout, loupe_resize_handle_pos,
    loupe_view_radii, normalize_rect, step_badge_radius,
};
pub use model::{
    Annotation, AnnotationKind, AnnotationTool, COLOR_AMBER, COLOR_CYAN, COLOR_IVORY, COLOR_LIME,
    COLOR_RED, DEFAULT_COLOR, DEFAULT_FILL_COLOR, DEFAULT_UNLINKED_FILL_RGB,
    LOUPE_CALLOUT_THRESHOLD, LOUPE_SRC_MAX_HALF, LOUPE_SRC_MIN_HALF, LOUPE_VIEW_MAX_HALF,
    LOUPE_ZOOM_MAX, LOUPE_ZOOM_MIN, LOUPE_ZOOM_PRESETS, LoupePart, LoupeShape, MAX_RECENT_FONTS,
    MAX_UNDO_STEPS, PALETTE, PICKER_PRESETS, StrokePreset,
};
pub use render::{
    PreviewViewport, render_doc_on_pixmap, render_doc_on_pixmap_opt_base, render_onto_rgba,
};
pub use style::{
    AnnotationStyle, PersistedStyle, default_style_path, load_persisted_style, record_recent_font,
    save_persisted_style,
};

pub(crate) use geometry::{annotation_bounding_box, translate_annotation};

use serde::{Deserialize, Serialize};

use geometry::{hit_test_annotation, resize_loupe_annotation};
use model::{normalize_opt_font, sanitize_loupe_zoom};

/// Ordered collection of non-destructive vector annotations with bounded Undo/Redo history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationDoc {
    items: Vec<Annotation>,
    #[serde(skip)]
    undo_stack: Vec<Vec<Annotation>>,
    #[serde(skip)]
    redo_stack: Vec<Vec<Annotation>>,
    next_id: u64,
    next_step: u32,
}

impl Default for AnnotationDoc {
    fn default() -> Self {
        Self::new()
    }
}

impl AnnotationDoc {
    /// Create an empty annotation document.
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id: 1,
            next_step: 1,
        }
    }

    /// Return `true` when there are no annotations in this document.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Return the number of annotations in this document.
    #[inline]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Borrow all annotations in bottom-to-top render order.
    #[inline]
    pub fn items(&self) -> &[Annotation] {
        &self.items
    }

    /// Borrow a single annotation by index.
    #[inline]
    pub fn get(&self, idx: usize) -> Option<&Annotation> {
        self.items.get(idx)
    }

    /// Mutably borrow a single annotation by index.
    #[inline]
    pub fn get_mut(&mut self, idx: usize) -> Option<&mut Annotation> {
        self.items.get_mut(idx)
    }

    /// Record the current item list onto the undo stack and clear the redo stack.
    ///
    /// Call this once at the start of a multi-event drag so the entire drag collapses into
    /// a single undo step.
    pub fn push_snapshot(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            let excess = self.undo_stack.len() + 1 - MAX_UNDO_STEPS;
            self.undo_stack.drain(0..excess);
        }
        self.undo_stack.push(self.items.clone());
        self.redo_stack.clear();
    }

    /// Append a new annotation, pushing an undo snapshot first and returning its index.
    pub fn add(&mut self, style: AnnotationStyle, kind: AnnotationKind) -> usize {
        self.push_snapshot();
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        self.items.push(Annotation { id, style, kind });
        self.recompute_next_step();
        self.items.len() - 1
    }

    /// Return the next sequential number to assign to a newly created [`AnnotationKind::StepBadge`].
    #[inline]
    pub fn next_step_number(&self) -> u32 {
        self.next_step.max(1)
    }

    /// Remove the annotation at `idx`, pushing an undo snapshot first.
    ///
    /// Returns `false` if `idx` is out of bounds.
    pub fn remove(&mut self, idx: usize) -> bool {
        if idx >= self.items.len() {
            return false;
        }
        self.push_snapshot();
        self.items.remove(idx);
        self.recompute_next_step();
        true
    }

    /// Remove all annotations as a single undoable step.
    ///
    /// Returns `false` if the document is already empty.
    pub fn clear_all(&mut self) -> bool {
        if self.items.is_empty() {
            return false;
        }
        self.push_snapshot();
        self.items.clear();
        self.recompute_next_step();
        true
    }

    /// Translate the annotation at `idx` by `(dx, dy)` in logical coordinates.
    ///
    /// Does **not** push an undo snapshot automatically; callers should call [`Self::push_snapshot`]
    /// once when a drag begins.
    pub fn translate(&mut self, idx: usize, dx: f32, dy: f32, loupe_part: Option<LoupePart>) {
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        let Some(item) = self.items.get_mut(idx) else {
            return;
        };
        translate_annotation(item, dx, dy, loupe_part);
    }

    /// Translate all items in the document AND all stored undo/redo snapshots by `(dx, dy)`
    /// without pushing a new undo entry (used when the selection canvas origin shifts).
    pub fn translate_all_no_undo(&mut self, dx: f32, dy: f32) {
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return;
        }
        for item in &mut self.items {
            translate_annotation(item, dx, dy, None);
        }
        for snap in &mut self.undo_stack {
            for item in snap {
                translate_annotation(item, dx, dy, None);
            }
        }
        for snap in &mut self.redo_stack {
            for item in snap {
                translate_annotation(item, dx, dy, None);
            }
        }
    }

    /// Resize a [`AnnotationKind::Loupe`] at `idx` interactively from its bottom-right handle.
    ///
    /// Maps the cursor offset from the lens center divided by `zoom` directly into `(src_rx, src_ry)`
    /// so the handle tracks the pointer 1:1. Both [`LoupeShape::Ellipse`] and [`LoupeShape::RoundedRect`]
    /// support independent aspect ratios by default and lock to a circle/square when `constrain_square` is `true`.
    ///
    /// Does **not** push an undo snapshot automatically; callers should call [`Self::push_snapshot`]
    /// once when the resize drag begins.
    pub fn resize_loupe(
        &mut self,
        idx: usize,
        cursor_x: f32,
        cursor_y: f32,
        constrain_square: bool,
    ) {
        if !cursor_x.is_finite() || !cursor_y.is_finite() {
            return;
        }
        let Some(item) = self.items.get_mut(idx) else {
            return;
        };
        resize_loupe_annotation(item, cursor_x, cursor_y, constrain_square);
    }

    /// Replace the string content of a [`AnnotationKind::Text`] annotation at `idx`.
    ///
    /// Pushes an undo snapshot if the content actually changed.
    pub fn update_text(&mut self, idx: usize, content: String) {
        let changed = matches!(
            self.items.get(idx).map(|a| &a.kind),
            Some(AnnotationKind::Text { content: old, .. }) if *old != content
        );
        if !changed {
            return;
        }
        self.push_snapshot();
        if let Some(Annotation {
            kind: AnnotationKind::Text { content: dst, .. },
            ..
        }) = self.items.get_mut(idx)
        {
            *dst = content;
        }
    }

    /// Update the style of the annotation at `idx`, syncing dependent fields such as
    /// `Mosaic::block_size` and `Loupe::zoom` / `Loupe::shape`.
    ///
    /// Pushes an undo snapshot if the style changed.
    pub fn set_item_style(&mut self, idx: usize, style: AnnotationStyle) {
        self.set_item_style_with_snapshot(idx, style, true);
    }

    /// Update the style of the annotation at `idx`, optionally pushing an undo snapshot.
    ///
    /// Pass `push_snapshot = false` during continuous slider or HSV picker drags after pushing
    /// one snapshot at drag start so the entire drag collapses into a single undo step.
    pub fn set_item_style_with_snapshot(
        &mut self,
        idx: usize,
        style: AnnotationStyle,
        push_snapshot: bool,
    ) {
        let Some(existing) = self.items.get(idx) else {
            return;
        };
        if existing.style == style {
            return;
        }
        if push_snapshot {
            self.push_snapshot();
        }
        if let Some(item) = self.items.get_mut(idx) {
            item.style = style.sanitized();
            match &mut item.kind {
                AnnotationKind::Mosaic { block_size, .. } => {
                    *block_size = item.style.mosaic_block.clamp(4, 32);
                }
                AnnotationKind::Loupe { shape, zoom, .. } => {
                    *zoom = sanitize_loupe_zoom(item.style.loupe_zoom);
                    *shape = item.style.loupe_shape;
                }
                AnnotationKind::Text { font_family, .. } => {
                    *font_family = item.style.font_family.clone();
                }
                _ => {}
            }
        }
    }

    /// Undo the most recent change, returning `true` if state was restored.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        if self.redo_stack.len() >= MAX_UNDO_STEPS {
            self.redo_stack.remove(0);
        }
        let current = std::mem::replace(&mut self.items, prev);
        self.redo_stack.push(current);
        self.recompute_next_step();
        true
    }

    /// Redo the most recently undone change, returning `true` if state was restored.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        let current = std::mem::replace(&mut self.items, next);
        self.undo_stack.push(current);
        self.recompute_next_step();
        true
    }

    /// Return `true` if at least one undo step is available.
    #[inline]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Return `true` if at least one redo step is available.
    #[inline]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Hit-test annotations in reverse (topmost-first) order at base-image logical point `(px, py)`.
    ///
    /// For [`AnnotationKind::Loupe`], returns `Some(LoupePart::View)` or `Some(LoupePart::Source)`.
    /// In in-place mode (`!is_loupe_callout`), hitting the lens returns `Some(LoupePart::View)`
    /// so dragging immediately pulls the lens outward into callout mode.
    pub fn hit_test(&self, px: f32, py: f32, tolerance: f32) -> Option<(usize, Option<LoupePart>)> {
        if !px.is_finite() || !py.is_finite() {
            return None;
        }
        let tol = if tolerance.is_finite() {
            tolerance.max(2.0)
        } else {
            6.0
        };

        for (idx, item) in self.items.iter().enumerate().rev() {
            if let Some(part) = hit_test_annotation(item, px, py, tol) {
                return Some((idx, part));
            }
        }
        None
    }

    /// Compute the logical axis-aligned bounding box `(x, y, w, h)` of annotation `idx`.
    pub fn bounding_box(&self, idx: usize) -> Option<(f32, f32, f32, f32)> {
        let item = self.items.get(idx)?;
        annotation_bounding_box(item)
    }

    /// Serialize this document to JSON (excluding transient undo/redo stacks).
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Deserialize a document from JSON, reconciling `next_id`, `next_step`, and text `font_family`.
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        let mut doc: Self = serde_json::from_str(s)?;
        for item in &mut doc.items {
            item.style = item.style.clone().sanitized();
            if let AnnotationKind::Text { font_family, .. } = &mut item.kind {
                let normalized = normalize_opt_font(font_family.take())
                    .or_else(|| item.style.font_family.clone());
                *font_family = normalized.clone();
                item.style.font_family = normalized;
            }
        }
        let max_id = doc.items.iter().map(|a| a.id).max().unwrap_or(0);
        if doc.next_id <= max_id {
            doc.next_id = max_id.saturating_add(1).max(1);
        }
        doc.recompute_next_step();
        Ok(doc)
    }

    fn recompute_next_step(&mut self) {
        self.next_step = self
            .items
            .iter()
            .filter_map(|a| match a.kind {
                AnnotationKind::StepBadge { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .map_or(1, |m| m.saturating_add(1));
    }
}
