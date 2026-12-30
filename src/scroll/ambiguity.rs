//! Fast, deterministic ambiguity detection for vertical scroll overlap matching.
//!
//! Rejects matches on uniform/blank viewports or strictly periodic repeating patterns (tables,
//! grids, stripes) where multiple non-adjacent vertical shifts match equally well, while
//! preserving crisp matches on real documents, code, and chat interfaces with blank spacing.

use super::matcher::full_overlap_mad;

/// Number of horizontal averaging bands used for fast lower-bound row signatures.
pub(super) const SIG_BANDS: usize = 8;

/// Minimum vertical separation (in pixels) between the chosen shift and a rival shift.
pub(super) const MIN_RIVAL_GAP: u32 = 12;

/// Maximum MAD margin above `best_overlap_mad` within which a non-adjacent rival is ambiguous.
pub(super) const AMBIGUITY_MAD_MARGIN: f32 = 1.5;

/// Near-zero MAD threshold below which two non-adjacent shifts are treated as exact periodic aliases.
pub(super) const EXACT_ALIAS_MAD: f32 = 2.0;

/// Minimum row-to-row vertical luma difference to mark a row as vertically active (textured).
pub(super) const ACTIVE_ROW_VGRAD: f32 = 2.0;

/// Maximum MAD margin on active (textured) rows for a rival shift to confirm periodicity.
pub(super) const ACTIVE_MAD_MARGIN: f32 = 3.0;

/// Maximum adjacent-row vertical gradient below which a strip is considered vertically flat.
const FLAT_MAX_ROW_VGRAD: f32 = 1.5;

/// Maximum vertical luma span (relative to the first row) paired with `FLAT_MAX_ROW_VGRAD`.
const FLAT_MAX_ROW_SPAN: f32 = 4.0;

/// Extra slack on the 8-band coarse lower bound before running exact full-overlap verification.
const COARSE_SHORTLIST_SLACK: f32 = 2.5;

/// Crisp overlap MAD threshold below which fixed-margin ambiguity comparison applies.
const CRISP_OVERLAP_MAD: f32 = 3.0;

/// For non-crisp matches (`best_overlap_mad > CRISP_OVERLAP_MAD`), a non-adjacent rival whose
/// MAD is within `1 / NON_CRISP_MIN_RIVAL_RATIO` (i.e. best fails to beat rival by >=20%) marks
/// the match as indistinct/ambiguous.
const NON_CRISP_MIN_RIVAL_RATIO: f32 = 0.80;

/// Inputs describing a candidate frame-to-frame shift to verify for ambiguity.
pub(super) struct AmbiguityCheck<'a> {
    pub(super) prev_luma: &'a [u8],
    pub(super) curr_luma: &'a [u8],
    pub(super) sampled_w: usize,
    pub(super) dyn_top: u32,
    pub(super) dyn_bottom: u32,
    pub(super) best_dy: u32,
    pub(super) downward: bool,
    pub(super) best_overlap_mad: f32,
    pub(super) match_mad_threshold: f32,
}

#[inline]
pub(super) fn row_mad(a: &[u8], b: &[u8]) -> f32 {
    if a.is_empty() {
        return 0.0;
    }
    let sum: u32 = a
        .iter()
        .zip(b.iter())
        .map(|(&p, &c)| u32::from(p.abs_diff(c)))
        .sum();
    sum as f32 / (a.len() as f32)
}

/// Compute compact 8-band horizontal mean signatures for rows `[start_row .. start_row + row_count)`.
///
/// By the triangle inequality, the L1 distance between two band signatures is a strict lower bound
/// on the true row pixel MAD, allowing rapid rejection of non-rival shifts.
pub(super) fn compute_row_signatures(
    luma: &[u8],
    sampled_w: usize,
    start_row: u32,
    row_count: u32,
) -> Vec<[u8; SIG_BANDS]> {
    let count = row_count as usize;
    let mut out = Vec::with_capacity(count);
    if sampled_w == 0 || count == 0 {
        out.resize(count, [0u8; SIG_BANDS]);
        return out;
    }

    let mut band_ranges = [(0usize, 0usize); SIG_BANDS];
    for (b, slot) in band_ranges.iter_mut().enumerate() {
        let x0 = (b * sampled_w) / SIG_BANDS;
        let x1 = (((b + 1) * sampled_w) / SIG_BANDS).min(sampled_w);
        *slot = if x1 > x0 {
            (x0, x1)
        } else {
            let idx = x0.min(sampled_w - 1);
            (idx, idx + 1)
        };
    }

    let base = start_row as usize;
    for r in 0..count {
        let row = &luma[(base + r) * sampled_w..(base + r + 1) * sampled_w];
        let mut sig = [0u8; SIG_BANDS];
        for (b, &(lo, hi)) in band_ranges.iter().enumerate() {
            let sum: u32 = row[lo..hi].iter().map(|&v| u32::from(v)).sum();
            sig[b] = (sum / (hi - lo) as u32) as u8;
        }
        out.push(sig);
    }
    out
}

