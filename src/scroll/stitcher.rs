//! Fast, deterministic, sticky-header/footer-resilient bidirectional vertical overlap stitcher.

use crate::image_io::RgbaImage;

use super::canvas::StitchedCanvas;
use super::matcher::{
    EXACT_MATCH_MAD, LumaSampling, MatchCandidate, compute_luma_sampling, compute_row_diffs,
    compute_sampled_luma, compute_strip_height, mean_slice, search_downward_match,
    search_downward_match_from_curr_top, search_upward_match, search_upward_match_from_curr_bottom,
    select_downward_strip, strip_mad,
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

/// Narrow strip height used as a high-confidence rescue pass when fast scrolling leaves only
/// ~16–47px of overlap between consecutive frames (up to ~94% viewport displacement per frame).
const RESCUE_STRIP_H: u32 = 16;
const RESCUE_MAX_MAD: f32 = 4.5;
const RESCUE_MAX_OVERLAP_MAD: f32 = 6.0;

/// Outcome of pushing a new video frame into [`ScrollStitcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollFrameStatus {
    /// First baseline frame recorded.
    Initial,
    /// Frame matched with vertical scroll displacement and `delta_y` new rows were incorporated
    /// (appended at bottom on downward scroll or prepended at top on upward scroll).
    Appended { delta_y: u32 },
    /// Frame had negligible change, zero vertical displacement, or revisited already-stitched rows.
    NoMovement,
    /// Overlap match failed (e.g., scrolled too fast with zero overlap); state preserved intact.
    LostSync,
    /// Stitched height or byte safety cap reached; no further rows can be added.
    MaxHeightReached,
}

