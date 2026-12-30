//! Fast, deterministic, sticky-header/footer-resilient bidirectional vertical overlap stitcher.

use crate::image_io::RgbaImage;

use super::ambiguity::{AmbiguityCheck, is_match_ambiguous, is_region_flat};
use super::canvas::StitchedCanvas;
use super::matcher::{
    EXACT_MATCH_MAD, LumaSampling, MatchCandidate, compute_luma_sampling, compute_row_diffs,
    compute_sampled_luma, compute_strip_height, mean_slice, search_downward_match,
    search_downward_match_from_curr_top, search_upward_match, search_upward_match_from_curr_bottom,
    select_downward_strip, strip_mad,
};
use super::relocate::{RelocationMatch, refine_viewport_anchor, relocate_in_canvas};
use super::sticky::{STICKY_ROW_DIFF, StickyEstimate, StickyState};

/// Maximum vertical height (in physical pixels) of a stitched scroll screenshot.
pub const MAX_SCROLL_HEIGHT: u32 = 20_000;

/// Maximum raw RGBA8 memory footprint (256 MiB) allowed for a stitched scroll screenshot.
pub const MAX_SCROLL_BYTES: usize = 256 * 1024 * 1024;

/// Mean frame luma difference below which two consecutive frames are treated as stationary.
const STATIC_MEAN_DIFF: f32 = 1.2;

/// Maximum acceptable grayscale mean absolute difference (0..=255) for an overlap match.
const MATCH_MAD_THRESHOLD: f32 = 14.5;

/// Maximum MAD accepted for direct `prev_luma` recovery while `in_lost_sync` is active; weaker
/// candidates defer to `CanvasWindow` relocation across the committed canvas.
const LOST_SYNC_DIRECT_MAX_MAD: f32 = 6.0;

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
    /// Viewport cursor was re-anchored inside the already-stitched canvas via `CanvasWindow`
    /// relocation (restoring sync without duplicating rows).
    Relocated,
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
    sticky: StickyState,
    frames_stitched: u32,
    viewport_y: u32,
    last_grow_direction_up: bool,
    in_lost_sync: bool,
    canvas: StitchedCanvas,
    prev_luma: Vec<u8>,
}

struct DownwardSearch {
    best: Option<MatchCandidate>,
    mad_at_zero: f32,
    ambiguous: bool,
}

