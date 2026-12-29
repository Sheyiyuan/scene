//! Geometry helpers, bounding boxes, hit-testing, translation, and loupe resizing.

use super::model::{
    Annotation, AnnotationKind, LOUPE_CALLOUT_THRESHOLD, LOUPE_SRC_MAX_HALF, LOUPE_SRC_MIN_HALF,
    LOUPE_VIEW_MAX_HALF, LoupePart, LoupeShape, sanitize_loupe_zoom,
};
use super::style::AnnotationStyle;

/// Compute the rendered lens viewport half-extents `(view_rx, view_ry)` from sampled source extents and zoom.
#[inline]
pub fn loupe_view_radii(src_rx: f32, src_ry: f32, zoom: f32) -> (f32, f32) {
    let z = sanitize_loupe_zoom(zoom);
    let sx = src_rx.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
    let sy = src_ry.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
    (
        (sx * z).min(LOUPE_VIEW_MAX_HALF),
        (sy * z).min(LOUPE_VIEW_MAX_HALF),
    )
}

/// Compute the logical `(x, y)` center of the bottom-right resize handle for a [`AnnotationKind::Loupe`].
#[inline]
pub fn loupe_resize_handle_pos(
    view_cx: f32,
    view_cy: f32,
    view_rx: f32,
    view_ry: f32,
    shape: LoupeShape,
) -> (f32, f32) {
    let rx = view_rx.clamp(4.0, LOUPE_VIEW_MAX_HALF);
    let ry = view_ry.clamp(4.0, LOUPE_VIEW_MAX_HALF);
    match shape {
        LoupeShape::Ellipse => (
            view_cx + rx * std::f32::consts::FRAC_1_SQRT_2,
            view_cy + ry * std::f32::consts::FRAC_1_SQRT_2,
        ),
        LoupeShape::RoundedRect => (view_cx + rx, view_cy + ry),
    }
}

/// Return whether a loupe's viewport is displaced enough from its source center to render as a callout.
#[inline]
pub fn is_loupe_callout(src_cx: f32, src_cy: f32, view_cx: f32, view_cy: f32) -> bool {
    (view_cx - src_cx).hypot(view_cy - src_cy) > LOUPE_CALLOUT_THRESHOLD
}

/// Normalize a possibly negative-extent rectangle into `(x, y, w, h)` with `w >= 0`, `h >= 0`.
#[inline]
pub fn normalize_rect(x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
    let (nx, nw) = if w < 0.0 { (x + w, -w) } else { (x, w) };
    let (ny, nh) = if h < 0.0 { (y + h, -h) } else { (y, h) };
    (nx, ny, nw, nh)
}

/// Compute the logical radius of a [`AnnotationKind::StepBadge`] from its style.
#[inline]
pub fn step_badge_radius(style: &AnnotationStyle) -> f32 {
    (style.font_size * 0.72).clamp(12.0, 22.0)
}

/// Compute the logical stroke width of a [`AnnotationKind::Highlighter`] from its style.
#[inline]
pub fn highlighter_stroke_width(style: &AnnotationStyle) -> f32 {
    (style.stroke_width * 4.2).max(12.0)
}

/// Estimate the logical bounding box `(x, y, w, h)` of a multi-line [`AnnotationKind::Text`] item.
pub fn estimate_text_bounds(x: f32, y: f32, content: &str, font_size: f32) -> (f32, f32, f32, f32) {
    let size = font_size.max(8.0);
    let line_height = (size * 1.35).max(size + 2.0);
    let mut line_count = 0usize;
    let mut max_w = 0.0_f32;

    for line in content.split('\n') {
        line_count += 1;
        let mut line_w = 0.0_f32;
        for ch in line.chars() {
            if ch.is_ascii() {
                line_w += size * 0.60;
            } else {
                line_w += size * 1.02;
            }
        }
        max_w = max_w.max(line_w);
    }

    let lines = line_count.max(1) as f32;
    let w = max_w.max(size * 1.5);
    let h = lines * line_height;
    (x, y, w, h)
}

