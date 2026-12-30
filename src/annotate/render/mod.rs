//! Real-time preview and lossless physical-resolution rasterizer for [`AnnotationDoc`].
//!
//! Both interactive preview (`render_doc_on_pixmap`) and full-resolution export
//! (`render_onto_rgba`) share the exact same primitive pipeline for WYSIWYG fidelity.

mod composite;
mod effects;
mod pixel;
mod primitives;

#[cfg(test)]
mod tests;

use tiny_skia::{
    FillRule, LineCap, Mask, PathBuilder, Pixmap, Rect, Stroke, StrokeDash, Transform,
};

use crate::annotate::{
    Annotation, AnnotationDoc, AnnotationKind, LOUPE_SRC_MAX_HALF, LOUPE_SRC_MIN_HALF,
    annotation_bounding_box, loupe_resize_handle_pos, loupe_view_radii, normalize_rect,
};
use crate::image_io::RgbaImage;
use crate::text::TextEngine;
use crate::theme;

use composite::{
    ShadowCompositor, any_item_samples_pixels, build_canvas_clip_mask, can_snapshot_from_preview,
    extract_canvas_subrect_straight_rgba, item_samples_pixels,
};

use effects::{LoupeSpec, draw_loupe, draw_mosaic, loupe_corner_radius_log, loupe_shape_path};
use pixel::{aa_paint, premul_pixmap_to_straight_rgba, straight_rgba_to_premul_pixmap};
use primitives::{
    draw_arrow, draw_ellipse, draw_freehand, draw_line, draw_rect, draw_step_badge, draw_text,
    measure_text_annotation_bbox,
};

/// Viewport mapping describing where the base image sits inside an interactive preview [`Pixmap`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewViewport {
    /// Logical X origin of the base canvas inside the target pixmap.
    pub dst_x: f32,
    /// Logical Y origin of the base canvas inside the target pixmap.
    pub dst_y: f32,
    /// Logical width of the base image / selection.
    pub base_logical_w: f32,
    /// Logical height of the base image / selection.
    pub base_logical_h: f32,
    /// Interactive zoom factor (`1.0` inside capture overlay, variable inside pin window).
    pub zoom: f32,
    /// Wayland fractional buffer scale.
    pub scale: f32,
    /// Whether the base image is horizontally mirrored (pin window flip).
    pub flip_h: bool,
    /// Exact physical pixel rectangle `(x, y, w, h)` where the base image was blitted into the
    /// target pixmap, eliminating integer-rounding drift across zoom levels and fractional scales.
    pub dst_phys_rect: Option<(f32, f32, f32, f32)>,
    /// Logical corner radius for clipping annotations inside a rounded card (`0.0` for sharp
    /// rectangular Overlay selections, `6.0` for Pin windows, `8.0` for standalone cards).
    pub clip_corner_radius: f32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct CanvasTransform {
    pub(super) origin_x: f32,
    pub(super) origin_y: f32,
    pub(super) scale_x: f32,
    pub(super) scale_y: f32,
    pub(super) stroke_scale: f32,
    pub(super) base_logical_w: f32,
    pub(super) base_logical_h: f32,
    pub(super) flip_h: bool,
}

impl CanvasTransform {
    pub(super) fn from_viewport(vp: &PreviewViewport) -> Option<Self> {
        let lw = sanitize_positive(vp.base_logical_w)?;
        let lh = sanitize_positive(vp.base_logical_h)?;
        let zoom = sanitize_positive(vp.zoom).unwrap_or(1.0);
        let scale = sanitize_positive(vp.scale).unwrap_or(1.0);
        let (origin_x, origin_y, scale_x, scale_y, stroke_scale) = match vp.dst_phys_rect {
            Some((ox, oy, pw, ph))
                if ox.is_finite()
                    && oy.is_finite()
                    && pw.is_finite()
                    && ph.is_finite()
                    && pw > 0.0
                    && ph > 0.0 =>
            {
                let sx = pw / lw;
                let sy = ph / lh;
                (ox, oy, sx, sy, (sx + sy) * 0.5)
            }
            _ => {
                let eff = zoom * scale;
                let ox = if vp.dst_x.is_finite() {
                    vp.dst_x * scale
                } else {
                    0.0
                };
                let oy = if vp.dst_y.is_finite() {
                    vp.dst_y * scale
                } else {
                    0.0
                };
                (ox, oy, eff, eff, eff)
            }
        };
        Some(Self {
            origin_x,
            origin_y,
            scale_x,
            scale_y,
            stroke_scale,
            base_logical_w: lw,
            base_logical_h: lh,
            flip_h: vp.flip_h,
        })
    }