/// Fast coarse overlap MAD over up to 32 evenly spaced rows using 8-band signatures.
pub(super) fn coarse_sig_overlap_mad(
    sig_a: &[[u8; SIG_BANDS]],
    sig_b: &[[u8; SIG_BANDS]],
    start_a: usize,
    start_b: usize,
    overlap_h: usize,
) -> f32 {
    if overlap_h == 0 {
        return f32::INFINITY;
    }
    let samples = overlap_h.min(32);
    let mut total: u32 = 0;
    for i in 0..samples {
        let offset = if samples == 1 {
            0
        } else {
            (i * (overlap_h - 1)) / (samples - 1)
        };
        let sa = &sig_a[start_a + offset];
        let sb = &sig_b[start_b + offset];
        for b in 0..SIG_BANDS {
            total += u32::from(sa[b].abs_diff(sb[b]));
        }
    }
    total as f32 / (samples * SIG_BANDS) as f32
}

/// Compute per-row vertical activity mask, maximum adjacent-row vertical gradient, and maximum
/// deviation from the first row across `[start_row .. start_row + row_count)`.
pub(super) fn analyze_vertical_texture(
    luma: &[u8],
    sampled_w: usize,
    start_row: u32,
    row_count: u32,
) -> (Vec<bool>, f32, f32) {
    let count = row_count as usize;
    let mut active = vec![false; count];
    if count < 2 || sampled_w == 0 {
        return (active, 0.0, 0.0);
    }

    let base = start_row as usize;
    let mut max_vgrad = 0.0f32;
    for i in 0..(count - 1) {
        let r0 = &luma[(base + i) * sampled_w..(base + i + 1) * sampled_w];
        let r1 = &luma[(base + i + 1) * sampled_w..(base + i + 2) * sampled_w];
        let vg = row_mad(r0, r1);
        if vg > max_vgrad {
            max_vgrad = vg;
        }
        if vg >= ACTIVE_ROW_VGRAD {
            active[i] = true;
            active[i + 1] = true;
        }
    }

    let first_row = &luma[base * sampled_w..(base + 1) * sampled_w];
    let span_samples = count.min(32);
    let mut max_span = 0.0f32;
    for i in 1..span_samples {
        let offset = (i * (count - 1)) / (span_samples - 1);
        let r = &luma[(base + offset) * sampled_w..(base + offset + 1) * sampled_w];
        let d = row_mad(first_row, r);
        if d > max_span {
            max_span = d;
        }
    }

    (active, max_vgrad, max_span)
}

#[inline]
pub(super) fn is_flat_metrics(max_vgrad: f32, max_span: f32) -> bool {
    max_vgrad < FLAT_MAX_ROW_VGRAD && max_span < FLAT_MAX_ROW_SPAN
}

/// Returns `true` when rows `[start_row .. start_row + row_count)` lack sufficient vertical
/// variation to disambiguate vertical scroll shifts.
pub(super) fn is_region_flat(
    luma: &[u8],
    sampled_w: usize,
    start_row: u32,
    row_count: u32,
) -> bool {
    let (_, max_vgrad, max_span) = analyze_vertical_texture(luma, sampled_w, start_row, row_count);
    is_flat_metrics(max_vgrad, max_span)
}