/// Translate a single [`Annotation`] by `(dx, dy)` in logical coordinates.
pub(crate) fn translate_annotation(
    item: &mut Annotation,
    dx: f32,
    dy: f32,
    loupe_part: Option<LoupePart>,
) {
    match &mut item.kind {
        AnnotationKind::Rect { x, y, .. }
        | AnnotationKind::Ellipse { x, y, .. }
        | AnnotationKind::Mosaic { x, y, .. }
        | AnnotationKind::Text { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
        AnnotationKind::Line { x0, y0, x1, y1 } | AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            *x0 += dx;
            *y0 += dy;
            *x1 += dx;
            *y1 += dy;
        }
        AnnotationKind::Freehand { points } | AnnotationKind::Highlighter { points } => {
            for (px, py) in points {
                *px += dx;
                *py += dy;
            }
        }
        AnnotationKind::StepBadge { cx, cy, .. } => {
            *cx += dx;
            *cy += dy;
        }
        AnnotationKind::Loupe {
            src_cx,
            src_cy,
            view_cx,
            view_cy,
            ..
        } => match loupe_part {
            Some(LoupePart::View) => {
                *view_cx += dx;
                *view_cy += dy;
            }
            Some(LoupePart::Source) => {
                *src_cx += dx;
                *src_cy += dy;
            }
            Some(LoupePart::ResizeHandle) => {}
            None => {
                *src_cx += dx;
                *src_cy += dy;
                *view_cx += dx;
                *view_cy += dy;
            }
        },
    }
}

