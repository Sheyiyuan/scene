//! SkyPath Apple Modern Dark visual rendering engine built on `tiny-skia`.
//!
//! Provides exact palette constants matching `skypath-ui/src/style.css`, crisp fractional-scale
//! vector UI primitives, high-performance RGBA8 image blitting (bilinear / nearest / flip /
//! alpha / rounded-corner clip), `wl_shm::Format::Argb8888` pixel conversion, and the 8x pixel
//! magnifier card.

use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, StrokeDash,
    Transform,
};

use crate::text::TextEngine;

// ── SkyPath Apple Modern Dark Palette ────────────────────────────────────────

/// Floating capsule / floating card dark translucent surface (`rgba(28, 28, 31, 0.90)`).
pub const CAPSULE_BG: (u8, u8, u8, u8) = (28, 28, 31, 230);
/// Active / hovered capsule dark translucent surface (`rgba(30, 30, 34, 0.94)`).
pub const CAPSULE_BG_ACTIVE: (u8, u8, u8, u8) = (30, 30, 34, 240);
/// Subtle 1px capsule hairline border (`rgba(255, 255, 255, 0.14)`).
pub const CAPSULE_BORDER: (u8, u8, u8, u8) = (255, 255, 255, 36);
/// Active capsule hairline border (`rgba(255, 255, 255, 0.24)`).
pub const CAPSULE_BORDER_ACTIVE: (u8, u8, u8, u8) = (255, 255, 255, 61);
/// Top 1px specular glass highlight rim (`rgba(255, 255, 255, 0.11)`).
pub const CAPSULE_SPECULAR_TOP: (u8, u8, u8, u8) = (255, 255, 255, 28);

/// Scene fluorescent lime accent (`#c8f526`).
pub const ACCENT_LIME: (u8, u8, u8, u8) = (200, 245, 38, 255);
/// Primary theme accent alias (`ACCENT_LIME`).
pub const ACCENT: (u8, u8, u8, u8) = ACCENT_LIME;
/// High-contrast dark charcoal foreground (`#14161a`) for icons/text on solid `ACCENT_LIME`.
pub const ON_ACCENT: (u8, u8, u8, u8) = (20, 22, 26, 255);
/// Apple System Green (`#30d158`).
pub const STATUS_GREEN: (u8, u8, u8, u8) = (48, 209, 88, 255);
/// Apple System Yellow (`#ffd60a`).
pub const STATUS_YELLOW: (u8, u8, u8, u8) = (255, 214, 10, 255);
/// Apple System Red (`#ff453a`).
pub const STATUS_RED: (u8, u8, u8, u8) = (255, 69, 58, 255);

/// Screen capture dim mask outside the active selection (`rgba(0, 0, 0, 0.46)`).
pub const DIM_OVERLAY: (u8, u8, u8, u8) = (0, 0, 0, 118);

/// Primary crisp light text (`#f8fafc`).
pub const TEXT_PRIMARY: (u8, u8, u8, u8) = (248, 250, 252, 255);
/// Secondary muted slate text (`#94a3b8`).
pub const TEXT_SECONDARY: (u8, u8, u8, u8) = (148, 163, 184, 255);

/// Standard logical width of [`draw_magnifier_card`].
pub const MAGNIFIER_CARD_W: f32 = 148.0;
/// Standard logical height of [`draw_magnifier_card`].
pub const MAGNIFIER_CARD_H: f32 = 168.0;

/// Crisp geometric vector icon set used across toolbar pills and pin controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconKind {
    Pin,
    Save,
    CopyCheck,
    Cancel,
    Close,
    Ghost,
    FlipH,
    ResetZoom,
    Delay,
    Select,
    Rect,
    Ellipse,
    Line,
    Arrow,
    Pen,
    Highlighter,
    StepBadge,
    Mosaic,
    Loupe,
    Text,
    Undo,
    Redo,
    Annotate,
    Link,
    Unlink,
    Eyedropper,
}

#[inline]
fn aa_paint(rgba: (u8, u8, u8, u8)) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
    paint
}

#[inline]
fn safe_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.01 {
        scale
    } else {
        1.0
    }
}

/// Build a rounded-rectangle vector [`Path`] in logical coordinates.
///
/// Returns `None` when `w <= 0.0`, `h <= 0.0`, or any coordinate is non-finite.
pub fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return None;
    }

    let r = if r.is_finite() {
        r.clamp(0.0, (w * 0.5).min(h * 0.5))
    } else {
        0.0
    };

    let x0 = x;
    let y0 = y;
    let x1 = x + w;
    let y1 = y + h;

    if r <= 0.001 {
        return Rect::from_xywh(x0, y0, w, h).map(PathBuilder::from_rect);
    }

    // Cubic Bezier approximation constant for 90-degree circular arcs.
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x0 + r, y0);
    pb.line_to(x1 - r, y0);
    pb.cubic_to(x1 - r + k, y0, x1, y0 + r - k, x1, y0 + r);
    pb.line_to(x1, y1 - r);
    pb.cubic_to(x1, y1 - r + k, x1 - r + k, y1, x1 - r, y1);
    pb.line_to(x0 + r, y1);
    pb.cubic_to(x0 + r - k, y1, x0, y1 - r + k, x0, y1 - r);
    pb.line_to(x0, y0 + r);
    pb.cubic_to(x0, y0 + r - k, x0 + r - k, y0, x0 + r, y0);
    pb.close();
    pb.finish()
}

/// Draw a multi-layer soft ambient + key drop shadow underneath a rounded rectangle.
pub fn draw_soft_shadow(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, scale: f32) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);

    // 7 concentric soft layers approximating macOS Spotlight elevation shadow.
    const LAYERS: [(f32, f32, u8); 7] = [
        (14.0, 6.0, 7),
        (11.0, 4.8, 10),
        (8.2, 3.6, 14),
        (5.8, 2.5, 19),
        (3.8, 1.7, 24),
        (2.0, 0.9, 28),
        (0.8, 0.4, 32),
    ];

    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    for (spread, dy, alpha) in LAYERS {
        if let Some(path) = rounded_rect_path(
            x - spread,
            y - spread + dy,
            w + 2.0 * spread,
            h + 2.0 * spread,
            r + spread * 0.55,
        ) {
            paint.set_color_rgba8(0, 0, 0, alpha);
            pixmap.fill_path(&path, &paint, FillRule::Winding, xf, None);
        }
    }
}

/// Draw a SkyPath Apple Modern Dark floating capsule / card:
/// soft outer drop shadow + translucent dark fill + 1px hairline border + top 1px specular rim.
#[allow(clippy::too_many_arguments)]
pub fn draw_capsule(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    active: bool,
    scale: f32,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let eff_r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));

    // 1. Soft ambient drop shadow.
    draw_soft_shadow(pixmap, x, y, w, h, eff_r, s);

    // 2. Dark translucent capsule surface.
    let Some(fill_path) = rounded_rect_path(x, y, w, h, eff_r) else {
        return;
    };
    let bg = if active {
        CAPSULE_BG_ACTIVE
    } else {
        CAPSULE_BG
    };
    pixmap.fill_path(&fill_path, &aa_paint(bg), FillRule::Winding, xf, None);

    // 3. Top 1px specular glass highlight rim (inset inside the top edge).
    let px = 1.0 / s;
    let spec_y = y + (1.25 * px).max(0.85);
    let spec_inset_x = eff_r.max(4.0).min(w * 0.45);
    if w > spec_inset_x * 2.0 + 2.0 && h > 4.0 {
        let mut pb = PathBuilder::new();
        pb.move_to(x + spec_inset_x, spec_y);
        pb.line_to(x + w - spec_inset_x, spec_y);
        if let Some(spec_path) = pb.finish() {
            let stroke = Stroke {
                width: px.max(0.75),
                line_cap: LineCap::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &spec_path,
                &aa_paint(CAPSULE_SPECULAR_TOP),
                &stroke,
                xf,
                None,
            );
        }
    }

    // 4. Crisp 1px physical-aligned hairline border.
    let inset = 0.5 * px;
    if let Some(border_path) = rounded_rect_path(
        x + inset,
        y + inset,
        (w - 2.0 * inset).max(0.5),
        (h - 2.0 * inset).max(0.5),
        (eff_r - inset).max(0.0),
    ) {
        let border_color = if active {
            CAPSULE_BORDER_ACTIVE
        } else {
            CAPSULE_BORDER
        };
        let stroke = Stroke {
            width: px.max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&border_path, &aa_paint(border_color), &stroke, xf, None);
    }
}