    pub(super) fn from_export(
        base: &RgbaImage,
        base_logical_w: f32,
        base_logical_h: f32,
    ) -> Option<Self> {
        if base.width == 0 || base.height == 0 {
            return None;
        }
        let lw = sanitize_positive(base_logical_w).unwrap_or(base.width as f32);
        let lh = sanitize_positive(base_logical_h).unwrap_or(base.height as f32);
        let sx = base.width as f32 / lw;
        let sy = base.height as f32 / lh;
        Some(Self {
            origin_x: 0.0,
            origin_y: 0.0,
            scale_x: sx,
            scale_y: sy,
            stroke_scale: (sx + sy) * 0.5,
            base_logical_w: lw,
            base_logical_h: lh,
            flip_h: false,
        })
    }

    #[inline]
    pub(super) fn to_phys(self, lx: f32, ly: f32) -> (f32, f32) {
        let mx = if self.flip_h {
            self.base_logical_w - lx
        } else {
            lx
        };
        (
            self.origin_x + mx * self.scale_x,
            self.origin_y + ly * self.scale_y,
        )
    }

    #[inline]
    pub(super) fn rect_to_phys(self, x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
        let (nx, ny, nw, nh) = normalize_rect(x, y, w, h);
        let (x0, y0) = self.to_phys(nx, ny);
        let (x1, y1) = self.to_phys(nx + nw, ny + nh);
        let min_x = x0.min(x1);
        let min_y = y0.min(y1);
        (min_x, min_y, (x1 - x0).abs(), (y1 - y0).abs())
    }
}

/// Render all committed annotations in `doc`, an optional live `draft` annotation, and an optional
/// `selected` highlight onto an existing interactive preview [`Pixmap`].
#[allow(clippy::too_many_arguments)]
pub fn render_doc_on_pixmap(
    pixmap: &mut Pixmap,
    base: &RgbaImage,
    viewport: &PreviewViewport,
    doc: &AnnotationDoc,
    draft: Option<&Annotation>,
    selected: Option<usize>,
    text: &mut TextEngine,
) {
    render_doc_on_pixmap_opt_base(pixmap, Some(base), viewport, doc, draft, selected, text);
}

