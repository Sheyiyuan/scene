//! Flat-minimal vector UI primitives driven dynamically by [`super::palette`].

use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, StrokeDash,
    Transform,
};

use super::{
    CONTROL_RADIUS, IconKind, aa_paint, aa_paint4, palette, rgba_tuple, rgba_with_alpha, safe_scale,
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

/// Draw a multi-layer soft ambient + key drop shadow underneath a rounded rectangle,
/// tinted and scaled by the active palette's `shadow_color`.
pub fn draw_soft_shadow(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, scale: f32) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let sh = palette().shadow_color;
    let alpha_scale = f32::from(sh[3]) / 128.0;

    // 7 concentric soft layers approximating subtle ambient elevation shadow.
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
    for (spread, dy, base_alpha) in LAYERS {
        let a = (f32::from(base_alpha) * alpha_scale)
            .round()
            .clamp(1.0, 255.0) as u8;
        if let Some(path) = rounded_rect_path(
            x - spread,
            y - spread + dy,
            w + 2.0 * spread,
            h + 2.0 * spread,
            r + spread * 0.55,
        ) {
            paint.set_color_rgba8(sh[0], sh[1], sh[2], a);
            pixmap.fill_path(&path, &paint, FillRule::Winding, xf, None);
        }
    }
}

/// Draw a flat-minimal floating surface panel / capsule using the active [`super::UiPalette`]:
/// soft outer drop shadow + surface fill + subtle top highlight + 1px hairline border.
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
    let pal = palette();
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let eff_r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));

    // 1. Soft ambient drop shadow.
    draw_soft_shadow(pixmap, x, y, w, h, eff_r, s);

    // 2. Translucent surface fill.
    let Some(fill_path) = rounded_rect_path(x, y, w, h, eff_r) else {
        return;
    };
    pixmap.fill_path(
        &fill_path,
        &aa_paint4(pal.surface_bg),
        FillRule::Winding,
        xf,
        None,
    );

    // 3. Top 1px specular highlight rim (inset inside the top edge).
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
            pixmap.stroke_path(&spec_path, &aa_paint4(pal.specular_top), &stroke, xf, None);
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
            pal.border_strong
        } else {
            pal.border_subtle
        };
        let stroke = Stroke {
            width: px.max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&border_path, &aa_paint4(border_color), &stroke, xf, None);
    }
}

/// Draw a flat-minimal action button (`primary` / `danger` / neutral ghost).
///
/// - `primary`: restrained solid `accent` (`accent_hover` on hover) for primary confirm actions.
/// - `danger`: stays neutral (`surface_inner` / `border_subtle`) until hovered, then switches
///   to semantic `danger_hover_bg` + `status_red` border.
/// - neutral: `surface_inner` at rest, `surface_hover` + `border_strong` on hover.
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
    let pal = palette();
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let r = CONTROL_RADIUS.min(h * 0.5).min(w * 0.5);

    let (fill, border) = if primary {
        if hovered {
            (pal.accent_hover, pal.border_strong)
        } else {
            (pal.accent, pal.border_subtle)
        }
    } else if danger {
        if hovered {
            (pal.danger_hover_bg, pal.status_red)
        } else {
            (pal.surface_inner, pal.border_subtle)
        }
    } else if hovered {
        (pal.surface_hover, pal.border_strong)
    } else {
        (pal.surface_inner, pal.border_subtle)
    };

    if let Some(path) = rounded_rect_path(x, y, w, h, r) {
        pixmap.fill_path(&path, &aa_paint4(fill), FillRule::Winding, xf, None);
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
        pixmap.stroke_path(&border_path, &aa_paint4(border), &stroke, xf, None);
    }
}

/// Draw the top-left circular close badge on hovered pins (neutral at rest, semantic red on hover).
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
    let pal = palette();
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);

    if hovered {
        if let Some(outer) = PathBuilder::from_circle(cx, cy, radius + 2.5) {
            pixmap.fill_path(
                &outer,
                &aa_paint(rgba_with_alpha(pal.status_red, 44)),
                FillRule::Winding,
                xf,
                None,
            );
        }
        if let Some(core) = PathBuilder::from_circle(cx, cy, radius) {
            pixmap.fill_path(
                &core,
                &aa_paint4(pal.danger_hover_bg),
                FillRule::Winding,
                xf,
                None,
            );
        }
    } else {
        if let Some(sh) = PathBuilder::from_circle(cx, cy + 0.8, radius + 1.0) {
            pixmap.fill_path(
                &sh,
                &aa_paint(rgba_with_alpha(
                    pal.shadow_color,
                    (pal.shadow_color[3] / 2).max(18),
                )),
                FillRule::Winding,
                xf,
                None,
            );
        }
        if let Some(core) = PathBuilder::from_circle(cx, cy, radius) {
            pixmap.fill_path(
                &core,
                &aa_paint4(pal.surface_bg),
                FillRule::Winding,
                xf,
                None,
            );
            let stroke = Stroke {
                width: (1.0 / s).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&core, &aa_paint4(pal.border_strong), &stroke, xf, None);
        }
    }

    let glyph_color = if hovered {
        rgba_tuple(pal.danger_hover_fg)
    } else {
        rgba_tuple(pal.text_secondary)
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

/// Draw crisp double-stroke selection border without handles:
/// `1px` dark outer contrast stroke (`selection_outer`) + `1.5px` crisp white inner stroke
/// (`selection_stroke`) so selection edges stay legible over any light or dark wallpaper.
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
    let pal = palette();
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);

    // 1. Dark outer contrast stroke (1px visible ring strictly outside the 1.5px white stroke).
    if let Some(outer_rect) = Rect::from_xywh(sel_x - 1.0, sel_y - 1.0, sel_w + 2.0, sel_h + 2.0) {
        let outer_path = PathBuilder::from_rect(outer_rect);
        let outer_stroke = Stroke {
            width: 1.5,
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &outer_path,
            &aa_paint4(pal.selection_outer),
            &outer_stroke,
            xf,
            None,
        );
    }

    // 2. Crisp white 1.5px inner selection stroke.
    if let Some(rect) = Rect::from_xywh(sel_x, sel_y, sel_w, sel_h) {
        let border_path = PathBuilder::from_rect(rect);
        let stroke = Stroke {
            width: 1.5,
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &border_path,
            &aa_paint4(pal.selection_stroke),
            &stroke,
            xf,
            None,
        );
    }
}

