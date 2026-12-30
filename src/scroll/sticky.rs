//! Sticky header/footer margin estimation and seam reconciliation for [`super::ScrollStitcher`].

use crate::image_io::RgbaImage;

use super::canvas::StitchedCanvas;
use super::matcher::mean_slice;

/// Per-row mean luma difference below which a top/bottom border row is considered static (sticky).
pub(super) const STICKY_ROW_DIFF: f32 = 2.0;

/// Minimum dynamic middle-zone height required to adopt sticky header/footer margins.
const MIN_DYNAMIC_HEIGHT: u32 = 40;

/// Minimum mean luma difference inside the middle dynamic zone to adopt sticky margins.
const MIN_MIDDLE_MOTION_DIFF: f32 = 3.0;

#[derive(Debug, Default, Clone, Copy)]
pub(super) struct StickyState {
    pub(super) top: u32,
    pub(super) bottom: u32,
    pub(super) moving_frames: u32,
    pub(super) prev_cand_top: u32,
    pub(super) prev_cand_bottom: u32,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct StickyEstimate {
    pub(super) eff_top: u32,
    pub(super) eff_bottom: u32,
    pub(super) cand_top: u32,
    pub(super) cand_bottom: u32,
}

impl StickyState {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn estimate(&self, frame_h: u32, row_diff: &[f32]) -> StickyEstimate {
        if frame_h < MIN_DYNAMIC_HEIGHT + 8 {
            return StickyEstimate {
                eff_top: 0,
                eff_bottom: 0,
                cand_top: 0,
                cand_bottom: 0,
            };
        }

        let top_scan_limit = (frame_h / 3).min(frame_h.saturating_sub(48));
        let mut cand_top = 0u32;
        while cand_top < top_scan_limit && row_diff[cand_top as usize] < STICKY_ROW_DIFF {
            cand_top += 1;
        }

        let bottom_scan_floor = ((frame_h * 2) / 3).max(48).min(frame_h);
        let mut bottom_y = frame_h;
        while bottom_y > bottom_scan_floor && row_diff[(bottom_y - 1) as usize] < STICKY_ROW_DIFF {
            bottom_y -= 1;
        }
        let cand_bottom = frame_h - bottom_y;

        let max_clamp = (frame_h * 3) / 10;
        let cand_top = cand_top.min(max_clamp);
        let cand_bottom = cand_bottom.min(max_clamp);

        let middle_start = cand_top as usize;
        let middle_end = frame_h.saturating_sub(cand_bottom) as usize;
        let middle_h = middle_end.saturating_sub(middle_start) as u32;
        let middle_mean = if middle_h > 0 {
            mean_slice(&row_diff[middle_start..middle_end])
        } else {
            0.0
        };

        let (adopted_top, adopted_bottom) =
            if middle_h >= MIN_DYNAMIC_HEIGHT && middle_mean >= MIN_MIDDLE_MOTION_DIFF {
                (cand_top, cand_bottom)
            } else {
                (0, 0)
            };

        let (mut eff_top, mut eff_bottom) = if self.moving_frames == 0 {
            (adopted_top, adopted_bottom)
        } else {
            // Keep existing sticky margins while their rows remain mostly static; relax if those
            // rows actually start scrolling, and only grow when observed across consecutive moves.
            let retained_top = if self.top > 0 && mean_slice(&row_diff[..self.top as usize]) < 3.0 {
                self.top
            } else {
                adopted_top
            };
            let grown_top = adopted_top.min(self.prev_cand_top);

            let retained_bottom = if self.bottom > 0
                && mean_slice(&row_diff[(frame_h - self.bottom) as usize..]) < 3.0
            {
                self.bottom
            } else {
                adopted_bottom
            };
            let grown_bottom = adopted_bottom.min(self.prev_cand_bottom);

            (
                retained_top.max(grown_top).min(max_clamp),
                retained_bottom.max(grown_bottom).min(max_clamp),
            )
        };

        if frame_h.saturating_sub(eff_top + eff_bottom) < MIN_DYNAMIC_HEIGHT {
            eff_top = self.top;
            eff_bottom = self.bottom;
        }
        StickyEstimate {
            eff_top,
            eff_bottom,
            cand_top: adopted_top,
            cand_bottom: adopted_bottom,
        }
    }

    pub(super) fn reconcile(
        &mut self,
        canvas: &mut StitchedCanvas,
        viewport_y: &mut u32,
        frame: &RgbaImage,
        frame_h: u32,
        est: StickyEstimate,
    ) {
        let old_dyn_h = frame_h.saturating_sub(self.top + self.bottom);
        let old_tail_below = canvas
            .dynamic_body_height()
            .saturating_sub(viewport_y.saturating_add(old_dyn_h));

        // Reconcile top seam between header_rows and dynamic body without changing total_height.
        let cur_header = canvas.header_height();
        if *viewport_y == 0 {
            let new_header_h = if est.eff_top > self.top {
                let grow = est.eff_top - self.top;
                let trimmed = grow.min(canvas.dynamic_body_height());
                canvas.trim_dynamic_top(trimmed);
                (cur_header + trimmed).min(frame_h)
            } else if est.eff_top < self.top {
                let shrink = self.top - est.eff_top;
                let flush = shrink.min(cur_header);
                canvas.flush_header_tail_to_top_body(flush);
                cur_header - flush
            } else {
                cur_header
            };
            canvas.set_header_from_frame(frame, new_header_h);
        } else if est.eff_top > self.top {
            *viewport_y = viewport_y.saturating_add(est.eff_top - self.top);
        } else if est.eff_top < self.top {
            let shrink = self.top - est.eff_top;
            if *viewport_y >= shrink {
                *viewport_y -= shrink;
            } else {
                let flush = (shrink - *viewport_y).min(cur_header);
                canvas.flush_header_tail_to_top_body(flush);
                canvas.truncate_header(cur_header - flush);
                *viewport_y = 0;
            }
        }
        self.top = est.eff_top;

        // Reconcile bottom seam between dynamic body and footer_rows without changing total_height.
        let cur_footer = canvas.footer_height();
        if old_tail_below == 0 {
            let new_footer_h = if est.eff_bottom > self.bottom {
                let grow = est.eff_bottom - self.bottom;
                let trimmed = grow.min(canvas.dynamic_body_height());
                canvas.trim_dynamic_bottom(trimmed);
                (cur_footer + trimmed).min(frame_h)
            } else if est.eff_bottom < self.bottom {
                let shrink = self.bottom - est.eff_bottom;
                let flush = shrink.min(cur_footer);
                canvas.flush_footer_head_to_bottom_body(flush, false);
                cur_footer - flush
            } else {
                cur_footer
            };
            canvas.set_footer_from_frame(frame, new_footer_h);
        } else if est.eff_bottom < self.bottom {
            let shrink = self.bottom - est.eff_bottom;
            if old_tail_below < shrink {
                let flush = (shrink - old_tail_below).min(cur_footer);
                canvas.flush_footer_head_to_bottom_body(flush, true);
            }
        }
        self.bottom = est.eff_bottom;

        self.prev_cand_top = est.cand_top;
        self.prev_cand_bottom = est.cand_bottom;
        self.moving_frames = self.moving_frames.saturating_add(1);
    }
}
