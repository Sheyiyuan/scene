//! High-performance RGBA8 image blitting, `wl_shm::Format::Argb8888` pixel conversion,
//! and the 8x lossless physical-pixel magnifier card.

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::text::TextEngine;

use super::primitives::{draw_capsule, rounded_rect_path};
use super::{
    MAGNIFIER_CARD_H, MAGNIFIER_CARD_W, PANEL_RADIUS, aa_paint4, palette, rgba_tuple, safe_scale,
};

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
    let pal = palette();
    let s = safe_scale(scale);
    let xf = Transform::from_scale(s, s);

    // 1. Floating capsule card body.
    draw_capsule(
        pixmap,
        card_x,
        card_y,
        MAGNIFIER_CARD_W,
        MAGNIFIER_CARD_H,
        PANEL_RADIUS,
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
                let c = if (gx + gy) & 1 == 0 {
                    pal.magnifier_oob_a
                } else {
                    pal.magnifier_oob_b
                };
                (c[0], c[1], c[2])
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
    grid_paint.set_color_rgba8(
        pal.magnifier_grid[0],
        pal.magnifier_grid[1],
        pal.magnifier_grid[2],
        pal.magnifier_grid[3],
    );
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
        pixmap.stroke_path(&path, &aa_paint4(pal.selection_outer), &st, xf, None);
    }
    if let Some(inner_r) = Rect::from_xywh(center_x, center_y, CELL_LOGICAL, CELL_LOGICAL) {
        let path = PathBuilder::from_rect(inner_r);
        let st = Stroke {
            width: 1.25,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &aa_paint4(pal.selection_stroke), &st, xf, None);
    }

    // Viewport frame border.
    if let Some(vp_border) = rounded_rect_path(vp_x, vp_y, vp_w, vp_h, 4.0) {
        let st = Stroke {
            width: (1.0 / s).max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&vp_border, &aa_paint4(pal.border_subtle), &st, xf, None);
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
        rgba_tuple(pal.text_secondary),
        s,
    );

    // Live color swatch + HEX / RGB readout.
    let row2_y = row1_y + 18.0;
    let swatch_size = 12.0;
    if let Some(swatch) = rounded_rect_path(info_x, row2_y + 1.5, swatch_size, swatch_size, 3.0) {
        pixmap.fill_path(
            &swatch,
            &aa_paint4([cr, cg, cb, 255]),
            FillRule::Winding,
            xf,
            None,
        );
        let st = Stroke {
            width: (1.0 / s).max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&swatch, &aa_paint4(pal.border_strong), &st, xf, None);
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
        rgba_tuple(pal.text_primary),
        s,
    );

    // Shortcut hint row.
    let row3_y = row2_y + 20.0;
    let hint = if show_rgb {
        "[C] 复制  [Space] HEX"
    } else {
        "[C] 复制  [Space] RGB"
    };
    text.draw_label(
        pixmap,
        hint,
        info_x,
        row3_y,
        info_w,
        9.5,
        false,
        rgba_tuple(pal.text_secondary),
        s,
    );
}