/// Draw selection chrome: double-stroke `1px` dark outer + `1.5px` white inner outline,
/// plus 8 crisp white circular corner/edge handles outlined in dark charcoal.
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
    let pal = palette();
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
        width: 1.25,
        ..Stroke::default()
    };
    let fill_paint = aa_paint4(pal.handle_fill);
    let stroke_paint = aa_paint4(pal.handle_stroke);
    let shadow_paint = aa_paint((0, 0, 0, 72));

    for (hx, hy) in handles {
        if let Some(sh) = PathBuilder::from_circle(hx, hy + 0.8, handle_r + 1.0) {
            pixmap.fill_path(&sh, &shadow_paint, FillRule::Winding, xf, None);
        }
        if let Some(circle) = PathBuilder::from_circle(hx, hy, handle_r) {
            pixmap.fill_path(&circle, &fill_paint, FillRule::Winding, xf, None);
            pixmap.stroke_path(&circle, &stroke_paint, &ring_stroke, xf, None);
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

/// Draw a flat-minimal square annotation toolbar button (`r = 6px`).
///
/// - Active: `surface_active` fill + `border_strong` hairline + `text_primary` icon.
/// - Hovered: `surface_hover` fill + `border_subtle` hairline + `text_primary` icon.
/// - Normal: transparent background + `icon_default` icon.
/// - Disabled: muted `icon_disabled` icon without hover highlight.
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
    let pal = palette();
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let radius = CONTROL_RADIUS.min(size * 0.5);
    let px = 1.0 / s;

    let (fill, border, icon_color) = if disabled {
        (None, None, rgba_tuple(pal.icon_disabled))
    } else if active {
        (
            Some(pal.surface_active),
            Some(pal.border_strong),
            rgba_tuple(pal.text_primary),
        )
    } else if hovered {
        (
            Some(pal.surface_hover),
            Some(pal.border_subtle),
            rgba_tuple(pal.text_primary),
        )
    } else {
        (None, None, rgba_tuple(pal.icon_default))
    };

    if let Some(fill_rgba) = fill
        && let Some(path) = rounded_rect_path(x, y, size, size, radius)
    {
        pixmap.fill_path(&path, &aa_paint4(fill_rgba), FillRule::Winding, xf, None);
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
            pixmap.stroke_path(&border_path, &aa_paint4(border_rgba), &stroke, xf, None);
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

/// Draw a circular color swatch dot for the annotation attribute capsule and color picker.
///
/// Selected swatches render a crisp `accent` outer ring; hovered swatches show `border_strong`.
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
    let pal = palette();
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);
    let px = 1.0 / s;

    if selected {
        if let Some(ring) = PathBuilder::from_circle(cx, cy, radius + 2.2) {
            let ring_stroke = Stroke {
                width: 1.5_f32.max(px),
                ..Stroke::default()
            };
            pixmap.stroke_path(&ring, &aa_paint4(pal.accent), &ring_stroke, xf, None);
        }
    } else if hovered && let Some(halo) = PathBuilder::from_circle(cx, cy, radius + 1.8) {
        let halo_stroke = Stroke {
            width: 1.1_f32.max(px),
            ..Stroke::default()
        };
        pixmap.stroke_path(&halo, &aa_paint4(pal.border_strong), &halo_stroke, xf, None);
    }

    if let Some(dot) = PathBuilder::from_circle(cx, cy, radius) {
        pixmap.fill_path(&dot, &aa_paint4(color), FillRule::Winding, xf, None);
        // Subtle border keeps light swatches legible on Light surfaces and dark swatches on Dark.
        let rim_stroke = Stroke {
            width: px.max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&dot, &aa_paint4(pal.border_strong), &rim_stroke, xf, None);
    }
}
