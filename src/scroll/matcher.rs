//! Low-level grayscale luma projection, strip texture scoring, and coarse-to-fine overlap search.

use crate::image_io::RgbaImage;

/// Near-exact match MAD threshold below which ambiguity-margin filtering is unnecessary.
const EXACT_MATCH_MAD: f32 = 2.5;

/// Minimum margin between best match MAD and distant non-matching baseline MAD when not near-exact.
const MATCH_DISTINCT_MARGIN: f32 = 3.0;

/// Clear vertical-gradient threshold for accepting a slid-up template strip without climbing further.
const CLEAR_STRIP_VERT_GRAD: f32 = 2.0;

/// Clear contrast threshold paired with `CLEAR_STRIP_VERT_GRAD`.
const CLEAR_STRIP_CONTRAST: f32 = 5.0;

/// Acceptable vertical-gradient threshold for keeping the default bottom/top template strip.
const DEFAULT_STRIP_VERT_GRAD: f32 = 1.2;

/// Minimum texture required to consider a strip matchable at all.
const MIN_MATCHABLE_VERT_GRAD: f32 = 0.5;
const MIN_MATCHABLE_CONTRAST: f32 = 2.5;

#[derive(Debug, Clone, Copy)]
pub(super) struct MatchCandidate {
    pub(super) delta_y: u32,
    pub(super) mad: f32,
    pub(super) overlap_mad: f32,
}

pub(super) fn horizontal_stride(width: u32) -> usize {
    if width >= 1200 {
        4
    } else if width >= 400 {
        2
    } else {
        1
    }
}

pub(super) fn compute_strip_height(dynamic_h: u32) -> u32 {
    if dynamic_h <= 28 {
        (dynamic_h / 2).max(1)
    } else {
        (dynamic_h / 3).clamp(24, 72).min(dynamic_h - 4)
    }
}

pub(super) fn compute_sampled_luma(img: &RgbaImage, x_step: usize, sampled_w: usize) -> Vec<u8> {
    let h = img.height as usize;
    let w = img.width as usize;
    let stride = w * 4;
    let mut out = Vec::with_capacity(h * sampled_w);
    for y in 0..h {
        let row = &img.pixels[y * stride..(y + 1) * stride];
        for px in row.as_chunks::<4>().0.iter().step_by(x_step) {
            let luma =
                ((u32::from(px[0]) * 77 + u32::from(px[1]) * 150 + u32::from(px[2]) * 29 + 128)
                    >> 8) as u8;
            out.push(luma);
        }
    }
    out
}

pub(super) fn compute_row_diffs(
    prev: &[u8],
    curr: &[u8],
    frame_h: u32,
    sampled_w: usize,
) -> Vec<f32> {
    let mut diffs = Vec::with_capacity(frame_h as usize);
    let inv_w = 1.0 / (sampled_w.max(1) as f32);
    for y in 0..frame_h as usize {
        let off = y * sampled_w;
        let a = &prev[off..off + sampled_w];
        let b = &curr[off..off + sampled_w];
        let sum: u32 = a
            .iter()
            .zip(b.iter())
            .map(|(&p, &c)| u32::from(p.abs_diff(c)))
            .sum();
        diffs.push(sum as f32 * inv_w);
    }
    diffs
}

pub(super) fn mean_slice(vals: &[f32]) -> f32 {
    if vals.is_empty() {
        return 0.0;
    }
    vals.iter().sum::<f32>() / (vals.len() as f32)
}

fn strip_texture_metrics(luma: &[u8], sampled_w: usize, sy: u32, strip_h: u32) -> (f32, f32) {
    let sh = strip_h as usize;
    let sy = sy as usize;
    let total_samples = sh * sampled_w;
    if total_samples == 0 {
        return (0.0, 0.0);
    }

    let mut sum: u64 = 0;
    for y in sy..sy + sh {
        for &v in &luma[y * sampled_w..(y + 1) * sampled_w] {
            sum += u64::from(v);
        }
    }
    let mean = (sum / total_samples as u64) as u8;

    let mut contrast_sum: u64 = 0;
    for y in sy..sy + sh {
        for &v in &luma[y * sampled_w..(y + 1) * sampled_w] {
            contrast_sum += u64::from(v.abs_diff(mean));
        }
    }
    let contrast = contrast_sum as f32 / total_samples as f32;

    if sh < 2 {
        return (0.0, contrast);
    }

    let mut vgrad_sum: u64 = 0;
    for y in sy..sy + sh - 1 {
        let r0 = &luma[y * sampled_w..(y + 1) * sampled_w];
        let r1 = &luma[(y + 1) * sampled_w..(y + 2) * sampled_w];
        for (&a, &b) in r0.iter().zip(r1.iter()) {
            vgrad_sum += u64::from(a.abs_diff(b));
        }
    }
    let vert_grad = vgrad_sum as f32 / ((sh - 1) * sampled_w) as f32;
    (vert_grad, contrast)
}

