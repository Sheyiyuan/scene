//! Vector UI primitives for SkyPath Apple Modern Dark floating capsules, buttons,
//! selection chrome, badges, and color swatches.

use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, StrokeDash,
    Transform,
};

use super::{
    ACCENT_LIME, CAPSULE_BG, CAPSULE_BG_ACTIVE, CAPSULE_BORDER, CAPSULE_BORDER_ACTIVE,
    CAPSULE_SPECULAR_TOP, IconKind, TEXT_PRIMARY, aa_paint, safe_scale,
};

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

/// Draw only the crisp `#c8f526` 1.5px selection outline + subtle dark contrast halo (no handles).
///
/// Used in Live Playback Mode where selection resizing is paused while underlying apps stay live.
pub fn draw_selection_border_only(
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
    draw_selection_border_only(pixmap, sel_x, sel_y, sel_w, sel_h, scale);
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);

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

/// Draw a crisp official Lucide vector icon centered at `(cx, cy)` with logical box `size`.
pub fn draw_icon(
    pixmap: &mut Pixmap,
    kind: IconKind,
    cx: f32,
    cy: f32,
    size: f32,
    color: (u8, u8, u8, u8),
    scale: f32,
) {
    crate::icons::draw_lucide_icon(pixmap, kind, cx, cy, size, color, scale);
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