/// Incremental bidirectional vertical scroll image stitcher operating on straight RGBA8 frames.
///
/// Tracks the stitched dynamic body in O(1) amortized prepend/append storage (`StitchedCanvas`)
/// alongside a live `viewport_y` cursor. Latest sticky header and footer rows are maintained
/// separately so headers appear once at the top, scrolling content stitches seamlessly in either
/// direction, and footers appear once at the very bottom upon [`ScrollStitcher::finish`].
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
    viewport_y: u32,
    last_grow_direction_up: bool,
    canvas: StitchedCanvas,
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
            viewport_y: 0,
            last_grow_direction_up: false,
            canvas: StitchedCanvas::new(),
            prev_luma: Vec::new(),
        }
    }

    /// Current stitched `(width, height)` in physical pixels (including sticky header and footer).
    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.canvas.total_height())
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
            self.viewport_y = 0;
            self.last_grow_direction_up = false;
            self.canvas.reset_with_initial(frame.width, frame.pixels);
            self.prev_luma = prev_luma;
            return ScrollFrameStatus::Initial;
        }

        // Ignore mismatched frame dimensions safely.
        if frame.width != self.width || frame.height != self.frame_h {
            return ScrollFrameStatus::NoMovement;
        }

        if self.canvas.total_height() >= self.max_height {
            return ScrollFrameStatus::MaxHeightReached;
        }

        let curr_luma = compute_sampled_luma(&frame, self.sampling);
        let sampled_w = self.sampling.sampled_w;
        let row_diff = compute_row_diffs(&self.prev_luma, &curr_luma, self.frame_h, sampled_w);
        let mean_diff = mean_slice(&row_diff);
        if mean_diff < STATIC_MEAN_DIFF {
            return ScrollFrameStatus::NoMovement;
        }

        // Full-frame-first strategy: when no sticky bars are currently active, try matching the
        // full viewport (0 sticky margins) in either direction first so blank margins at the
        // top/bottom of a short selection are never mistakenly discarded as sticky chrome.
        let (eff_top, eff_bottom, cand_top, cand_bottom) = self.estimate_sticky_margins(&row_diff);
        let full_first =
            self.sticky_top == 0 && self.sticky_bottom == 0 && (eff_top > 0 || eff_bottom > 0);
        if full_first {
            let (full_down, _) =
                self.find_best_downward_match(&curr_luma, sampled_w, 0, self.frame_h);
            let crisp_down =
                full_down.filter(|m| m.mad <= EXACT_MATCH_MAD && m.overlap_mad <= EXACT_MATCH_MAD);
            let crisp_up = if crisp_down.is_some() {
                None
            } else {
                self.find_best_upward_match(&curr_luma, sampled_w, 0, self.frame_h)
                    .filter(|m| m.mad <= EXACT_MATCH_MAD && m.overlap_mad <= EXACT_MATCH_MAD)
            };
            if let Some(m) = crisp_down {
                return self.apply_downward_scroll(frame, curr_luma, 0, 0, 0, 0, m.delta_y);
            }
            if let Some(m) = crisp_up {
                return self.apply_upward_scroll(frame, curr_luma, 0, 0, 0, 0, m.delta_y);
            }
        }

        let dynamic_top = eff_top;
        let dynamic_bottom = self.frame_h.saturating_sub(eff_bottom);
        let dynamic_h = dynamic_bottom.saturating_sub(dynamic_top);
        if dynamic_h < 4 {
            return ScrollFrameStatus::LostSync;
        }

        let (valid_down, mad_at_zero) =
            self.find_best_downward_match(&curr_luma, sampled_w, dynamic_top, dynamic_bottom);

        // If downward matching failed or was not crisp, check for upward scrolling.
        let need_upward_check =
            valid_down.is_none_or(|m| m.mad > EXACT_MATCH_MAD || m.overlap_mad > EXACT_MATCH_MAD);
        if need_upward_check
            && let Some(up_match) =
                self.find_best_upward_match(&curr_luma, sampled_w, dynamic_top, dynamic_bottom)
        {
            let up_wins = match valid_down {
                None => true,
                Some(dm) => (up_match.mad + up_match.overlap_mad) + 1.0 < (dm.mad + dm.overlap_mad),
            };
            if up_wins {
                return self.apply_upward_scroll(
                    frame,
                    curr_luma,
                    eff_top,
                    eff_bottom,
                    cand_top,
                    cand_bottom,
                    up_match.delta_y,
                );
            }
        }

        let dyn_diffs = &row_diff[dynamic_top as usize..dynamic_bottom as usize];
        let static_rows = dyn_diffs.iter().filter(|&&d| d < STICKY_ROW_DIFF).count();
        let static_ratio = static_rows as f32 / (dyn_diffs.len().max(1) as f32);

        let Some(matched) = valid_down else {
            // Distinguish stationary content with local hover/cursor/animation changes (dy == 0)
            // from true lost sync: when most rows in the dynamic zone did not move, the viewport
            // is not scrolling out of sync.
            if mad_at_zero <= 2.5 || static_ratio >= 0.55 {
                return ScrollFrameStatus::NoMovement;
            }
            return ScrollFrameStatus::LostSync;
        };

        self.apply_downward_scroll(
            frame,
            curr_luma,
            eff_top,
            eff_bottom,
            cand_top,
            cand_bottom,
            matched.delta_y,
        )
    }

    /// Render a fast downsampled RGBA8 thumbnail of the stitched image (or its active growing
    /// edge — bottom tail when scrolling down, top head when scrolling up — when taller than
    /// `max_h` at the target aspect ratio) for real-time HUD preview.
    pub fn render_tail_preview(&self, target_w: u32, max_h: u32) -> Option<RgbaImage> {
        self.canvas
            .render_preview(target_w, max_h, self.last_grow_direction_up)
    }

    /// Finalize the stitch, assembling `[header] + [prepended rows] + [appended rows] + [footer]`
    /// into a single tight [`RgbaImage`].
    pub fn finish(self) -> Option<RgbaImage> {
        self.canvas.finish()
    }

    fn find_best_downward_match(
        &self,
        curr_luma: &[u8],
        sampled_w: usize,
        dynamic_top: u32,
        dynamic_bottom: u32,
    ) -> (Option<MatchCandidate>, f32) {
        let dynamic_h = dynamic_bottom.saturating_sub(dynamic_top);
        if dynamic_h < 4 {
            return (None, f32::INFINITY);
        }
        let strip_h = compute_strip_height(dynamic_h);
        let (mut best, mad_at_zero) = self.find_downward_with_strip_h(
            curr_luma,
            sampled_w,
            dynamic_top,
            dynamic_bottom,
            strip_h,
        );

        // High-speed narrow-overlap rescue pass (recovers up to ~94% viewport displacement).
        if best.is_none() && dynamic_h >= 48 && strip_h > RESCUE_STRIP_H {
            let (rescue, _) = self.find_downward_with_strip_h(
                curr_luma,
                sampled_w,
                dynamic_top,
                dynamic_bottom,
                RESCUE_STRIP_H,
            );
            best = rescue
                .filter(|m| m.mad <= RESCUE_MAX_MAD && m.overlap_mad <= RESCUE_MAX_OVERLAP_MAD);
        }
        (best, mad_at_zero)
    }

    fn find_downward_with_strip_h(
        &self,
        curr_luma: &[u8],
        sampled_w: usize,
        dynamic_top: u32,
        dynamic_bottom: u32,
        strip_h: u32,
    ) -> (Option<MatchCandidate>, f32) {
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
                curr_luma,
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
                    curr_luma,
                    sampled_w,
                    dynamic_top,
                    dynamic_bottom,
                    strip_y,
                    strip_h,
                )
            })
            .filter(|&m| is_valid_match(m, mad_at_zero));

        if valid_down.is_none_or(|m| m.mad > EXACT_MATCH_MAD || m.overlap_mad > EXACT_MATCH_MAD)
            && let Some((fb_match, fb_zero_mad)) = search_downward_match_from_curr_top(
                &self.prev_luma,
                curr_luma,
                sampled_w,
                dynamic_top,
                dynamic_bottom,
                strip_h,
            )
            && is_valid_match(fb_match, fb_zero_mad)
            && valid_down
                .is_none_or(|dm| (fb_match.mad + fb_match.overlap_mad) < (dm.mad + dm.overlap_mad))
        {
            valid_down = Some(fb_match);
        }
        (valid_down, mad_at_zero)
    }

    fn find_best_upward_match(
        &self,
        curr_luma: &[u8],
        sampled_w: usize,
        dynamic_top: u32,
        dynamic_bottom: u32,
    ) -> Option<MatchCandidate> {
        let dynamic_h = dynamic_bottom.saturating_sub(dynamic_top);
        if dynamic_h < 4 {
            return None;
        }
        let strip_h = compute_strip_height(dynamic_h);
        let mut best = self.find_upward_with_strip_h(
            curr_luma,
            sampled_w,
            dynamic_top,
            dynamic_bottom,
            strip_h,
        );

        // High-speed narrow-overlap rescue pass for fast upward scrolling.
        if best.is_none() && dynamic_h >= 48 && strip_h > RESCUE_STRIP_H {
            best = self
                .find_upward_with_strip_h(
                    curr_luma,
                    sampled_w,
                    dynamic_top,
                    dynamic_bottom,
                    RESCUE_STRIP_H,
                )
                .filter(|m| m.mad <= RESCUE_MAX_MAD && m.overlap_mad <= RESCUE_MAX_OVERLAP_MAD);
        }
        best
    }

    fn find_upward_with_strip_h(
        &self,
        curr_luma: &[u8],
        sampled_w: usize,
        dynamic_top: u32,
        dynamic_bottom: u32,
        strip_h: u32,
    ) -> Option<MatchCandidate> {
        let mut valid_up = search_upward_match(
            &self.prev_luma,
            curr_luma,
            sampled_w,
            dynamic_top,
            dynamic_bottom,
            strip_h,
        )
        .and_then(|(m, zero_mad)| is_valid_match(m, zero_mad).then_some(m));

        if valid_up.is_none_or(|m| m.mad > EXACT_MATCH_MAD || m.overlap_mad > EXACT_MATCH_MAD)
            && let Some((fb_match, fb_zero_mad)) = search_upward_match_from_curr_bottom(
                &self.prev_luma,
                curr_luma,
                sampled_w,
                dynamic_top,
                dynamic_bottom,
                strip_h,
            )
            && is_valid_match(fb_match, fb_zero_mad)
            && valid_up
                .is_none_or(|um| (fb_match.mad + fb_match.overlap_mad) < (um.mad + um.overlap_mad))
        {
            valid_up = Some(fb_match);
        }
        valid_up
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

    fn reconcile_sticky_margins(
        &mut self,
        frame: &RgbaImage,
        eff_top: u32,
        eff_bottom: u32,
        cand_top: u32,
        cand_bottom: u32,
    ) {
        let old_dyn_h = self
            .frame_h
            .saturating_sub(self.sticky_top + self.sticky_bottom);
        let old_tail_below = self
            .canvas
            .dynamic_body_height()
            .saturating_sub(self.viewport_y.saturating_add(old_dyn_h));

        // Reconcile top seam between header_rows and dynamic body without changing total_height.
        let cur_header = self.canvas.header_height();
        if self.viewport_y == 0 {
            let new_header_h = if eff_top > self.sticky_top {
                let grow = eff_top - self.sticky_top;
                let trimmed = grow.min(self.canvas.dynamic_body_height());
                self.canvas.trim_dynamic_top(trimmed);
                (cur_header + trimmed).min(self.frame_h)
            } else if eff_top < self.sticky_top {
                let shrink = self.sticky_top - eff_top;
                let flush = shrink.min(cur_header);
                self.canvas.flush_header_tail_to_top_body(flush);
                cur_header - flush
            } else {
                cur_header
            };
            self.canvas.set_header_from_frame(frame, new_header_h);
        } else if eff_top > self.sticky_top {
            self.viewport_y = self.viewport_y.saturating_add(eff_top - self.sticky_top);
        } else if eff_top < self.sticky_top {
            let shrink = self.sticky_top - eff_top;
            if self.viewport_y >= shrink {
                self.viewport_y -= shrink;
            } else {
                let flush = (shrink - self.viewport_y).min(cur_header);
                self.canvas.flush_header_tail_to_top_body(flush);
                self.canvas.truncate_header(cur_header - flush);
                self.viewport_y = 0;
            }
        }
        self.sticky_top = eff_top;

        // Reconcile bottom seam between dynamic body and footer_rows without changing total_height.
        let cur_footer = self.canvas.footer_height();
        if old_tail_below == 0 {
            let new_footer_h = if eff_bottom > self.sticky_bottom {
                let grow = eff_bottom - self.sticky_bottom;
                let trimmed = grow.min(self.canvas.dynamic_body_height());
                self.canvas.trim_dynamic_bottom(trimmed);
                (cur_footer + trimmed).min(self.frame_h)
            } else if eff_bottom < self.sticky_bottom {
                let shrink = self.sticky_bottom - eff_bottom;
                let flush = shrink.min(cur_footer);
                self.canvas.flush_footer_head_to_bottom_body(flush, false);
                cur_footer - flush
            } else {
                cur_footer
            };
            self.canvas.set_footer_from_frame(frame, new_footer_h);
        } else if eff_bottom < self.sticky_bottom {
            let shrink = self.sticky_bottom - eff_bottom;
            if old_tail_below < shrink {
                let flush = (shrink - old_tail_below).min(cur_footer);
                self.canvas.flush_footer_head_to_bottom_body(flush, true);
            }
        }
        self.sticky_bottom = eff_bottom;

        self.prev_cand_top = cand_top;
        self.prev_cand_bottom = cand_bottom;
        self.moving_frames = self.moving_frames.saturating_add(1);
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_downward_scroll(
        &mut self,
        frame: RgbaImage,
        curr_luma: Vec<u8>,
        eff_top: u32,
        eff_bottom: u32,
        cand_top: u32,
        cand_bottom: u32,
        delta_y: u32,
    ) -> ScrollFrameStatus {
        self.reconcile_sticky_margins(&frame, eff_top, eff_bottom, cand_top, cand_bottom);

        let dyn_h = self.frame_h - self.sticky_top - self.sticky_bottom;
        let dyn_body_h = self.canvas.dynamic_body_height();
        let new_viewport_y = self.viewport_y.saturating_add(delta_y);
        let needed_bottom = new_viewport_y.saturating_add(dyn_h);

        if needed_bottom <= dyn_body_h {
            self.viewport_y = new_viewport_y;
            self.prev_luma = curr_luma;
            return ScrollFrameStatus::NoMovement;
        }

        let overflow = needed_bottom - dyn_body_h;
        let remaining = self.max_height.saturating_sub(self.canvas.total_height());
        let append_rows = overflow.min(remaining);
        let dynamic_bottom = self.frame_h - self.sticky_bottom;
        let src_start_y = dynamic_bottom.saturating_sub(overflow);
        let src_end_y = src_start_y + append_rows;

        if append_rows > 0 {
            self.canvas
                .append_dynamic_rows_from_frame(&frame, src_start_y, src_end_y);
            self.frames_stitched = self.frames_stitched.saturating_add(1);
            self.last_grow_direction_up = false;
        }

        self.viewport_y = self.canvas.dynamic_body_height().saturating_sub(dyn_h);
        self.prev_luma = curr_luma;

        if self.canvas.total_height() >= self.max_height || append_rows < overflow {
            ScrollFrameStatus::MaxHeightReached
        } else {
            ScrollFrameStatus::Appended {
                delta_y: append_rows,
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_upward_scroll(
        &mut self,
        frame: RgbaImage,
        curr_luma: Vec<u8>,
        eff_top: u32,
        eff_bottom: u32,
        cand_top: u32,
        cand_bottom: u32,
        delta_y: u32,
    ) -> ScrollFrameStatus {
        self.reconcile_sticky_margins(&frame, eff_top, eff_bottom, cand_top, cand_bottom);

        if delta_y <= self.viewport_y {
            self.viewport_y -= delta_y;
            self.prev_luma = curr_luma;
            return ScrollFrameStatus::NoMovement;
        }

        let overflow = delta_y - self.viewport_y;
        let remaining = self.max_height.saturating_sub(self.canvas.total_height());
        let prepend_rows = overflow.min(remaining);
        let dynamic_top = self.sticky_top;
        let src_end_y = dynamic_top + overflow;
        let src_start_y = src_end_y.saturating_sub(prepend_rows);

        if prepend_rows > 0 {
            self.canvas
                .prepend_dynamic_rows_from_frame(&frame, src_start_y, src_end_y);
            self.frames_stitched = self.frames_stitched.saturating_add(1);
            self.last_grow_direction_up = true;
        }

        self.viewport_y = 0;
        self.prev_luma = curr_luma;

        if self.canvas.total_height() >= self.max_height || prepend_rows < overflow {
            ScrollFrameStatus::MaxHeightReached
        } else {
            ScrollFrameStatus::Appended {
                delta_y: prepend_rows,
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