/// Render all committed annotations in `doc`, an optional live `draft`, and an optional `selected`
/// highlight onto `pixmap`.
///
/// When `base` is `None` (e.g. Live Playback Mode), pixel-sampling primitives (`Mosaic`, `Loupe`)
/// render clean unobtrusive wireframe previews instead of baking stale pixels over live content.
#[allow(clippy::too_many_arguments)]
pub fn render_doc_on_pixmap_opt_base(
    pixmap: &mut Pixmap,
    base: Option<&RgbaImage>,
    viewport: &PreviewViewport,
    doc: &AnnotationDoc,
    draft: Option<&Annotation>,
    selected: Option<usize>,
    text: &mut TextEngine,
) {
    if doc.is_empty() && draft.is_none() {
        return;
    }
    let Some(xf) = CanvasTransform::from_viewport(viewport) else {
        return;
    };

    let vp_scale = sanitize_positive(viewport.scale).unwrap_or(1.0);
    let clip_mask = build_canvas_clip_mask(
        pixmap.width(),
        pixmap.height(),
        &xf,
        viewport.clip_corner_radius,
        vp_scale,
    );
    let mask_ref = clip_mask.as_ref();

    let Some(base_img) = base else {
        for item in doc.items() {
            render_annotation(pixmap, None, &xf, item, false, mask_ref, text);
        }
        if let Some(draft_item) = draft {
            render_annotation(pixmap, None, &xf, draft_item, true, mask_ref, text);
        }
        if let Some(sel_idx) = selected
            && let Some(item) = doc.get(sel_idx)
        {
            render_selection_overlay(pixmap, &xf, item, text);
        }
        return;
    };

    if !any_item_samples_pixels(doc, draft) {
        for item in doc.items() {
            render_annotation(pixmap, Some(base_img), &xf, item, false, mask_ref, text);
        }
        if let Some(draft_item) = draft {
            render_annotation(
                pixmap,
                Some(base_img),
                &xf,
                draft_item,
                true,
                mask_ref,
                text,
            );
        }
    } else if can_snapshot_from_preview(pixmap, base_img, &xf) {
        for item in doc.items() {
            if item_samples_pixels(item, false) {
                let snap = extract_canvas_subrect_straight_rgba(pixmap, &xf);
                let src = snap.as_ref().unwrap_or(base_img);
                render_annotation(pixmap, Some(src), &xf, item, false, mask_ref, text);
            } else {
                render_annotation(pixmap, Some(base_img), &xf, item, false, mask_ref, text);
            }
        }
        if let Some(draft_item) = draft {
            if item_samples_pixels(draft_item, true) {
                let snap = extract_canvas_subrect_straight_rgba(pixmap, &xf);
                let src = snap.as_ref().unwrap_or(base_img);
                render_annotation(pixmap, Some(src), &xf, draft_item, true, mask_ref, text);
            } else {
                render_annotation(
                    pixmap,
                    Some(base_img),
                    &xf,
                    draft_item,
                    true,
                    mask_ref,
                    text,
                );
            }
        }
    } else {
        let mut shadow = ShadowCompositor::new(base_img, xf.base_logical_w, xf.base_logical_h);
        let items = doc.items();
        for (idx, item) in items.iter().enumerate() {
            if item_samples_pixels(item, false) {
                let snap = shadow
                    .as_mut()
                    .map(|sh| sh.snapshot_before(base_img, items, idx, text));
                let src = snap.as_ref().unwrap_or(base_img);
                render_annotation(pixmap, Some(src), &xf, item, false, mask_ref, text);
            } else {
                render_annotation(pixmap, Some(base_img), &xf, item, false, mask_ref, text);
            }
        }
        if let Some(draft_item) = draft {
            if item_samples_pixels(draft_item, true) {
                let snap = shadow
                    .as_mut()
                    .map(|sh| sh.snapshot_before(base_img, items, items.len(), text));
                let src = snap.as_ref().unwrap_or(base_img);
                render_annotation(pixmap, Some(src), &xf, draft_item, true, mask_ref, text);
            } else {
                render_annotation(
                    pixmap,
                    Some(base_img),
                    &xf,
                    draft_item,
                    true,
                    mask_ref,
                    text,
                );
            }
        }
    }

    if let Some(sel_idx) = selected
        && let Some(item) = doc.get(sel_idx)
    {
        render_selection_overlay(pixmap, &xf, item, text);
    }
}

/// Render `doc` onto a fresh full physical-resolution copy of `base` and return straight RGBA8.
///
/// When `doc.is_empty()`, returns `base.clone()` immediately without allocating a [`Pixmap`].
pub fn render_onto_rgba(
    base: &RgbaImage,
    base_logical_w: f32,
    base_logical_h: f32,
    doc: &AnnotationDoc,
    text: &mut TextEngine,
) -> RgbaImage {
    if doc.is_empty() || base.width == 0 || base.height == 0 {
        return base.clone();
    }
    let Some(xf) = CanvasTransform::from_export(base, base_logical_w, base_logical_h) else {
        return base.clone();
    };
    let Some(mut pixmap) = straight_rgba_to_premul_pixmap(base) else {
        return base.clone();
    };

    for item in doc.items() {
        if item_samples_pixels(item, false) {
            let snap = premul_pixmap_to_straight_rgba(&pixmap);
            render_annotation(&mut pixmap, Some(&snap), &xf, item, false, None, text);
        } else {
            render_annotation(&mut pixmap, Some(base), &xf, item, false, None, text);
        }
    }

    premul_pixmap_to_straight_rgba(&pixmap)
}

