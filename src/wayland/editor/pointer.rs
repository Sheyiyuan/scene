//! Canvas pointer interaction: press/drag/release gestures, Shift constraints, and eyedropper.

use std::time::{Duration, Instant};

use crate::{
    annotate::{
        Annotation, AnnotationKind, AnnotationTool, LOUPE_SRC_MAX_HALF, LOUPE_SRC_MIN_HALF,
        LoupePart, LoupeShape,
    },
    wayland::toolbar::rgb_to_hsv,
};

use super::{CanvasEditor, EditorDrag, TextEditSession};

const DOUBLE_CLICK_MAX_MS: u64 = 320;
const DOUBLE_CLICK_MAX_DIST: f32 = 8.0;
const DEFAULT_LOUPE_CIRCLE_SRC_R: f32 = 28.0;
const DEFAULT_LOUPE_RECT_SRC_RX: f32 = 36.0;
const DEFAULT_LOUPE_RECT_SRC_RY: f32 = 22.0;
const LOUPE_CLICK_DRAG_THRESHOLD: f32 = 6.0;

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

impl CanvasEditor {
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
