//! Painter's-order layer compositing snapshots and canvas-bounds clip mask helpers.
//!
//! Ensures pixel-sampling primitives (`Mosaic`, `Loupe`) always sample the true composited
//! layers underneath them — never leaking un-mosaiced pixels or ignoring earlier annotations —
//! and clips every annotation strictly to the selection or rounded Pin card bounds.

use tiny_skia::{FillRule, Mask, PathBuilder, Pixmap, Rect, Transform};

use crate::annotate::{Annotation, AnnotationDoc, AnnotationKind};
use crate::image_io::RgbaImage;
use crate::text::TextEngine;

use super::CanvasTransform;
use super::pixel::{
    premul_pixmap_to_straight_rgba, rounded_rect_path, straight_rgba_to_premul_pixmap,
};
use super::render_annotation;

/// Return `true` when rendering `item` reads pixel colors from the underlying composited layers.
///
/// Draft `Loupe` items only draw wireframe outlines and do not sample pixels, keeping drag-create
/// completely allocation-free.
#[inline]
pub(super) fn item_samples_pixels(item: &Annotation, is_draft: bool) -> bool {
    match item.kind {
        AnnotationKind::Mosaic { .. } => true,
        AnnotationKind::Loupe { .. } => !is_draft,
        _ => false,
    }
}

/// Return `true` if any committed item or active draft requires a composited layer snapshot.
pub(super) fn any_item_samples_pixels(doc: &AnnotationDoc, draft: Option<&Annotation>) -> bool {
    doc.items()
        .iter()
        .any(|item| item_samples_pixels(item, false))
        || draft.is_some_and(|item| item_samples_pixels(item, true))
}

/// Build a physical-pixel [`Mask`] matching the canvas destination rect (rounded when
/// `clip_corner_radius_log > 0.0`) so annotations never bleed outside selection or Pin bounds.
pub(super) fn build_canvas_clip_mask(
    pixmap_w: u32,
    pixmap_h: u32,
    xf: &CanvasTransform,
    clip_corner_radius_log: f32,
    viewport_scale: f32,
) -> Option<Mask> {
    let mut mask = Mask::new(pixmap_w, pixmap_h)?;
    let cw_px = xf.base_logical_w * xf.scale_x;
    let ch_px = xf.base_logical_h * xf.scale_y;
    if !xf.origin_x.is_finite()
        || !xf.origin_y.is_finite()
        || !cw_px.is_finite()
        || !ch_px.is_finite()
        || cw_px <= 0.0
        || ch_px <= 0.0
    {
        return Some(mask);
    }

    let r_phys = if clip_corner_radius_log.is_finite() && clip_corner_radius_log > 0.01 {
        clip_corner_radius_log * viewport_scale.max(0.05)
    } else {
        0.0
    };
    if r_phys > 0.01 {
        if let Some(path) = rounded_rect_path(xf.origin_x, xf.origin_y, cw_px, ch_px, r_phys) {
            mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
        }
    } else if let Some(rect) = Rect::from_xywh(xf.origin_x, xf.origin_y, cw_px, ch_px) {
        let path = PathBuilder::from_rect(rect);
        mask.fill_path(&path, FillRule::Winding, false, Transform::identity());
    }
    Some(mask)
}

/// Return `true` when the preview `pixmap` can be snapshotted directly for `Mosaic`/`Loupe`
/// without losing resolution or picking up flip/translucency artifacts (Case 1 fast path).
pub(super) fn can_snapshot_from_preview(
    pixmap: &Pixmap,
    base: &RgbaImage,
    xf: &CanvasTransform,
) -> bool {
    if xf.flip_h || base.width == 0 || base.height == 0 {
        return false;
    }
    let cw_px = xf.base_logical_w * xf.scale_x;
    let ch_px = xf.base_logical_h * xf.scale_y;
    if !cw_px.is_finite() || !ch_px.is_finite() {
        return false;
    }
    if cw_px < base.width as f32 * 0.98 || ch_px < base.height as f32 * 0.98 {
        return false;
    }

    let x0 = xf.origin_x.round() as i32;
    let y0 = xf.origin_y.round() as i32;
    let x1 = (xf.origin_x + cw_px).round() as i32;
    let y1 = (xf.origin_y + ch_px).round() as i32;
    if x0 < 0 || y0 < 0 || x1 > pixmap.width() as i32 || y1 > pixmap.height() as i32 {
        return false;
    }
    if x1 <= x0 || y1 <= y0 {
        return false;
    }

    // Confirm the preview pixmap actually contains an opaque blitted base image rather than a
    // blank transparent buffer or a translucent Pin window (where Case 2 shadow compositing
    // avoids double-applying transparency or reading empty pixels).
    let base_a = base
        .pixel_at(base.width / 2, base.height / 2)
        .map_or(0, |p| p[3]);
    if base_a >= 250 {
        let px = ((x0 + x1) / 2) as u32;
        let py = ((y0 + y1) / 2) as u32;
        let pix_a = pixmap.pixel(px, py).map_or(0, |p| p.alpha());
        if pix_a < 250 {
            return false;
        }
    }
    true
}

