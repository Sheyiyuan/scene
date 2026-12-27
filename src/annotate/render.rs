//! Real-time preview and lossless physical-resolution rasterizer for [`AnnotationDoc`].
//!
//! Both interactive preview (`render_doc_on_pixmap`) and full-resolution export
//! (`render_onto_rgba`) share the exact same primitive pipeline for WYSIWYG fidelity.

use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, StrokeDash,
    Transform,
};

use crate::annotate::{
    Annotation, AnnotationDoc, AnnotationKind, AnnotationStyle, COLOR_IVORY, COLOR_LIME,
    LOUPE_SRC_MAX_HALF, LOUPE_SRC_MIN_HALF, LOUPE_VIEW_MAX_HALF, LOUPE_ZOOM_MAX, LOUPE_ZOOM_MIN,
    LoupeShape, annotation_bounding_box, highlighter_stroke_width, is_loupe_callout,
    loupe_resize_handle_pos, loupe_view_radii, normalize_rect, step_badge_radius,
};
use crate::image_io::RgbaImage;
use crate::text::TextEngine;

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
}

#[derive(Debug, Clone, Copy)]
struct CanvasTransform {
    origin_x: f32,
    origin_y: f32,
    scale_x: f32,
    scale_y: f32,
    stroke_scale: f32,
    base_logical_w: f32,
    base_logical_h: f32,
    flip_h: bool,
}

impl CanvasTransform {
    fn from_viewport(vp: &PreviewViewport) -> Option<Self> {
        let lw = sanitize_positive(vp.base_logical_w)?;
        let lh = sanitize_positive(vp.base_logical_h)?;
        let zoom = sanitize_positive(vp.zoom).unwrap_or(1.0);
        let scale = sanitize_positive(vp.scale).unwrap_or(1.0);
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
        Some(Self {
            origin_x: ox,
            origin_y: oy,
            scale_x: eff,
            scale_y: eff,
            stroke_scale: eff,
            base_logical_w: lw,
            base_logical_h: lh,
            flip_h: vp.flip_h,
        })
    }

