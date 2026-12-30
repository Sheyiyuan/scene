//! Low-level path construction, pixel sampling, alpha blending, and premultiplication helpers.

use tiny_skia::{Paint, Path, PathBuilder, Pixmap, Rect};

use crate::image_io::RgbaImage;

const CIRCLE_BEZIER_KAPPA: f32 = 0.552_284_8;

#[inline]
pub(super) fn aa_paint(rgba: [u8; 4]) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    paint
}

pub(super) fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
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

pub(super) fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> Option<Path> {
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

pub(super) fn average_base_block(base: &RgbaImage, x0: u32, y0: u32, x1: u32, y1: u32) -> [u8; 4] {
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
pub(super) fn sample_bilinear_clamped(base: &RgbaImage, fx: f32, fy: f32) -> [u8; 4] {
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
pub(super) fn blend_src_over_premul(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: u8) {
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

/// Fill `[dx0..dx1, dy0..dy1]` in premultiplied RGBA8 `data` with straight-alpha `color`,
/// modulated by optional single-channel `mask_data`.
#[allow(clippy::too_many_arguments)]
pub(super) fn fill_block_masked(
    data: &mut [u8],
    stride_px: usize,
    mask_data: Option<&[u8]>,
    dx0: i32,
    dy0: i32,
    dx1: i32,
    dy1: i32,
    color: [u8; 4],
) {
    if color[3] == 0 {
        return;
    }
    if let Some(mdata) = mask_data {
        for dy in dy0..dy1 {
            let row_off = (dy as usize) * stride_px;
            for dx in dx0..dx1 {
                let px_idx = row_off + dx as usize;
                let ma = mdata[px_idx];
                if ma == 0 {
                    continue;
                }
                let idx = px_idx * 4;
                if ma == 255 && color[3] == 255 {
                    data[idx..idx + 4].copy_from_slice(&color);
                } else {
                    let eff_a = if ma == 255 {
                        color[3]
                    } else {
                        ((u16::from(color[3]) * u16::from(ma) + 127) / 255) as u8
                    };
                    if eff_a > 0 {
                        blend_src_over_premul(
                            &mut data[idx..idx + 4],
                            color[0],
                            color[1],
                            color[2],
                            eff_a,
                        );
                    }
                }
            }
        }
    } else if color[3] == 255 {
        for dy in dy0..dy1 {
            let row_off = (dy as usize) * stride_px;
            for dx in dx0..dx1 {
                let idx = (row_off + dx as usize) * 4;
                data[idx..idx + 4].copy_from_slice(&color);
            }
        }
    } else {
        for dy in dy0..dy1 {
            let row_off = (dy as usize) * stride_px;
            for dx in dx0..dx1 {
                let idx = (row_off + dx as usize) * 4;
                blend_src_over_premul(
                    &mut data[idx..idx + 4],
                    color[0],
                    color[1],
                    color[2],
                    color[3],
                );
            }
        }
    }
}

pub(super) fn straight_rgba_to_premul_pixmap(base: &RgbaImage) -> Option<Pixmap> {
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

pub(super) fn premul_pixmap_to_straight_rgba(pixmap: &Pixmap) -> RgbaImage {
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