/// Extract the canvas physical sub-rectangle `[ox..ox+cw, oy..oy+ch]` from `pixmap` as straight
/// RGBA8 pixels (un-premultiplying premultiplied alpha).
pub(super) fn extract_canvas_subrect_straight_rgba(
    pixmap: &Pixmap,
    xf: &CanvasTransform,
) -> Option<RgbaImage> {
    let cw_px = xf.base_logical_w * xf.scale_x;
    let ch_px = xf.base_logical_h * xf.scale_y;
    let x0 = (xf.origin_x.round() as i32).clamp(0, pixmap.width() as i32);
    let y0 = (xf.origin_y.round() as i32).clamp(0, pixmap.height() as i32);
    let x1 = ((xf.origin_x + cw_px).round() as i32).clamp(x0, pixmap.width() as i32);
    let y1 = ((xf.origin_y + ch_px).round() as i32).clamp(y0, pixmap.height() as i32);
    let w = (x1 - x0) as u32;
    let h = (y1 - y0) as u32;
    if w == 0 || h == 0 {
        return None;
    }

    let src = pixmap.data();
    let src_stride = pixmap.width() as usize;
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let x0_u = x0 as usize;
    let w_u = w as usize;

    for row in 0..h as usize {
        let src_row_start = ((y0 as usize + row) * src_stride + x0_u) * 4;
        let dst_row_start = row * w_u * 4;
        let (src_chunks, _) = src[src_row_start..src_row_start + w_u * 4].as_chunks::<4>();
        let (dst_chunks, _) = out[dst_row_start..dst_row_start + w_u * 4].as_chunks_mut::<4>();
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
    }

    Some(RgbaImage {
        width: w,
        height: h,
        pixels: out,
    })
}

/// Incremental full-resolution unflipped shadow compositor used when previewing zoomed-out
/// (`< 98%`), horizontally flipped, translucent, or offscreen canvases (Case 2).
pub(super) struct ShadowCompositor {
    pixmap: Pixmap,
    xf: CanvasTransform,
    applied_count: usize,
}

impl ShadowCompositor {
    pub(super) fn new(base: &RgbaImage, base_logical_w: f32, base_logical_h: f32) -> Option<Self> {
        let xf = CanvasTransform::from_export(base, base_logical_w, base_logical_h)?;
        let pixmap = straight_rgba_to_premul_pixmap(base)?;
        Some(Self {
            pixmap,
            xf,
            applied_count: 0,
        })
    }

    /// Advance the shadow pixmap through `doc_items[applied_count..target_idx]` in exact painter's
    /// order and return a straight-RGBA8 snapshot of the composited layers below `target_idx`.
    pub(super) fn snapshot_before(
        &mut self,
        base: &RgbaImage,
        doc_items: &[Annotation],
        target_idx: usize,
        text: &mut TextEngine,
    ) -> RgbaImage {
        let limit = target_idx.min(doc_items.len());
        while self.applied_count < limit {
            let item = &doc_items[self.applied_count];
            if item_samples_pixels(item, false) {
                let snap = premul_pixmap_to_straight_rgba(&self.pixmap);
                render_annotation(
                    &mut self.pixmap,
                    Some(&snap),
                    &self.xf,
                    item,
                    false,
                    None,
                    text,
                );
            } else {
                render_annotation(
                    &mut self.pixmap,
                    Some(base),
                    &self.xf,
                    item,
                    false,
                    None,
                    text,
                );
            }
            self.applied_count += 1;
        }
        premul_pixmap_to_straight_rgba(&self.pixmap)
    }
}