/// Compute mean row MAD restricted to vertically active (textured) rows in an aligned overlap.
///
/// Returns `None` when neither slice has any active rows inside the overlap.
#[allow(clippy::too_many_arguments)]
pub(super) fn active_overlap_mad(
    luma_a: &[u8],
    luma_b: &[u8],
    sampled_w: usize,
    start_a: u32,
    start_b: u32,
    overlap_h: u32,
    active_a: &[bool],
    active_b: &[bool],
) -> Option<f32> {
    let ov = overlap_h as usize;
    if ov == 0 || sampled_w == 0 {
        return None;
    }

    let mut active_offsets: Vec<usize> = Vec::new();
    for off in 0..ov {
        if active_a[off] || active_b[off] {
            active_offsets.push(off);
        }
    }
    if active_offsets.is_empty() {
        return None;
    }

    let n = active_offsets.len();
    let samples = n.min(32);
    let mut sum = 0.0f32;
    for i in 0..samples {
        let idx = if samples == 1 {
            0
        } else {
            (i * (n - 1)) / (samples - 1)
        };
        let off = active_offsets[idx];
        let ya = start_a as usize + off;
        let yb = start_b as usize + off;
        let ra = &luma_a[ya * sampled_w..(ya + 1) * sampled_w];
        let rb = &luma_b[yb * sampled_w..(yb + 1) * sampled_w];
        sum += row_mad(ra, rb);
    }
    Some(sum / (samples as f32))
}

/// Check whether a single region `[start_row .. start_row + row_count)` is strictly self-periodic
/// with some period `P >= MIN_RIVAL_GAP` (up to half the region height).
pub(super) fn is_region_self_periodic(
    luma: &[u8],
    sampled_w: usize,
    start_row: u32,
    row_count: u32,
    sigs: &[[u8; SIG_BANDS]],
    active: &[bool],
) -> bool {
    if row_count < MIN_RIVAL_GAP * 2 || sampled_w == 0 {
        return false;
    }
    let max_period = row_count / 2;
    let coarse_limit = EXACT_ALIAS_MAD + COARSE_SHORTLIST_SLACK;
    for period in MIN_RIVAL_GAP..=max_period {
        let ov = (row_count - period) as usize;
        let coarse = coarse_sig_overlap_mad(sigs, sigs, 0, period as usize, ov);
        if coarse > coarse_limit {
            continue;
        }
        let exact = full_overlap_mad(
            luma,
            luma,
            sampled_w,
            start_row,
            start_row + period,
            ov as u32,
        );
        if exact <= EXACT_ALIAS_MAD {
            let p_usize = period as usize;
            let active_m = active_overlap_mad(
                luma,
                luma,
                sampled_w,
                start_row,
                start_row + period,
                ov as u32,
                &active[..ov],
                &active[p_usize..p_usize + ov],
            );
            if active_m.is_some_and(|am| am <= ACTIVE_MAD_MARGIN) {
                return true;
            }
        }
    }
    false
}