    fn from_export(base: &RgbaImage, base_logical_w: f32, base_logical_h: f32) -> Option<Self> {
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
    fn to_phys(self, lx: f32, ly: f32) -> (f32, f32) {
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
    fn rect_to_phys(self, x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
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
    let Some(xf) = CanvasTransform::from_viewport(viewport) else {
        return;
    };

    for item in doc.items() {
        render_annotation(pixmap, base, &xf, item, false, text);
    }
    if let Some(draft_item) = draft {
        render_annotation(pixmap, base, &xf, draft_item, true, text);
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
        render_annotation(&mut pixmap, Some(base), &xf, item, false, text);
    }

    premul_pixmap_to_straight_rgba(&pixmap)
}

fn render_annotation(
    pixmap: &mut Pixmap,
    base: Option<&RgbaImage>,
    xf: &CanvasTransform,
    item: &Annotation,
    is_draft: bool,
    text: &mut TextEngine,
) {
    match &item.kind {
        AnnotationKind::Rect { x, y, w, h } => {
            draw_rect(pixmap, xf, *x, *y, *w, *h, &item.style);
        }
        AnnotationKind::Ellipse { x, y, w, h } => {
            draw_ellipse(pixmap, xf, *x, *y, *w, *h, &item.style);
        }
        AnnotationKind::Line { x0, y0, x1, y1 } => {
            draw_line(pixmap, xf, *x0, *y0, *x1, *y1, &item.style);
        }
        AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            draw_arrow(pixmap, xf, *x0, *y0, *x1, *y1, &item.style);
        }
        AnnotationKind::Freehand { points } => {
            draw_freehand(pixmap, xf, points, &item.style, false);
        }
        AnnotationKind::Highlighter { points } => {
            draw_freehand(pixmap, xf, points, &item.style, true);
        }
        AnnotationKind::StepBadge { cx, cy, number } => {
            draw_step_badge(pixmap, xf, *cx, *cy, *number, &item.style, text);
        }
        AnnotationKind::Mosaic {
            x,
            y,
            w,
            h,
            block_size,
        } => {
            draw_mosaic(pixmap, base, *xf, (*x, *y, *w, *h), *block_size);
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
                text,
            );
        }
    }
}

fn draw_rect(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    style: &AnnotationStyle,
) {
    let (px, py, pw, ph) = xf.rect_to_phys(x, y, w, h);
    if !px.is_finite() || !py.is_finite() || pw <= 0.5 || ph <= 0.5 {
        return;
    }
    let fill_rgba = style.effective_fill_color();
    let has_stroke = style.stroke_width > 0.05 && style.color[3] > 0;
    let has_fill = fill_rgba[3] > 0;
    if !has_stroke && !has_fill {
        return;
    }
    let radius = if has_stroke {
        let sw = (style.stroke_width * xf.stroke_scale).max(1.0);
        (sw * 0.65).min(pw * 0.25).min(ph * 0.25)
    } else {
        (3.0 * xf.stroke_scale).min(pw * 0.25).min(ph * 0.25)
    };
    let Some(path) = rounded_rect_path(px, py, pw, ph, radius) else {
        return;
    };
    if has_fill {
        let fill_paint = aa_paint(fill_rgba);
        pixmap.fill_path(
            &path,
            &fill_paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    if has_stroke {
        let sw = (style.stroke_width * xf.stroke_scale).max(1.0);
        let paint = aa_paint(style.color);
        let stroke = Stroke {
            width: sw,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_ellipse(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    style: &AnnotationStyle,
) {
    let (px, py, pw, ph) = xf.rect_to_phys(x, y, w, h);
    if !px.is_finite() || !py.is_finite() || pw <= 0.5 || ph <= 0.5 {
        return;
    }
    let fill_rgba = style.effective_fill_color();
    let has_stroke = style.stroke_width > 0.05 && style.color[3] > 0;
    let has_fill = fill_rgba[3] > 0;
    if !has_stroke && !has_fill {
        return;
    }
    let Some(path) = ellipse_path(px + pw * 0.5, py + ph * 0.5, pw * 0.5, ph * 0.5) else {
        return;
    };
    if has_fill {
        let fill_paint = aa_paint(fill_rgba);
        pixmap.fill_path(
            &path,
            &fill_paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
    if has_stroke {
        let sw = (style.stroke_width * xf.stroke_scale).max(1.0);
        let paint = aa_paint(style.color);
        let stroke = Stroke {
            width: sw,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_line(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    style: &AnnotationStyle,
) {
    if style.color[3] == 0 {
        return;
    }
    let (p0x, p0y) = xf.to_phys(x0, y0);
    let (p1x, p1y) = xf.to_phys(x1, y1);
    if !p0x.is_finite() || !p0y.is_finite() || !p1x.is_finite() || !p1y.is_finite() {
        return;
    }

    let sw = (style.stroke_width.max(1.0) * xf.stroke_scale).max(1.0);
    let paint = aa_paint(style.color);
    let len = (p1x - p0x).hypot(p1y - p0y);
    if len < 0.5 {
        if let Some(dot) = PathBuilder::from_circle(p0x, p0y, sw * 0.5) {
            pixmap.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
        }
        return;
    }

    let mut pb = PathBuilder::new();
    pb.move_to(p0x, p0y);
    pb.line_to(p1x, p1y);
    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: sw,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_arrow(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    style: &AnnotationStyle,
) {
    let (p0x, p0y) = xf.to_phys(x0, y0);
    let (p1x, p1y) = xf.to_phys(x1, y1);
    if !p0x.is_finite() || !p0y.is_finite() || !p1x.is_finite() || !p1y.is_finite() {
        return;
    }

    let dx = p1x - p0x;
    let dy = p1y - p0y;
    let len = dx.hypot(dy);
    let sw = (style.stroke_width.max(1.0) * xf.stroke_scale).max(1.0);
    let paint = aa_paint(style.color);

    if len < 1.5 {
        if let Some(dot) = PathBuilder::from_circle(p0x, p0y, sw * 0.5) {
            pixmap.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
        }
        return;
    }

    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    let head_len = (sw * 4.2)
        .clamp(12.0 * xf.stroke_scale, 38.0 * xf.stroke_scale)
        .min(len * 0.65);
    let head_half_w = head_len * 0.44;
    let notch_len = head_len * 0.76;

    // Terminate the rounded shaft inside the solid triangular head to prevent tip bleed-through.
    let shaft_end_x = p1x - ux * notch_len;
    let shaft_end_y = p1y - uy * notch_len;

    if (shaft_end_x - p0x).hypot(shaft_end_y - p0y) > 0.5 {
        let mut pb = PathBuilder::new();
        pb.move_to(p0x, p0y);
        pb.line_to(shaft_end_x, shaft_end_y);
        if let Some(shaft) = pb.finish() {
            let stroke = Stroke {
                width: sw,
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(&shaft, &paint, &stroke, Transform::identity(), None);
        }
    }

    let base_x = p1x - ux * head_len;
    let base_y = p1y - uy * head_len;
    let mut head_pb = PathBuilder::new();
    head_pb.move_to(p1x, p1y);
    head_pb.line_to(base_x + px * head_half_w, base_y + py * head_half_w);
    head_pb.line_to(shaft_end_x, shaft_end_y);
    head_pb.line_to(base_x - px * head_half_w, base_y - py * head_half_w);
    head_pb.close();
    if let Some(head) = head_pb.finish() {
        pixmap.fill_path(
            &head,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn draw_freehand(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    points: &[(f32, f32)],
    style: &AnnotationStyle,
    highlighter: bool,
) {
    if points.is_empty() {
        return;
    }

    let mut color = style.color;
    let sw = if highlighter {
        color[3] = ((u16::from(color[3]) * 92 + 127) / 255) as u8;
        (highlighter_stroke_width(style) * xf.stroke_scale).max(4.0)
    } else {
        (style.stroke_width.max(1.0) * xf.stroke_scale).max(1.0)
    };
    let paint = aa_paint(color);

    if points.len() == 1 {
        let (x, y) = xf.to_phys(points[0].0, points[0].1);
        if x.is_finite()
            && y.is_finite()
            && let Some(dot) = PathBuilder::from_circle(x, y, sw * 0.5)
        {
            pixmap.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
        }
        return;
    }

    let mut pb = PathBuilder::new();
    let (x0, y0) = xf.to_phys(points[0].0, points[0].1);
    if !x0.is_finite() || !y0.is_finite() {
        return;
    }
    pb.move_to(x0, y0);

    if points.len() == 2 {
        let (x1, y1) = xf.to_phys(points[1].0, points[1].1);
        if x1.is_finite() && y1.is_finite() {
            pb.line_to(x1, y1);
        }
    } else {
        let mut prev = (x0, y0);
        for &(lx, ly) in &points[1..points.len() - 1] {
            let cur = xf.to_phys(lx, ly);
            if !cur.0.is_finite() || !cur.1.is_finite() {
                continue;
            }
            let mid = ((prev.0 + cur.0) * 0.5, (prev.1 + cur.1) * 0.5);
            pb.quad_to(prev.0, prev.1, mid.0, mid.1);
            prev = cur;
        }
        let last = xf.to_phys(points[points.len() - 1].0, points[points.len() - 1].1);
        if last.0.is_finite() && last.1.is_finite() {
            pb.quad_to(prev.0, prev.1, last.0, last.1);
        }
    }

    if let Some(path) = pb.finish() {
        let stroke = Stroke {
            width: sw,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_step_badge(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    cx: f32,
    cy: f32,
    number: u32,
    style: &AnnotationStyle,
    text: &mut TextEngine,
) {
    let (pcx, pcy) = xf.to_phys(cx, cy);
    if !pcx.is_finite() || !pcy.is_finite() {
        return;
    }
    let s = xf.stroke_scale.max(0.05);
    let r_log = step_badge_radius(style);
    let r_phys = r_log * s;

    // 1. Soft two-layer drop shadow.
    for (dy, expand, alpha) in [(2.2 * s, 2.4 * s, 26u8), (1.2 * s, 0.9 * s, 50u8)] {
        if let Some(shadow) = PathBuilder::from_circle(pcx, pcy + dy, r_phys + expand) {
            let paint = aa_paint([0, 0, 0, alpha]);
            pixmap.fill_path(
                &shadow,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    // 2. Filled badge disc.
    if let Some(disc) = PathBuilder::from_circle(pcx, pcy, r_phys) {
        let fill = aa_paint(style.color);
        pixmap.fill_path(&disc, &fill, FillRule::Winding, Transform::identity(), None);

        // 3. Crisp 1.8px ivory outer ring.
        let ring_paint = aa_paint(COLOR_IVORY);
        let stroke = Stroke {
            width: (1.8 * s).max(1.0),
            ..Stroke::default()
        };
        pixmap.stroke_path(&disc, &ring_paint, &stroke, Transform::identity(), None);
    }

    // 4. Auto-contrasting bold centered number.
    let fg = contrast_text_color(style.color);
    let label = number.to_string();
    let digits = label.len().max(1);
    let font_size = match digits {
        1 => r_log * 1.15,
        2 => r_log * 0.98,
        _ => r_log * 0.80,
    };
    text.draw_label_centered(
        pixmap,
        &label,
        (pcx - r_phys) / s,
        (pcy - r_phys) / s,
        r_log * 2.0,
        r_log * 2.0,
        font_size,
        true,
        fg,
        s,
    );
}

fn draw_mosaic(
    pixmap: &mut Pixmap,
    base: Option<&RgbaImage>,
    xf: CanvasTransform,
    rect: (f32, f32, f32, f32),
    block_size: u32,
) {
    let (nx, ny, nw, nh) = normalize_rect(rect.0, rect.1, rect.2, rect.3);
    if !nx.is_finite() || !ny.is_finite() || !nw.is_finite() || !nh.is_finite() {
        return;
    }

    // Clamp strictly to base logical bounds so mosaic never reads outside the image.
    let rx0 = nx.clamp(0.0, xf.base_logical_w);
    let ry0 = ny.clamp(0.0, xf.base_logical_h);
    let rx1 = (nx + nw).clamp(0.0, xf.base_logical_w);
    let ry1 = (ny + nh).clamp(0.0, xf.base_logical_h);
    if rx1 - rx0 < 0.5 || ry1 - ry0 < 0.5 {
        return;
    }

    let Some(base) = base else {
        // Live Mode wireframe preview: subtle translucent tint + faint block grid + crisp dashed outline
        // so live video underneath stays completely visible and never shows stale frozen pixels.
        let (px, py, pw, ph) = xf.rect_to_phys(rx0, ry0, rx1 - rx0, ry1 - ry0);
        if !px.is_finite() || !py.is_finite() || pw <= 0.5 || ph <= 0.5 {
            return;
        }
        let s = xf.stroke_scale.max(0.05);
        let r = (3.0 * s).min(pw * 0.25).min(ph * 0.25);
        if let Some(path) = rounded_rect_path(px, py, pw, ph, r) {
            let tint = aa_paint([16, 18, 22, 46]);
            pixmap.fill_path(&path, &tint, FillRule::Winding, Transform::identity(), None);

            // Subtle internal grid lines spaced by `block_size` logical px.
            let step = (block_size.max(4) as f32 * s).max(6.0);
            let mut grid_pb = PathBuilder::new();
            let mut gx = px + step;
            while gx < px + pw - 1.0 {
                grid_pb.move_to(gx, py + 1.0);
                grid_pb.line_to(gx, py + ph - 1.0);
                gx += step;
            }
            let mut gy = py + step;
            while gy < py + ph - 1.0 {
                grid_pb.move_to(px + 1.0, gy);
                grid_pb.line_to(px + pw - 1.0, gy);
                gy += step;
            }
            if let Some(grid_path) = grid_pb.finish() {
                let grid_paint = aa_paint([244, 243, 236, 36]);
                let grid_st = Stroke {
                    width: (0.85 * s).max(0.75),
                    ..Stroke::default()
                };
                pixmap.stroke_path(
                    &grid_path,
                    &grid_paint,
                    &grid_st,
                    Transform::identity(),
                    None,
                );
            }

            let dash = StrokeDash::new(vec![(5.5 * s).max(2.5), (4.0 * s).max(2.0)], 0.0);
            let halo = aa_paint([10, 12, 16, 110]);
            let halo_st = Stroke {
                width: (2.6 * s).max(1.5),
                line_cap: LineCap::Round,
                dash: dash.clone(),
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &halo, &halo_st, Transform::identity(), None);

            let outline = aa_paint([COLOR_IVORY[0], COLOR_IVORY[1], COLOR_IVORY[2], 195]);
            let out_st = Stroke {
                width: (1.3 * s).max(1.0),
                line_cap: LineCap::Round,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &outline, &out_st, Transform::identity(), None);
        }
        return;
    };

    if base.width == 0 || base.height == 0 {
        return;
    }

    let block_log = (block_size.max(2)) as f32;
    let base_sx = base.width as f32 / xf.base_logical_w;
    let base_sy = base.height as f32 / xf.base_logical_h;

    let (clip_x0, clip_y0, clip_w, clip_h) = xf.rect_to_phys(rx0, ry0, rx1 - rx0, ry1 - ry0);
    let pix_w = pixmap.width() as i32;
    let pix_h = pixmap.height() as i32;
    let clip_px0 = (clip_x0.floor() as i32).clamp(0, pix_w);
    let clip_py0 = (clip_y0.floor() as i32).clamp(0, pix_h);
    let clip_px1 = ((clip_x0 + clip_w).ceil() as i32).clamp(0, pix_w);
    let clip_py1 = ((clip_y0 + clip_h).ceil() as i32).clamp(0, pix_h);
    if clip_px1 <= clip_px0 || clip_py1 <= clip_py0 {
        return;
    }

    // Snap cell grid to base logical origin so moving/zooming never causes cell-phase shimmer.
    let col_start = (rx0 / block_log).floor() as i32;
    let col_end = (rx1 / block_log).ceil() as i32;
    let row_start = (ry0 / block_log).floor() as i32;
    let row_end = (ry1 / block_log).ceil() as i32;

    let data = pixmap.data_mut();
    let stride_px = pix_w as usize;

    for row in row_start..row_end {
        let cy0 = (row as f32 * block_log).max(ry0);
        let cy1 = ((row + 1) as f32 * block_log).min(ry1);
        if cy1 <= cy0 {
            continue;
        }
        let sy0 = ((cy0 * base_sy).floor() as i32).clamp(0, base.height as i32 - 1) as u32;
        let sy1 = ((cy1 * base_sy).ceil() as i32).clamp(sy0 as i32 + 1, base.height as i32) as u32;

        let (_, py_a) = xf.to_phys(0.0, cy0);
        let (_, py_b) = xf.to_phys(0.0, cy1);
        let dy0 = (py_a.min(py_b).floor() as i32).clamp(clip_py0, clip_py1);
        let dy1 = (py_a.max(py_b).ceil() as i32).clamp(clip_py0, clip_py1);
        if dy1 <= dy0 {
            continue;
        }

        for col in col_start..col_end {
            let cx0 = (col as f32 * block_log).max(rx0);
            let cx1 = ((col + 1) as f32 * block_log).min(rx1);
            if cx1 <= cx0 {
                continue;
            }
            let sx0 = ((cx0 * base_sx).floor() as i32).clamp(0, base.width as i32 - 1) as u32;
            let sx1 =
                ((cx1 * base_sx).ceil() as i32).clamp(sx0 as i32 + 1, base.width as i32) as u32;

            let avg = average_base_block(base, sx0, sy0, sx1, sy1);

            let (px_a, _) = xf.to_phys(cx0, 0.0);
            let (px_b, _) = xf.to_phys(cx1, 0.0);
            let dx0 = (px_a.min(px_b).floor() as i32).clamp(clip_px0, clip_px1);
            let dx1 = (px_a.max(px_b).ceil() as i32).clamp(clip_px0, clip_px1);
            if dx1 <= dx0 {
                continue;
            }

            if avg[3] == 255 {
                for dy in dy0..dy1 {
                    let row_off = (dy as usize) * stride_px;
                    for dx in dx0..dx1 {
                        let idx = (row_off + dx as usize) * 4;
                        data[idx..idx + 4].copy_from_slice(&avg);
                    }
                }
            } else if avg[3] > 0 {
                for dy in dy0..dy1 {
                    let row_off = (dy as usize) * stride_px;
                    for dx in dx0..dx1 {
                        let idx = (row_off + dx as usize) * 4;
                        blend_src_over_premul(
                            &mut data[idx..idx + 4],
                            avg[0],
                            avg[1],
                            avg[2],
                            avg[3],
                        );
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct LoupeSpec {
    shape: LoupeShape,
    src_cx: f32,
    src_cy: f32,
    src_rx: f32,
    src_ry: f32,
    view_cx: f32,
    view_cy: f32,
    zoom: f32,
    accent_color: [u8; 4],
    show_badge: bool,
    is_draft: bool,
}

#[inline]
fn loupe_corner_radius_log(rx: f32, ry: f32) -> f32 {
    let min_half = rx.min(ry);
    (min_half * 0.22).clamp(8.0, 18.0).min(min_half * 0.45)
}

#[inline]
fn loupe_shape_path(
    shape: LoupeShape,
    cx: f32,
    cy: f32,
    rx: f32,
    ry: f32,
    corner_r: f32,
) -> Option<Path> {
    match shape {
        LoupeShape::Ellipse => ellipse_path(cx, cy, rx, ry),
        LoupeShape::RoundedRect => {
            rounded_rect_path(cx - rx, cy - ry, rx * 2.0, ry * 2.0, corner_r)
        }
    }
}

#[inline]
fn ray_boundary_dist(shape: LoupeShape, rx: f32, ry: f32, ux: f32, uy: f32) -> f32 {
    match shape {
        LoupeShape::Ellipse => {
            let denom = (ux / rx.max(1e-4)).hypot(uy / ry.max(1e-4));
            if denom > 1e-5 {
                1.0 / denom
            } else {
                rx.min(ry)
            }
        }
        LoupeShape::RoundedRect => {
            let tx = if ux.abs() > 1e-5 {
                rx / ux.abs()
            } else {
                f32::INFINITY
            };
            let ty = if uy.abs() > 1e-5 {
                ry / uy.abs()
            } else {
                f32::INFINITY
            };
            tx.min(ty)
        }
    }
}

fn draw_loupe(
    pixmap: &mut Pixmap,
    base: Option<&RgbaImage>,
    xf: CanvasTransform,
    spec: LoupeSpec,
    text: &mut TextEngine,
) {
    if let Some(img) = base
        && (img.width == 0 || img.height == 0)
    {
        return;
    }
    let LoupeSpec {
        shape,
        src_cx,
        src_cy,
        src_rx,
        src_ry,
        view_cx,
        view_cy,
        zoom,
        accent_color,
        show_badge,
        is_draft,
    } = spec;
    let (spx, spy) = xf.to_phys(src_cx, src_cy);
    let (vpx, vpy) = xf.to_phys(view_cx, view_cy);
    if !spx.is_finite() || !spy.is_finite() || !vpx.is_finite() || !vpy.is_finite() {
        return;
    }

    let s = xf.stroke_scale.max(0.05);
    let z = if zoom.is_finite() {
        zoom.clamp(LOUPE_ZOOM_MIN, LOUPE_ZOOM_MAX)
    } else {
        2.5
    };
    let min_src = if is_draft { 2.0 } else { LOUPE_SRC_MIN_HALF };
    let srx_log = src_rx.clamp(min_src, LOUPE_SRC_MAX_HALF);
    let sry_log = src_ry.clamp(min_src, LOUPE_SRC_MAX_HALF);
    let vx_log = (srx_log * z).min(LOUPE_VIEW_MAX_HALF);
    let vy_log = (sry_log * z).min(LOUPE_VIEW_MAX_HALF);

    let vx_phys = vx_log * s;
    let vy_phys = vy_log * s;
    let srx_phys = srx_log * s;
    let sry_phys = sry_log * s;
    let view_corner_phys = loupe_corner_radius_log(vx_log, vy_log) * s;
    let src_corner_phys = (loupe_corner_radius_log(srx_log, sry_log) * 0.65).clamp(3.0, 10.0) * s;

    let accent = if accent_color[3] > 0 {
        accent_color
    } else {
        COLOR_LIME
    };

    // Live drag-creation draft mode: keep the underlying original text/pixels 100% unobstructed,
    // showing only the crisp solid source box + soft dashed outer magnified-size preview!
    if is_draft {
        // Outer dashed preview of the magnified boundary (view_rx, view_ry).
        if let Some(view_path) =
            loupe_shape_path(shape, vpx, vpy, vx_phys, vy_phys, view_corner_phys)
        {
            let dash = StrokeDash::new(vec![(6.0 * s).max(2.5), (4.5 * s).max(2.0)], 0.0);
            let outer_halo = aa_paint([10, 12, 16, 85]);
            let halo_st = Stroke {
                width: (2.8 * s).max(1.6),
                line_cap: LineCap::Round,
                dash: dash.clone(),
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &view_path,
                &outer_halo,
                &halo_st,
                Transform::identity(),
                None,
            );

            let preview_paint = aa_paint([COLOR_IVORY[0], COLOR_IVORY[1], COLOR_IVORY[2], 190]);
            let preview_st = Stroke {
                width: (1.3 * s).max(1.0),
                line_cap: LineCap::Round,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &view_path,
                &preview_paint,
                &preview_st,
                Transform::identity(),
                None,
            );
        }

        // Inner solid frame marking the exact sampled source region (src_rx, src_ry).
        if let Some(src_path) =
            loupe_shape_path(shape, spx, spy, srx_phys, sry_phys, src_corner_phys)
        {
            let halo = aa_paint([10, 12, 16, 120]);
            let halo_st = Stroke {
                width: (3.2 * s).max(1.8),
                line_cap: LineCap::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(&src_path, &halo, &halo_st, Transform::identity(), None);

            let src_paint = aa_paint([accent[0], accent[1], accent[2], accent[3].max(230)]);
            let src_st = Stroke {
                width: (1.8 * s).max(1.1),
                line_cap: LineCap::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(&src_path, &src_paint, &src_st, Transform::identity(), None);
        }

        if show_badge && vx_log >= 22.0 && vy_log >= 16.0 {
            draw_loupe_zoom_pill(pixmap, vpx, vpy + vy_phys, z, s, accent, text);
        }
        return;
    }

    let callout = is_loupe_callout(src_cx, src_cy, view_cx, view_cy);

    // 1. In callout mode, draw dashed source focus ring/box and crisp boundary-to-boundary leader.
    if callout {
        if let Some(src_path) =
            loupe_shape_path(shape, spx, spy, srx_phys, sry_phys, src_corner_phys)
        {
            let tint_a = ((u16::from(accent[3]) * 26 + 127) / 255) as u8;
            let subtle_fill = aa_paint([accent[0], accent[1], accent[2], tint_a]);
            pixmap.fill_path(
                &src_path,
                &subtle_fill,
                FillRule::Winding,
                Transform::identity(),
                None,
            );

            let ring_a = ((u16::from(accent[3]) * 235 + 127) / 255) as u8;
            let ring_paint = aa_paint([accent[0], accent[1], accent[2], ring_a]);
            let dash = StrokeDash::new(vec![(5.0 * s).max(2.0), (3.5 * s).max(1.5)], 0.0);
            let ring_stroke = Stroke {
                width: (1.6 * s).max(1.0),
                line_cap: LineCap::Round,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &src_path,
                &ring_paint,
                &ring_stroke,
                Transform::identity(),
                None,
            );
        }

        let dx = vpx - spx;
        let dy = vpy - spy;
        let dist = dx.hypot(dy);
        if dist > 2.0 {
            let ux = dx / dist;
            let uy = dy / dist;
            let src_d = ray_boundary_dist(shape, srx_phys, sry_phys, ux, uy);
            let view_d = ray_boundary_dist(shape, vx_phys, vy_phys, ux, uy);
            if dist > src_d + view_d + 2.0 {
                let x0 = spx + ux * src_d;
                let y0 = spy + uy * src_d;
                let x1 = vpx - ux * view_d;
                let y1 = vpy - uy * view_d;
                let mut pb = PathBuilder::new();
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                if let Some(line) = pb.finish() {
                    let backing = aa_paint([10, 12, 16, 95]);
                    let backing_stroke = Stroke {
                        width: (3.4 * s).max(2.0),
                        line_cap: LineCap::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &line,
                        &backing,
                        &backing_stroke,
                        Transform::identity(),
                        None,
                    );

                    let leader_a = ((u16::from(accent[3]) * 235 + 127) / 255) as u8;
                    let leader = aa_paint([accent[0], accent[1], accent[2], leader_a]);
                    let leader_stroke = Stroke {
                        width: (2.0 * s).max(1.2),
                        line_cap: LineCap::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&line, &leader, &leader_stroke, Transform::identity(), None);
                }
            }
        }
    }

    // 2. Soft drop shadow behind the magnified lens (or lightweight wireframe preview in Live Mode).
    let Some(base) = base else {
        if let Some(view_path) =
            loupe_shape_path(shape, vpx, vpy, vx_phys, vy_phys, view_corner_phys)
        {
            let tint = aa_paint([16, 18, 22, 34]);
            pixmap.fill_path(
                &view_path,
                &tint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );

            let dash = StrokeDash::new(vec![(6.0 * s).max(2.5), (4.0 * s).max(2.0)], 0.0);
            let halo = aa_paint([10, 12, 16, 110]);
            let halo_st = Stroke {
                width: (3.0 * s).max(1.8),
                line_cap: LineCap::Round,
                dash: dash.clone(),
                ..Stroke::default()
            };
            pixmap.stroke_path(&view_path, &halo, &halo_st, Transform::identity(), None);

            let rim = aa_paint([accent[0], accent[1], accent[2], accent[3].max(225)]);
            let rim_st = Stroke {
                width: (1.8 * s).max(1.1),
                line_cap: LineCap::Round,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(&view_path, &rim, &rim_st, Transform::identity(), None);
        }
        if show_badge && vx_log >= 22.0 && vy_log >= 16.0 {
            draw_loupe_zoom_pill(pixmap, vpx, vpy + vy_phys, z, s, accent, text);
        }
        return;
    };

    for (dy, expand, alpha) in [
        (4.0 * s, 4.5 * s, 24u8),
        (2.4 * s, 2.2 * s, 40u8),
        (1.0 * s, 0.8 * s, 56u8),
    ] {
        if let Some(shadow) = loupe_shape_path(
            shape,
            vpx,
            vpy + dy,
            vx_phys + expand,
            vy_phys + expand,
            view_corner_phys + expand * 0.5,
        ) {
            let paint = aa_paint([0, 0, 0, alpha]);
            pixmap.fill_path(
                &shadow,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    // 3. Bilinear magnified pixel sampling with analytical Circle / RoundedRect SDF anti-aliasing.
    let pix_w = pixmap.width() as i32;
    let pix_h = pixmap.height() as i32;
    let x_min = ((vpx - vx_phys - 1.0).floor() as i32).clamp(0, pix_w);
    let x_max = ((vpx + vx_phys + 1.0).ceil() as i32).clamp(0, pix_w);
    let y_min = ((vpy - vy_phys - 1.0).floor() as i32).clamp(0, pix_h);
    let y_max = ((vpy + vy_phys + 1.0).ceil() as i32).clamp(0, pix_h);

    let base_sx = base.width as f32 / xf.base_logical_w;
    let base_sy = base.height as f32 / xf.base_logical_h;
    let flip_sign = if xf.flip_h { -1.0_f32 } else { 1.0_f32 };
    let inv_scale_x_zoom = flip_sign / (xf.scale_x * z);
    let inv_scale_y_zoom = 1.0 / (xf.scale_y * z);
    let rr_rad = view_corner_phys.min(vx_phys).min(vy_phys);
    let rr_bx = (vx_phys - rr_rad).max(0.0);
    let rr_by = (vy_phys - rr_rad).max(0.0);

    let data = pixmap.data_mut();
    let stride = pix_w as usize;

    for py in y_min..y_max {
        let dy = (py as f32 + 0.5) - vpy;
        let sample_ly = src_cy + dy * inv_scale_y_zoom;
        let by = sample_ly * base_sy - 0.5;
        let row_off = (py as usize) * stride;
        let qy = dy.abs() - rr_by;

        for px in x_min..x_max {
            let dx = (px as f32 + 0.5) - vpx;
            let sdf = match shape {
                LoupeShape::Ellipse => {
                    let rx = vx_phys.max(1.0);
                    let ry = vy_phys.max(1.0);
                    let d = (dx / rx).hypot(dy / ry);
                    let grad = (dx / (rx * rx)).hypot(dy / (ry * ry));
                    if grad > 1e-6 {
                        d * (d - 1.0) / grad
                    } else {
                        -rx.min(ry)
                    }
                }
                LoupeShape::RoundedRect => {
                    let qx = dx.abs() - rr_bx;
                    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rr_rad
                }
            };
            let cov = (0.5 - sdf).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }

            let sample_lx = src_cx + dx * inv_scale_x_zoom;
            let bx = sample_lx * base_sx - 0.5;
            let rgba = sample_bilinear_clamped(base, bx, by);
            let eff_a = ((f32::from(rgba[3]) * cov).round() as u32).min(255) as u8;
            if eff_a == 0 {
                continue;
            }
            let idx = (row_off + px as usize) * 4;
            blend_src_over_premul(&mut data[idx..idx + 4], rgba[0], rgba[1], rgba[2], eff_a);
        }
    }

    // 4. Subtle 1.2px ivory inner highlight + crisp 2.2px user-accent outer rim.
    if let Some(inner) = loupe_shape_path(shape, vpx, vpy, vx_phys, vy_phys, view_corner_phys) {
        let ivory = aa_paint([COLOR_IVORY[0], COLOR_IVORY[1], COLOR_IVORY[2], 220]);
        let st = Stroke {
            width: (1.2 * s).max(0.9),
            ..Stroke::default()
        };
        pixmap.stroke_path(&inner, &ivory, &st, Transform::identity(), None);
    }
    if let Some(outer) = loupe_shape_path(
        shape,
        vpx,
        vpy,
        vx_phys + 1.2 * s,
        vy_phys + 1.2 * s,
        view_corner_phys + 1.2 * s,
    ) {
        let rim = aa_paint([accent[0], accent[1], accent[2], accent[3].max(235)]);
        let st = Stroke {
            width: (2.2 * s).max(1.4),
            ..Stroke::default()
        };
        pixmap.stroke_path(&outer, &rim, &st, Transform::identity(), None);
    }

    // 5. Compact charcoal magnification pill centered at the bottom rim of the loupe.
    if show_badge && vx_log >= 22.0 && vy_log >= 16.0 {
        draw_loupe_zoom_pill(pixmap, vpx, vpy + vy_phys, z, s, accent, text);
    }
}

fn draw_loupe_zoom_pill(
    pixmap: &mut Pixmap,
    cx_phys: f32,
    cy_phys: f32,
    z: f32,
    s: f32,
    accent: [u8; 4],
    text: &mut TextEngine,
) {
    let pill_text = if (z - z.round()).abs() < 0.05 {
        format!("{}×", z.round() as u32)
    } else {
        format!("{z:.1}×")
    };
    let pill_font = 10.5_f32;
    let (tw, _) = text.measure_label(&pill_text, pill_font, true);
    let pill_w_log = (tw + 12.0).max(34.0);
    let pill_h_log = 16.5_f32;
    let pill_w_phys = pill_w_log * s;
    let pill_h_phys = pill_h_log * s;
    let pill_x_phys = cx_phys - pill_w_phys * 0.5;
    let pill_y_phys = cy_phys - pill_h_phys * 0.5;

    let accent_luma = 0.2126 * f32::from(accent[0])
        + 0.7152 * f32::from(accent[1])
        + 0.0722 * f32::from(accent[2]);
    let label_rgba = if accent_luma < 80.0 {
        (COLOR_IVORY[0], COLOR_IVORY[1], COLOR_IVORY[2], 255)
    } else {
        (accent[0], accent[1], accent[2], 255)
    };

    if let Some(pill_path) = rounded_rect_path(
        pill_x_phys,
        pill_y_phys,
        pill_w_phys,
        pill_h_phys,
        pill_h_phys * 0.5,
    ) {
        let bg = aa_paint([20, 22, 26, 236]);
        pixmap.fill_path(
            &pill_path,
            &bg,
            FillRule::Winding,
            Transform::identity(),
            None,
        );

        let border = aa_paint([label_rgba.0, label_rgba.1, label_rgba.2, 210]);
        let st = Stroke {
            width: (1.0 * s).max(0.8),
            ..Stroke::default()
        };
        pixmap.stroke_path(&pill_path, &border, &st, Transform::identity(), None);
    }

    text.draw_label_centered(
        pixmap,
        &pill_text,
        pill_x_phys / s,
        pill_y_phys / s,
        pill_w_log,
        pill_h_log,
        pill_font,
        true,
        label_rgba,
        s,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x: f32,
    y: f32,
    content: &str,
    font_family: Option<&str>,
    style: &AnnotationStyle,
    text: &mut TextEngine,
) {
    if content.is_empty() || !x.is_finite() || !y.is_finite() {
        return;
    }
    let s = xf.stroke_scale.max(0.05);
    let font_size = style.font_size.max(8.0);
    let line_height = (font_size * 1.35).max(font_size + 2.0);
    let (anchor_px, anchor_py) = xf.to_phys(x, y);
    let base_x = anchor_px / s;
    let base_y = anchor_py / s;
    let shadow_alpha = ((u16::from(style.color[3]) * 165 + 127) / 255) as u8;

    for (line_idx, line) in content.split('\n').enumerate() {
        if line.is_empty() {
            continue;
        }
        let ly = base_y + line_idx as f32 * line_height;
        // Subtle dark drop shadow ensures crisp legibility over both light and dark screenshots.
        text.draw_annotation_text(
            pixmap,
            line,
            base_x + 1.0,
            ly + 1.2,
            0.0,
            font_size,
            font_family,
            (10, 12, 16, shadow_alpha),
            s,
        );
        text.draw_annotation_text(
            pixmap,
            line,
            base_x,
            ly,
            0.0,
            font_size,
            font_family,
            (
                style.color[0],
                style.color[1],
                style.color[2],
                style.color[3],
            ),
            s,
        );
    }
}

fn measure_text_annotation_bbox(
    x: f32,
    y: f32,
    content: &str,
    font_size: f32,
    font_family: Option<&str>,
    text: &mut TextEngine,
) -> (f32, f32, f32, f32) {
    let size = font_size.max(8.0);
    let line_height = (size * 1.35).max(size + 2.0);
    let mut line_count = 0usize;
    let mut max_w = 0.0_f32;
    for line in content.split('\n') {
        line_count += 1;
        if !line.is_empty() {
            let (lw, _) = text.measure_annotation_text(line, size, font_family);
            max_w = max_w.max(lw);
        }
    }
    let w = max_w.max(size * 1.5);
    let h = (line_count.max(1) as f32) * line_height;
    (x, y, w, h)
}

fn render_selection_overlay(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    item: &Annotation,
    text: &mut TextEngine,
) {
    let s = xf.stroke_scale.max(0.05);
    let lime_paint = aa_paint([COLOR_LIME[0], COLOR_LIME[1], COLOR_LIME[2], 240]);
    let dash = StrokeDash::new(vec![(5.5 * s).max(2.0), (3.5 * s).max(1.5)], 0.0);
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
        let subtle_paint = aa_paint([COLOR_LIME[0], COLOR_LIME[1], COLOR_LIME[2], 165]);
        let subtle_dash = StrokeDash::new(vec![(5.5 * s).max(2.0), (4.0 * s).max(1.5)], 0.0);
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
                &subtle_paint,
                &subtle_stroke,
                Transform::identity(),
                None,
            );
        }

        // Prominent lime-rimmed white resize handle at the bottom-right rim.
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
        pixmap.stroke_path(&path, &lime_paint, &dashed, Transform::identity(), None);
    }

    for (cx, cy) in [(x0, y0), (x0 + w, y0), (x0, y0 + h), (x0 + w, y0 + h)] {
        draw_handle_dot(pixmap, cx, cy, 3.3 * s, s);
    }
}

fn draw_handle_dot(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, s: f32) {
    if let Some(dot) = PathBuilder::from_circle(cx, cy, r.max(2.0)) {
        let fill = aa_paint(COLOR_IVORY);
        pixmap.fill_path(&dot, &fill, FillRule::Winding, Transform::identity(), None);
        let stroke_paint = aa_paint(COLOR_LIME);
        let st = Stroke {
            width: (1.3 * s).max(1.0),
            ..Stroke::default()
        };
        pixmap.stroke_path(&dot, &stroke_paint, &st, Transform::identity(), None);
    }
}

// ── Geometry & Pixel Helpers ─────────────────────────────────────────────────

#[inline]
fn sanitize_positive(v: f32) -> Option<f32> {
    (v.is_finite() && v > 0.001).then_some(v)
}

#[inline]
fn aa_paint(rgba: [u8; 4]) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    paint
}

#[inline]
fn contrast_text_color(bg: [u8; 4]) -> (u8, u8, u8, u8) {
    let luma = 0.2126 * f32::from(bg[0]) + 0.7152 * f32::from(bg[1]) + 0.0722 * f32::from(bg[2]);
    if luma > 155.0 {
        (20, 22, 26, 255)
    } else {
        (255, 255, 255, 255)
    }
}

const CIRCLE_BEZIER_KAPPA: f32 = 0.552_284_8;

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return None;
    }
    let r = r.clamp(0.0, (w * 0.5).min(h * 0.5));
    if r <= 0.01 {
        return Rect::from_xywh(x, y, w, h).map(PathBuilder::from_rect);
    }
    let c = r * CIRCLE_BEZIER_KAPPA;
    let x1 = x + w;
    let y1 = y + h;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x1 - r, y);
    pb.cubic_to(x1 - r + c, y, x1, y + r - c, x1, y + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + c, x1 - r + c, y1, x1 - r, y1);
    pb.line_to(x + r, y1);
    pb.cubic_to(x + r - c, y1, x, y1 - r + c, x, y1 - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - c, x + r - c, y, x + r, y);
    pb.close();
    pb.finish()
}

fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> Option<Path> {
    if !cx.is_finite() || !cy.is_finite() || rx <= 0.0 || ry <= 0.0 {
        return None;
    }
    let kx = rx * CIRCLE_BEZIER_KAPPA;
    let ky = ry * CIRCLE_BEZIER_KAPPA;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - ry);
    pb.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    pb.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    pb.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    pb.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    pb.close();
    pb.finish()
}

fn average_base_block(base: &RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32) -> [u8; 4] {
    let w = base.width as usize;
    let mut sum_r: u64 = 0;
    let mut sum_g: u64 = 0;
    let mut sum_b: u64 = 0;
    let mut sum_a: u64 = 0;
    let mut count: u64 = 0;

    for y in y0 as usize..y1 as usize {
        let row = y * w;
        for x in x0 as usize..x1 as usize {
            let idx = (row + x) * 4;
            if let Some(px) = base.pixels.get(idx..idx + 4) {
                sum_r += u64::from(px[0]);
                sum_g += u64::from(px[1]);
                sum_b += u64::from(px[2]);
                sum_a += u64::from(px[3]);
                count += 1;
            }
        }
    }

    if count == 0 {
        return [0, 0, 0, 0];
    }
    let half = count / 2;
    [
        ((sum_r + half) / count) as u8,
        ((sum_g + half) / count) as u8,
        ((sum_b + half) / count) as u8,
        ((sum_a + half) / count) as u8,
    ]
}

#[inline]
fn sample_bilinear_clamped(base: &RgbaImage, fx: f32, fy: f32) -> [u8; 4] {
    let max_x = base.width.saturating_sub(1) as i32;
    let max_y = base.height.saturating_sub(1) as i32;

    let x0_raw = fx.floor() as i32;
    let y0_raw = fy.floor() as i32;
    let tx = (fx - x0_raw as f32).clamp(0.0, 1.0);
    let ty = (fy - y0_raw as f32).clamp(0.0, 1.0);

    let x0 = x0_raw.clamp(0, max_x) as u32;
    let x1 = (x0_raw + 1).clamp(0, max_x) as u32;
    let y0 = y0_raw.clamp(0, max_y) as u32;
    let y1 = (y0_raw + 1).clamp(0, max_y) as u32;

    let p00 = base.pixel_at(x0, y0).unwrap_or([0, 0, 0, 0]);
    let p10 = base.pixel_at(x1, y0).unwrap_or(p00);
    let p01 = base.pixel_at(x0, y1).unwrap_or(p00);
    let p11 = base.pixel_at(x1, y1).unwrap_or(p00);

    let w00 = (1.0 - tx) * (1.0 - ty);
    let w10 = tx * (1.0 - ty);
    let w01 = (1.0 - tx) * ty;
    let w11 = tx * ty;

    let mut out = [0u8; 4];
    for c in 0..4 {
        let v = f32::from(p00[c]) * w00
            + f32::from(p10[c]) * w10
            + f32::from(p01[c]) * w01
            + f32::from(p11[c]) * w11;
        out[c] = v.round().clamp(0.0, 255.0) as u8;
    }
    out
}

#[inline]
fn blend_src_over_premul(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: u8) {
    let a = u32::from(sa);
    let inv_a = 255 - a;

    let sr_p = (u32::from(sr) * a + 127) / 255;
    let sg_p = (u32::from(sg) * a + 127) / 255;
    let sb_p = (u32::from(sb) * a + 127) / 255;

    dst[0] = (sr_p + (u32::from(dst[0]) * inv_a + 127) / 255).min(255) as u8;
    dst[1] = (sg_p + (u32::from(dst[1]) * inv_a + 127) / 255).min(255) as u8;
    dst[2] = (sb_p + (u32::from(dst[2]) * inv_a + 127) / 255).min(255) as u8;
    dst[3] = (a + (u32::from(dst[3]) * inv_a + 127) / 255).min(255) as u8;
}

fn straight_rgba_to_premul_pixmap(base: &RgbaImage) -> Option<Pixmap> {
    let mut pixmap = Pixmap::new(base.width, base.height)?;
    let dst = pixmap.data_mut();
    let (src_chunks, _) = base.pixels.as_chunks::<4>();
    let (dst_chunks, _) = dst.as_chunks_mut::<4>();
    for (s, d) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        let a = s[3];
        if a == 255 {
            *d = *s;
        } else if a == 0 {
            *d = [0, 0, 0, 0];
        } else {
            let a_u32 = u32::from(a);
            d[0] = ((u32::from(s[0]) * a_u32 + 127) / 255) as u8;
            d[1] = ((u32::from(s[1]) * a_u32 + 127) / 255) as u8;
            d[2] = ((u32::from(s[2]) * a_u32 + 127) / 255) as u8;
            d[3] = a;
        }
    }
    Some(pixmap)
}

fn premul_pixmap_to_straight_rgba(pixmap: &Pixmap) -> RgbaImage {
    let src = pixmap.data();
    let mut out = vec![0u8; src.len()];
    let (src_chunks, _) = src.as_chunks::<4>();
    let (dst_chunks, _) = out.as_chunks_mut::<4>();
    for (s, d) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        let a = s[3];
        if a == 0 {
            *d = [0, 0, 0, 0];
        } else if a == 255 {
            *d = *s;
        } else {
            let a_u32 = u32::from(a);
            let half = a_u32 / 2;
            d[0] = ((u32::from(s[0]) * 255 + half) / a_u32).min(255) as u8;
            d[1] = ((u32::from(s[1]) * 255 + half) / a_u32).min(255) as u8;
            d[2] = ((u32::from(s[2]) * 255 + half) / a_u32).min(255) as u8;
            d[3] = a;
        }
    }
    RgbaImage {
        width: pixmap.width(),
        height: pixmap.height(),
        pixels: out,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotate::{COLOR_AMBER, COLOR_CYAN, COLOR_RED, StrokePreset};

    fn make_checker_image(w: u32, h: u32) -> RgbaImage {
        let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 4);
        for y in 0..h {
            for x in 0..w {
                let dark = (x + y) % 2 == 0;
                if dark {
                    pixels.extend_from_slice(&[20, 24, 30, 255]);
                } else {
                    pixels.extend_from_slice(&[220, 224, 230, 255]);
                }
            }
        }
        RgbaImage::new(w, h, pixels).unwrap()
    }

    #[test]
    fn empty_doc_returns_exact_clone() {
        let base = make_checker_image(64, 48);
        let doc = AnnotationDoc::new();
        let mut text = TextEngine::new();
        let out = render_onto_rgba(&base, 64.0, 48.0, &doc, &mut text);
        assert_eq!(out, base);
    }

    #[test]
    fn mosaic_averages_checkerboard_region() {
        let base = make_checker_image(80, 80);
        let mut doc = AnnotationDoc::new();
        doc.add(
            AnnotationStyle::default(),
            AnnotationKind::Mosaic {
                x: 16.0,
                y: 16.0,
                w: 32.0,
                h: 32.0,
                block_size: 8,
            },
        );
        let mut text = TextEngine::new();
        let out = render_onto_rgba(&base, 80.0, 80.0, &doc, &mut text);

        // Inside mosaic block, 1px black/white checkerboard averages to ~120 gray.
        let inside = out.pixel_at(24, 24).unwrap();
        assert!((110..=130).contains(&inside[0]), "got {inside:?}");
        assert!((114..=134).contains(&inside[1]), "got {inside:?}");
        assert!((120..=140).contains(&inside[2]), "got {inside:?}");

        // Outside mosaic block remains untouched.
        assert_eq!(out.pixel_at(2, 2), base.pixel_at(2, 2));
        assert_eq!(out.pixel_at(3, 2), base.pixel_at(3, 2));
    }

    #[test]
    fn callout_loupe_magnifies_source_color_into_target_disc() {
        // Dark base with a bright solid magenta patch at (20..40, 20..40).
        let w = 200u32;
        let h = 160u32;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if (20..40).contains(&x) && (20..40).contains(&y) {
                    pixels[idx..idx + 4].copy_from_slice(&[240, 20, 200, 255]);
                } else {
                    pixels[idx..idx + 4].copy_from_slice(&[18, 20, 24, 255]);
                }
            }
        }
        let base = RgbaImage::new(w, h, pixels).unwrap();

        let mut doc = AnnotationDoc::new();
        doc.add(
            AnnotationStyle::default(),
            AnnotationKind::Loupe {
                shape: LoupeShape::Ellipse,
                src_cx: 30.0,
                src_cy: 30.0,
                src_rx: 14.0,
                src_ry: 14.0,
                view_cx: 135.0,
                view_cy: 95.0,
                zoom: 2.5,
            },
        );
        let mut text = TextEngine::new();
        let out = render_onto_rgba(&base, w as f32, h as f32, &doc, &mut text);

        // Center of the callout view disc should display the magnified magenta source patch.
        let projected = out.pixel_at(135, 95).unwrap();
        assert!(
            projected[0] > 210 && projected[1] < 45 && projected[2] > 180,
            "got {projected:?}"
        );
    }

    #[test]
    fn render_all_nine_primitives_and_out_of_bounds_safe() {
        // HiDPI 2x physical base (400x300) over logical 200x150.
        let base = make_checker_image(400, 300);
        let mut doc = AnnotationDoc::new();
        let style = AnnotationStyle::default();

        doc.add(
            style.clone().with_color(COLOR_RED),
            AnnotationKind::Rect {
                x: 8.0,
                y: 8.0,
                w: 40.0,
                h: 30.0,
            },
        );
        doc.add(
            style.clone().with_color(COLOR_CYAN),
            AnnotationKind::Ellipse {
                x: 60.0,
                y: 8.0,
                w: 42.0,
                h: 30.0,
            },
        );
        doc.add(
            style.clone().with_color(COLOR_LIME),
            AnnotationKind::Arrow {
                x0: 110.0,
                y0: 14.0,
                x1: 180.0,
                y1: 38.0,
            },
        );
        doc.add(
            style.clone().with_color(COLOR_AMBER),
            AnnotationKind::Freehand {
                points: vec![(10.0, 60.0), (28.0, 74.0), (50.0, 58.0)],
            },
        );
        doc.add(
            style.clone().with_color(COLOR_AMBER),
            AnnotationKind::Highlighter {
                points: vec![(60.0, 65.0), (115.0, 65.0)],
            },
        );
        doc.add(
            style
                .clone()
                .with_color(COLOR_LIME)
                .with_preset(StrokePreset::Small),
            AnnotationKind::StepBadge {
                cx: 150.0,
                cy: 68.0,
                number: 1,
            },
        );
        doc.add(
            style.clone(),
            AnnotationKind::Mosaic {
                x: 10.0,
                y: 95.0,
                w: 36.0,
                h: 30.0,
                block_size: 10,
            },
        );
        doc.add(
            style.clone(),
            AnnotationKind::loupe_in_place(90.0, 110.0, 24.0, 2.5),
        );
        doc.add(
            style.clone().with_color(COLOR_IVORY),
            AnnotationKind::Text {
                x: 125.0,
                y: 100.0,
                content: "Line 1\n第二行".into(),
                font_family: None,
            },
        );
        // Intentionally out-of-bounds shapes must not panic.
        doc.add(
            style.clone(),
            AnnotationKind::Mosaic {
                x: -50.0,
                y: -50.0,
                w: 600.0,
                h: 20.0,
                block_size: 12,
            },
        );
        doc.add(
            style.clone(),
            AnnotationKind::Loupe {
                shape: LoupeShape::RoundedRect,
                src_cx: -40.0,
                src_cy: 500.0,
                src_rx: 12.0,
                src_ry: 8.0,
                view_cx: 260.0,
                view_cy: -20.0,
                zoom: 4.0,
            },
        );

        let mut text = TextEngine::new();
        let exported = render_onto_rgba(&base, 200.0, 150.0, &doc, &mut text);
        assert_eq!(exported.width, base.width);
        assert_eq!(exported.height, base.height);
        assert_ne!(exported.pixels, base.pixels);

        // Also test interactive preview rendering with flip_h, draft, and selection overlay.
        let mut preview = Pixmap::new(300, 240).unwrap();
        let vp = PreviewViewport {
            dst_x: 12.0,
            dst_y: 10.0,
            base_logical_w: 200.0,
            base_logical_h: 150.0,
            zoom: 0.9,
            scale: 1.5,
            flip_h: true,
        };
        let draft = Annotation {
            id: 999,
            style,
            kind: AnnotationKind::Arrow {
                x0: 15.0,
                y0: 15.0,
                x1: 80.0,
                y1: 90.0,
            },
        };
        render_doc_on_pixmap(
            &mut preview,
            &base,
            &vp,
            &doc,
            Some(&draft),
            Some(7),
            &mut text,
        );
        assert!(preview.data().iter().any(|&b| b != 0));
    }

    #[test]
    fn contrast_text_switches_between_dark_and_light() {
        assert_eq!(contrast_text_color(COLOR_LIME), (20, 22, 26, 255));
        assert_eq!(contrast_text_color(COLOR_AMBER), (20, 22, 26, 255));
        assert_eq!(contrast_text_color(COLOR_IVORY), (20, 22, 26, 255));
        assert_eq!(contrast_text_color(COLOR_RED), (255, 255, 255, 255));
    }

    #[test]
    fn independent_stroke_and_fill_render_distinctly() {
        let base = RgbaImage::new(120, 60, [20, 24, 30, 255].repeat(120 * 60)).unwrap();
        let mut doc = AnnotationDoc::new();
        let s = AnnotationStyle::default().with_color(COLOR_RED);

        // 1. Hollow outline only (fill alpha = 0).
        doc.add(
            s.clone(),
            AnnotationKind::Rect {
                x: 5.0,
                y: 10.0,
                w: 30.0,
                h: 30.0,
            },
        );
        // 2. Translucent cyan fill + red outline.
        doc.add(
            s.clone().with_fill_color([56, 189, 248, 80]),
            AnnotationKind::Rect {
                x: 45.0,
                y: 10.0,
                w: 30.0,
                h: 30.0,
            },
        );
        // 3. Borderless solid lime ellipse (stroke_width = 0.0, opaque fill).
        doc.add(
            s.with_stroke_width(0.0).with_fill_color(COLOR_LIME),
            AnnotationKind::Ellipse {
                x: 85.0,
                y: 10.0,
                w: 30.0,
                h: 30.0,
            },
        );

        let mut text = TextEngine::new();
        let out = render_onto_rgba(&base, 120.0, 60.0, &doc, &mut text);

        // Hollow rect interior untouched.
        assert_eq!(out.pixel_at(20, 25), Some([20, 24, 30, 255]));
        // Translucent cyan fill blended cleanly over dark background; top border is red.
        let trans = out.pixel_at(60, 25).unwrap();
        assert!(trans[2] > 75 && trans[0] < 60, "got {trans:?}");
        let border = out.pixel_at(60, 10).unwrap();
        assert!(border[0] > 200, "expected red stroke, got {border:?}");
        // Borderless solid lime ellipse filled cleanly with no red stroke on rim.
        assert_eq!(out.pixel_at(100, 25), Some(COLOR_LIME));
    }

    #[test]
    fn rounded_rect_callout_loupe_magnifies_large_dimensions() {
        let w = 600u32;
        let h = 400u32;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if (80..140).contains(&x) && (80..120).contains(&y) {
                    pixels[idx..idx + 4].copy_from_slice(&[56, 189, 248, 255]);
                } else {
                    pixels[idx..idx + 4].copy_from_slice(&[18, 20, 24, 255]);
                }
            }
        }
        let base = RgbaImage::new(w, h, pixels).unwrap();
        let mut doc = AnnotationDoc::new();
        // Source (104, 56) at 2.5x -> view (260, 140) = 520x280 magnified lens.
        doc.add(
            AnnotationStyle::default().with_loupe_shape(LoupeShape::RoundedRect),
            AnnotationKind::Loupe {
                shape: LoupeShape::RoundedRect,
                src_cx: 110.0,
                src_cy: 100.0,
                src_rx: 104.0,
                src_ry: 56.0,
                view_cx: 330.0,
                view_cy: 210.0,
                zoom: 2.5,
            },
        );
        let mut text = TextEngine::new();
        let out = render_onto_rgba(&base, w as f32, h as f32, &doc, &mut text);
        let center = out.pixel_at(330, 210).unwrap();
        assert!(center[2] > 220 && center[1] > 160, "got {center:?}");
    }

    #[test]
    fn loupe_draft_keeps_center_unobstructed_and_ellipse_supports_non_square_aspect() {
        let w = 240u32;
        let h = 160u32;
        let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) as usize) * 4;
                if (116..=124).contains(&x) && (76..=84).contains(&y) {
                    pixels[idx..idx + 4].copy_from_slice(&[20, 240, 80, 255]);
                } else {
                    pixels[idx..idx + 4].copy_from_slice(&[18, 30, 80, 255]);
                }
            }
        }
        let base = RgbaImage::new(w, h, pixels).unwrap();
        let mut text = TextEngine::new();

        // 1. Live draft Loupe: center pixels of preview pixmap remain transparent (unobstructed)!
        let draft = Annotation {
            id: 0,
            style: AnnotationStyle::default().with_loupe_shape(LoupeShape::Ellipse),
            kind: AnnotationKind::loupe_in_place_shaped(
                LoupeShape::Ellipse,
                120.0,
                80.0,
                40.0,
                16.0,
                2.5,
            ),
        };
        let mut draft_pix = Pixmap::new(w, h).unwrap();
        let vp = PreviewViewport {
            dst_x: 0.0,
            dst_y: 0.0,
            base_logical_w: w as f32,
            base_logical_h: h as f32,
            zoom: 1.0,
            scale: 1.0,
            flip_h: false,
        };
        let empty = AnnotationDoc::new();
        render_doc_on_pixmap(
            &mut draft_pix,
            &base,
            &vp,
            &empty,
            Some(&draft),
            None,
            &mut text,
        );
        let center_idx = ((80 * w + 120) as usize) * 4;
        assert_eq!(draft_pix.data()[center_idx + 3], 0);
        assert!(draft_pix.data().iter().any(|&b| b != 0));

        // 2. Committed free-aspect Ellipse Loupe (rx=40, ry=16 at 2x -> view rx=80, ry=32):
        let mut doc = AnnotationDoc::new();
        doc.add(
            AnnotationStyle::default().with_loupe_shape(LoupeShape::Ellipse),
            AnnotationKind::Loupe {
                shape: LoupeShape::Ellipse,
                src_cx: 120.0,
                src_cy: 80.0,
                src_rx: 40.0,
                src_ry: 16.0,
                view_cx: 120.0,
                view_cy: 80.0,
                zoom: 2.0,
            },
        );
        let committed = render_onto_rgba(&base, w as f32, h as f32, &doc, &mut text);
        let c = committed.pixel_at(120, 80).unwrap();
        assert!(c[1] > 200, "expected magnified green at center, got {c:?}");
        assert_eq!(committed.pixel_at(120, 135), Some([18, 30, 80, 255]));
    }

    #[test]
    fn line_renders_cleanly_and_loupe_badge_can_be_hidden() {
        let base = RgbaImage::new(200, 160, [20, 24, 30, 255].repeat(200 * 160)).unwrap();
        let mut text = TextEngine::new();

        // 1. Line primitive draws red pixels along its segment and leaves off-segment untouched.
        let mut line_doc = AnnotationDoc::new();
        line_doc.add(
            AnnotationStyle::default()
                .with_color(COLOR_RED)
                .with_stroke_width(4.0),
            AnnotationKind::Line {
                x0: 20.0,
                y0: 40.0,
                x1: 120.0,
                y1: 40.0,
            },
        );
        let line_out = render_onto_rgba(&base, 200.0, 160.0, &line_doc, &mut text);
        assert_eq!(line_out.pixel_at(70, 40), Some(COLOR_RED));
        assert_eq!(line_out.pixel_at(70, 80), Some([20, 24, 30, 255]));

        // 2. Loupe with loupe_show_badge = false omits the bottom magnification pill.
        let mut make_loupe = |show_badge: bool| {
            let mut d = AnnotationDoc::new();
            d.add(
                AnnotationStyle::default()
                    .with_loupe_shape(LoupeShape::RoundedRect)
                    .with_loupe_show_badge(show_badge),
                AnnotationKind::loupe_in_place_shaped(
                    LoupeShape::RoundedRect,
                    100.0,
                    70.0,
                    30.0,
                    20.0,
                    2.0,
                ),
            );
            render_onto_rgba(&base, 200.0, 160.0, &d, &mut text)
        };
        let with_badge = make_loupe(true);
        let without_badge = make_loupe(false);
        assert_ne!(with_badge.pixels, without_badge.pixels);
        let p_with = with_badge.pixel_at(100, 116).unwrap();
        let p_without = without_badge.pixel_at(100, 116).unwrap();
        assert_ne!(p_with, p_without);
    }

    #[test]
    fn text_annotation_renders_with_per_item_font_family_and_selection_box() {
        let base = RgbaImage::new(260, 100, [18, 20, 24, 255].repeat(260 * 100)).unwrap();
        let mut text = TextEngine::new();
        let chosen = text.system_font_families().first().cloned();

        let mut doc = AnnotationDoc::new();
        let style = AnnotationStyle::default()
            .with_color(COLOR_IVORY)
            .with_font_family(chosen.clone());
        doc.add(
            style,
            AnnotationKind::Text {
                x: 16.0,
                y: 20.0,
                content: "Scene 字体测试".to_owned(),
                font_family: chosen,
            },
        );

        let exported = render_onto_rgba(&base, 260.0, 100.0, &doc, &mut text);
        assert_ne!(exported.pixels, base.pixels);

        let mut preview = Pixmap::new(260, 100).unwrap();
        let vp = PreviewViewport {
            dst_x: 0.0,
            dst_y: 0.0,
            base_logical_w: 260.0,
            base_logical_h: 100.0,
            zoom: 1.0,
            scale: 1.0,
            flip_h: false,
        };
        render_doc_on_pixmap(&mut preview, &base, &vp, &doc, None, Some(0), &mut text);
        assert!(preview.data().iter().any(|&b| b != 0));
    }

    #[test]
    fn live_mode_wireframe_renders_mosaic_and_loupe_without_base_image() {
        let mut text = TextEngine::new();
        let mut doc = AnnotationDoc::new();
        let style = AnnotationStyle::default();
        doc.add(
            style.clone(),
            AnnotationKind::Mosaic {
                x: 20.0,
                y: 20.0,
                w: 80.0,
                h: 60.0,
                block_size: 12,
            },
        );
        doc.add(
            style.clone(),
            AnnotationKind::Loupe {
                shape: LoupeShape::Ellipse,
                src_cx: 150.0,
                src_cy: 60.0,
                src_rx: 20.0,
                src_ry: 20.0,
                view_cx: 230.0,
                view_cy: 110.0,
                zoom: 2.5,
            },
        );
        doc.add(
            style,
            AnnotationKind::Arrow {
                x0: 10.0,
                y0: 150.0,
                x1: 90.0,
                y1: 150.0,
            },
        );

        let mut pix = Pixmap::new(320, 200).unwrap();
        let vp = PreviewViewport {
            dst_x: 0.0,
            dst_y: 0.0,
            base_logical_w: 320.0,
            base_logical_h: 200.0,
            zoom: 1.0,
            scale: 1.0,
            flip_h: false,
        };
        render_doc_on_pixmap_opt_base(&mut pix, None, &vp, &doc, None, None, &mut text);

        // Mosaic region interior has subtle non-opaque wireframe tint (never opaque stale pixels).
        let mosaic_center = pix.pixel(60, 50).unwrap();
        assert!(
            mosaic_center.alpha() > 0 && mosaic_center.alpha() < 120,
            "expected translucent wireframe tint in mosaic live preview, got {mosaic_center:?}"
        );
        // Loupe view interior has subtle non-opaque wireframe tint.
        let loupe_center = pix.pixel(230, 110).unwrap();
        assert!(
            loupe_center.alpha() > 0 && loupe_center.alpha() < 120,
            "expected translucent wireframe tint in loupe live preview, got {loupe_center:?}"
        );
        // Vector arrow still renders at full opacity.
        let arrow_mid = pix.pixel(40, 150).unwrap();
        assert_eq!(arrow_mid.alpha(), 255);
    }
}