fn is_matchable_texture(vert_grad: f32, contrast: f32) -> bool {
    vert_grad >= MIN_MATCHABLE_VERT_GRAD || contrast >= MIN_MATCHABLE_CONTRAST
}

pub(super) fn select_downward_strip(
    prev_luma: &[u8],
    sampled_w: usize,
    dynamic_top: u32,
    dynamic_bottom: u32,
    strip_h: u32,
) -> Option<u32> {
    let default_y = dynamic_bottom.checked_sub(strip_h)?;
    if default_y < dynamic_top {
        return None;
    }

    let (vg, ct) = strip_texture_metrics(prev_luma, sampled_w, default_y, strip_h);
    if vg >= DEFAULT_STRIP_VERT_GRAD || (vg >= 0.6 && ct >= 4.0) {
        return Some(default_y);
    }

    // Bottom band is flat or low-variance: slide upward to the lowest clearly textured band so
    // maximum downward scroll displacement range is preserved.
    let step = (strip_h / 4).clamp(4, 16);
    let mut best_y = default_y;
    let mut best_score = vg * 2.0 + ct * 0.5;
    let mut best_ok = is_matchable_texture(vg, ct);

    let mut sy = default_y;
    while sy > dynamic_top {
        sy = sy.saturating_sub(step).max(dynamic_top);
        let (v, c) = strip_texture_metrics(prev_luma, sampled_w, sy, strip_h);
        if v >= CLEAR_STRIP_VERT_GRAD || (v >= 1.0 && c >= CLEAR_STRIP_CONTRAST) {
            return Some(sy);
        }
        let score = v * 2.0 + c * 0.5;
        if score > best_score {
            best_score = score;
            best_y = sy;
            best_ok = is_matchable_texture(v, c);
        }
    }

    best_ok.then_some(best_y)
}

fn select_upward_strip(
    prev_luma: &[u8],
    sampled_w: usize,
    dynamic_top: u32,
    dynamic_bottom: u32,
    strip_h: u32,
) -> Option<u32> {
    let max_y = dynamic_bottom.checked_sub(strip_h)?;
    if dynamic_top >= max_y {
        return None;
    }

    let (vg, ct) = strip_texture_metrics(prev_luma, sampled_w, dynamic_top, strip_h);
    if vg >= DEFAULT_STRIP_VERT_GRAD || (vg >= 0.6 && ct >= 4.0) {
        return Some(dynamic_top);
    }

    let step = (strip_h / 4).clamp(4, 16);
    let mut best_y = dynamic_top;
    let mut best_score = vg * 2.0 + ct * 0.5;
    let mut best_ok = is_matchable_texture(vg, ct);

    let mut sy = dynamic_top;
    while sy < max_y {
        sy = (sy + step).min(max_y);
        let (v, c) = strip_texture_metrics(prev_luma, sampled_w, sy, strip_h);
        if v >= CLEAR_STRIP_VERT_GRAD || (v >= 1.0 && c >= CLEAR_STRIP_CONTRAST) {
            return Some(sy);
        }
        let score = v * 2.0 + c * 0.5;
        if score > best_score {
            best_score = score;
            best_y = sy;
            best_ok = is_matchable_texture(v, c);
        }
    }

    best_ok.then_some(best_y)
}