/// Draw a pill-shaped action button matching SkyPath's `primary-btn` / `danger-btn` / `ghost-btn`.
#[allow(clippy::too_many_arguments)]
pub fn draw_pill_button(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    hovered: bool,
    primary: bool,
    danger: bool,
    scale: f32,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let r = (h * 0.5).min(w * 0.5);

    let (fill, border, glow) = if primary {
        if hovered {
            (
                (216, 252, 74, 255),
                (255, 255, 255, 64),
                Some((ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 66)),
            )
        } else {
            (
                ACCENT_LIME,
                (255, 255, 255, 42),
                Some((ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 44)),
            )
        }
    } else if danger {
        if hovered {
            (
                (255, 69, 58, 72),
                (255, 69, 58, 145),
                Some((255, 69, 58, 34)),
            )
        } else {
            ((255, 69, 58, 36), (255, 69, 58, 92), None)
        }
    } else if hovered {
        ((255, 255, 255, 38), (255, 255, 255, 56), None)
    } else {
        ((255, 255, 255, 19), (255, 255, 255, 28), None)
    };

    if let Some(glow_rgba) = glow
        && let Some(glow_path) = rounded_rect_path(x - 1.5, y - 1.0, w + 3.0, h + 3.0, r + 1.5)
    {
        pixmap.fill_path(
            &glow_path,
            &aa_paint(glow_rgba),
            FillRule::Winding,
            xf,
            None,
        );
    }

    if let Some(path) = rounded_rect_path(x, y, w, h, r) {
        pixmap.fill_path(&path, &aa_paint(fill), FillRule::Winding, xf, None);
    }

    let px = 1.0 / s;
    let inset = 0.5 * px;
    if let Some(border_path) = rounded_rect_path(
        x + inset,
        y + inset,
        (w - 2.0 * inset).max(0.5),
        (h - 2.0 * inset).max(0.5),
        (r - inset).max(0.0),
    ) {
        let stroke = Stroke {
            width: px.max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&border_path, &aa_paint(border), &stroke, xf, None);
    }
}

/// Draw SkyPath's signature top-left circular close badge (`×` with subtle red bloom on hover).
pub fn draw_close_badge(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    radius: f32,
    hovered: bool,
    scale: f32,
) {
    if radius <= 0.5 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);

    if hovered {
        // Multi-ring soft red bloom halo.
        if let Some(outer) = PathBuilder::from_circle(cx, cy, radius + 3.5) {
            pixmap.fill_path(
                &outer,
                &aa_paint((255, 69, 58, 38)),
                FillRule::Winding,
                xf,
                None,
            );
        }
        if let Some(mid) = PathBuilder::from_circle(cx, cy, radius + 1.6) {
            pixmap.fill_path(
                &mid,
                &aa_paint((255, 69, 58, 86)),
                FillRule::Winding,
                xf,
                None,
            );
        }
        if let Some(core) = PathBuilder::from_circle(cx, cy, radius) {
            pixmap.fill_path(
                &core,
                &aa_paint((255, 69, 58, 238)),
                FillRule::Winding,
                xf,
                None,
            );
        }
    } else {
        // Subtle ambient red-tinted dark badge.
        if let Some(bloom) = PathBuilder::from_circle(cx, cy, radius + 1.5) {
            pixmap.fill_path(
                &bloom,
                &aa_paint((255, 69, 58, 34)),
                FillRule::Winding,
                xf,
                None,
            );
        }
        if let Some(core) = PathBuilder::from_circle(cx, cy, radius) {
            pixmap.fill_path(
                &core,
                &aa_paint((34, 24, 26, 224)),
                FillRule::Winding,
                xf,
                None,
            );
            let stroke = Stroke {
                width: (1.0 / s).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&core, &aa_paint((255, 69, 58, 128)), &stroke, xf, None);
        }
    }

    let glyph_color = if hovered {
        (255, 255, 255, 255)
    } else {
        (255, 210, 208, 232)
    };
    draw_icon(
        pixmap,
        IconKind::Close,
        cx,
        cy,
        radius * 1.15,
        glyph_color,
        s,
    );
}

/// Draw a dashed rounded rectangle (used for Ghost click-through border & window snap preview).
#[allow(clippy::too_many_arguments)]
pub fn draw_dashed_rounded_rect(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    color: (u8, u8, u8, u8),
    stroke_w: f32,
    dash: f32,
    gap: f32,
    scale: f32,
) {
    if w <= 0.0 || h <= 0.0 || stroke_w <= 0.0 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };

    let stroke = Stroke {
        width: stroke_w,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        dash: StrokeDash::new(vec![dash.max(0.5), gap.max(0.5)], 0.0),
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &aa_paint(color), &stroke, xf, None);
}

/// Draw selection chrome: crisp `#c8f526` 1.5px outline + 8 white-core lime-ring resize handles.
pub fn draw_selection_chrome(
    pixmap: &mut Pixmap,
    sel_x: f32,
    sel_y: f32,
    sel_w: f32,
    sel_h: f32,
    scale: f32,
) {
    if sel_w <= 0.0 || sel_h <= 0.0 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);

    // Crisp outer subtle dark contrast halo (1px) so lime outline stays legible on bright backgrounds.
    if let Some(outer_rect) = Rect::from_xywh(sel_x - 0.5, sel_y - 0.5, sel_w + 1.0, sel_h + 1.0) {
        let outer_path = PathBuilder::from_rect(outer_rect);
        let shadow_stroke = Stroke {
            width: 2.5,
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &outer_path,
            &aa_paint((0, 0, 0, 96)),
            &shadow_stroke,
            xf,
            None,
        );
    }

    // Main #c8f526 1.5px selection border.
    if let Some(rect) = Rect::from_xywh(sel_x, sel_y, sel_w, sel_h) {
        let border_path = PathBuilder::from_rect(rect);
        let stroke = Stroke {
            width: 1.5,
            ..Stroke::default()
        };
        pixmap.stroke_path(&border_path, &aa_paint(ACCENT_LIME), &stroke, xf, None);
    }

    // 8 resize handles: 4 corners + 4 edge midpoints.
    let mid_x = sel_x + sel_w * 0.5;
    let mid_y = sel_y + sel_h * 0.5;
    let x1 = sel_x + sel_w;
    let y1 = sel_y + sel_h;

    let handles = [
        (sel_x, sel_y),
        (mid_x, sel_y),
        (x1, sel_y),
        (x1, mid_y),
        (x1, y1),
        (mid_x, y1),
        (sel_x, y1),
        (sel_x, mid_y),
    ];

    let handle_r = 4.0_f32;
    let ring_stroke = Stroke {
        width: 1.5,
        ..Stroke::default()
    };
    let white_paint = aa_paint((255, 255, 255, 255));
    let lime_paint = aa_paint(ACCENT_LIME);
    let shadow_paint = aa_paint((0, 0, 0, 76));

    for (hx, hy) in handles {
        if let Some(sh) = PathBuilder::from_circle(hx, hy + 0.8, handle_r + 1.0) {
            pixmap.fill_path(&sh, &shadow_paint, FillRule::Winding, xf, None);
        }
        if let Some(circle) = PathBuilder::from_circle(hx, hy, handle_r) {
            pixmap.fill_path(&circle, &white_paint, FillRule::Winding, xf, None);
            pixmap.stroke_path(&circle, &lime_paint, &ring_stroke, xf, None);
        }
    }
}