struct UpwardSearch {
    best: Option<MatchCandidate>,
    ambiguous: bool,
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
            sticky: StickyState::default(),
            frames_stitched: 0,
            viewport_y: 0,
            last_grow_direction_up: false,
            in_lost_sync: false,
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
            self.sticky.reset();
            self.frames_stitched = 1;
            self.viewport_y = 0;
            self.last_grow_direction_up = false;
            self.in_lost_sync = false;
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
            if self.in_lost_sync {
                self.in_lost_sync = false;
                return ScrollFrameStatus::Relocated;
            }
            return ScrollFrameStatus::NoMovement;
        }

        // Full-frame-first strategy: when no sticky bars are currently active, try matching the
        // full viewport (0 sticky margins) in either direction first so blank margins at the
        // top/bottom of a short selection are never mistakenly discarded as sticky chrome.
        let est = self.sticky.estimate(self.frame_h, &row_diff);
        let full_first = self.sticky.top == 0
            && self.sticky.bottom == 0
            && (est.eff_top > 0 || est.eff_bottom > 0);
        if full_first {
            let zero_est = StickyEstimate {
                eff_top: 0,
                eff_bottom: 0,
                cand_top: 0,
                cand_bottom: 0,
            };
            let full_down = self.find_best_downward_match(&curr_luma, sampled_w, 0, self.frame_h);
            let crisp_down = full_down
                .best
                .filter(|m| m.mad <= EXACT_MATCH_MAD && m.overlap_mad <= EXACT_MATCH_MAD);
            let crisp_up = if crisp_down.is_some() {
                None
            } else {
                self.find_best_upward_match(&curr_luma, sampled_w, 0, self.frame_h)
                    .best
                    .filter(|m| m.mad <= EXACT_MATCH_MAD && m.overlap_mad <= EXACT_MATCH_MAD)
            };
            if let Some(m) = crisp_down {
                return self.apply_downward_scroll(frame, curr_luma, zero_est, m.delta_y);
            }
            if let Some(m) = crisp_up {
                return self.apply_upward_scroll(frame, curr_luma, zero_est, m.delta_y);
            }
        }

        let dynamic_top = est.eff_top;
        let dynamic_bottom = self.frame_h.saturating_sub(est.eff_bottom);
        let dynamic_h = dynamic_bottom.saturating_sub(dynamic_top);
        if dynamic_h < 4 {
            self.in_lost_sync = true;
            return ScrollFrameStatus::LostSync;
        }

        let down_res =
            self.find_best_downward_match(&curr_luma, sampled_w, dynamic_top, dynamic_bottom);
        let valid_down = down_res.best.filter(|m| {
            !self.in_lost_sync
                || (m.mad <= LOST_SYNC_DIRECT_MAX_MAD && m.overlap_mad <= LOST_SYNC_DIRECT_MAX_MAD)
        });
        let mad_at_zero = down_res.mad_at_zero;

        // If downward matching failed or was not crisp, check for upward scrolling.
        let need_upward_check =
            valid_down.is_none_or(|m| m.mad > EXACT_MATCH_MAD || m.overlap_mad > EXACT_MATCH_MAD);
        let mut up_ambiguous = false;
        if need_upward_check {
            let up_res =
                self.find_best_upward_match(&curr_luma, sampled_w, dynamic_top, dynamic_bottom);
            up_ambiguous = up_res.ambiguous;
            let valid_up = up_res.best.filter(|m| {
                !self.in_lost_sync
                    || (m.mad <= LOST_SYNC_DIRECT_MAX_MAD
                        && m.overlap_mad <= LOST_SYNC_DIRECT_MAX_MAD)
            });
            if let Some(up_match) = valid_up {
                let up_wins = match valid_down {
                    None => true,
                    Some(dm) => {
                        (up_match.mad + up_match.overlap_mad) + 1.0 < (dm.mad + dm.overlap_mad)
                    }
                };
                if up_wins {
                    return self.apply_upward_scroll(frame, curr_luma, est, up_match.delta_y);
                }
            }
        }

        let dyn_diffs = &row_diff[dynamic_top as usize..dynamic_bottom as usize];
        let static_rows = dyn_diffs.iter().filter(|&&d| d < STICKY_ROW_DIFF).count();
        let static_ratio = static_rows as f32 / (dyn_diffs.len().max(1) as f32);

        let Some(matched) = valid_down else {
            // Stationary content with local hover/cursor/animation changes (dy == 0) when already
            // in sync should stay NoMovement without invoking relocation.
            if !self.in_lost_sync && (mad_at_zero <= 2.5 || static_ratio >= 0.55) {
                return ScrollFrameStatus::NoMovement;
            }
            // Attempt CanvasWindow relocation against the committed dynamic canvas before
            // declaring LostSync, recovering cleanly from fast jumps or returning from blanks.
            let reloc_top = self.sticky.top;
            let reloc_bottom = self.frame_h.saturating_sub(self.sticky.bottom);
            if let Some(reloc) = relocate_in_canvas(
                &self.canvas,
                &curr_luma,
                self.sampling,
                self.viewport_y,
                reloc_top,
                reloc_bottom,
            ) {
                return self.apply_relocation(frame, curr_luma, reloc);
            }
            if down_res.ambiguous
                || up_ambiguous
                || is_region_flat(&curr_luma, sampled_w, dynamic_top, dynamic_h)
                || mad_at_zero <= 2.5
                || static_ratio >= 0.55
            {
                return ScrollFrameStatus::NoMovement;
            }
            self.in_lost_sync = true;
            return ScrollFrameStatus::LostSync;
        };

        self.apply_downward_scroll(frame, curr_luma, est, matched.delta_y)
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

    fn accept_if_unambiguous(
        &self,
        curr_luma: &[u8],
        sampled_w: usize,
        dyn_range: (u32, u32),
        cand: MatchCandidate,
        downward: bool,
        ambiguous: &mut bool,
    ) -> Option<MatchCandidate> {
        let check = AmbiguityCheck {
            prev_luma: &self.prev_luma,
            curr_luma,
            sampled_w,
            dyn_top: dyn_range.0,
            dyn_bottom: dyn_range.1,
            best_dy: cand.delta_y,
            downward,
            best_overlap_mad: cand.overlap_mad,
            match_mad_threshold: MATCH_MAD_THRESHOLD,
        };
        if is_match_ambiguous(&check) {
            // Only suppress LostSync -> NoMovement when the ambiguous candidate was a genuine
            // high-confidence periodic/flat alias; mediocre unrelated matches (e.g. two distant
            // white-background pages aligning line spacing at MAD ~11) still reject bogus growth
            // while reporting LostSync cleanly.
            if cand.overlap_mad <= 4.5 {
                *ambiguous = true;
            }
            None
        } else {
            Some(cand)
        }
    }

    fn find_best_downward_match(
        &self,
        curr_luma: &[u8],
        sampled_w: usize,
        dynamic_top: u32,
        dynamic_bottom: u32,
    ) -> DownwardSearch {
        let dynamic_h = dynamic_bottom.saturating_sub(dynamic_top);
        if dynamic_h < 4 {
            return DownwardSearch {
                best: None,
                mad_at_zero: f32::INFINITY,
                ambiguous: false,
            };
        }
        let strip_h = compute_strip_height(dynamic_h);
        let mut res = self.find_downward_with_strip_h(
            curr_luma,
            sampled_w,
            dynamic_top,
            dynamic_bottom,
            strip_h,
        );

        // High-speed narrow-overlap rescue pass (recovers up to ~94% viewport displacement).
        if res.best.is_none() && !res.ambiguous && dynamic_h >= 48 && strip_h > RESCUE_STRIP_H {
            let rescue = self.find_downward_with_strip_h(
                curr_luma,
                sampled_w,
                dynamic_top,
                dynamic_bottom,
                RESCUE_STRIP_H,
            );
            res.ambiguous |= rescue.ambiguous;
            res.best = rescue
                .best
                .filter(|m| m.mad <= RESCUE_MAX_MAD && m.overlap_mad <= RESCUE_MAX_OVERLAP_MAD);
        }
        res
    }

    fn find_downward_with_strip_h(
        &self,
        curr_luma: &[u8],
        sampled_w: usize,
        dynamic_top: u32,
        dynamic_bottom: u32,
        strip_h: u32,
    ) -> DownwardSearch {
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

        let mut ambiguous = false;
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
            .filter(|&m| is_valid_match(m, mad_at_zero))
            .and_then(|m| {
                self.accept_if_unambiguous(
                    curr_luma,
                    sampled_w,
                    (dynamic_top, dynamic_bottom),
                    m,
                    true,
                    &mut ambiguous,
                )
            });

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
            && let Some(clean) = self.accept_if_unambiguous(
                curr_luma,
                sampled_w,
                (dynamic_top, dynamic_bottom),
                fb_match,
                true,
                &mut ambiguous,
            )
        {
            valid_down = Some(clean);
        }
        DownwardSearch {
            best: valid_down,
            mad_at_zero,
            ambiguous,
        }
    }

    fn find_best_upward_match(
        &self,
        curr_luma: &[u8],
        sampled_w: usize,
        dynamic_top: u32,
        dynamic_bottom: u32,
    ) -> UpwardSearch {
        let dynamic_h = dynamic_bottom.saturating_sub(dynamic_top);
        if dynamic_h < 4 {
            return UpwardSearch {
                best: None,
                ambiguous: false,
            };
        }
        let strip_h = compute_strip_height(dynamic_h);
        let mut res = self.find_upward_with_strip_h(
            curr_luma,
            sampled_w,
            dynamic_top,
            dynamic_bottom,
            strip_h,
        );

        // High-speed narrow-overlap rescue pass for fast upward scrolling.
        if res.best.is_none() && !res.ambiguous && dynamic_h >= 48 && strip_h > RESCUE_STRIP_H {
            let rescue = self.find_upward_with_strip_h(
                curr_luma,
                sampled_w,
                dynamic_top,
                dynamic_bottom,
                RESCUE_STRIP_H,
            );
            res.ambiguous |= rescue.ambiguous;
            res.best = rescue
                .best
                .filter(|m| m.mad <= RESCUE_MAX_MAD && m.overlap_mad <= RESCUE_MAX_OVERLAP_MAD);
        }
        res
    }

    fn find_upward_with_strip_h(
        &self,
        curr_luma: &[u8],
        sampled_w: usize,
        dynamic_top: u32,
        dynamic_bottom: u32,
        strip_h: u32,
    ) -> UpwardSearch {
        let mut ambiguous = false;
        let mut valid_up = search_upward_match(
            &self.prev_luma,
            curr_luma,
            sampled_w,
            dynamic_top,
            dynamic_bottom,
            strip_h,
        )
        .and_then(|(m, zero_mad)| is_valid_match(m, zero_mad).then_some(m))
        .and_then(|m| {
            self.accept_if_unambiguous(
                curr_luma,
                sampled_w,
                (dynamic_top, dynamic_bottom),
                m,
                false,
                &mut ambiguous,
            )
        });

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
            && let Some(clean) = self.accept_if_unambiguous(
                curr_luma,
                sampled_w,
                (dynamic_top, dynamic_bottom),
                fb_match,
                false,
                &mut ambiguous,
            )
        {
            valid_up = Some(clean);
        }
        UpwardSearch {
            best: valid_up,
            ambiguous,
        }
    }

    fn commit_bottom_overflow(
        &mut self,
        frame: RgbaImage,
        curr_luma: Vec<u8>,
        overflow: u32,
        refresh_footer: bool,
    ) -> ScrollFrameStatus {
        let dyn_h = self.frame_h - self.sticky.top - self.sticky.bottom;
        let remaining = self.max_height.saturating_sub(self.canvas.total_height());
        let append_rows = overflow.min(remaining);
        let dynamic_bottom = self.frame_h - self.sticky.bottom;
        let src_start_y = dynamic_bottom.saturating_sub(overflow);
        let src_end_y = src_start_y + append_rows;

        if append_rows > 0 {
            self.canvas
                .append_dynamic_rows_from_frame(&frame, src_start_y, src_end_y);
            self.frames_stitched = self.frames_stitched.saturating_add(1);
            self.last_grow_direction_up = false;
        }
        if refresh_footer && self.sticky.bottom > 0 {
            self.canvas
                .set_footer_from_frame(&frame, self.sticky.bottom);
        }

        self.viewport_y = self.canvas.dynamic_body_height().saturating_sub(dyn_h);
        self.prev_luma = curr_luma;
        self.in_lost_sync = false;

        if self.canvas.total_height() >= self.max_height || append_rows < overflow {
            ScrollFrameStatus::MaxHeightReached
        } else {
            ScrollFrameStatus::Appended {
                delta_y: append_rows,
            }
        }
    }

    fn commit_top_overflow(
        &mut self,
        frame: RgbaImage,
        curr_luma: Vec<u8>,
        overflow: u32,
        refresh_header: bool,
    ) -> ScrollFrameStatus {
        let remaining = self.max_height.saturating_sub(self.canvas.total_height());
        let prepend_rows = overflow.min(remaining);
        let dynamic_top = self.sticky.top;
        let src_end_y = dynamic_top + overflow;
        let src_start_y = src_end_y.saturating_sub(prepend_rows);

        if prepend_rows > 0 {
            self.canvas
                .prepend_dynamic_rows_from_frame(&frame, src_start_y, src_end_y);
            self.frames_stitched = self.frames_stitched.saturating_add(1);
            self.last_grow_direction_up = true;
        }
        if refresh_header && self.sticky.top > 0 {
            self.canvas.set_header_from_frame(&frame, self.sticky.top);
        }

        self.viewport_y = 0;
        self.prev_luma = curr_luma;
        self.in_lost_sync = false;

        if self.canvas.total_height() >= self.max_height || prepend_rows < overflow {
            ScrollFrameStatus::MaxHeightReached
        } else {
            ScrollFrameStatus::Appended {
                delta_y: prepend_rows,
            }
        }
    }

    fn commit_contained_move(&mut self, curr_luma: Vec<u8>, target_y: u32) -> ScrollFrameStatus {
        self.viewport_y = refine_viewport_anchor(
            &self.canvas,
            &curr_luma,
            self.sampling,
            target_y,
            self.sticky.top,
            self.frame_h - self.sticky.bottom,
        );
        self.prev_luma = curr_luma;
        if self.in_lost_sync {
            self.in_lost_sync = false;
            ScrollFrameStatus::Relocated
        } else {
            ScrollFrameStatus::NoMovement
        }
    }

    fn apply_downward_scroll(
        &mut self,
        frame: RgbaImage,
        curr_luma: Vec<u8>,
        est: StickyEstimate,
        delta_y: u32,
    ) -> ScrollFrameStatus {
        self.sticky.reconcile(
            &mut self.canvas,
            &mut self.viewport_y,
            &frame,
            self.frame_h,
            est,
        );

        let dyn_h = self.frame_h - self.sticky.top - self.sticky.bottom;
        let dyn_body_h = self.canvas.dynamic_body_height();
        let new_viewport_y = self.viewport_y.saturating_add(delta_y);
        let needed_bottom = new_viewport_y.saturating_add(dyn_h);

        if needed_bottom <= dyn_body_h {
            return self.commit_contained_move(curr_luma, new_viewport_y);
        }
        self.commit_bottom_overflow(frame, curr_luma, needed_bottom - dyn_body_h, false)
    }

    fn apply_upward_scroll(
        &mut self,
        frame: RgbaImage,
        curr_luma: Vec<u8>,
        est: StickyEstimate,
        delta_y: u32,
    ) -> ScrollFrameStatus {
        self.sticky.reconcile(
            &mut self.canvas,
            &mut self.viewport_y,
            &frame,
            self.frame_h,
            est,
        );

        if delta_y <= self.viewport_y {
            return self.commit_contained_move(curr_luma, self.viewport_y - delta_y);
        }
        self.commit_top_overflow(frame, curr_luma, delta_y - self.viewport_y, false)
    }

    fn apply_relocation(
        &mut self,
        frame: RgbaImage,
        curr_luma: Vec<u8>,
        reloc: RelocationMatch,
    ) -> ScrollFrameStatus {
        match reloc {
            RelocationMatch::Contained { canvas_y } => {
                let dyn_h = self
                    .frame_h
                    .saturating_sub(self.sticky.top + self.sticky.bottom);
                if canvas_y == 0 && self.sticky.top > 0 {
                    self.canvas.set_header_from_frame(&frame, self.sticky.top);
                }
                if canvas_y.saturating_add(dyn_h) == self.canvas.dynamic_body_height()
                    && self.sticky.bottom > 0
                {
                    self.canvas
                        .set_footer_from_frame(&frame, self.sticky.bottom);
                }
                self.viewport_y = canvas_y;
                self.prev_luma = curr_luma;
                self.in_lost_sync = false;
                ScrollFrameStatus::Relocated
            }
            RelocationMatch::ExtendBottom { overflow } => {
                self.commit_bottom_overflow(frame, curr_luma, overflow, true)
            }
            RelocationMatch::ExtendTop { overflow } => {
                self.commit_top_overflow(frame, curr_luma, overflow, true)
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