/// Resize a [`AnnotationKind::Loupe`] interactively from its bottom-right handle.
pub(crate) fn resize_loupe_annotation(
    item: &mut Annotation,
    cursor_x: f32,
    cursor_y: f32,
    constrain_square: bool,
) {
    let Annotation {
        kind:
            AnnotationKind::Loupe {
                shape,
                src_rx,
                src_ry,
                view_cx,
                view_cy,
                zoom,
                ..
            },
        ..
    } = item
    else {
        return;
    };
    let z = sanitize_loupe_zoom(*zoom);
    let max_src = (LOUPE_VIEW_MAX_HALF / z).min(LOUPE_SRC_MAX_HALF);
    let dx = (cursor_x - *view_cx).abs();
    let dy = (cursor_y - *view_cy).abs();
    match *shape {
        LoupeShape::Ellipse => {
            if constrain_square {
                let r = (dx.hypot(dy) / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
                *src_rx = r;
                *src_ry = r;
            } else {
                *src_rx = (dx * std::f32::consts::SQRT_2 / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
                *src_ry = (dy * std::f32::consts::SQRT_2 / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
            }
        }
        LoupeShape::RoundedRect => {
            let sx = (dx / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
            let sy = (dy / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
            if constrain_square {
                let s = sx.max(sy);
                *src_rx = s;
                *src_ry = s;
            } else {
                *src_rx = sx;
                *src_ry = sy;
            }
        }
    }
}

/// Compute the logical bounding box `(x, y, w, h)` for any single [`Annotation`].
pub(crate) fn annotation_bounding_box(item: &Annotation) -> Option<(f32, f32, f32, f32)> {
    match &item.kind {
        AnnotationKind::Rect { x, y, w, h }
        | AnnotationKind::Ellipse { x, y, w, h }
        | AnnotationKind::Mosaic { x, y, w, h, .. } => {
            let (nx, ny, nw, nh) = normalize_rect(*x, *y, *w, *h);
            Some((nx, ny, nw.max(1.0), nh.max(1.0)))
        }
        AnnotationKind::Line { x0, y0, x1, y1 } | AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            let min_x = x0.min(*x1);
            let min_y = y0.min(*y1);
            let max_x = x0.max(*x1);
            let max_y = y0.max(*y1);
            Some((
                min_x,
                min_y,
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            ))
        }
        AnnotationKind::Freehand { points } | AnnotationKind::Highlighter { points } => {
            let &(first_x, first_y) = points.first()?;
            let mut min_x = first_x;
            let mut max_x = first_x;
            let mut min_y = first_y;
            let mut max_y = first_y;
            for &(px, py) in &points[1..] {
                min_x = min_x.min(px);
                max_x = max_x.max(px);
                min_y = min_y.min(py);
                max_y = max_y.max(py);
            }
            Some((
                min_x,
                min_y,
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            ))
        }
        AnnotationKind::StepBadge { cx, cy, .. } => {
            let r = step_badge_radius(&item.style);
            Some((cx - r, cy - r, r * 2.0, r * 2.0))
        }
        AnnotationKind::Loupe {
            src_cx,
            src_cy,
            src_rx,
            src_ry,
            view_cx,
            view_cy,
            zoom,
            ..
        } => {
            let sx = src_rx.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
            let sy = src_ry.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
            let (vx, vy) = loupe_view_radii(sx, sy, *zoom);
            let mut min_x = view_cx - vx;
            let mut max_x = view_cx + vx;
            let mut min_y = view_cy - vy;
            let mut max_y = view_cy + vy;
            if is_loupe_callout(*src_cx, *src_cy, *view_cx, *view_cy) {
                min_x = min_x.min(src_cx - sx);
                max_x = max_x.max(src_cx + sx);
                min_y = min_y.min(src_cy - sy);
                max_y = max_y.max(src_cy + sy);
            }
            Some((
                min_x,
                min_y,
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            ))
        }
        AnnotationKind::Text { x, y, content, .. } => {
            Some(estimate_text_bounds(*x, *y, content, item.style.font_size))
        }
    }
}

pub(crate) fn hit_test_annotation(
    item: &Annotation,
    px: f32,
    py: f32,
    tol: f32,
) -> Option<Option<LoupePart>> {
    let half_stroke = item.style.stroke_width.max(1.0) * 0.5;
    match &item.kind {
        AnnotationKind::Rect { x, y, w, h } => {
            let (rx, ry, rw, rh) = normalize_rect(*x, *y, *w, *h);
            let pad = tol + half_stroke;
            if item.style.fill_color[3] > 0 || (rw <= pad * 2.0 && rh <= pad * 2.0) {
                let inside =
                    px >= rx - pad && px <= rx + rw + pad && py >= ry - pad && py <= ry + rh + pad;
                return inside.then_some(None);
            }
            let d_top = dist_point_to_segment(px, py, rx, ry, rx + rw, ry);
            let d_bottom = dist_point_to_segment(px, py, rx, ry + rh, rx + rw, ry + rh);
            let d_left = dist_point_to_segment(px, py, rx, ry, rx, ry + rh);
            let d_right = dist_point_to_segment(px, py, rx + rw, ry, rx + rw, ry + rh);
            let min_d = d_top.min(d_bottom).min(d_left).min(d_right);
            (min_d <= pad).then_some(None)
        }
        AnnotationKind::Ellipse { x, y, w, h } => {
            let (ex, ey, ew, eh) = normalize_rect(*x, *y, *w, *h);
            let pad = tol + half_stroke;
            let cx = ex + ew * 0.5;
            let cy = ey + eh * 0.5;
            let rx = ew * 0.5;
            let ry = eh * 0.5;
            if rx < 1.0 && ry < 1.0 {
                return ((px - cx).hypot(py - cy) <= pad).then_some(None);
            }
            let ox = (px - cx) / (rx + pad).max(1.0);
            let oy = (py - cy) / (ry + pad).max(1.0);
            let inside_outer = ox * ox + oy * oy <= 1.0;
            if !inside_outer {
                return None;
            }
            if item.style.fill_color[3] > 0 {
                return Some(None);
            }
            if rx > pad && ry > pad {
                let ix = (px - cx) / (rx - pad);
                let iy = (py - cy) / (ry - pad);
                let outside_inner = ix * ix + iy * iy >= 1.0;
                outside_inner.then_some(None)
            } else {
                Some(None)
            }
        }
        AnnotationKind::Line { x0, y0, x1, y1 } => {
            let d = dist_point_to_segment(px, py, *x0, *y0, *x1, *y1);
            (d <= tol + half_stroke).then_some(None)
        }
        AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            let d = dist_point_to_segment(px, py, *x0, *y0, *x1, *y1);
            (d <= tol + half_stroke + 3.0).then_some(None)
        }
        AnnotationKind::Freehand { points } => {
            hit_test_polyline(points, px, py, tol + half_stroke).then_some(None)
        }
        AnnotationKind::Highlighter { points } => {
            let half_w = highlighter_stroke_width(&item.style) * 0.5;
            hit_test_polyline(points, px, py, tol + half_w).then_some(None)
        }
        AnnotationKind::StepBadge { cx, cy, .. } => {
            let r = step_badge_radius(&item.style);
            ((px - *cx).hypot(py - *cy) <= r + tol).then_some(None)
        }
        AnnotationKind::Mosaic { x, y, w, h, .. } => {
            let (mx, my, mw, mh) = normalize_rect(*x, *y, *w, *h);
            let hit =
                px >= mx - tol && px <= mx + mw + tol && py >= my - tol && py <= my + mh + tol;
            hit.then_some(None)
        }
        AnnotationKind::Loupe {
            shape,
            src_cx,
            src_cy,
            src_rx,
            src_ry,
            view_cx,
            view_cy,
            zoom,
        } => {
            let sx = src_rx.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
            let sy = src_ry.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
            let (vx, vy) = loupe_view_radii(sx, sy, *zoom);
            // 1. Prioritize the bottom-right resize handle so users can always grab it cleanly.
            let (hx, hy) = loupe_resize_handle_pos(*view_cx, *view_cy, vx, vy, *shape);
            if (px - hx).hypot(py - hy) <= tol + 6.0 {
                return Some(Some(LoupePart::ResizeHandle));
            }

            let hit_shape = |cx: f32, cy: f32, rx: f32, ry: f32, extra: f32| match shape {
                LoupeShape::Ellipse => {
                    let nx = (px - cx) / (rx + extra).max(1.0);
                    let ny = (py - cy) / (ry + extra).max(1.0);
                    nx * nx + ny * ny <= 1.0
                }
                LoupeShape::RoundedRect => {
                    (px - cx).abs() <= rx + extra && (py - cy).abs() <= ry + extra
                }
            };

            let callout = is_loupe_callout(*src_cx, *src_cy, *view_cx, *view_cy);
            if callout {
                if hit_shape(*src_cx, *src_cy, sx, sy, tol) {
                    return Some(Some(LoupePart::Source));
                }
                if hit_shape(*view_cx, *view_cy, vx, vy, tol) {
                    return Some(Some(LoupePart::View));
                }
                None
            } else if hit_shape(*view_cx, *view_cy, vx, vy, tol) {
                Some(Some(LoupePart::View))
            } else {
                None
            }
        }
        AnnotationKind::Text { x, y, content, .. } => {
            let (tx, ty, tw, th) = estimate_text_bounds(*x, *y, content, item.style.font_size);
            let hit =
                px >= tx - tol && px <= tx + tw + tol && py >= ty - tol && py <= ty + th + tol;
            hit.then_some(None)
        }
    }
}

fn hit_test_polyline(points: &[(f32, f32)], px: f32, py: f32, threshold: f32) -> bool {
    match points {
        [] => false,
        [(x, y)] => (px - *x).hypot(py - *y) <= threshold,
        _ => points.windows(2).any(|seg| {
            dist_point_to_segment(px, py, seg[0].0, seg[0].1, seg[1].0, seg[1].1) <= threshold
        }),
    }
}

#[inline]
fn dist_point_to_segment(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= f32::EPSILON {
        return (px - x0).hypot(py - y0);
    }
    let t = (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = x0 + t * dx;
    let proj_y = y0 + t * dy;
    (px - proj_x).hypot(py - proj_y)
}