/// Draw a crisp geometric vector icon centered at `(cx, cy)` with logical box `size`.
pub fn draw_icon(
    pixmap: &mut Pixmap,
    kind: IconKind,
    cx: f32,
    cy: f32,
    size: f32,
    color: (u8, u8, u8, u8),
    scale: f32,
) {
    if size <= 1.0 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let r = size * 0.5;
    let stroke_w = (size * 0.115).clamp(1.2, 2.4);
    let paint = aa_paint(color);
    let stroke = Stroke {
        width: stroke_w,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };

    match kind {
        IconKind::Close | IconKind::Cancel => {
            let arm = if kind == IconKind::Close {
                r * 0.56
            } else {
                r * 0.64
            };
            let mut pb = PathBuilder::new();
            pb.move_to(cx - arm, cy - arm);
            pb.line_to(cx + arm, cy + arm);
            pb.move_to(cx + arm, cy - arm);
            pb.line_to(cx - arm, cy + arm);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::CopyCheck => {
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.68, cy + r * 0.04);
            pb.line_to(cx - r * 0.18, cy + r * 0.54);
            pb.line_to(cx + r * 0.72, cy - r * 0.48);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Pin => {
            // Diagonal pushpin: top head bar, flared collar, needle pointing down-left.
            let mut pb = PathBuilder::new();
            // Head bar (top-right).
            pb.move_to(cx + r * 0.06, cy - r * 0.78);
            pb.line_to(cx + r * 0.78, cy - r * 0.06);
            // Tapered body to collar.
            pb.move_to(cx + r * 0.22, cy - r * 0.62);
            pb.line_to(cx - r * 0.28, cy - r * 0.14);
            pb.move_to(cx + r * 0.62, cy - r * 0.22);
            pb.line_to(cx + r * 0.14, cy + r * 0.28);
            // Collar bar.
            pb.move_to(cx - r * 0.46, cy - r * 0.26);
            pb.line_to(cx + r * 0.26, cy + r * 0.46);
            // Needle to bottom-left.
            pb.move_to(cx - r * 0.10, cy + r * 0.10);
            pb.line_to(cx - r * 0.72, cy + r * 0.72);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Save => {
            // Clean downward arrow into bottom tray.
            let mut pb = PathBuilder::new();
            // Vertical shaft.
            pb.move_to(cx, cy - r * 0.72);
            pb.line_to(cx, cy + r * 0.28);
            // Arrowhead.
            pb.move_to(cx - r * 0.36, cy - r * 0.06);
            pb.line_to(cx, cy + r * 0.30);
            pb.line_to(cx + r * 0.36, cy - r * 0.06);
            // Tray bracket.
            pb.move_to(cx - r * 0.72, cy + r * 0.32);
            pb.line_to(cx - r * 0.72, cy + r * 0.68);
            pb.line_to(cx + r * 0.72, cy + r * 0.68);
            pb.line_to(cx + r * 0.72, cy + r * 0.32);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Ghost => {
            // Minimalist ghost silhouette (dome top + 3-wave bottom + two dot eyes).
            let w = r * 0.62;
            let top = cy - r * 0.74;
            let mid = cy - r * 0.08;
            let bot = cy + r * 0.72;
            let k = w * 0.552_284_8;

            let mut pb = PathBuilder::new();
            pb.move_to(cx - w, bot);
            pb.line_to(cx - w, mid);
            pb.cubic_to(cx - w, mid - k, cx - k, top, cx, top);
            pb.cubic_to(cx + k, top, cx + w, mid - k, cx + w, mid);
            pb.line_to(cx + w, bot);
            // Wavy bottom hem.
            pb.line_to(cx + w * 0.5, bot - r * 0.24);
            pb.line_to(cx, bot);
            pb.line_to(cx - w * 0.5, bot - r * 0.24);
            pb.close();
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
            let eye_r = (size * 0.08).clamp(0.9, 2.0);
            for ex in [cx - w * 0.36, cx + w * 0.36] {
                if let Some(eye) = PathBuilder::from_circle(ex, cy - r * 0.14, eye_r) {
                    pixmap.fill_path(&eye, &paint, FillRule::Winding, xf, None);
                }
            }
        }
        IconKind::FlipH => {
            // Vertical center divider + mirrored left/right triangles.
            let mut axis = PathBuilder::new();
            axis.move_to(cx, cy - r * 0.78);
            axis.line_to(cx, cy + r * 0.78);
            if let Some(path) = axis.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }

            // Left solid triangle.
            let mut left = PathBuilder::new();
            left.move_to(cx - r * 0.24, cy - r * 0.52);
            left.line_to(cx - r * 0.76, cy + r * 0.52);
            left.line_to(cx - r * 0.24, cy + r * 0.52);
            left.close();
            if let Some(path) = left.finish() {
                pixmap.fill_path(&path, &paint, FillRule::Winding, xf, None);
            }

            // Right outlined triangle.
            let mut right = PathBuilder::new();
            right.move_to(cx + r * 0.24, cy - r * 0.52);
            right.line_to(cx + r * 0.76, cy + r * 0.52);
            right.line_to(cx + r * 0.24, cy + r * 0.52);
            right.close();
            if let Some(path) = right.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::ResetZoom => {
            // Circular ~275-degree reset arrow + crisp arrowhead.
            let ar = r * 0.66;
            let segments = 18_usize;
            let start_angle = -std::f32::consts::FRAC_PI_2 + 0.45;
            let sweep = std::f32::consts::TAU * 0.76;

            let mut pb = PathBuilder::new();
            for i in 0..=segments {
                let t = i as f32 / segments as f32;
                let a = start_angle + sweep * t;
                let px = cx + ar * a.cos();
                let py = cy + ar * a.sin();
                if i == 0 {
                    pb.move_to(px, py);
                } else {
                    pb.line_to(px, py);
                }
            }
            // Arrowhead at the start of the arc pointing counter-clockwise / clockwise.
            let end_a = start_angle + sweep;
            let tip_x = cx + ar * end_a.cos();
            let tip_y = cy + ar * end_a.sin();
            pb.move_to(tip_x - r * 0.34, tip_y - r * 0.04);
            pb.line_to(tip_x, tip_y);
            pb.line_to(tip_x - r * 0.04, tip_y - r * 0.36);

            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Delay => {
            // Minimalist stopwatch: circular face + top crown + hands.
            let face_r = r * 0.64;
            let face_cy = cy + r * 0.08;
            if let Some(circle) = PathBuilder::from_circle(cx, face_cy, face_r) {
                pixmap.stroke_path(&circle, &paint, &stroke, xf, None);
            }
            let mut pb = PathBuilder::new();
            // Top crown bar.
            pb.move_to(cx - r * 0.24, cy - r * 0.78);
            pb.line_to(cx + r * 0.24, cy - r * 0.78);
            pb.move_to(cx, cy - r * 0.78);
            pb.line_to(cx, face_cy - face_r);
            // Hands (12 o'clock and ~2 o'clock).
            pb.move_to(cx, face_cy - face_r * 0.56);
            pb.line_to(cx, face_cy);
            pb.line_to(cx + face_r * 0.44, face_cy + face_r * 0.22);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Select => {
            // Crisp pointer arrow with subtle diagonal tail.
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.48, cy - r * 0.74);
            pb.line_to(cx - r * 0.48, cy + r * 0.56);
            pb.line_to(cx - r * 0.12, cy + r * 0.24);
            pb.line_to(cx + r * 0.50, cy + r * 0.20);
            pb.close();
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
            let mut tail = PathBuilder::new();
            tail.move_to(cx + r * 0.04, cy + r * 0.26);
            tail.line_to(cx + r * 0.30, cy + r * 0.74);
            if let Some(path) = tail.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Rect => {
            if let Some(path) =
                rounded_rect_path(cx - r * 0.70, cy - r * 0.56, r * 1.40, r * 1.12, r * 0.24)
            {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Ellipse => {
            if let Some(circle) = PathBuilder::from_circle(cx, cy, r * 0.66) {
                pixmap.stroke_path(&circle, &paint, &stroke, xf, None);
            }
        }
        IconKind::Line => {
            // Clean 45° diagonal line with rounded caps (distinct from Arrow).
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.64, cy + r * 0.64);
            pb.line_to(cx + r * 0.64, cy - r * 0.64);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Arrow => {
            // Diagonal vector arrow pointing top-right.
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.64, cy + r * 0.64);
            pb.line_to(cx + r * 0.62, cy - r * 0.62);
            pb.move_to(cx + r * 0.06, cy - r * 0.62);
            pb.line_to(cx + r * 0.62, cy - r * 0.62);
            pb.line_to(cx + r * 0.62, cy - r * 0.06);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Pen => {
            // Smooth freehand S-curve stroke.
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.72, cy + r * 0.42);
            pb.cubic_to(
                cx - r * 0.34,
                cy - r * 0.88,
                cx + r * 0.18,
                cy + r * 0.88,
                cx + r * 0.72,
                cy - r * 0.42,
            );
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Highlighter => {
            // Angled chisel highlighter body + broad bottom highlight bar.
            let mut body = PathBuilder::new();
            body.move_to(cx - r * 0.54, cy + r * 0.24);
            body.line_to(cx + r * 0.22, cy - r * 0.68);
            body.line_to(cx + r * 0.68, cy - r * 0.22);
            body.line_to(cx - r * 0.14, cy + r * 0.52);
            body.close();
            if let Some(path) = body.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }

            let mut band = PathBuilder::new();
            band.move_to(cx - r * 0.70, cy + r * 0.70);
            band.line_to(cx + r * 0.68, cy + r * 0.70);
            if let Some(path) = band.finish() {
                let wide_stroke = Stroke {
                    width: (stroke_w * 1.55).clamp(1.8, 3.6),
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&path, &paint, &wide_stroke, xf, None);
            }
        }
        IconKind::StepBadge => {
            // Circular step-badge ring with centered dot.
            if let Some(ring) = PathBuilder::from_circle(cx, cy, r * 0.68) {
                pixmap.stroke_path(&ring, &paint, &stroke, xf, None);
            }
            if let Some(dot) = PathBuilder::from_circle(cx, cy, (r * 0.27).max(1.2)) {
                pixmap.fill_path(&dot, &paint, FillRule::Winding, xf, None);
            }
        }
        IconKind::Mosaic => {
            // 2x2 checkerboard mosaic squares.
            let gap = (r * 0.10).max(0.8);
            let cell = r * 0.64;
            let corner = (r * 0.14).max(1.0);
            let x_l = cx - gap * 0.5 - cell;
            let x_r = cx + gap * 0.5;
            let y_t = cy - gap * 0.5 - cell;
            let y_b = cy + gap * 0.5;

            for (bx, by) in [(x_l, y_t), (x_r, y_b)] {
                if let Some(sq) = rounded_rect_path(bx, by, cell, cell, corner) {
                    pixmap.fill_path(&sq, &paint, FillRule::Winding, xf, None);
                }
            }

            let soft_alpha = ((u16::from(color.3) * 96) / 255) as u8;
            let soft_paint = aa_paint((color.0, color.1, color.2, soft_alpha));
            let thin_stroke = Stroke {
                width: (stroke_w * 0.72).clamp(0.9, 1.6),
                ..Stroke::default()
            };
            for (bx, by) in [(x_r, y_t), (x_l, y_b)] {
                if let Some(sq) = rounded_rect_path(bx, by, cell, cell, corner) {
                    pixmap.fill_path(&sq, &soft_paint, FillRule::Winding, xf, None);
                    pixmap.stroke_path(&sq, &paint, &thin_stroke, xf, None);
                }
            }
        }
        IconKind::Loupe => {
            // Magnifying glass ring + diagonal handle.
            let lcx = cx - r * 0.14;
            let lcy = cy - r * 0.14;
            let lr = r * 0.52;
            if let Some(ring) = PathBuilder::from_circle(lcx, lcy, lr) {
                pixmap.stroke_path(&ring, &paint, &stroke, xf, None);
            }
            let diag = lr * std::f32::consts::FRAC_1_SQRT_2;
            let mut handle = PathBuilder::new();
            handle.move_to(lcx + diag, lcy + diag);
            handle.line_to(cx + r * 0.72, cy + r * 0.72);
            if let Some(path) = handle.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Text => {
            // Refined vector 'T' glyph with crisp top and bottom serifs.
            let mut pb = PathBuilder::new();
            // Top bar + end serifs.
            pb.move_to(cx - r * 0.64, cy - r * 0.44);
            pb.line_to(cx - r * 0.64, cy - r * 0.64);
            pb.line_to(cx + r * 0.64, cy - r * 0.64);
            pb.line_to(cx + r * 0.64, cy - r * 0.44);
            // Stem.
            pb.move_to(cx, cy - r * 0.64);
            pb.line_to(cx, cy + r * 0.66);
            // Foot serif.
            pb.move_to(cx - r * 0.28, cy + r * 0.66);
            pb.line_to(cx + r * 0.28, cy + r * 0.66);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Undo => {
            // Curved left-returning undo arrow.
            let mut pb = PathBuilder::new();
            // Left arrowhead.
            pb.move_to(cx - r * 0.26, cy - r * 0.58);
            pb.line_to(cx - r * 0.66, cy - r * 0.22);
            pb.line_to(cx - r * 0.26, cy + r * 0.14);
            // Curved return shaft.
            pb.move_to(cx - r * 0.62, cy - r * 0.22);
            pb.line_to(cx + r * 0.18, cy - r * 0.22);
            pb.cubic_to(
                cx + r * 0.74,
                cy - r * 0.22,
                cx + r * 0.74,
                cy + r * 0.58,
                cx + r * 0.18,
                cy + r * 0.58,
            );
            pb.line_to(cx - r * 0.26, cy + r * 0.58);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Redo => {
            // Curved right-returning redo arrow (mirror of Undo).
            let mut pb = PathBuilder::new();
            // Right arrowhead.
            pb.move_to(cx + r * 0.26, cy - r * 0.58);
            pb.line_to(cx + r * 0.66, cy - r * 0.22);
            pb.line_to(cx + r * 0.26, cy + r * 0.14);
            // Curved return shaft.
            pb.move_to(cx + r * 0.62, cy - r * 0.22);
            pb.line_to(cx - r * 0.18, cy - r * 0.22);
            pb.cubic_to(
                cx - r * 0.74,
                cy - r * 0.22,
                cx - r * 0.74,
                cy + r * 0.58,
                cx - r * 0.18,
                cy + r * 0.58,
            );
            pb.line_to(cx + r * 0.26, cy + r * 0.58);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Annotate => {
            // Diagonal pencil pointing down-left for in-place annotation entry.
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.68, cy + r * 0.68);
            pb.line_to(cx - r * 0.54, cy + r * 0.24);
            pb.line_to(cx + r * 0.28, cy - r * 0.58);
            pb.line_to(cx + r * 0.60, cy - r * 0.26);
            pb.line_to(cx - r * 0.22, cy + r * 0.56);
            pb.close();
            // Collar line near eraser cap.
            pb.move_to(cx + r * 0.10, cy - r * 0.40);
            pb.line_to(cx + r * 0.42, cy - r * 0.08);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Link => {
            // Two interlocked 45° chain loops.
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.08, cy + r * 0.36);
            pb.line_to(cx - r * 0.34, cy + r * 0.62);
            pb.cubic_to(
                cx - r * 0.56,
                cy + r * 0.84,
                cx - r * 0.84,
                cy + r * 0.56,
                cx - r * 0.62,
                cy + r * 0.34,
            );
            pb.line_to(cx - r * 0.36, cy + r * 0.08);

            pb.move_to(cx + r * 0.08, cy - r * 0.36);
            pb.line_to(cx + r * 0.34, cy - r * 0.62);
            pb.cubic_to(
                cx + r * 0.56,
                cy - r * 0.84,
                cx + r * 0.84,
                cy - r * 0.56,
                cx + r * 0.62,
                cy - r * 0.34,
            );
            pb.line_to(cx + r * 0.36, cy - r * 0.08);

            pb.move_to(cx - r * 0.28, cy + r * 0.28);
            pb.line_to(cx + r * 0.28, cy - r * 0.28);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Unlink => {
            // Two separated diagonal chain loops with a clean center break.
            let mut pb = PathBuilder::new();
            pb.move_to(cx - r * 0.12, cy + r * 0.40);
            pb.line_to(cx - r * 0.36, cy + r * 0.64);
            pb.cubic_to(
                cx - r * 0.58,
                cy + r * 0.86,
                cx - r * 0.86,
                cy + r * 0.58,
                cx - r * 0.64,
                cy + r * 0.36,
            );
            pb.line_to(cx - r * 0.40, cy + r * 0.12);

            pb.move_to(cx + r * 0.12, cy - r * 0.40);
            pb.line_to(cx + r * 0.36, cy - r * 0.64);
            pb.cubic_to(
                cx + r * 0.58,
                cy - r * 0.86,
                cx + r * 0.86,
                cy - r * 0.58,
                cx + r * 0.64,
                cy - r * 0.36,
            );
            pb.line_to(cx + r * 0.40, cy - r * 0.12);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
        IconKind::Eyedropper => {
            // 45° diagonal pipette: filled rubber bulb at top-right, collar bar, tapered glass tube & tip at bottom-left.
            let mut bulb = PathBuilder::new();
            bulb.move_to(cx + r * 0.10, cy - r * 0.46);
            bulb.line_to(cx + r * 0.36, cy - r * 0.72);
            bulb.cubic_to(
                cx + r * 0.56,
                cy - r * 0.90,
                cx + r * 0.90,
                cy - r * 0.56,
                cx + r * 0.72,
                cy - r * 0.36,
            );
            bulb.line_to(cx + r * 0.46, cy - r * 0.10);
            bulb.close();
            if let Some(path) = bulb.finish() {
                pixmap.fill_path(&path, &paint, FillRule::Winding, xf, None);
            }

            let mut pb = PathBuilder::new();
            // Collar bar separating bulb and barrel.
            pb.move_to(cx - r * 0.02, cy - r * 0.48);
            pb.line_to(cx + r * 0.48, cy + r * 0.02);
            // Tapered glass tube down to fine tip.
            pb.move_to(cx + r * 0.08, cy - r * 0.36);
            pb.line_to(cx - r * 0.50, cy + r * 0.22);
            pb.line_to(cx - r * 0.68, cy + r * 0.68);
            pb.line_to(cx - r * 0.22, cy + r * 0.50);
            pb.line_to(cx + r * 0.36, cy - r * 0.08);
            if let Some(path) = pb.finish() {
                pixmap.stroke_path(&path, &paint, &stroke, xf, None);
            }
        }
    }
}

/// Draw a square rounded annotation toolbar button inside an Apple Modern Dark capsule.
///
/// - Active: soft Scene lime fill `rgba(200, 245, 38, 0.22)` + crisp lime hairline + lime icon.
/// - Hovered: soft translucent white micro-glow.
/// - Disabled: muted low-opacity icon without hover highlight.
#[allow(clippy::too_many_arguments)]
pub fn draw_tool_button(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    size: f32,
    icon: IconKind,
    active: bool,
    hovered: bool,
    disabled: bool,
    scale: f32,
) {
    if size <= 1.0 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let radius = (size * 0.26).clamp(4.0, 9.0);
    let px = 1.0 / s;

    let (fill, border, icon_color) = if disabled {
        (None, None, (248, 250, 252, 76))
    } else if active {
        let fill_alpha = if hovered { 72 } else { 56 };
        (
            Some((ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, fill_alpha)),
            Some((ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 178)),
            ACCENT_LIME,
        )
    } else if hovered {
        (
            Some((255, 255, 255, 28)),
            Some((255, 255, 255, 44)),
            TEXT_PRIMARY,
        )
    } else {
        (None, None, (232, 238, 246, 235))
    };

    if let Some(fill_rgba) = fill
        && let Some(path) = rounded_rect_path(x, y, size, size, radius)
    {
        pixmap.fill_path(&path, &aa_paint(fill_rgba), FillRule::Winding, xf, None);
    }

    if let Some(border_rgba) = border {
        let inset = 0.5 * px;
        if let Some(border_path) = rounded_rect_path(
            x + inset,
            y + inset,
            (size - 2.0 * inset).max(0.5),
            (size - 2.0 * inset).max(0.5),
            (radius - inset).max(0.0),
        ) {
            let stroke = Stroke {
                width: px.max(0.85),
                ..Stroke::default()
            };
            pixmap.stroke_path(&border_path, &aa_paint(border_rgba), &stroke, xf, None);
        }
    }

    draw_icon(
        pixmap,
        icon,
        x + size * 0.5,
        y + size * 0.5,
        size * 0.54,
        icon_color,
        s,
    );
}

/// Draw a circular color swatch dot for the annotation attribute capsule.
///
/// Selected swatches render a crisp ivory-white outer ring; hovered swatches show a subtle halo.
#[allow(clippy::too_many_arguments)]
pub fn draw_color_swatch(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    radius: f32,
    color: [u8; 4],
    selected: bool,
    hovered: bool,
    scale: f32,
) {
    if radius <= 0.5 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let px = 1.0 / s;

    if selected {
        if let Some(ring) = PathBuilder::from_circle(cx, cy, radius + 2.2) {
            let ring_stroke = Stroke {
                width: 1.5_f32.max(px),
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &ring,
                &aa_paint((248, 250, 252, 245)),
                &ring_stroke,
                xf,
                None,
            );
        }
    } else if hovered && let Some(halo) = PathBuilder::from_circle(cx, cy, radius + 1.8) {
        let halo_stroke = Stroke {
            width: 1.1_f32.max(px),
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &halo,
            &aa_paint((255, 255, 255, 112)),
            &halo_stroke,
            xf,
            None,
        );
    }

    if let Some(dot) = PathBuilder::from_circle(cx, cy, radius) {
        pixmap.fill_path(
            &dot,
            &aa_paint((color[0], color[1], color[2], color[3])),
            FillRule::Winding,
            xf,
            None,
        );
        // Subtle inner rim keeps dark swatches legible against dark capsule backgrounds.
        let rim_stroke = Stroke {
            width: px.max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&dot, &aa_paint((255, 255, 255, 64)), &rim_stroke, xf, None);
    }
}

// ── High-Performance Image Blit & SHM Pixel Conversion ───────────────────────

/// Blit a straight-alpha RGBA8 image into a premultiplied `tiny-skia` [`Pixmap`]
/// with scaling, alpha modulation, optional nearest-neighbor sharpness, and horizontal flip.
#[allow(clippy::too_many_arguments)]
pub fn blit_rgba_scaled(
    dst: &mut Pixmap,
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
    dst_w: u32,
    dst_h: u32,
    alpha: f32,
    nearest: bool,
    flip_h: bool,
) {
    blit_rgba_scaled_rounded(
        dst, src_rgba, src_w, src_h, dst_x, dst_y, dst_w, dst_h, 0.0, alpha, nearest, flip_h,
    );
}

/// Blit a straight-alpha RGBA8 image into a premultiplied `tiny-skia` [`Pixmap`] with an
/// analytic anti-aliased rounded-rectangle clip mask (in destination physical pixels).
#[allow(clippy::too_many_arguments)]
pub fn blit_rgba_scaled_rounded(
    dst: &mut Pixmap,
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_x: i32,
    dst_y: i32,
    dst_w: u32,
    dst_h: u32,
    radius_px: f32,
    alpha: f32,
    nearest: bool,
    flip_h: bool,
) {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return;
    }
    let Some(expected_len) = (src_w as usize)
        .checked_mul(src_h as usize)
        .and_then(|n| n.checked_mul(4))
    else {
        return;
    };
    if src_rgba.len() < expected_len {
        return;
    }

    let alpha_clamped = if alpha.is_finite() {
        alpha.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if alpha_clamped <= 0.0 {
        return;
    }

    let pix_w = dst.width() as i32;
    let pix_h = dst.height() as i32;
    let x0 = dst_x.max(0);
    let y0 = dst_y.max(0);
    let x1 = dst_x.saturating_add(dst_w as i32).min(pix_w);
    let y1 = dst_y.saturating_add(dst_h as i32).min(pix_h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let rad = if radius_px.is_finite() {
        radius_px.clamp(0.0, (dst_w as f32 * 0.5).min(dst_h as f32 * 0.5))
    } else {
        0.0
    };
    let has_rounding = rad > 0.25;

    let inv_dst_w = src_w as f32 / dst_w as f32;
    let inv_dst_h = src_h as f32 / dst_h as f32;
    let max_sx = (src_w - 1) as i32;
    let max_sy = (src_h - 1) as i32;
    let max_sx_f = max_sx as f32;
    let max_sy_f = max_sy as f32;
    let src_stride = (src_w as usize) * 4;
    let dst_w_f = dst_w as f32;
    let dst_h_f = dst_h as f32;
    let dst_stride = dst.width() as usize;
    let dst_data = dst.data_mut();

    for py in y0..y1 {
        let ly = (py - dst_y) as f32;
        let row_offset = (py as usize) * dst_stride;

        // Precompute vertical sampling coordinates per scanline.
        let (sy0, sy1, wy) = if nearest {
            let sy = (((ly + 0.5) * inv_dst_h).floor() as i32).clamp(0, max_sy);
            (sy, sy, 0.0_f32)
        } else {
            let fy = ((ly + 0.5) * inv_dst_h - 0.5).clamp(0.0, max_sy_f);
            let y_lo = fy.floor() as i32;
            let y_hi = (y_lo + 1).min(max_sy);
            (y_lo, y_hi, fy - y_lo as f32)
        };
        let row0 = (sy0 as usize) * src_stride;
        let row1 = (sy1 as usize) * src_stride;

        for px in x0..x1 {
            let lx = (px - dst_x) as f32;
            let mask_cov = if has_rounding {
                let cov = rounded_rect_coverage(lx + 0.5, ly + 0.5, dst_w_f, dst_h_f, rad);
                if cov <= 0.0 {
                    continue;
                }
                cov
            } else {
                1.0
            };

            let eff_alpha = alpha_clamped * mask_cov;
            let (sr_p, sg_p, sb_p, sa_p) = if nearest {
                let mut sx = (((lx + 0.5) * inv_dst_w).floor() as i32).clamp(0, max_sx);
                if flip_h {
                    sx = max_sx - sx;
                }
                let sidx = row0 + (sx as usize) * 4;
                premul_straight_scaled(
                    src_rgba[sidx],
                    src_rgba[sidx + 1],
                    src_rgba[sidx + 2],
                    src_rgba[sidx + 3],
                    eff_alpha,
                )
            } else {
                let mut fx = (lx + 0.5) * inv_dst_w - 0.5;
                if flip_h {
                    fx = max_sx_f - fx;
                }
                fx = fx.clamp(0.0, max_sx_f);
                let sx0 = fx.floor() as i32;
                let sx1 = (sx0 + 1).min(max_sx);
                let wx = fx - sx0 as f32;

                let i00 = row0 + (sx0 as usize) * 4;
                let i10 = row0 + (sx1 as usize) * 4;
                let i01 = row1 + (sx0 as usize) * 4;
                let i11 = row1 + (sx1 as usize) * 4;

                sample_bilinear_premul(
                    &src_rgba[i00..i00 + 4],
                    &src_rgba[i10..i10 + 4],
                    &src_rgba[i01..i01 + 4],
                    &src_rgba[i11..i11 + 4],
                    wx,
                    wy,
                    eff_alpha,
                )
            };

            let didx = (row_offset + px as usize) * 4;
            if sa_p == 255 {
                dst_data[didx] = sr_p;
                dst_data[didx + 1] = sg_p;
                dst_data[didx + 2] = sb_p;
                dst_data[didx + 3] = 255;
            } else if sa_p > 0 {
                blend_premul_src_over(&mut dst_data[didx..didx + 4], sr_p, sg_p, sb_p, sa_p);
            }
        }
    }
}

/// Analytic anti-aliased coverage `[0.0, 1.0]` for a point `(px, py)` inside `[0, w] x [0, h]`
/// with corner radius `r`.
#[inline]
fn rounded_rect_coverage(px: f32, py: f32, w: f32, h: f32, r: f32) -> f32 {
    // Fast-path interior away from corners.
    let cx = if px < r {
        r - px
    } else if px > w - r {
        px - (w - r)
    } else {
        return 1.0;
    };
    let cy = if py < r {
        r - py
    } else if py > h - r {
        py - (h - r)
    } else {
        return 1.0;
    };
    let dist = (cx * cx + cy * cy).sqrt() - r;
    (0.5 - dist).clamp(0.0, 1.0)
}

#[inline]
fn premul_straight_scaled(r: u8, g: u8, b: u8, a: u8, scale_alpha: f32) -> (u8, u8, u8, u8) {
    if a == 0 {
        return (0, 0, 0, 0);
    }
    if a == 255 && scale_alpha >= 0.9999 {
        return (r, g, b, 255);
    }
    let sa = (f32::from(a) * scale_alpha).round().clamp(0.0, 255.0) as u32;
    let rp = (u32::from(r) * sa + 127) / 255;
    let gp = (u32::from(g) * sa + 127) / 255;
    let bp = (u32::from(b) * sa + 127) / 255;
    (rp as u8, gp as u8, bp as u8, sa as u8)
}

/// Bilinearly interpolate 4 straight-alpha texels in premultiplied space (halo-free for transparent PNGs).
#[inline]
fn sample_bilinear_premul(
    p00: &[u8],
    p10: &[u8],
    p01: &[u8],
    p11: &[u8],
    wx: f32,
    wy: f32,
    scale_alpha: f32,
) -> (u8, u8, u8, u8) {
    let w00 = (1.0 - wx) * (1.0 - wy);
    let w10 = wx * (1.0 - wy);
    let w01 = (1.0 - wx) * wy;
    let w11 = wx * wy;

    // Fast path when all 4 neighbors are fully opaque (standard screenshots).
    if p00[3] == 255 && p10[3] == 255 && p01[3] == 255 && p11[3] == 255 {
        let r = f32::from(p00[0]) * w00
            + f32::from(p10[0]) * w10
            + f32::from(p01[0]) * w01
            + f32::from(p11[0]) * w11;
        let g = f32::from(p00[1]) * w00
            + f32::from(p10[1]) * w10
            + f32::from(p01[1]) * w01
            + f32::from(p11[1]) * w11;
        let b = f32::from(p00[2]) * w00
            + f32::from(p10[2]) * w10
            + f32::from(p01[2]) * w01
            + f32::from(p11[2]) * w11;
        if scale_alpha >= 0.9999 {
            return (
                r.round().clamp(0.0, 255.0) as u8,
                g.round().clamp(0.0, 255.0) as u8,
                b.round().clamp(0.0, 255.0) as u8,
                255,
            );
        }
        return (
            (r * scale_alpha).round().clamp(0.0, 255.0) as u8,
            (g * scale_alpha).round().clamp(0.0, 255.0) as u8,
            (b * scale_alpha).round().clamp(0.0, 255.0) as u8,
            (255.0 * scale_alpha).round().clamp(0.0, 255.0) as u8,
        );
    }

    let inv255 = 1.0 / 255.0;
    let a00 = f32::from(p00[3]);
    let a10 = f32::from(p10[3]);
    let a01 = f32::from(p01[3]);
    let a11 = f32::from(p11[3]);

    let rp = (f32::from(p00[0]) * a00 * w00
        + f32::from(p10[0]) * a10 * w10
        + f32::from(p01[0]) * a01 * w01
        + f32::from(p11[0]) * a11 * w11)
        * inv255
        * scale_alpha;
    let gp = (f32::from(p00[1]) * a00 * w00
        + f32::from(p10[1]) * a10 * w10
        + f32::from(p01[1]) * a01 * w01
        + f32::from(p11[1]) * a11 * w11)
        * inv255
        * scale_alpha;
    let bp = (f32::from(p00[2]) * a00 * w00
        + f32::from(p10[2]) * a10 * w10
        + f32::from(p01[2]) * a01 * w01
        + f32::from(p11[2]) * a11 * w11)
        * inv255
        * scale_alpha;
    let ap = (a00 * w00 + a10 * w10 + a01 * w01 + a11 * w11) * scale_alpha;

    let a_out = ap.round().clamp(0.0, 255.0) as u8;
    let r_out = rp.round().clamp(0.0, f32::from(a_out)) as u8;
    let g_out = gp.round().clamp(0.0, f32::from(a_out)) as u8;
    let b_out = bp.round().clamp(0.0, f32::from(a_out)) as u8;
    (r_out, g_out, b_out, a_out)
}

/// Porter-Duff `SrcOver` composite of premultiplied source onto premultiplied RGBA8 destination.
#[inline]
fn blend_premul_src_over(dst: &mut [u8], sr_p: u8, sg_p: u8, sb_p: u8, sa_p: u8) {
    let inv_a = 255 - u32::from(sa_p);
    dst[0] = (u32::from(sr_p) + (u32::from(dst[0]) * inv_a + 127) / 255).min(255) as u8;
    dst[1] = (u32::from(sg_p) + (u32::from(dst[1]) * inv_a + 127) / 255).min(255) as u8;
    dst[2] = (u32::from(sb_p) + (u32::from(dst[2]) * inv_a + 127) / 255).min(255) as u8;
    dst[3] = (u32::from(sa_p) + (u32::from(dst[3]) * inv_a + 127) / 255).min(255) as u8;
}

/// Convert `tiny-skia` premultiplied RGBA8 pixels to `wl_shm::Format::Argb8888`
/// (premultiplied `[B, G, R, A]` in little-endian memory).
pub fn copy_pixmap_to_shm_argb8888(pixmap: &Pixmap, dst: &mut [u8]) {
    let src = pixmap.data();
    let len = src.len().min(dst.len());
    let (src_chunks, _) = src[..len].as_chunks::<4>();
    let (dst_chunks, _) = dst[..len].as_chunks_mut::<4>();
    for (s, d) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        d[0] = s[2]; // B
        d[1] = s[1]; // G
        d[2] = s[0]; // R
        d[3] = s[3]; // A (premultiplied)
    }
}

/// Draw the 8x lossless physical-pixel magnifier card with crosshair reticle, live color swatch,
/// HEX / RGB readout, coordinates, and shortcut hint.
#[allow(clippy::too_many_arguments)]
pub fn draw_magnifier_card(
    pixmap: &mut Pixmap,
    text: &mut TextEngine,
    card_x: f32,
    card_y: f32,
    src_rgba: &[u8],
    src_w: u32,
    src_h: u32,
    sample_px: i32,
    sample_py: i32,
    logical_x: i32,
    logical_y: i32,
    show_rgb: bool,
    scale: f32,
) {
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);

    // 1. Dark Apple Modern capsule body.
    draw_capsule(
        pixmap,
        card_x,
        card_y,
        MAGNIFIER_CARD_W,
        MAGNIFIER_CARD_H,
        12.0,
        true,
        s,
    );

    // 2. 8x pixel grid viewport: 17 x 11 sampled physical pixels, each drawn as 8 x 8 logical px.
    const GRID_COLS: i32 = 17;
    const GRID_ROWS: i32 = 11;
    const HALF_COLS: i32 = GRID_COLS / 2;
    const HALF_ROWS: i32 = GRID_ROWS / 2;
    const CELL_LOGICAL: f32 = 8.0;

    let pad = 6.0;
    let vp_x = card_x + pad;
    let vp_y = card_y + pad;
    let vp_w = GRID_COLS as f32 * CELL_LOGICAL; // 136.0
    let vp_h = GRID_ROWS as f32 * CELL_LOGICAL; // 88.0

    let src_valid = src_w > 0
        && src_h > 0
        && (src_w as usize)
            .checked_mul(src_h as usize)
            .and_then(|n| n.checked_mul(4))
            .is_some_and(|need| src_rgba.len() >= need);

    let sample_rgb = |px: i32, py: i32| -> Option<(u8, u8, u8)> {
        if !src_valid || px < 0 || py < 0 || px >= src_w as i32 || py >= src_h as i32 {
            return None;
        }
        let idx = ((py as usize) * (src_w as usize) + (px as usize)) * 4;
        Some((src_rgba[idx], src_rgba[idx + 1], src_rgba[idx + 2]))
    };

    // Draw zoomed physical pixels cleanly aligned to physical coordinates.
    let mut cell_paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    for gy in 0..GRID_ROWS {
        let sy = sample_py + gy - HALF_ROWS;
        let py0 = ((vp_y + gy as f32 * CELL_LOGICAL) * s).round();
        let py1 = ((vp_y + (gy + 1) as f32 * CELL_LOGICAL) * s).round();
        let ph = (py1 - py0).max(1.0);

        for gx in 0..GRID_COLS {
            let sx = sample_px + gx - HALF_COLS;
            let px0 = ((vp_x + gx as f32 * CELL_LOGICAL) * s).round();
            let px1 = ((vp_x + (gx + 1) as f32 * CELL_LOGICAL) * s).round();
            let pw = (px1 - px0).max(1.0);

            let (r, g, b) = sample_rgb(sx, sy).unwrap_or_else(|| {
                if (gx + gy) & 1 == 0 {
                    (20, 20, 24)
                } else {
                    (28, 28, 34)
                }
            });
            cell_paint.set_color_rgba8(r, g, b, 255);
            if let Some(rect) = Rect::from_xywh(px0, py0, pw, ph) {
                pixmap.fill_rect(rect, &cell_paint, Transform::identity(), None);
            }
        }
    }

    // Subtle 1-physical-pixel grid overlay inside viewport.
    let mut grid_paint = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    grid_paint.set_color_rgba8(255, 255, 255, 22);
    let vp_px0 = (vp_x * s).round();
    let vp_py0 = (vp_y * s).round();
    let vp_pw = ((vp_x + vp_w) * s).round() - vp_px0;
    let vp_ph = ((vp_y + vp_h) * s).round() - vp_py0;
    if vp_pw > 0.0 && vp_ph > 0.0 {
        for gx in 1..GRID_COLS {
            let x = ((vp_x + gx as f32 * CELL_LOGICAL) * s).round();
            if let Some(line) = Rect::from_xywh(x, vp_py0, 1.0, vp_ph) {
                pixmap.fill_rect(line, &grid_paint, Transform::identity(), None);
            }
        }
        for gy in 1..GRID_ROWS {
            let y = ((vp_y + gy as f32 * CELL_LOGICAL) * s).round();
            if let Some(line) = Rect::from_xywh(vp_px0, y, vp_pw, 1.0) {
                pixmap.fill_rect(line, &grid_paint, Transform::identity(), None);
            }
        }
    }

    // Center pixel reticle: outer dark contrast frame + crisp inner white box.
    let center_x = vp_x + HALF_COLS as f32 * CELL_LOGICAL;
    let center_y = vp_y + HALF_ROWS as f32 * CELL_LOGICAL;
    if let Some(outer_r) = Rect::from_xywh(
        center_x - 0.8,
        center_y - 0.8,
        CELL_LOGICAL + 1.6,
        CELL_LOGICAL + 1.6,
    ) {
        let path = PathBuilder::from_rect(outer_r);
        let st = Stroke {
            width: 1.5,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &aa_paint((0, 0, 0, 195)), &st, xf, None);
    }
    if let Some(inner_r) = Rect::from_xywh(center_x, center_y, CELL_LOGICAL, CELL_LOGICAL) {
        let path = PathBuilder::from_rect(inner_r);
        let st = Stroke {
            width: 1.25,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &aa_paint((255, 255, 255, 245)), &st, xf, None);
    }

    // Viewport frame border.
    if let Some(vp_border) = rounded_rect_path(vp_x, vp_y, vp_w, vp_h, 4.0) {
        let st = Stroke {
            width: (1.0 / s).max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&vp_border, &aa_paint(CAPSULE_BORDER), &st, xf, None);
    }

    // 3. Info rows below viewport.
    let (cr, cg, cb) = sample_rgb(sample_px, sample_py).unwrap_or((0, 0, 0));
    let info_x = card_x + 8.0;
    let info_w = MAGNIFIER_CARD_W - 16.0;
    let row1_y = vp_y + vp_h + 7.0;

    let pos_text = format!("POS: ({logical_x}, {logical_y})");
    text.draw_label(
        pixmap,
        &pos_text,
        info_x,
        row1_y,
        info_w,
        10.5,
        true,
        TEXT_SECONDARY,
        s,
    );

    // Live color swatch + HEX / RGB readout.
    let row2_y = row1_y + 18.0;
    let swatch_size = 12.0;
    if let Some(swatch) = rounded_rect_path(info_x, row2_y + 1.5, swatch_size, swatch_size, 3.0) {
        pixmap.fill_path(
            &swatch,
            &aa_paint((cr, cg, cb, 255)),
            FillRule::Winding,
            xf,
            None,
        );
        let st = Stroke {
            width: (1.0 / s).max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&swatch, &aa_paint((255, 255, 255, 96)), &st, xf, None);
    }

    let color_label = if show_rgb {
        format!("rgb({cr},{cg},{cb})")
    } else {
        format!("#{cr:02X}{cg:02X}{cb:02X}")
    };
    text.draw_label(
        pixmap,
        &color_label,
        info_x + swatch_size + 6.0,
        row2_y,
        info_w - swatch_size - 6.0,
        11.0,
        true,
        TEXT_PRIMARY,
        s,
    );

    // Shortcut hint row.
    let row3_y = row2_y + 20.0;
    let hint = if show_rgb {
        "[C] 复制  [Shift] HEX"
    } else {
        "[C] 复制  [Shift] RGB"
    };
    text.draw_label(
        pixmap,
        hint,
        info_x,
        row3_y,
        info_w,
        9.5,
        false,
        TEXT_SECONDARY,
        s,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Color;

    #[test]
    fn theme_accent_palette_uses_scene_lime_and_charcoal_contrast() {
        assert_eq!(ACCENT_LIME, (200, 245, 38, 255));
        assert_eq!(ACCENT, ACCENT_LIME);
        assert_eq!(ON_ACCENT, (20, 22, 26, 255));
    }

    #[test]
    fn copy_pixmap_to_shm_swaps_r_and_b_preserving_premul_alpha() {
        let mut pixmap = Pixmap::new(2, 1).unwrap();
        let data = pixmap.data_mut();
        data[0..4].copy_from_slice(&[0xE0, 0x70, 0x18, 0xFF]); // opaque warm orange
        data[4..8].copy_from_slice(&[0x12, 0x34, 0x78, 0x80]); // 50% premul blue

        let mut shm = vec![0u8; 8];
        copy_pixmap_to_shm_argb8888(&pixmap, &mut shm);

        assert_eq!(&shm[0..4], &[0x18, 0x70, 0xE0, 0xFF]);
        assert_eq!(&shm[4..8], &[0x78, 0x34, 0x12, 0x80]);
    }

    #[test]
    fn blit_rgba_scaled_nearest_and_flip_h() {
        // 2x1 source: left = red, right = blue.
        let src = [
            255, 0, 0, 255, // (0,0) red
            0, 0, 255, 255, // (1,0) blue
        ];
        let mut dst = Pixmap::new(4, 2).unwrap();
        blit_rgba_scaled(&mut dst, &src, 2, 1, 0, 0, 4, 2, 1.0, true, false);
        assert_eq!(&dst.data()[0..4], &[255, 0, 0, 255]);
        assert_eq!(&dst.data()[4..8], &[255, 0, 0, 255]);
        assert_eq!(&dst.data()[8..12], &[0, 0, 255, 255]);
        assert_eq!(&dst.data()[12..16], &[0, 0, 255, 255]);

        // Horizontal flip swaps left and right.
        dst.fill(Color::TRANSPARENT);
        blit_rgba_scaled(&mut dst, &src, 2, 1, 0, 0, 4, 2, 1.0, true, true);
        assert_eq!(&dst.data()[0..4], &[0, 0, 255, 255]);
        assert_eq!(&dst.data()[12..16], &[255, 0, 0, 255]);
    }

    #[test]
    fn blit_rgba_scaled_bilinear_and_alpha_composite() {
        // 2x1 source: black & white -> midpoint blends to gray under bilinear.
        let src = [0, 0, 0, 255, 255, 255, 255, 255];
        let mut dst = Pixmap::new(4, 1).unwrap();
        // Fill dst with opaque green so 50% alpha compositing is verifiable.
        dst.fill(Color::from_rgba8(0, 200, 0, 255));

        blit_rgba_scaled(&mut dst, &src, 2, 1, 0, 0, 4, 1, 0.5, false, false);
        let p1 = &dst.data()[4..8];
        let p2 = &dst.data()[8..12];
        // Both inner pixels must be strictly brighter in red than 0 and have smooth ramp p2 > p1.
        assert!(p1[0] > 0 && p2[0] > p1[0]);
        // Underlying green remains partially visible due to 0.5 alpha.
        assert!(p1[1] > p1[0]);
        assert_eq!(p1[3], 255);
    }

    #[test]
    fn blit_rgba_scaled_rounded_clips_corners_cleanly() {
        let src = vec![255u8; 8 * 8 * 4];
        let mut dst = Pixmap::new(20, 20).unwrap();
        blit_rgba_scaled_rounded(&mut dst, &src, 8, 8, 0, 0, 20, 20, 6.0, 1.0, true, false);
        // Far top-left corner pixel (0,0) must be outside radius 6 and remain transparent.
        assert_eq!(dst.data()[3], 0);
        // Center pixel (10,10) must be fully opaque white.
        let center = (10 * 20 + 10) * 4;
        assert_eq!(&dst.data()[center..center + 4], &[255, 255, 255, 255]);
    }

    #[test]
    fn draw_capsule_primitives_and_icons_do_not_panic_or_overflow() {
        let mut pixmap = Pixmap::new(320, 200).unwrap();
        draw_capsule(&mut pixmap, 16.0, 16.0, 220.0, 44.0, 22.0, false, 1.5);
        draw_capsule(&mut pixmap, -10.0, -10.0, 80.0, 32.0, 16.0, true, 1.25);
        draw_pill_button(&mut pixmap, 24.0, 80.0, 68.0, 28.0, true, true, false, 1.5);
        draw_pill_button(
            &mut pixmap,
            100.0,
            80.0,
            68.0,
            28.0,
            false,
            false,
            true,
            1.5,
        );
        draw_close_badge(&mut pixmap, 18.0, 18.0, 10.0, true, 1.5);
        draw_dashed_rounded_rect(
            &mut pixmap,
            10.0,
            120.0,
            160.0,
            60.0,
            8.0,
            STATUS_YELLOW,
            1.5,
            6.0,
            4.0,
            1.5,
        );
        draw_selection_chrome(&mut pixmap, 40.0, 30.0, 120.0, 80.0, 1.25);

        let all_icons = [
            IconKind::Pin,
            IconKind::Save,
            IconKind::CopyCheck,
            IconKind::Cancel,
            IconKind::Close,
            IconKind::Ghost,
            IconKind::FlipH,
            IconKind::ResetZoom,
            IconKind::Delay,
            IconKind::Select,
            IconKind::Rect,
            IconKind::Ellipse,
            IconKind::Line,
            IconKind::Arrow,
            IconKind::Pen,
            IconKind::Highlighter,
            IconKind::StepBadge,
            IconKind::Mosaic,
            IconKind::Loupe,
            IconKind::Text,
            IconKind::Undo,
            IconKind::Redo,
            IconKind::Annotate,
            IconKind::Link,
            IconKind::Unlink,
            IconKind::Eyedropper,
        ];
        for (i, icon) in all_icons.into_iter().enumerate() {
            draw_icon(
                &mut pixmap,
                icon,
                14.0 + (i % 11) as f32 * 26.0,
                140.0 + (i / 11) as f32 * 26.0,
                16.0,
                TEXT_PRIMARY,
                1.5,
            );
        }

        // Verify non-empty rendered output.
        assert!(pixmap.data().iter().any(|&b| b != 0));
    }

    #[test]
    fn draw_tool_button_and_color_swatch_render_all_states() {
        let mut pixmap = Pixmap::new(260, 120).unwrap();

        // Tool button states: active, active+hovered, hovered, normal, disabled.
        draw_tool_button(
            &mut pixmap,
            10.0,
            10.0,
            28.0,
            IconKind::Rect,
            true,
            false,
            false,
            1.5,
        );
        draw_tool_button(
            &mut pixmap,
            44.0,
            10.0,
            28.0,
            IconKind::Arrow,
            true,
            true,
            false,
            1.5,
        );
        draw_tool_button(
            &mut pixmap,
            78.0,
            10.0,
            28.0,
            IconKind::Pen,
            false,
            true,
            false,
            1.5,
        );
        draw_tool_button(
            &mut pixmap,
            112.0,
            10.0,
            28.0,
            IconKind::Text,
            false,
            false,
            false,
            1.5,
        );
        draw_tool_button(
            &mut pixmap,
            146.0,
            10.0,
            28.0,
            IconKind::Undo,
            false,
            true,
            true,
            1.5,
        );

        // Color swatches: selected, hovered, plain, and zero-radius guard.
        draw_color_swatch(
            &mut pixmap,
            24.0,
            62.0,
            7.0,
            [255, 69, 58, 255],
            true,
            false,
            1.5,
        );
        draw_color_swatch(
            &mut pixmap,
            48.0,
            62.0,
            7.0,
            [200, 245, 38, 255],
            false,
            true,
            1.5,
        );
        draw_color_swatch(
            &mut pixmap,
            72.0,
            62.0,
            7.0,
            [20, 22, 26, 255],
            false,
            false,
            1.5,
        );
        draw_color_swatch(
            &mut pixmap,
            96.0,
            62.0,
            0.0,
            [255, 255, 255, 255],
            true,
            true,
            1.5,
        );

        // Active button center area should contain green-dominant lime tint.
        let sample_px = ((10.0 + 4.0) * 1.5) as usize;
        let sample_py = ((10.0 + 4.0) * 1.5) as usize;
        let idx = (sample_py * 260 + sample_px) * 4;
        assert!(pixmap.data()[idx + 3] > 0);
        assert!(pixmap.data()[idx + 1] > pixmap.data()[idx + 2]);

        // Selected swatch center must be red.
        let scx = (24.0 * 1.5) as usize;
        let scy = (62.0 * 1.5) as usize;
        let sidx = (scy * 260 + scx) * 4;
        assert_eq!(&pixmap.data()[sidx..sidx + 4], &[255, 69, 58, 255]);
    }

    #[test]
    fn draw_magnifier_card_handles_in_bounds_and_out_of_bounds_edges() {
        let mut pixmap = Pixmap::new(300, 300).unwrap();
        let mut text = TextEngine::new();
        let mut src = vec![0u8; 16 * 16 * 4];
        for y in 0..16 {
            for x in 0..16 {
                let idx = (y * 16 + x) * 4;
                src[idx] = (x * 16) as u8;
                src[idx + 1] = (y * 16) as u8;
                src[idx + 2] = 180;
                src[idx + 3] = 255;
            }
        }

        // Center sample, HEX mode.
        draw_magnifier_card(
            &mut pixmap,
            &mut text,
            10.0,
            10.0,
            &src,
            16,
            16,
            8,
            8,
            8,
            8,
            false,
            1.25,
        );
        // Out-of-bounds sample & partially off-screen card, RGB mode.
        draw_magnifier_card(
            &mut pixmap,
            &mut text,
            240.0,
            220.0,
            &src,
            16,
            16,
            -2,
            18,
            -2,
            18,
            true,
            1.0,
        );
        assert!(pixmap.data().iter().any(|&b| b != 0));
    }
}
