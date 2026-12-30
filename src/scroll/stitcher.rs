//! Fast, deterministic, sticky-header/footer-resilient vertical overlap image stitcher.

use crate::image_io::RgbaImage;

use super::matcher::{
    EXACT_MATCH_MAD, LumaSampling, MatchCandidate, compute_luma_sampling, compute_row_diffs,
    compute_sampled_luma, compute_strip_height, mean_slice, search_downward_match,
    search_downward_match_from_curr_top, search_upward_match, select_downward_strip, strip_mad,
};

/// Maximum vertical height (in physical pixels) of a stitched scroll screenshot.
pub const MAX_SCROLL_HEIGHT: u32 = 20_000;

/// Maximum raw RGBA8 memory footprint (256 MiB) allowed for a stitched scroll screenshot.
pub const MAX_SCROLL_BYTES: usize = 256 * 1024 * 1024;

/// Mean frame luma difference below which two consecutive frames are treated as stationary.
const STATIC_MEAN_DIFF: f32 = 1.2;

/// Per-row mean luma difference below which a top/bottom border row is considered static (sticky).
const STICKY_ROW_DIFF: f32 = 2.0;

/// Minimum dynamic middle-zone height required to adopt sticky header/footer margins.
const MIN_DYNAMIC_HEIGHT: u32 = 40;

/// Minimum mean luma difference inside the middle dynamic zone to adopt sticky margins.
const MIN_MIDDLE_MOTION_DIFF: f32 = 3.0;

/// Maximum acceptable grayscale mean absolute difference (0..=255) for an overlap match.
const MATCH_MAD_THRESHOLD: f32 = 14.5;

/// Outcome of pushing a new video frame into [`ScrollStitcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollFrameStatus {
    /// First baseline frame recorded.
    Initial,
    /// Frame matched with downward scroll displacement `delta_y` and new rows were appended.
    Appended { delta_y: u32 },
    /// Frame had negligible change or zero vertical displacement.
    NoMovement,
    /// User scrolled upward (reverse direction); frame ignored without corrupting the stitch.
    ScrolledUp,
    /// Overlap match failed (e.g., scrolled too fast with zero overlap); state preserved intact.
    LostSync,
    /// Stitched height or byte safety cap reached; no further rows can be appended.
    MaxHeightReached,
}

/// Incremental vertical scroll image stitcher operating on straight RGBA8 frames.
///
/// Maintains the stitched body separately from the latest detected sticky footer rows so sticky
/// headers appear once at the top, scrolling content stitches seamlessly in the middle, and sticky
/// footers appear once at the very bottom upon [`ScrollStitcher::finish`].
pub struct ScrollStitcher {
    width: u32,
    frame_h: u32,
    sampling: LumaSampling,
    max_height: u32,
    sticky_top: u32,
    sticky_bottom: u32,
    moving_frames: u32,
    prev_cand_top: u32,
    prev_cand_bottom: u32,
    frames_stitched: u32,
    stitched_body: Vec<u8>,
    footer_rows: Vec<u8>,
    prev_luma: Vec<u8>,
}

impl Default for ScrollStitcher {
    fn default() -> Self {
        Self::new()
    }
}

impl ScrollStitcher {
    /// Create an empty stitcher ready to accept the initial baseline frame.
    pub fn new() -> Self {
        Self {
            width: 0,
            frame_h: 0,
            sampling: LumaSampling::EMPTY,
            max_height: MAX_SCROLL_HEIGHT,
            sticky_top: 0,
            sticky_bottom: 0,
            moving_frames: 0,
            prev_cand_top: 0,
            prev_cand_bottom: 0,
            frames_stitched: 0,
            stitched_body: Vec::new(),
            footer_rows: Vec::new(),
            prev_luma: Vec::new(),
        }
    }

