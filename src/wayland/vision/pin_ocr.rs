//! Interactive clickable OCR text-box overlay for floating [`crate::wayland::pin::PinWindow`]s.

use std::time::{Duration, Instant};

use tiny_skia::{FillRule, Paint, Pixmap, Stroke, Transform};

use crate::{
    geometry::PinTransform,
    theme::{self, CONTROL_RADIUS},
    vision::OcrTextBlock,
};

/// Duration of the accent flash after clicking a recognized OCR text block to copy it.
pub const COPIED_FLASH_DURATION: Duration = Duration::from_millis(450);

/// Interactive OCR text-box overlay state attached to a floating pin window.
#[derive(Debug, Clone)]
pub struct PinOcrOverlay {
    pub blocks: Vec<OcrTextBlock>,
    /// Physical image dimensions `(width, height)` in which `blocks[*].px_rect` were detected.
    pub image_size: (u32, u32),
    /// Horizontal flip state of the pin when OCR ran (so subsequent `PinFlipH` toggles mirror boxes).
    pub exported_flipped_h: bool,
    pub hovered_block: Option<usize>,
    pub copied_block: Option<usize>,
    pub copied_until: Option<Instant>,
}

impl PinOcrOverlay {
    /// Construct a new interactive pin OCR overlay from recognized blocks.
    pub fn new(
        blocks: Vec<OcrTextBlock>,
        image_size: (u32, u32),
        exported_flipped_h: bool,
    ) -> Self {
        Self {
            blocks,
            image_size,
            exported_flipped_h,
            hovered_block: None,
            copied_block: None,
            copied_until: None,
        }
    }

    /// Map block `idx`'s physical pixel bounding box into surface-local logical coordinates
    /// `(x, y, w, h)`, accounting for pin zoom, shadow padding, and horizontal flip.
    pub fn block_surface_rect(
        &self,
        idx: usize,
        transform: &PinTransform,
    ) -> Option<(f32, f32, f32, f32)> {
        if transform.collapsed {
            return None;
        }
        let block = self.blocks.get(idx)?;
        let iw = self.image_size.0.max(1) as f32;
        let ih = self.image_size.1.max(1) as f32;
        let bw = transform.base_w.max(1) as f32;
        let bh = transform.base_h.max(1) as f32;
        let zoom = transform.zoom.max(0.05);
        let pad = transform.shadow_pad as f32;

        let min_x = (block.px_rect[0] as f32).clamp(0.0, iw);
        let min_y = (block.px_rect[1] as f32).clamp(0.0, ih);
        let max_x = (block.px_rect[2] as f32).clamp(min_x, iw);
        let max_y = (block.px_rect[3] as f32).clamp(min_y, ih);

        let cx0 = (min_x / iw) * bw;
        let cx1 = (max_x / iw) * bw;
        let cy0 = (min_y / ih) * bh;
        let cy1 = (max_y / ih) * bh;

        // `export_image` already mirrors pixels when `exported_flipped_h` is true, so mirror
        // boxes if and only if the current visual flip state differs from when OCR ran.
        let (vx0, vx1) = if transform.flipped_h != self.exported_flipped_h {
            (bw - cx1, bw - cx0)
        } else {
            (cx0, cx1)
        };

        let sx = pad + vx0 * zoom;
        let sy = pad + cy0 * zoom;
        let sw = ((vx1 - vx0) * zoom).max(4.0);
        let sh = ((cy1 - cy0) * zoom).max(4.0);
        Some((sx, sy, sw, sh))
    }

    /// Hit-test a surface-local logical coordinate against recognized OCR text boxes.
    ///
    /// Returns the smallest enclosing block index if multiple boxes overlap.
    pub fn hit_test(&self, transform: &PinTransform, pos: (f64, f64)) -> Option<usize> {
        if transform.collapsed {
            return None;
        }
        let px = pos.0 as f32;
        let py = pos.1 as f32;
        let mut best: Option<(usize, f32)> = None;
        for idx in 0..self.blocks.len() {
            let Some((x, y, w, h)) = self.block_surface_rect(idx, transform) else {
                continue;
            };
            if px >= x && px <= x + w && py >= y && py <= y + h {
                let area = w * h;
                if best.is_none_or(|(_, best_area)| area < best_area) {
                    best = Some((idx, area));
                }
            }
        }
        best.map(|(idx, _)| idx)
    }

    /// Update hovered block index; returns `true` if hover state changed.
    pub fn set_hovered(&mut self, hit: Option<usize>) -> bool {
        if self.hovered_block != hit {
            self.hovered_block = hit;
            true
        } else {
            false
        }
    }

    /// Mark block `idx` as freshly copied for a brief visual highlight flash.
    pub fn mark_copied(&mut self, idx: usize, now: Instant) {
        self.copied_block = Some(idx);
        self.copied_until = Some(now + COPIED_FLASH_DURATION);
    }

    /// Clear the copied flash once its deadline has passed. Returns `true` if state changed.
    pub fn clear_expired_flash(&mut self, now: Instant) -> bool {
        if let Some(until) = self.copied_until
            && now >= until
        {
            self.copied_block = None;
            self.copied_until = None;
            return true;
        }
        false
    }

    /// Return the recognized text for block `idx`.
    pub fn block_text(&self, idx: usize) -> Option<&str> {
        self.blocks.get(idx).map(|b| b.text.as_str())
    }

    /// Render flat-minimal OCR text-box highlights onto `pixmap` using the active Dark/Light palette.
    pub fn render(
        &self,
        pixmap: &mut Pixmap,
        transform: &PinTransform,
        scale_f: f32,
        now: Instant,
    ) {
        if transform.collapsed || self.blocks.is_empty() {
            return;
        }
        let pal = theme::palette();
        let xf = Transform::from_scale(scale_f, scale_f);
        let px_line = (1.0 / scale_f.max(0.5)).max(0.85);
        let active_copied = self
            .copied_until
            .filter(|&until| now < until)
            .and(self.copied_block);

        for idx in 0..self.blocks.len() {
            let Some((x, y, w, h)) = self.block_surface_rect(idx, transform) else {
                continue;
            };
            let is_copied = active_copied == Some(idx);
            let is_hovered = self.hovered_block == Some(idx);

            let (fill_a, stroke_a, stroke_w) = if is_copied {
                (96u8, 255u8, px_line * 1.8)
            } else if is_hovered {
                (52u8, 232u8, px_line * 1.45)
            } else {
                (22u8, 136u8, px_line)
            };

            let radius = (CONTROL_RADIUS * 0.5).min(w * 0.25).min(h * 0.25);
            let Some(path) = theme::rounded_rect_path(x, y, w, h, radius) else {
                continue;
            };

            let mut fill_paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            fill_paint.set_color_rgba8(pal.accent[0], pal.accent[1], pal.accent[2], fill_a);
            pixmap.fill_path(&path, &fill_paint, FillRule::Winding, xf, None);

            // Subtle contrast halo ensures crisp box legibility over arbitrary screenshot colors.
            let mut halo_paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            halo_paint.set_color_rgba8(
                pal.selection_outer[0],
                pal.selection_outer[1],
                pal.selection_outer[2],
                if is_hovered || is_copied { 130 } else { 72 },
            );
            let halo_st = Stroke {
                width: stroke_w + px_line * 1.2,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &halo_paint, &halo_st, xf, None);

            let mut stroke_paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            stroke_paint.set_color_rgba8(pal.accent[0], pal.accent[1], pal.accent[2], stroke_a);
            let st = Stroke {
                width: stroke_w,
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &stroke_paint, &st, xf, None);
        }
    }
}