pub(super) fn render_annotation(
    pixmap: &mut Pixmap,
    base: Option<&RgbaImage>,
    xf: &CanvasTransform,
    item: &Annotation,
    is_draft: bool,
    clip_mask: Option<&Mask>,
    text: &mut TextEngine,
) {
    match &item.kind {
        AnnotationKind::Rect { x, y, w, h } => {
            draw_rect(pixmap, xf, *x, *y, *w, *h, &item.style, clip_mask);
        }
        AnnotationKind::Ellipse { x, y, w, h } => {
            draw_ellipse(pixmap, xf, *x, *y, *w, *h, &item.style, clip_mask);
        }
        AnnotationKind::Line { x0, y0, x1, y1 } => {
            draw_line(pixmap, xf, *x0, *y0, *x1, *y1, &item.style, clip_mask);
        }
        AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            draw_arrow(pixmap, xf, *x0, *y0, *x1, *y1, &item.style, clip_mask);
        }
        AnnotationKind::Freehand { points } => {
            draw_freehand(pixmap, xf, points, &item.style, false, clip_mask);
        }
        AnnotationKind::Highlighter { points } => {
            draw_freehand(pixmap, xf, points, &item.style, true, clip_mask);
        }
        AnnotationKind::StepBadge { cx, cy, number } => {
            draw_step_badge(pixmap, xf, *cx, *cy, *number, &item.style, clip_mask, text);
        }
        AnnotationKind::Mosaic {
            x,
            y,
            w,
            h,
            block_size,
        } => {
            draw_mosaic(pixmap, base, *xf, (*x, *y, *w, *h), *block_size, clip_mask);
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
            draw_loupe(
                pixmap,
                base,
                *xf,
                LoupeSpec {
                    shape: *shape,
                    src_cx: *src_cx,
                    src_cy: *src_cy,
                    src_rx: *src_rx,
                    src_ry: *src_ry,
                    view_cx: *view_cx,
                    view_cy: *view_cy,
                    zoom: *zoom,
                    accent_color: item.style.color,
                    show_badge: item.style.loupe_show_badge,
                    is_draft,
                },
                clip_mask,
                text,
            );
        }
        AnnotationKind::Text {
            x,
            y,
            content,
            font_family,
        } => {
            let effective_family = font_family.as_deref().or(item.style.font_family.as_deref());
            draw_text(
                pixmap,
                xf,
                *x,
                *y,
                content,
                effective_family,
                &item.style,
                clip_mask,
                text,
            );
        }
    }
}