#[allow(clippy::too_many_arguments)]
fn strip_mad_strided(
    prev_luma: &[u8],
    curr_luma: &[u8],
    sampled_w: usize,
    prev_y: u32,
    curr_y: u32,
    strip_h: u32,
    row_step: usize,
    col_step: usize,
) -> f32 {
    let sh = strip_h as usize;
    let py = prev_y as usize;
    let cy = curr_y as usize;
    let r_step = row_step.max(1);
    let c_step = col_step.max(1);
    let mut total_diff: u64 = 0;
    let mut rows_checked = 0usize;
    let cols_checked = sampled_w.div_ceil(c_step).max(1);

    let mut dy = 0usize;
    while dy < sh {
        let a = &prev_luma[(py + dy) * sampled_w..(py + dy + 1) * sampled_w];
        let b = &curr_luma[(cy + dy) * sampled_w..(cy + dy + 1) * sampled_w];
        let row_sum: u32 = if c_step == 1 {
            a.iter()
                .zip(b.iter())
                .map(|(&p, &c)| u32::from(p.abs_diff(c)))
                .sum()
        } else {
            a.iter()
                .step_by(c_step)
                .zip(b.iter().step_by(c_step))
                .map(|(&p, &c)| u32::from(p.abs_diff(c)))
                .sum()
        };
        total_diff += u64::from(row_sum);
        rows_checked += 1;
        dy += r_step;
    }

    let denom = (rows_checked * cols_checked).max(1) as f32;
    total_diff as f32 / denom
}

pub(super) fn strip_mad(
    prev_luma: &[u8],
    curr_luma: &[u8],
    sampled_w: usize,
    prev_y: u32,
    curr_y: u32,
    strip_h: u32,
) -> f32 {
    strip_mad_strided(
        prev_luma, curr_luma, sampled_w, prev_y, curr_y, strip_h, 1, 1,
    )
}

fn full_overlap_mad(
    prev_luma: &[u8],
    curr_luma: &[u8],
    sampled_w: usize,
    prev_start_y: u32,
    curr_start_y: u32,
    overlap_h: u32,
) -> f32 {
    if overlap_h == 0 || sampled_w == 0 {
        return f32::INFINITY;
    }
    let samples = overlap_h.min(48);
    let mut total_diff: u64 = 0;
    for i in 0..samples {
        let offset = if samples == 1 {
            0
        } else {
            ((u64::from(i) * u64::from(overlap_h - 1)) / u64::from(samples - 1)) as usize
        };
        let py = prev_start_y as usize + offset;
        let cy = curr_start_y as usize + offset;
        let a = &prev_luma[py * sampled_w..(py + 1) * sampled_w];
        let b = &curr_luma[cy * sampled_w..(cy + 1) * sampled_w];
        let row_sum: u32 = a
            .iter()
            .zip(b.iter())
            .map(|(&p, &c)| u32::from(p.abs_diff(c)))
            .sum();
        total_diff += u64::from(row_sum);
    }
    total_diff as f32 / ((samples as usize) * sampled_w) as f32
}

fn search_range_coarse_to_fine(
    prev_luma: &[u8],
    curr_luma: &[u8],
    sampled_w: usize,
    prev_strip_y: u32,
    strip_h: u32,
    range_lo: u32,
    range_hi: u32,
) -> Vec<(u32, f32)> {
    if range_lo > range_hi {
        return Vec::new();
    }

    // Coarse pass evaluates every vertical shift using strided rows/columns so sharp 1px text
    // edges never miss due to odd/even parity, then fine pass refines top seeds at full density.
    let coarse_row_step = (strip_h as usize / 16).clamp(1, 4);
    let coarse_col_step = if sampled_w >= 128 { 2 } else { 1 };
    let mut coarse_scores: Vec<(u32, f32)> = Vec::with_capacity((range_hi - range_lo + 1) as usize);
    for cy in range_lo..=range_hi {
        let m = strip_mad_strided(
            prev_luma,
            curr_luma,
            sampled_w,
            prev_strip_y,
            cy,
            strip_h,
            coarse_row_step,
            coarse_col_step,
        );
        coarse_scores.push((cy, m));
    }

    let mut sorted = coarse_scores.clone();
    sorted.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut seeds: Vec<u32> = Vec::with_capacity(4);
    for &(y, _) in &sorted {
        if seeds.iter().all(|&s| s.abs_diff(y) >= 4) {
            seeds.push(y);
            if seeds.len() == 4 {
                break;
            }
        }
    }
    if seeds.is_empty()
        && let Some(&(y, _)) = sorted.first()
    {
        seeds.push(y);
    }

    let min_sep = (strip_h / 2).max(8);
    let mut refined: Vec<(u32, f32)> = Vec::with_capacity(seeds.len());
    for seed in seeds {
        let lo = seed.saturating_sub(3).max(range_lo);
        let hi = seed.saturating_add(3).min(range_hi);
        let mut best_y = seed;
        let mut best_mad = f32::INFINITY;
        for cand_y in lo..=hi {
            let m = strip_mad(
                prev_luma,
                curr_luma,
                sampled_w,
                prev_strip_y,
                cand_y,
                strip_h,
            );
            if m < best_mad {
                best_mad = m;
                best_y = cand_y;
            }
        }

        let distinct_enough = if best_mad <= EXACT_MATCH_MAD {
            true
        } else {
            let mut distant_sum = 0.0f32;
            let mut distant_cnt = 0u32;
            for &(y, m) in &coarse_scores {
                if y.abs_diff(best_y) >= min_sep {
                    distant_sum += m;
                    distant_cnt += 1;
                }
            }
            if distant_cnt > 0 {
                let baseline_mad = distant_sum / (distant_cnt as f32);
                best_mad + MATCH_DISTINCT_MARGIN <= baseline_mad
            } else {
                true
            }
        };

        if distinct_enough && refined.iter().all(|&(ry, _)| ry != best_y) {
            refined.push((best_y, best_mad));
        }
    }

    refined
}

