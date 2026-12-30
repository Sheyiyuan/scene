//! Pixel-sampling annotation effects: block-average Mosaic, Callout Loupe, and Live Mode wireframes.

use tiny_skia::{
    FillRule, LineCap, Mask, Path, PathBuilder, Pixmap, Stroke, StrokeDash, Transform,
};

use crate::annotate::{
    COLOR_IVORY, DEFAULT_COLOR, LOUPE_SRC_MAX_HALF, LOUPE_SRC_MIN_HALF, LOUPE_VIEW_MAX_HALF,
    LOUPE_ZOOM_MAX, LOUPE_ZOOM_MIN, LoupeShape, is_loupe_callout, normalize_rect,
};
use crate::image_io::RgbaImage;
use crate::text::TextEngine;

use super::CanvasTransform;
use super::pixel::{
    aa_paint, average_base_block, blend_src_over_premul, ellipse_path, fill_block_masked,
    rounded_rect_path, sample_bilinear_clamped,
};

pub(super) fn draw_mosaic(
    pixmap: &mut Pixmap,
    base: Option<&RgbaImage>,
    xf: CanvasTransform,
    rect: (f32, f32, f32, f32),
    block_size: u32,
    clip_mask: Option<&Mask>,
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
            pixmap.fill_path(
                &path,
                &tint,
                FillRule::Winding,
                Transform::identity(),
                clip_mask,
            );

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
                    clip_mask,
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
            pixmap.stroke_path(&path, &halo, &halo_st, Transform::identity(), clip_mask);

            let outline = aa_paint([COLOR_IVORY[0], COLOR_IVORY[1], COLOR_IVORY[2], 195]);
            let out_st = Stroke {
                width: (1.3 * s).max(1.0),
                line_cap: LineCap::Round,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &outline, &out_st, Transform::identity(), clip_mask);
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

    let mask_data = clip_mask.and_then(|m| {
        (m.width() == pixmap.width() && m.height() == pixmap.height()).then(|| m.data())
    });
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
            if avg[3] == 0 {
                continue;
            }

            let (px_a, _) = xf.to_phys(cx0, 0.0);
            let (px_b, _) = xf.to_phys(cx1, 0.0);
            let dx0 = (px_a.min(px_b).floor() as i32).clamp(clip_px0, clip_px1);
            let dx1 = (px_a.max(px_b).ceil() as i32).clamp(clip_px0, clip_px1);
            if dx1 <= dx0 {
                continue;
            }

            fill_block_masked(data, stride_px, mask_data, dx0, dy0, dx1, dy1, avg);
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LoupeSpec {
    pub(super) shape: LoupeShape,
    pub(super) src_cx: f32,
    pub(super) src_cy: f32,
    pub(super) src_rx: f32,
    pub(super) src_ry: f32,
    pub(super) view_cx: f32,
    pub(super) view_cy: f32,
    pub(super) zoom: f32,
    pub(super) accent_color: [u8; 4],
    pub(super) show_badge: bool,
    pub(super) is_draft: bool,
}

#[inline]
pub(super) fn loupe_corner_radius_log(rx: f32, ry: f32) -> f32 {
    let min_half = rx.min(ry);
    (min_half * 0.22).clamp(8.0, 18.0).min(min_half * 0.45)
}

#[inline]
pub(super) fn loupe_shape_path(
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

pub(super) fn draw_loupe(
    pixmap: &mut Pixmap,
    base: Option<&RgbaImage>,
    xf: CanvasTransform,
    spec: LoupeSpec,
    clip_mask: Option<&Mask>,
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
        DEFAULT_COLOR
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
                clip_mask,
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
                clip_mask,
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
            pixmap.stroke_path(&src_path, &halo, &halo_st, Transform::identity(), clip_mask);

            let src_paint = aa_paint([accent[0], accent[1], accent[2], accent[3].max(230)]);
            let src_st = Stroke {
                width: (1.8 * s).max(1.1),
                line_cap: LineCap::Round,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &src_path,
                &src_paint,
                &src_st,
                Transform::identity(),
                clip_mask,
            );
        }

        if show_badge && vx_log >= 22.0 && vy_log >= 16.0 {
            draw_loupe_zoom_pill(pixmap, vpx, vpy + vy_phys, z, s, accent, clip_mask, text);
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
                clip_mask,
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
                clip_mask,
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
                        clip_mask,
                    );

                    let leader_a = ((u16::from(accent[3]) * 235 + 127) / 255) as u8;
                    let leader = aa_paint([accent[0], accent[1], accent[2], leader_a]);
                    let leader_stroke = Stroke {
                        width: (2.0 * s).max(1.2),
                        line_cap: LineCap::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &line,
                        &leader,
                        &leader_stroke,
                        Transform::identity(),
                        clip_mask,
                    );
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
                clip_mask,
            );

            let dash = StrokeDash::new(vec![(6.0 * s).max(2.5), (4.0 * s).max(2.0)], 0.0);
            let halo = aa_paint([10, 12, 16, 110]);
            let halo_st = Stroke {
                width: (3.0 * s).max(1.8),
                line_cap: LineCap::Round,
                dash: dash.clone(),
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &view_path,
                &halo,
                &halo_st,
                Transform::identity(),
                clip_mask,
            );

            let rim = aa_paint([accent[0], accent[1], accent[2], accent[3].max(225)]);
            let rim_st = Stroke {
                width: (1.8 * s).max(1.1),
                line_cap: LineCap::Round,
                dash,
                ..Stroke::default()
            };
            pixmap.stroke_path(&view_path, &rim, &rim_st, Transform::identity(), clip_mask);
        }
        if show_badge && vx_log >= 22.0 && vy_log >= 16.0 {
            draw_loupe_zoom_pill(pixmap, vpx, vpy + vy_phys, z, s, accent, clip_mask, text);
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
                clip_mask,
            );
        }
    }

    // 3. Bilinear magnified pixel sampling with analytical Circle / RoundedRect SDF anti-aliasing.
    let pix_w = pixmap.width() as i32;
    let pix_h = pixmap.height() as i32;
    let canvas_x0 = (xf.origin_x.floor() as i32).clamp(0, pix_w);
    let canvas_y0 = (xf.origin_y.floor() as i32).clamp(0, pix_h);
    let canvas_x1 =
        ((xf.origin_x + xf.base_logical_w * xf.scale_x).ceil() as i32).clamp(canvas_x0, pix_w);
    let canvas_y1 =
        ((xf.origin_y + xf.base_logical_h * xf.scale_y).ceil() as i32).clamp(canvas_y0, pix_h);
    let x_min = ((vpx - vx_phys - 1.0).floor() as i32).clamp(canvas_x0, canvas_x1);
    let x_max = ((vpx + vx_phys + 1.0).ceil() as i32).clamp(canvas_x0, canvas_x1);
    let y_min = ((vpy - vy_phys - 1.0).floor() as i32).clamp(canvas_y0, canvas_y1);
    let y_max = ((vpy + vy_phys + 1.0).ceil() as i32).clamp(canvas_y0, canvas_y1);

    let base_sx = base.width as f32 / xf.base_logical_w;
    let base_sy = base.height as f32 / xf.base_logical_h;
    let flip_sign = if xf.flip_h { -1.0_f32 } else { 1.0_f32 };
    let inv_scale_x_zoom = flip_sign / (xf.scale_x * z);
    let inv_scale_y_zoom = 1.0 / (xf.scale_y * z);
    let rr_rad = view_corner_phys.min(vx_phys).min(vy_phys);
    let rr_bx = (vx_phys - rr_rad).max(0.0);
    let rr_by = (vy_phys - rr_rad).max(0.0);

    let mask_data = clip_mask.and_then(|m| {
        (m.width() == pixmap.width() && m.height() == pixmap.height()).then(|| m.data())
    });
    let data = pixmap.data_mut();
    let stride = pix_w as usize;

    for py in y_min..y_max {
        let dy = (py as f32 + 0.5) - vpy;
        let sample_ly = src_cy + dy * inv_scale_y_zoom;
        let by = sample_ly * base_sy - 0.5;
        let row_off = (py as usize) * stride;
        let qy = dy.abs() - rr_by;

        for px in x_min..x_max {
            let px_idx = row_off + px as usize;
            let mask_a = match mask_data {
                Some(m) => {
                    let ma = m[px_idx];
                    if ma == 0 {
                        continue;
                    }
                    ma
                }
                None => 255,
            };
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
            let cov_a = (f32::from(rgba[3]) * cov).round() as u32;
            let eff_a = if mask_a == 255 {
                cov_a.min(255) as u8
            } else {
                ((cov_a * u32::from(mask_a) + 127) / 255).min(255) as u8
            };
            if eff_a == 0 {
                continue;
            }
            let idx = px_idx * 4;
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
        pixmap.stroke_path(&inner, &ivory, &st, Transform::identity(), clip_mask);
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
        pixmap.stroke_path(&outer, &rim, &st, Transform::identity(), clip_mask);
    }

    // 5. Compact charcoal magnification pill centered at the bottom rim of the loupe.
    if show_badge && vx_log >= 22.0 && vy_log >= 16.0 {
        draw_loupe_zoom_pill(pixmap, vpx, vpy + vy_phys, z, s, accent, clip_mask, text);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_loupe_zoom_pill(
    pixmap: &mut Pixmap,
    cx_phys: f32,
    cy_phys: f32,
    z: f32,
    s: f32,
    accent: [u8; 4],
    clip_mask: Option<&Mask>,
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
            clip_mask,
        );

        let border = aa_paint([label_rgba.0, label_rgba.1, label_rgba.2, 210]);
        let st = Stroke {
            width: (1.0 * s).max(0.8),
            ..Stroke::default()
        };
        pixmap.stroke_path(&pill_path, &border, &st, Transform::identity(), clip_mask);
    }

    text.draw_label_centered_masked(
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
        clip_mask,
    );
}
