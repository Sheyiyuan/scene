//! Collapsible HSV free-color picker popover layout, color slot badge, and pixel-buffer helpers.

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::{
    annotate::PICKER_PRESETS,
    text::TextEngine,
    theme::{self, PANEL_RADIUS, rgba_tuple},
};

use super::{ColorChannel, HitItem, ToolbarHit, ToolbarState, hsv_to_rgb};

pub(super) const PICKER_W: f32 = 216.0;
pub(super) const PICKER_H: f32 = 212.0;
const PICKER_PAD: f32 = 12.0;
const PICKER_SV_W: f32 = PICKER_W - PICKER_PAD * 2.0; // 192.0
const PICKER_SV_H: f32 = 114.0;
const PICKER_HUE_H: f32 = 14.0;
const PICKER_PRESET_SIZE: f32 = 18.0;
const PICKER_PRESET_GAP: f32 = 3.75; // 9 * 18 + 8 * 3.75 = 192.0

pub(super) struct ColorPickerLayout {
    pub panel_rect: Option<(f32, f32, f32, f32)>,
    pub sv_rect: Option<(f32, f32, f32, f32)>,
    pub hue_rect: Option<(f32, f32, f32, f32)>,
}

pub(super) fn build_layout(
    picker_origin: Option<(f32, f32)>,
    items: &mut Vec<HitItem>,
) -> ColorPickerLayout {
    let Some((px, py)) = picker_origin else {
        return ColorPickerLayout {
            panel_rect: None,
            sv_rect: None,
            hue_rect: None,
        };
    };

    let panel_rect = Some((px, py, PICKER_W, PICKER_H));
    let sv = (px + PICKER_PAD, py + PICKER_PAD, PICKER_SV_W, PICKER_SV_H);
    items.push(HitItem {
        hit: ToolbarHit::PickerSv,
        x: sv.0,
        y: sv.1,
        w: sv.2,
        h: sv.3,
    });

    let hue_y = sv.1 + sv.3 + 10.0;
    let hue = (px + PICKER_PAD, hue_y, PICKER_SV_W, PICKER_HUE_H);
    items.push(HitItem {
        hit: ToolbarHit::PickerHue,
        x: hue.0 - 4.0,
        y: hue.1 - 4.0,
        w: hue.2 + 8.0,
        h: hue.3 + 8.0,
    });

    let preset_y = hue_y + PICKER_HUE_H + 10.0;
    let mut sx = px + PICKER_PAD;
    for i in 0..PICKER_PRESETS.len() {
        items.push(HitItem {
            hit: ToolbarHit::PickerPreset(i),
            x: sx,
            y: preset_y,
            w: PICKER_PRESET_SIZE,
            h: PICKER_PRESET_SIZE,
        });
        sx += PICKER_PRESET_SIZE + PICKER_PRESET_GAP;
    }

    ColorPickerLayout {
        panel_rect,
        sv_rect: Some(sv),
        hue_rect: Some(hue),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_color_slot_badge(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    radius: f32,
    rgba: [u8; 4],
    hollow_ring: bool,
    active: bool,
    hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);

    // Outer focus ring when this color channel is active or hovered.
    if (active || hovered)
        && let Some(ring) = PathBuilder::from_circle(cx, cy, radius + 2.6)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        let c = if active {
            pal.accent
        } else {
            pal.border_strong
        };
        p.set_color_rgba8(c[0], c[1], c[2], c[3]);
        let st = Stroke {
            width: if active { 1.7 } else { 1.1 },
            ..Stroke::default()
        };
        pixmap.stroke_path(&ring, &p, &st, xf, None);
    }

    // Subtle checkerboard disc backing to clearly visualize semi-transparent / zero alpha.
    fill_checker_circle(pixmap, cx, cy, radius, scale);

    if hollow_ring {
        // Stroke channel: vivid colored ring + surface-tinted inner hole (opacity via 边透 slider).
        if let Some(ring) = PathBuilder::from_circle(cx, cy, radius - 2.0) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color_rgba8(rgba[0], rgba[1], rgba[2], 255);
            let st = Stroke {
                width: 4.0,
                ..Stroke::default()
            };
            pixmap.stroke_path(&ring, &p, &st, xf, None);
        }
        if let Some(hole) = PathBuilder::from_circle(cx, cy, (radius - 4.1).max(2.0)) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color_rgba8(pal.surface_bg[0], pal.surface_bg[1], pal.surface_bg[2], 244);
            pixmap.fill_path(&hole, &p, FillRule::Winding, xf, None);
        }
    } else {
        // Fill / primary channel: always show the direct vivid RGB swatch (opacity has its own slider).
        if let Some(disc) = PathBuilder::from_circle(cx, cy, radius) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color_rgba8(rgba[0], rgba[1], rgba[2], 255);
            pixmap.fill_path(&disc, &p, FillRule::Winding, xf, None);
        }
    }

    // Crisp hairline border around disc.
    if let Some(rim) = PathBuilder::from_circle(cx, cy, radius) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(
            pal.border_strong[0],
            pal.border_strong[1],
            pal.border_strong[2],
            pal.border_strong[3],
        );
        let st = Stroke {
            width: 0.9,
            ..Stroke::default()
        };
        pixmap.stroke_path(&rim, &p, &st, xf, None);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_hsv_picker_popover(
    pixmap: &mut Pixmap,
    picker_rect: (f32, f32, f32, f32),
    sv_rect: (f32, f32, f32, f32),
    hue_rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    items: &[HitItem],
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let (px, py, pw, ph) = picker_rect;
    theme::draw_capsule(pixmap, px, py, pw, ph, PANEL_RADIUS, true, scale);

    let (hue, sat, val) = state.picker_hsv;
    let xf = Transform::from_scale(scale, scale);

    // 1. SV 2D gradient square rendered at crisp physical resolution.
    fill_sv_square(pixmap, sv_rect, hue, 6.0, scale);
    if let Some(sv_border) =
        theme::rounded_rect_path(sv_rect.0, sv_rect.1, sv_rect.2, sv_rect.3, 6.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(
            pal.border_subtle[0],
            pal.border_subtle[1],
            pal.border_subtle[2],
            pal.border_subtle[3],
        );
        let st = Stroke {
            width: 0.9,
            ..Stroke::default()
        };
        pixmap.stroke_path(&sv_border, &p, &st, xf, None);
    }

    // Current SV crosshair reticle.
    let rx = sv_rect.0 + sat.clamp(0.0, 1.0) * sv_rect.2;
    let ry = sv_rect.1 + (1.0 - val.clamp(0.0, 1.0)) * sv_rect.3;
    if let Some(outer) = PathBuilder::from_circle(rx, ry, 6.0) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(0, 0, 0, 175);
        let st = Stroke {
            width: 2.2,
            ..Stroke::default()
        };
        pixmap.stroke_path(&outer, &p, &st, xf, None);
    }
    if let Some(inner) = PathBuilder::from_circle(rx, ry, 5.2) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(255, 255, 255, 255);
        let st = Stroke {
            width: 1.6,
            ..Stroke::default()
        };
        pixmap.stroke_path(&inner, &p, &st, xf, None);
    }

    // 2. Hue rainbow slider bar.
    fill_hue_bar(pixmap, hue_rect, scale);
    let hx = hue_rect.0 + (hue.rem_euclid(360.0) / 360.0) * hue_rect.2;
    let hy = hue_rect.1 + hue_rect.3 * 0.5;
    let [hr, hg, hb] = hsv_to_rgb(hue, 1.0, 1.0);
    if let Some(hknob) = PathBuilder::from_circle(hx, hy, 6.8) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(hr, hg, hb, 255);
        pixmap.fill_path(&hknob, &fill, FillRule::Winding, xf, None);

        let mut rim = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        rim.set_color_rgba8(255, 255, 255, 250);
        let st = Stroke {
            width: 1.8,
            ..Stroke::default()
        };
        pixmap.stroke_path(&hknob, &rim, &st, xf, None);
    }

    // 3. 9 Quick preset color swatches.
    let active_rgba = state.active_channel_rgba();
    for item in items {
        if let ToolbarHit::PickerPreset(idx) = item.hit
            && let Some(&preset) = PICKER_PRESETS.get(idx)
        {
            let selected = active_rgba[0] == preset[0]
                && active_rgba[1] == preset[1]
                && active_rgba[2] == preset[2];
            let is_hov = hovered == Some(item.hit);
            theme::draw_color_swatch(
                pixmap,
                item.x + item.w * 0.5,
                item.y + item.h * 0.5,
                7.0,
                preset,
                selected,
                is_hov,
                scale,
            );
        }
    }

    // 4. Bottom live swatch + `#RRGGBB` & opacity readout.
    let foot_y = hue_rect.1 + hue_rect.3 + 10.0 + PICKER_PRESET_SIZE + 8.0;
    let sw_x = px + PICKER_PAD;
    let sw_w = 28.0_f32;
    let sw_h = 16.0_f32;
    fill_checker_rect(pixmap, (sw_x, foot_y, sw_w, sw_h), 4.0, scale);
    if active_rgba[3] > 0
        && let Some(rpath) = theme::rounded_rect_path(sw_x, foot_y, sw_w, sw_h, 4.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(
            active_rgba[0],
            active_rgba[1],
            active_rgba[2],
            active_rgba[3],
        );
        pixmap.fill_path(&rpath, &p, FillRule::Winding, xf, None);
    }
    if let Some(rpath) = theme::rounded_rect_path(sw_x, foot_y, sw_w, sw_h, 4.0) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(
            pal.border_strong[0],
            pal.border_strong[1],
            pal.border_strong[2],
            pal.border_strong[3],
        );
        let st = Stroke {
            width: 0.9,
            ..Stroke::default()
        };
        pixmap.stroke_path(&rpath, &p, &st, xf, None);
    }

    let pct = (f32::from(active_rgba[3]) * 100.0 / 255.0).round() as u32;
    let channel_tag = match state.active_channel() {
        ColorChannel::Stroke => "描边",
        ColorChannel::Fill => "填充",
    };
    let hex = format!(
        "#{:02X}{:02X}{:02X} · {}%",
        active_rgba[0], active_rgba[1], active_rgba[2], pct
    );
    text.draw_label(
        pixmap,
        &hex,
        sw_x + sw_w + 8.0,
        foot_y + 1.0,
        122.0,
        11.0,
        true,
        rgba_tuple(pal.text_primary),
        scale,
    );
    text.draw_label_centered(
        pixmap,
        channel_tag,
        px + pw - PICKER_PAD - 28.0,
        foot_y,
        28.0,
        sw_h,
        10.0,
        false,
        rgba_tuple(pal.text_secondary),
        scale,
    );
}