fn render_selection_overlay(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    item: &Annotation,
    text: &mut TextEngine,
) {
    let pal = theme::palette();
    let s = xf.stroke_scale.max(0.05);
    let outer_paint = aa_paint(pal.selection_outer);
    let stroke_paint = aa_paint(pal.selection_stroke);
    let dash = StrokeDash::new(vec![(5.5 * s).max(2.0), (3.5 * s).max(1.5)], 0.0);
    let outer_dashed = Stroke {
        width: (2.4 * s).max(1.8),
        line_cap: LineCap::Round,
        dash: dash.clone(),
        ..Stroke::default()
    };
    let dashed = Stroke {
        width: (1.4 * s).max(1.0),
        line_cap: LineCap::Round,
        dash,
        ..Stroke::default()
    };

    if let AnnotationKind::Loupe {
        shape,
        src_rx,
        src_ry,
        view_cx,
        view_cy,
        zoom,
        ..
    } = item.kind
    {
        let srx = src_rx.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
        let sry = src_ry.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
        let (vx, vy) = loupe_view_radii(srx, sry, zoom);
        let (vpx, vpy) = xf.to_phys(view_cx, view_cy);
        let v_pad = 6.5 * s;
        let corner_p = loupe_corner_radius_log(vx, vy) * s + v_pad * 0.5;
        let subtle_outer = aa_paint(pal.selection_outer);
        let subtle_paint = aa_paint([
            pal.selection_stroke[0],
            pal.selection_stroke[1],
            pal.selection_stroke[2],
            210,
        ]);
        let subtle_dash = StrokeDash::new(vec![(5.5 * s).max(2.0), (4.0 * s).max(1.5)], 0.0);
        let subtle_outer_stroke = Stroke {
            width: (2.1 * s).max(1.6),
            line_cap: LineCap::Round,
            dash: subtle_dash.clone(),
            ..Stroke::default()
        };
        let subtle_stroke = Stroke {
            width: (1.1 * s).max(0.9),
            line_cap: LineCap::Round,
            dash: subtle_dash,
            ..Stroke::default()
        };
        if let Some(outline) =
            loupe_shape_path(shape, vpx, vpy, vx * s + v_pad, vy * s + v_pad, corner_p)
        {
            pixmap.stroke_path(
                &outline,
                &subtle_outer,
                &subtle_outer_stroke,
                Transform::identity(),
                None,
            );
            pixmap.stroke_path(
                &outline,
                &subtle_paint,
                &subtle_stroke,
                Transform::identity(),
                None,
            );
        }

        // Crisp white resize handle outlined in dark charcoal at the bottom-right rim.
        let (rh_lx, rh_ly) = loupe_resize_handle_pos(view_cx, view_cy, vx, vy, shape);
        let (rh_px, rh_py) = xf.to_phys(rh_lx, rh_ly);
        if let Some(sh) = PathBuilder::from_circle(rh_px, rh_py + 1.0 * s, 6.2 * s) {
            let shadow = aa_paint([0, 0, 0, 96]);
            pixmap.fill_path(&sh, &shadow, FillRule::Winding, Transform::identity(), None);
        }
        draw_handle_dot(pixmap, rh_px, rh_py, 5.2 * s, s);
        return;
    }

    let bbox = match &item.kind {
        AnnotationKind::Text {
            x,
            y,
            content,
            font_family,
        } => {
            let eff = font_family.as_deref().or(item.style.font_family.as_deref());
            Some(measure_text_annotation_bbox(
                *x,
                *y,
                content,
                item.style.font_size,
                eff,
                text,
            ))
        }
        _ => annotation_bounding_box(item),
    };
    let Some((bx, by, bw, bh)) = bbox else {
        return;
    };
    let (px, py, pw, ph) = xf.rect_to_phys(bx, by, bw, bh);
    let pad = 5.0 * s;
    let x0 = px - pad;
    let y0 = py - pad;
    let w = pw + pad * 2.0;
    let h = ph + pad * 2.0;
    if let Some(rect) = Rect::from_xywh(x0, y0, w.max(1.0), h.max(1.0)) {
        let path = PathBuilder::from_rect(rect);
        pixmap.stroke_path(
            &path,
            &outer_paint,
            &outer_dashed,
            Transform::identity(),
            None,
        );
        pixmap.stroke_path(&path, &stroke_paint, &dashed, Transform::identity(), None);
    }

    for (cx, cy) in [(x0, y0), (x0 + w, y0), (x0, y0 + h), (x0 + w, y0 + h)] {
        draw_handle_dot(pixmap, cx, cy, 3.3 * s, s);
    }
}

fn draw_handle_dot(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, s: f32) {
    let pal = theme::palette();
    if let Some(dot) = PathBuilder::from_circle(cx, cy, r.max(2.0)) {
        let fill = aa_paint(pal.handle_fill);
        pixmap.fill_path(&dot, &fill, FillRule::Winding, Transform::identity(), None);
        let stroke_paint = aa_paint(pal.handle_stroke);
        let st = Stroke {
            width: (1.25 * s).max(1.0),
            ..Stroke::default()
        };
        pixmap.stroke_path(&dot, &stroke_paint, &st, Transform::identity(), None);
    }
}

#[inline]
fn sanitize_positive(v: f32) -> Option<f32> {
    (v.is_finite() && v > 0.001).then_some(v)
}