    /// Current stitched `(width, height)` in physical pixels (including any trailing sticky footer).
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.total_height())
    }

    /// Number of frames incorporated into the stitched output (including the initial frame).
    pub fn frames_stitched(&self) -> u32 {
        self.frames_stitched
    }

    /// Push a newly captured RGBA8 frame of the scroll region into the stitcher.
    pub fn push_frame(&mut self, frame: RgbaImage) -> ScrollFrameStatus {
        let expected_len = (frame.width as usize)
            .saturating_mul(frame.height as usize)
            .saturating_mul(4);
        if frame.width == 0 || frame.height == 0 || frame.pixels.len() != expected_len {
            return ScrollFrameStatus::NoMovement;
        }

        // First frame establishes geometry and baseline content.
        if self.width == 0 {
            let sampling = compute_luma_sampling(frame.width);
            let max_height = compute_max_height(frame.width);
            let prev_luma = compute_sampled_luma(&frame, sampling);

            self.width = frame.width;
            self.frame_h = frame.height;
            self.sampling = sampling;
            self.max_height = max_height;
            self.sticky_top = 0;
            self.sticky_bottom = 0;
            self.moving_frames = 0;
            self.prev_cand_top = 0;
            self.prev_cand_bottom = 0;
            self.frames_stitched = 1;
            self.stitched_body = frame.pixels;
            self.footer_rows.clear();
            self.prev_luma = prev_luma;
            return ScrollFrameStatus::Initial;
        }

        // Ignore mismatched frame dimensions safely.
        if frame.width != self.width || frame.height != self.frame_h {
            return ScrollFrameStatus::NoMovement;
        }

        if self.total_height() >= self.max_height {
            return ScrollFrameStatus::MaxHeightReached;
        }

        let curr_luma = compute_sampled_luma(&frame, self.sampling);
        let sampled_w = self.sampling.sampled_w;
        let row_diff = compute_row_diffs(&self.prev_luma, &curr_luma, self.frame_h, sampled_w);
        if mean_slice(&row_diff) < STATIC_MEAN_DIFF {
            return ScrollFrameStatus::NoMovement;
        }

        let (eff_top, eff_bottom, cand_top, cand_bottom) = self.estimate_sticky_margins(&row_diff);
        let dynamic_top = eff_top;
        let dynamic_bottom = self.frame_h.saturating_sub(eff_bottom);
        let dynamic_h = dynamic_bottom.saturating_sub(dynamic_top);
        if dynamic_h < 4 {
            return ScrollFrameStatus::LostSync;
        }

        let strip_h = compute_strip_height(dynamic_h);

        // Primary downward search: anchor a textured band near the bottom of prev_luma's dynamic
        // zone and search upward in curr_luma.
        let primary_strip = select_downward_strip(
            &self.prev_luma,
            sampled_w,
            dynamic_top,
            dynamic_bottom,
            strip_h,
        );
        let mad_at_zero = primary_strip.map_or(f32::INFINITY, |strip_y| {
            strip_mad(
                &self.prev_luma,
                &curr_luma,
                sampled_w,
                strip_y,
                strip_y,
                strip_h,
            )
        });

        let mut valid_down = primary_strip
            .and_then(|strip_y| {
                search_downward_match(
                    &self.prev_luma,
                    &curr_luma,
                    sampled_w,
                    dynamic_top,
                    dynamic_bottom,
                    strip_y,
                    strip_h,
                )
            })
            .filter(|&m| is_valid_match(m, mad_at_zero));

        // Symmetric fallback: anchor a textured strip near the top of curr_luma's dynamic zone
        // and search downward in prev_luma. Recovers large-displacement matches when prev_luma's
        // bottom contains a large blank gap or low-texture margin.
        if valid_down.is_none_or(|m| m.mad > EXACT_MATCH_MAD || m.overlap_mad > EXACT_MATCH_MAD)
            && let Some((fb_match, fb_zero_mad)) = search_downward_match_from_curr_top(
                &self.prev_luma,
                &curr_luma,
                sampled_w,
                dynamic_top,
                dynamic_bottom,
                strip_h,
            )
            && is_valid_match(fb_match, fb_zero_mad)
        {
            let fb_wins = match valid_down {
                None => true,
                Some(dm) => (fb_match.mad + fb_match.overlap_mad) < (dm.mad + dm.overlap_mad),
            };
            if fb_wins {
                valid_down = Some(fb_match);
            }
        }

        // If downward matching failed or was not crisp, check for upward scrolling.
        let need_upward_check =
            valid_down.is_none_or(|m| m.mad > EXACT_MATCH_MAD || m.overlap_mad > EXACT_MATCH_MAD);
        if need_upward_check
            && let Some(up_match) = search_upward_match(
                &self.prev_luma,
                &curr_luma,
                sampled_w,
                dynamic_top,
                dynamic_bottom,
                strip_h,
            )
            && is_valid_match(up_match, mad_at_zero)
        {
            let up_wins = match valid_down {
                None => true,
                Some(dm) => up_match.mad + 1.0 < dm.mad,
            };
            if up_wins {
                return ScrollFrameStatus::ScrolledUp;
            }
        }

        let Some(matched) = valid_down else {
            // Distinguish stationary content with local hover/cursor/animation changes (dy == 0)
            // from true lost sync: when most rows in the dynamic zone did not move, the viewport
            // is not scrolling out of sync.
            let dyn_diffs = &row_diff[dynamic_top as usize..dynamic_bottom as usize];
            let static_rows = dyn_diffs.iter().filter(|&&d| d < STICKY_ROW_DIFF).count();
            let static_ratio = static_rows as f32 / (dyn_diffs.len().max(1) as f32);
            if mad_at_zero <= 2.5 || static_ratio >= 0.55 {
                return ScrollFrameStatus::NoMovement;
            }
            return ScrollFrameStatus::LostSync;
        };

        self.apply_downward_append(
            frame,
            curr_luma,
            eff_top,
            eff_bottom,
            cand_top,
            cand_bottom,
            matched.delta_y,
        )
    }

    /// Render a fast downsampled RGBA8 thumbnail of the stitched image (or its bottom tail when
    /// taller than `max_h` at the target aspect ratio) for real-time HUD preview.
    pub fn render_tail_preview(&self, target_w: u32, max_h: u32) -> Option<RgbaImage> {
        let total_h = self.total_height();
        if self.width == 0 || total_h == 0 || target_w == 0 || max_h == 0 {
            return None;
        }

        let src_w = self.width;
        let out_w = target_w.min(src_w).max(1);
        let scaled_h = ((u64::from(total_h) * u64::from(out_w)) / u64::from(src_w)).max(1);

        let (out_h, src_y_start, src_y_span) = if scaled_h <= u64::from(max_h) {
            (scaled_h as u32, 0u32, total_h)
        } else {
            let span = ((u64::from(max_h) * u64::from(src_w)) / u64::from(out_w))
                .clamp(1, u64::from(total_h)) as u32;
            (max_h, total_h - span, span)
        };

        let row_bytes = (src_w as usize) * 4;
        let body_h = self.body_height();
        let mut out = Vec::with_capacity((out_w as usize) * (out_h as usize) * 4);

        for oy in 0..out_h {
            let sy0 =
                src_y_start + ((u64::from(oy) * u64::from(src_y_span)) / u64::from(out_h)) as u32;
            let sy1 = (src_y_start
                + ((u64::from(oy + 1) * u64::from(src_y_span)) / u64::from(out_h)) as u32)
                .max(sy0 + 1)
                .min(total_h);
            let sy_mid = (sy0 + sy1 - 1) / 2;
            let sample_ys = if sy_mid != sy0 {
                [sy0, sy_mid]
            } else {
                [sy0, sy0]
            };
            let y_count = if sy_mid != sy0 { 2 } else { 1 };

            let row0 = self.row_slice(sample_ys[0], body_h, row_bytes);
            let row1 = self.row_slice(sample_ys[1], body_h, row_bytes);

            for ox in 0..out_w {
                let sx0 = ((u64::from(ox) * u64::from(src_w)) / u64::from(out_w)) as usize;
                let sx1 = (((u64::from(ox + 1) * u64::from(src_w)) / u64::from(out_w)) as usize)
                    .max(sx0 + 1)
                    .min(src_w as usize);
                let sx_mid = (sx0 + sx1 - 1) / 2;
                let x_count = if sx_mid != sx0 { 2 } else { 1 };

                let mut acc = [0u32; 4];
                let rows = [row0, row1];
                let xs = [sx0, sx_mid];
                for r in rows.iter().take(y_count) {
                    for &sx in xs.iter().take(x_count) {
                        let off = sx * 4;
                        acc[0] += u32::from(r[off]);
                        acc[1] += u32::from(r[off + 1]);
                        acc[2] += u32::from(r[off + 2]);
                        acc[3] += u32::from(r[off + 3]);
                    }
                }
                let denom = (y_count * x_count) as u32;
                out.push(((acc[0] + denom / 2) / denom) as u8);
                out.push(((acc[1] + denom / 2) / denom) as u8);
                out.push(((acc[2] + denom / 2) / denom) as u8);
                out.push(((acc[3] + denom / 2) / denom) as u8);
            }
        }

        RgbaImage::new(out_w, out_h, out).ok()
    }

    /// Finalize the stitch, assembling the stitched body and appending the latest sticky footer
    /// once at the bottom into a single tight [`RgbaImage`].
    pub fn finish(mut self) -> Option<RgbaImage> {
        let total_h = self.total_height();
        if self.width == 0 || total_h == 0 {
            return None;
        }
        self.stitched_body.extend_from_slice(&self.footer_rows);
        RgbaImage::new(self.width, total_h, self.stitched_body).ok()
    }

    fn row_bytes(&self) -> usize {
        (self.width as usize).saturating_mul(4)
    }

    fn body_height(&self) -> u32 {
        self.stitched_body
            .len()
            .checked_div(self.row_bytes())
            .unwrap_or(0) as u32
    }

    fn footer_height(&self) -> u32 {
        self.footer_rows
            .len()
            .checked_div(self.row_bytes())
            .unwrap_or(0) as u32
    }

    fn total_height(&self) -> u32 {
        self.body_height().saturating_add(self.footer_height())
    }

    fn row_slice(&self, y: u32, body_h: u32, row_bytes: usize) -> &[u8] {
        if y < body_h {
            let start = (y as usize) * row_bytes;
            &self.stitched_body[start..start + row_bytes]
        } else {
            let fy = (y - body_h) as usize;
            let start = fy * row_bytes;
            &self.footer_rows[start..start + row_bytes]
        }
    }

    fn estimate_sticky_margins(&self, row_diff: &[f32]) -> (u32, u32, u32, u32) {
        let h = self.frame_h;
        if h < MIN_DYNAMIC_HEIGHT + 8 {
            return (0, 0, 0, 0);
        }

        let top_scan_limit = (h / 3).min(h.saturating_sub(48));
        let mut cand_top = 0u32;
        while cand_top < top_scan_limit && row_diff[cand_top as usize] < STICKY_ROW_DIFF {
            cand_top += 1;
        }

        let bottom_scan_floor = ((h * 2) / 3).max(48).min(h);
        let mut bottom_y = h;
        while bottom_y > bottom_scan_floor && row_diff[(bottom_y - 1) as usize] < STICKY_ROW_DIFF {
            bottom_y -= 1;
        }
        let cand_bottom = h - bottom_y;

        let max_clamp = (h * 3) / 10;
        let cand_top = cand_top.min(max_clamp);
        let cand_bottom = cand_bottom.min(max_clamp);

        let middle_start = cand_top as usize;
        let middle_end = h.saturating_sub(cand_bottom) as usize;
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
            let retained_top =
                if self.sticky_top > 0 && mean_slice(&row_diff[..self.sticky_top as usize]) < 3.0 {
                    self.sticky_top
                } else {
                    adopted_top
                };
            let grown_top = adopted_top.min(self.prev_cand_top);

            let retained_bottom = if self.sticky_bottom > 0
                && mean_slice(&row_diff[(h - self.sticky_bottom) as usize..]) < 3.0
            {
                self.sticky_bottom
            } else {
                adopted_bottom
            };
            let grown_bottom = adopted_bottom.min(self.prev_cand_bottom);

            (
                retained_top.max(grown_top).min(max_clamp),
                retained_bottom.max(grown_bottom).min(max_clamp),
            )
        };

        if h.saturating_sub(eff_top + eff_bottom) < MIN_DYNAMIC_HEIGHT {
            eff_top = self.sticky_top;
            eff_bottom = self.sticky_bottom;
        }
        (eff_top, eff_bottom, adopted_top, adopted_bottom)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_downward_append(
        &mut self,
        frame: RgbaImage,
        curr_luma: Vec<u8>,
        eff_top: u32,
        eff_bottom: u32,
        cand_top: u32,
        cand_bottom: u32,
        delta_y: u32,
    ) -> ScrollFrameStatus {
        let rb = self.row_bytes();
        let current_total = self.total_height();
        let remaining = self.max_height.saturating_sub(current_total);
        if remaining == 0 {
            return ScrollFrameStatus::MaxHeightReached;
        }

        // Reconcile stitched_body / footer_rows seam if sticky_bottom grew or shrank.
        if eff_bottom > self.sticky_bottom {
            let trim_rows = (eff_bottom - self.sticky_bottom).min(self.body_height());
            let new_len = self.stitched_body.len() - (trim_rows as usize) * rb;
            self.stitched_body.truncate(new_len);
        } else if eff_bottom < self.sticky_bottom {
            let flush_rows = (self.sticky_bottom - eff_bottom).min(self.footer_height());
            let flush_bytes = (flush_rows as usize) * rb;
            self.stitched_body
                .extend_from_slice(&self.footer_rows[..flush_bytes]);
        }
        self.sticky_top = eff_top;
        self.sticky_bottom = eff_bottom;
        self.prev_cand_top = cand_top;
        self.prev_cand_bottom = cand_bottom;
        self.moving_frames = self.moving_frames.saturating_add(1);

        let dynamic_bottom = self.frame_h - self.sticky_bottom;
        let append_rows = delta_y.min(remaining);
        let src_start_y = dynamic_bottom.saturating_sub(delta_y);
        let src_end_y = src_start_y + append_rows;

        if append_rows > 0 {
            let byte_start = (src_start_y as usize) * rb;
            let byte_end = (src_end_y as usize) * rb;
            self.stitched_body
                .extend_from_slice(&frame.pixels[byte_start..byte_end]);
            self.frames_stitched = self.frames_stitched.saturating_add(1);
        }

        let footer_byte_start = (dynamic_bottom as usize) * rb;
        self.footer_rows.clear();
        self.footer_rows
            .extend_from_slice(&frame.pixels[footer_byte_start..]);
        self.prev_luma = curr_luma;

        if self.total_height() >= self.max_height || append_rows < delta_y {
            ScrollFrameStatus::MaxHeightReached
        } else {
            ScrollFrameStatus::Appended {
                delta_y: append_rows,
            }
        }
    }
}

fn is_valid_match(m: MatchCandidate, mad_at_zero: f32) -> bool {
    m.delta_y > 0
        && m.mad <= MATCH_MAD_THRESHOLD
        && m.overlap_mad <= MATCH_MAD_THRESHOLD
        && (m.mad + 0.5 < mad_at_zero || mad_at_zero > 2.5)
}

fn compute_max_height(width: u32) -> u32 {
    let row_bytes = (width as usize).saturating_mul(4);
    if row_bytes == 0 {
        return 0;
    }
    let byte_cap_rows = (MAX_SCROLL_BYTES / row_bytes).min(u32::MAX as usize) as u32;
    MAX_SCROLL_HEIGHT.min(byte_cap_rows)
}
