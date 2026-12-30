//! Basic vector primitive rasterizers (rect, ellipse, line, arrow, freehand, highlighter, badge, text).

use tiny_skia::{FillRule, LineCap, LineJoin, Mask, PathBuilder, Pixmap, Stroke, Transform};

use crate::annotate::{AnnotationStyle, COLOR_IVORY, highlighter_stroke_width, step_badge_radius};
use crate::text::TextEngine;

use super::CanvasTransform;
use super::pixel::{aa_paint, ellipse_path, rounded_rect_path};

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_rect(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    style: &AnnotationStyle,
    clip_mask: Option<&Mask>,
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
            clip_mask,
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
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), clip_mask);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_ellipse(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    style: &AnnotationStyle,
    clip_mask: Option<&Mask>,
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
            clip_mask,
        );
    }
    if has_stroke {
        let sw = (style.stroke_width * xf.stroke_scale).max(1.0);
        let paint = aa_paint(style.color);
        let stroke = Stroke {
            width: sw,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), clip_mask);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_line(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    style: &AnnotationStyle,
    clip_mask: Option<&Mask>,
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
            pixmap.fill_path(
                &dot,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                clip_mask,
            );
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
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), clip_mask);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_arrow(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    style: &AnnotationStyle,
    clip_mask: Option<&Mask>,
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
            pixmap.fill_path(
                &dot,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                clip_mask,
            );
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
            pixmap.stroke_path(&shaft, &paint, &stroke, Transform::identity(), clip_mask);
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
            clip_mask,
        );
    }
}

pub(super) fn draw_freehand(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    points: &[(f32, f32)],
    style: &AnnotationStyle,
    highlighter: bool,
    clip_mask: Option<&Mask>,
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
            pixmap.fill_path(
                &dot,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                clip_mask,
            );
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
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), clip_mask);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_step_badge(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    cx: f32,
    cy: f32,
    number: u32,
    style: &AnnotationStyle,
    clip_mask: Option<&Mask>,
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
                clip_mask,
            );
        }
    }

    // 2. Filled badge disc.
    if let Some(disc) = PathBuilder::from_circle(pcx, pcy, r_phys) {
        let fill = aa_paint(style.color);
        pixmap.fill_path(
            &disc,
            &fill,
            FillRule::Winding,
            Transform::identity(),
            clip_mask,
        );

        // 3. Crisp 1.8px ivory outer ring.
        let ring_paint = aa_paint(COLOR_IVORY);
        let stroke = Stroke {
            width: (1.8 * s).max(1.0),
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &disc,
            &ring_paint,
            &stroke,
            Transform::identity(),
            clip_mask,
        );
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
    text.draw_label_centered_masked(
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
        clip_mask,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_text(
    pixmap: &mut Pixmap,
    xf: &CanvasTransform,
    x: f32,
    y: f32,
    content: &str,
    font_family: Option<&str>,
    style: &AnnotationStyle,
    clip_mask: Option<&Mask>,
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
        text.draw_annotation_text_masked(
            pixmap,
            line,
            base_x + 1.0,
            ly + 1.2,
            0.0,
            font_size,
            font_family,
            (10, 12, 16, shadow_alpha),
            s,
            clip_mask,
        );
        text.draw_annotation_text_masked(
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
            clip_mask,
        );
    }
}

pub(super) fn measure_text_annotation_bbox(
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

#[inline]
pub(super) fn contrast_text_color(bg: [u8; 4]) -> (u8, u8, u8, u8) {
    let luma = 0.2126 * f32::from(bg[0]) + 0.7152 * f32::from(bg[1]) + 0.0722 * f32::from(bg[2]);
    if luma > 155.0 {
        (20, 22, 26, 255)
    } else {
        (255, 255, 255, 255)
    }
}