pub(super) fn search_downward_match(
    prev_luma: &[u8],
    curr_luma: &[u8],
    sampled_w: usize,
    dynamic_top: u32,
    dynamic_bottom: u32,
    strip_y: u32,
    strip_h: u32,
) -> Option<MatchCandidate> {
    if strip_y <= dynamic_top {
        return None;
    }
    let candidates = search_range_coarse_to_fine(
        prev_luma,
        curr_luma,
        sampled_w,
        strip_y,
        strip_h,
        dynamic_top,
        strip_y - 1,
    );

    let mut best: Option<MatchCandidate> = None;
    for (cand_y, mad) in candidates {
        let delta_y = strip_y - cand_y;
        let overlap_h = dynamic_bottom
            .saturating_sub(dynamic_top)
            .saturating_sub(delta_y);
        let overlap_mad = full_overlap_mad(
            prev_luma,
            curr_luma,
            sampled_w,
            dynamic_top + delta_y,
            dynamic_top,
            overlap_h,
        );
        let candidate = MatchCandidate {
            delta_y,
            mad,
            overlap_mad,
        };
        let is_better = match best {
            None => true,
            Some(prev) => (candidate.mad + candidate.overlap_mad) < (prev.mad + prev.overlap_mad),
        };
        if is_better {
            best = Some(candidate);
        }
    }
    best
}

pub(super) fn search_upward_match(
    prev_luma: &[u8],
    curr_luma: &[u8],
    sampled_w: usize,
    dynamic_top: u32,
    dynamic_bottom: u32,
    strip_h: u32,
) -> Option<MatchCandidate> {
    let up_strip_y =
        select_upward_strip(prev_luma, sampled_w, dynamic_top, dynamic_bottom, strip_h)?;
    let max_cand_y = dynamic_bottom.checked_sub(strip_h)?;
    if up_strip_y >= max_cand_y {
        return None;
    }

    let candidates = search_range_coarse_to_fine(
        prev_luma,
        curr_luma,
        sampled_w,
        up_strip_y,
        strip_h,
        up_strip_y + 1,
        max_cand_y,
    );

    let mut best: Option<MatchCandidate> = None;
    for (cand_y, mad) in candidates {
        let delta_y = cand_y - up_strip_y;
        let overlap_h = dynamic_bottom
            .saturating_sub(dynamic_top)
            .saturating_sub(delta_y);
        let overlap_mad = full_overlap_mad(
            prev_luma,
            curr_luma,
            sampled_w,
            dynamic_top,
            dynamic_top + delta_y,
            overlap_h,
        );
        let candidate = MatchCandidate {
            delta_y,
            mad,
            overlap_mad,
        };
        let is_better = match best {
            None => true,
            Some(prev) => (candidate.mad + candidate.overlap_mad) < (prev.mad + prev.overlap_mad),
        };
        if is_better {
            best = Some(candidate);
        }
    }
    best
}