#[inline]
fn blend_premul(dst: &mut [u8], r: u8, g: u8, b: u8, a: u8) {
    let au = u32::from(a);
    let inv = 255 - au;
    let rp = (u32::from(r) * au + 127) / 255;
    let gp = (u32::from(g) * au + 127) / 255;
    let bp = (u32::from(b) * au + 127) / 255;
    dst[0] = (rp + (u32::from(dst[0]) * inv + 127) / 255).min(255) as u8;
    dst[1] = (gp + (u32::from(dst[1]) * inv + 127) / 255).min(255) as u8;
    dst[2] = (bp + (u32::from(dst[2]) * inv + 127) / 255).min(255) as u8;
    dst[3] = (au + (u32::from(dst[3]) * inv + 127) / 255).min(255) as u8;
}

#[inline]
fn rounded_rect_sdf(dx: f32, dy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let rr = r.min(hx).min(hy).max(0.0);
    let qx = dx.abs() - (hx - rr);
    let qy = dy.abs() - (hy - rr);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rr
}

fn fill_sv_square(
    pixmap: &mut Pixmap,
    rect: (f32, f32, f32, f32),
    hue: f32,
    corner_r: f32,
    scale: f32,
) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x0 = rect.0 * scale;
    let y0 = rect.1 * scale;
    let w = (rect.2 * scale).max(1.0);
    let h = (rect.3 * scale).max(1.0);
    let cx = x0 + w * 0.5;
    let cy = y0 + h * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;
    let rr = corner_r * scale;

    let min_x = (x0.floor() as i32 - 1).clamp(0, pw);
    let max_x = ((x0 + w).ceil() as i32 + 1).clamp(0, pw);
    let min_y = (y0.floor() as i32 - 1).clamp(0, ph);
    let max_y = ((y0 + h).ceil() as i32 + 1).clamp(0, ph);

    let [hr, hg, hb] = hsv_to_rgb(hue, 1.0, 1.0);
    let hrf = f32::from(hr);
    let hgf = f32::from(hg);
    let hbf = f32::from(hb);

    let stride = pixmap.width() as usize;
    let data = pixmap.data_mut();

    for py in min_y..max_y {
        let fy = py as f32 + 0.5;
        let v = (1.0 - (fy - y0) / h).clamp(0.0, 1.0);
        let dy = fy - cy;
        let row = (py as usize) * stride;
        for px in min_x..max_x {
            let fx = px as f32 + 0.5;
            let cov = (0.5 - rounded_rect_sdf(fx - cx, dy, hx, hy, rr)).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let s = ((fx - x0) / w).clamp(0.0, 1.0);
            let r = ((255.0 * (1.0 - s) + hrf * s) * v)
                .round()
                .clamp(0.0, 255.0) as u8;
            let g = ((255.0 * (1.0 - s) + hgf * s) * v)
                .round()
                .clamp(0.0, 255.0) as u8;
            let b = ((255.0 * (1.0 - s) + hbf * s) * v)
                .round()
                .clamp(0.0, 255.0) as u8;
            let a = (cov * 255.0).round() as u8;
            let idx = (row + px as usize) * 4;
            blend_premul(&mut data[idx..idx + 4], r, g, b, a);
        }
    }
}