/// Verify whether a candidate frame-to-frame shift is ambiguous (uniform/blank overlap or
/// indistinguishable from a non-adjacent periodic rival shift).
pub(super) fn is_match_ambiguous(check: &AmbiguityCheck<'_>) -> bool {
    let dyn_h = check.dyn_bottom.saturating_sub(check.dyn_top);
    let overlap_h = dyn_h.saturating_sub(check.best_dy);
    if check.sampled_w == 0 || overlap_h < 2 {
        return true;
    }

    let (best_prev_start, best_curr_start) = if check.downward {
        (check.dyn_top + check.best_dy, check.dyn_top)
    } else {
        (check.dyn_top, check.dyn_top + check.best_dy)
    };

    // 1. Uniform / zero-texture overlap guard: if either matched overlap strip lacks vertical
    // variation, vertical displacement cannot be disambiguated.
    if is_region_flat(check.prev_luma, check.sampled_w, best_prev_start, overlap_h)
        || is_region_flat(check.curr_luma, check.sampled_w, best_curr_start, overlap_h)
    {
        return true;
    }

    // 2. Precompute compact signatures and vertical-activity masks across the dynamic region.
    let prev_sigs = compute_row_signatures(check.prev_luma, check.sampled_w, check.dyn_top, dyn_h);
    let curr_sigs = compute_row_signatures(check.curr_luma, check.sampled_w, check.dyn_top, dyn_h);
    let (prev_active, _, _) =
        analyze_vertical_texture(check.prev_luma, check.sampled_w, check.dyn_top, dyn_h);
    let (curr_active, _, _) =
        analyze_vertical_texture(check.curr_luma, check.sampled_w, check.dyn_top, dyn_h);

    let best_prev_off = (best_prev_start - check.dyn_top) as usize;
    let best_curr_off = (best_curr_start - check.dyn_top) as usize;
    let best_active_mad = active_overlap_mad(
        check.prev_luma,
        check.curr_luma,
        check.sampled_w,
        best_prev_start,
        best_curr_start,
        overlap_h,
        &prev_active[best_prev_off..best_prev_off + overlap_h as usize],
        &curr_active[best_curr_off..best_curr_off + overlap_h as usize],
    );

    let min_rival_overlap = (overlap_h / 2).max(16).min(overlap_h);
    let max_rival_dy = dyn_h.saturating_sub(min_rival_overlap);
    let rival_mean_ceiling = if check.best_overlap_mad <= CRISP_OVERLAP_MAD {
        (check.best_overlap_mad + AMBIGUITY_MAD_MARGIN)
            .max(EXACT_ALIAS_MAD)
            .min(check.match_mad_threshold)
    } else {
        (check.best_overlap_mad + 2.5).max(check.best_overlap_mad / NON_CRISP_MIN_RIVAL_RATIO)
    };
    let coarse_limit = rival_mean_ceiling + COARSE_SHORTLIST_SLACK;

    let check_rival = |rival_dy: u32, rival_downward: bool| -> bool {
        let rival_ov = dyn_h.saturating_sub(rival_dy);
        if rival_ov < min_rival_overlap {
            return false;
        }
        let (rp_off, rc_off) = if rival_downward {
            (rival_dy as usize, 0usize)
        } else {
            (0usize, rival_dy as usize)
        };
        let coarse =
            coarse_sig_overlap_mad(&prev_sigs, &curr_sigs, rp_off, rc_off, rival_ov as usize);
        if coarse > coarse_limit {
            return false;
        }

        let rp_start = check.dyn_top + rp_off as u32;
        let rc_start = check.dyn_top + rc_off as u32;
        let rival_mean_mad = full_overlap_mad(
            check.prev_luma,
            check.curr_luma,
            check.sampled_w,
            rp_start,
            rc_start,
            rival_ov,
        );
        let mean_close = if check.best_overlap_mad <= CRISP_OVERLAP_MAD {
            rival_mean_mad <= check.match_mad_threshold
                && (rival_mean_mad <= check.best_overlap_mad + AMBIGUITY_MAD_MARGIN
                    || (check.best_overlap_mad <= EXACT_ALIAS_MAD
                        && rival_mean_mad <= EXACT_ALIAS_MAD))
        } else {
            rival_mean_mad <= rival_mean_ceiling
        };
        if !mean_close {
            return false;
        }

        if check.best_overlap_mad > CRISP_OVERLAP_MAD {
            return true;
        }

        let Some(rival_active_mad) = active_overlap_mad(
            check.prev_luma,
            check.curr_luma,
            check.sampled_w,
            rp_start,
            rc_start,
            rival_ov,
            &prev_active[rp_off..rp_off + rival_ov as usize],
            &curr_active[rc_off..rc_off + rival_ov as usize],
        ) else {
            return false;
        };

        match best_active_mad {
            Some(bam) => {
                rival_active_mad <= bam + ACTIVE_MAD_MARGIN
                    || (bam <= EXACT_ALIAS_MAD && rival_active_mad <= EXACT_ALIAS_MAD)
            }
            None => true,
        }
    };

    // Scan same-direction non-adjacent shifts.
    for rival_dy in 1..=max_rival_dy {
        if rival_dy.abs_diff(check.best_dy) >= MIN_RIVAL_GAP
            && check_rival(rival_dy, check.downward)
        {
            return true;
        }
    }

    // Scan opposite-direction shifts to catch longer periods P = best_dy + rival_dy.
    for rival_dy in 1..=max_rival_dy {
        if check.best_dy.saturating_add(rival_dy) >= MIN_RIVAL_GAP
            && check_rival(rival_dy, !check.downward)
        {
            return true;
        }
    }

    false
}