fn fill_hue_bar(pixmap: &mut Pixmap, rect: (f32, f32, f32, f32), scale: f32) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x0 = rect.0 * scale;
    let y0 = rect.1 * scale;
    let w = (rect.2 * scale).max(1.0);
    let h = (rect.3 * scale).max(1.0);
    let cx = x0 + w * 0.5;
    let cy = y0 + h * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;
    let rr = hy;

    let min_x = (x0.floor() as i32 - 1).clamp(0, pw);
    let max_x = ((x0 + w).ceil() as i32 + 1).clamp(0, pw);
    let min_y = (y0.floor() as i32 - 1).clamp(0, ph);
    let max_y = ((y0 + h).ceil() as i32 + 1).clamp(0, ph);

    let stride = pixmap.width() as usize;
    let data = pixmap.data_mut();

    for py in min_y..max_y {
        let fy = py as f32 + 0.5;
        let dy = fy - cy;
        let row = (py as usize) * stride;
        for px in min_x..max_x {
            let fx = px as f32 + 0.5;
            let cov = (0.5 - rounded_rect_sdf(fx - cx, dy, hx, hy, rr)).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let hue = (((fx - x0) / w).clamp(0.0, 1.0)) * 360.0;
            let [r, g, b] = hsv_to_rgb(hue, 1.0, 1.0);
            let a = (cov * 255.0).round() as u8;
            let idx = (row + px as usize) * 4;
            blend_premul(&mut data[idx..idx + 4], r, g, b, a);
        }
    }
}

fn fill_checker_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, radius: f32, scale: f32) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let pcx = cx * scale;
    let pcy = cy * scale;
    let pr = radius * scale;
    let cell = (3.5 * scale).max(2.0);

    let min_x = ((pcx - pr).floor() as i32 - 1).clamp(0, pw);
    let max_x = ((pcx + pr).ceil() as i32 + 1).clamp(0, pw);
    let min_y = ((pcy - pr).floor() as i32 - 1).clamp(0, ph);
    let max_y = ((pcy + pr).ceil() as i32 + 1).clamp(0, ph);

    let pal = theme::palette();
    let stride = pixmap.width() as usize;
    let data = pixmap.data_mut();

    for py in min_y..max_y {
        let dy = (py as f32 + 0.5) - pcy;
        let cy_idx = (py as f32 / cell).floor() as i32;
        let row = (py as usize) * stride;
        for px in min_x..max_x {
            let dx = (px as f32 + 0.5) - pcx;
            let cov = (0.5 - (dx.hypot(dy) - pr)).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let cx_idx = (px as f32 / cell).floor() as i32;
            let c = if (cx_idx + cy_idx) % 2 == 0 {
                pal.checker_light
            } else {
                pal.checker_dark
            };
            let a = (cov * 255.0).round() as u8;
            let idx = (row + px as usize) * 4;
            blend_premul(&mut data[idx..idx + 4], c[0], c[1], c[2], a);
        }
    }
}

fn fill_checker_rect(pixmap: &mut Pixmap, rect: (f32, f32, f32, f32), corner_r: f32, scale: f32) {
    let pal = theme::palette();
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x0 = rect.0 * scale;
    let y0 = rect.1 * scale;
    let w = (rect.2 * scale).max(1.0);
    let h = (rect.3 * scale).max(1.0);
    let cx = x0 + w * 0.5;
    let cy = y0 + h * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;
    let rr = corner_r * scale;
    let cell = (4.0 * scale).max(2.0);

    let min_x = (x0.floor() as i32 - 1).clamp(0, pw);
    let max_x = ((x0 + w).ceil() as i32 + 1).clamp(0, pw);
    let min_y = (y0.floor() as i32 - 1).clamp(0, ph);
    let max_y = ((y0 + h).ceil() as i32 + 1).clamp(0, ph);

    let stride = pixmap.width() as usize;
    let data = pixmap.data_mut();

    for py in min_y..max_y {
        let fy = py as f32 + 0.5;
        let dy = fy - cy;
        let cy_idx = (fy / cell).floor() as i32;
        let row = (py as usize) * stride;
        for px in min_x..max_x {
            let fx = px as f32 + 0.5;
            let cov = (0.5 - rounded_rect_sdf(fx - cx, dy, hx, hy, rr)).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let cx_idx = (fx / cell).floor() as i32;
            let c = if (cx_idx + cy_idx) % 2 == 0 {
                pal.checker_light
            } else {
                pal.checker_dark
            };
            let a = (cov * 255.0).round() as u8;
            let idx = (row + px as usize) * 4;
            blend_premul(&mut data[idx..idx + 4], c[0], c[1], c[2], a);
        }
    }
}
