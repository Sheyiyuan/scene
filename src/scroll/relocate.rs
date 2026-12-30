//! `CanvasWindow` relocation and drift-free re-anchoring against the committed [`StitchedCanvas`].
//!
//! When consecutive frame-to-frame (`prev_luma`) matching loses sync (e.g. fast scroll jump or
//! scrolling back into previously captured territory), this module searches bounded windows of the
//! committed dynamic canvas — around `viewport_y`, the top edge, and the bottom edge — to either
//! re-anchor inside already-stitched content or extend cleanly past the top/bottom edge without
//! duplicating rows or locking onto periodic/blank regions.

use super::ambiguity::{
    ACTIVE_MAD_MARGIN, AMBIGUITY_MAD_MARGIN, EXACT_ALIAS_MAD, MIN_RIVAL_GAP, SIG_BANDS,
    active_overlap_mad, analyze_vertical_texture, coarse_sig_overlap_mad, compute_row_signatures,
    is_flat_metrics, is_region_flat, is_region_self_periodic,
};
use super::canvas::StitchedCanvas;
use super::matcher::{LumaSampling, full_overlap_mad};

/// Maximum full-overlap MAD allowed for contained relocation inside the committed canvas.
const CONTAINED_MAX_MAD: f32 = 6.5;

/// Maximum overlap MAD allowed for edge-overhang relocation extending the top or bottom edge.
const EDGE_OVERHANG_MAX_MAD: f32 = 6.0;

/// Coarse 8-band shortlist threshold for relocation candidates.
const RELOCATE_COARSE_LIMIT: f32 = 11.5;

/// Minimum overlap rows required for an edge-overhang relocation match.
const MIN_EDGE_OVERLAP: u32 = 24;

/// Maximum pixel offset scanned during drift-free anchor refinement around `viewport_y`.
const ANCHOR_REFINE_RADIUS: u32 = 3;

/// Maximum MAD allowed to snap `viewport_y` during drift-free anchor refinement.
const ANCHOR_REFINE_MAX_MAD: f32 = 4.0;

/// High-confidence relocation result against the committed dynamic canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RelocationMatch {
    /// Incoming dynamic body matched cleanly inside `[0 .. canvas_dyn_h)` starting at `canvas_y`.
    Contained { canvas_y: u32 },
    /// Incoming dynamic body overlapped the bottom edge and extends `overflow` new rows below it.
    ExtendBottom { overflow: u32 },
    /// Incoming dynamic body overlapped the top edge and extends `overflow` new rows above row 0.
    ExtendTop { overflow: u32 },
}

#[derive(Debug, Clone, Copy)]
struct ScoredContained {
    canvas_y: u32,
    mad: f32,
    active_mad: Option<f32>,
}

#[derive(Debug, Clone, Copy)]
struct ScoredEdge {
    overflow: u32,
    mad: f32,
    active_mad: Option<f32>,
}

struct SampledWindow {
    start_row: u32,
    row_count: u32,
    luma: Vec<u8>,
    sigs: Vec<[u8; SIG_BANDS]>,
    active: Vec<bool>,
}

/// Build up to three deduplicated, merged search intervals covering the neighborhood around
/// `viewport_y`, the top edge, and the bottom edge of the committed dynamic canvas.
fn build_search_intervals(canvas_dyn_h: u32, viewport_y: u32, dyn_h: u32) -> Vec<(u32, u32)> {
    if canvas_dyn_h == 0 || dyn_h == 0 {
        return Vec::new();
    }
    let span2 = dyn_h.saturating_mul(2);
    let span3 = dyn_h.saturating_mul(3);
    let mut raw = [
        (0u32, span2.min(canvas_dyn_h)),
        (
            viewport_y.saturating_sub(span2).min(canvas_dyn_h),
            viewport_y.saturating_add(span3).min(canvas_dyn_h),
        ),
        (canvas_dyn_h.saturating_sub(span2), canvas_dyn_h),
    ];
    raw.sort_unstable_by_key(|&(s, _)| s);

    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(3);
    for (s, e) in raw {
        if s >= e {
            continue;
        }
        if let Some(last) = merged.last_mut()
            && s <= last.1
        {
            last.1 = last.1.max(e);
        } else {
            merged.push((s, e));
        }
    }
    merged
}

fn find_contained_match(
    windows: &[SampledWindow],
    curr_luma: &[u8],
    sampled_w: usize,
    dyn_top: u32,
    dyn_h: u32,
    curr_sigs: &[[u8; SIG_BANDS]],
    curr_active: &[bool],
) -> Option<ScoredContained> {
    let dyn_h_usize = dyn_h as usize;
    let mut best: Option<ScoredContained> = None;

    // Pass 1: find the globally best contained match across all sampled windows.
    for win in windows {
        if win.row_count < dyn_h {
            continue;
        }
        let max_off = (win.row_count - dyn_h) as usize;
        let mut coarse_hits: Vec<(usize, f32)> = Vec::new();
        for off in 0..=max_off {
            let cm = coarse_sig_overlap_mad(&win.sigs, curr_sigs, off, 0, dyn_h_usize);
            if cm <= RELOCATE_COARSE_LIMIT {
                coarse_hits.push((off, cm));
            }
        }
        if coarse_hits.is_empty() {
            continue;
        }

        coarse_hits.sort_by(|a, b| a.1.total_cmp(&b.1));
        let mut seeds: Vec<usize> = Vec::with_capacity(6);
        for &(off, _) in &coarse_hits {
            if seeds.iter().all(|&s| s.abs_diff(off) >= 4) {
                seeds.push(off);
                if seeds.len() == 6 {
                    break;
                }
            }
        }

        for seed in seeds {
            let lo = seed.saturating_sub(2);
            let hi = (seed + 2).min(max_off);
            for off in lo..=hi {
                let mad =
                    full_overlap_mad(&win.luma, curr_luma, sampled_w, off as u32, dyn_top, dyn_h);
                if mad <= CONTAINED_MAX_MAD && best.is_none_or(|prev| mad < prev.mad) {
                    let am = active_overlap_mad(
                        &win.luma,
                        curr_luma,
                        sampled_w,
                        off as u32,
                        dyn_top,
                        dyn_h,
                        &win.active[off..off + dyn_h_usize],
                        curr_active,
                    );
                    best = Some(ScoredContained {
                        canvas_y: win.start_row + off as u32,
                        mad,
                        active_mad: am,
                    });
                }
            }
        }
    }

    let winner = best?;

    // Pass 2: verify no non-adjacent canvas position matches nearly as well.
    let rival_coarse_limit =
        (winner.mad + AMBIGUITY_MAD_MARGIN).clamp(EXACT_ALIAS_MAD, CONTAINED_MAX_MAD) + 2.5;
    for win in windows {
        if win.row_count < dyn_h {
            continue;
        }
        let max_off = (win.row_count - dyn_h) as usize;
        for off in 0..=max_off {
            let cand_y = win.start_row + off as u32;
            if cand_y.abs_diff(winner.canvas_y) < MIN_RIVAL_GAP {
                continue;
            }
            let cm = coarse_sig_overlap_mad(&win.sigs, curr_sigs, off, 0, dyn_h_usize);
            if cm > rival_coarse_limit {
                continue;
            }
            let rival_mad =
                full_overlap_mad(&win.luma, curr_luma, sampled_w, off as u32, dyn_top, dyn_h);
            let mean_close = rival_mad <= CONTAINED_MAX_MAD
                && (rival_mad <= winner.mad + AMBIGUITY_MAD_MARGIN
                    || (winner.mad <= EXACT_ALIAS_MAD && rival_mad <= EXACT_ALIAS_MAD));
            if !mean_close {
                continue;
            }
            let Some(rival_am) = active_overlap_mad(
                &win.luma,
                curr_luma,
                sampled_w,
                off as u32,
                dyn_top,
                dyn_h,
                &win.active[off..off + dyn_h_usize],
                curr_active,
            ) else {
                continue;
            };
            let active_close = match winner.active_mad {
                Some(wam) => {
                    rival_am <= wam + ACTIVE_MAD_MARGIN
                        || (wam <= EXACT_ALIAS_MAD && rival_am <= EXACT_ALIAS_MAD)
                }
                None => true,
            };
            if active_close {
                return None;
            }
        }
    }

    Some(winner)
}

#[allow(clippy::too_many_arguments)]
fn find_edge_overhang_match(
    edge_win: &SampledWindow,
    curr_luma: &[u8],
    sampled_w: usize,
    dyn_top: u32,
    dyn_h: u32,
    curr_sigs: &[[u8; SIG_BANDS]],
    curr_active: &[bool],
    bottom_edge: bool,
) -> Option<ScoredEdge> {
    let min_ov = (dyn_h / 5)
        .clamp(MIN_EDGE_OVERLAP, 48)
        .min(edge_win.row_count)
        .min(dyn_h.saturating_sub(1));
    if min_ov < 16 || dyn_h <= min_ov {
        return None;
    }

    let max_overflow = dyn_h - min_ov;
    let min_overflow = dyn_h.saturating_sub(edge_win.row_count).max(1);
    if min_overflow > max_overflow {
        return None;
    }

    let mut coarse_hits: Vec<(u32, f32)> = Vec::new();
    for overflow in min_overflow..=max_overflow {
        let ov = (dyn_h - overflow) as usize;
        let (win_off, curr_off) = if bottom_edge {
            (edge_win.row_count as usize - ov, 0usize)
        } else {
            (0usize, overflow as usize)
        };
        let cm = coarse_sig_overlap_mad(&edge_win.sigs, curr_sigs, win_off, curr_off, ov);
        if cm <= RELOCATE_COARSE_LIMIT {
            coarse_hits.push((overflow, cm));
        }
    }
    if coarse_hits.is_empty() {
        return None;
    }

    coarse_hits.sort_by(|a, b| a.1.total_cmp(&b.1));
    let mut seeds: Vec<u32> = Vec::with_capacity(6);
    for &(ovf, _) in &coarse_hits {
        if seeds.iter().all(|&s| s.abs_diff(ovf) >= 4) {
            seeds.push(ovf);
            if seeds.len() == 6 {
                break;
            }
        }
    }

    let mut best: Option<ScoredEdge> = None;
    for seed in seeds {
        let lo = seed.saturating_sub(2).max(min_overflow);
        let hi = seed.saturating_add(2).min(max_overflow);
        for overflow in lo..=hi {
            let ov = dyn_h - overflow;
            let (win_off, curr_off) = if bottom_edge {
                (edge_win.row_count - ov, 0u32)
            } else {
                (0u32, overflow)
            };
            let mad = full_overlap_mad(
                &edge_win.luma,
                curr_luma,
                sampled_w,
                win_off,
                dyn_top + curr_off,
                ov,
            );
            if mad <= EDGE_OVERHANG_MAX_MAD && best.is_none_or(|prev| mad < prev.mad) {
                let am = active_overlap_mad(
                    &edge_win.luma,
                    curr_luma,
                    sampled_w,
                    win_off,
                    dyn_top + curr_off,
                    ov,
                    &edge_win.active[win_off as usize..(win_off + ov) as usize],
                    &curr_active[curr_off as usize..(curr_off + ov) as usize],
                );
                best = Some(ScoredEdge {
                    overflow,
                    mad,
                    active_mad: am,
                });
            }
        }
    }

    let winner = best?;
    let best_ov = dyn_h - winner.overflow;
    let (best_win_off, best_curr_off) = if bottom_edge {
        (edge_win.row_count - best_ov, 0u32)
    } else {
        (0u32, winner.overflow)
    };

    // Guard against uniform/blank overlap strips at the edge.
    if is_region_flat(&edge_win.luma, sampled_w, best_win_off, best_ov)
        || is_region_flat(curr_luma, sampled_w, dyn_top + best_curr_off, best_ov)
    {
        return None;
    }

    // Ambiguity check against non-adjacent edge-overhang shifts with substantial overlap.
    let min_rival_ov = (best_ov / 2).max(min_ov).min(best_ov);
    let max_rival_overflow = dyn_h.saturating_sub(min_rival_ov);
    let rival_coarse_limit =
        (winner.mad + AMBIGUITY_MAD_MARGIN).clamp(EXACT_ALIAS_MAD, EDGE_OVERHANG_MAX_MAD) + 2.5;
    for rival_ovf in min_overflow..=max_rival_overflow {
        if rival_ovf.abs_diff(winner.overflow) < MIN_RIVAL_GAP {
            continue;
        }
        let ov = dyn_h - rival_ovf;
        let (win_off, curr_off) = if bottom_edge {
            (edge_win.row_count - ov, 0u32)
        } else {
            (0u32, rival_ovf)
        };
        let cm = coarse_sig_overlap_mad(
            &edge_win.sigs,
            curr_sigs,
            win_off as usize,
            curr_off as usize,
            ov as usize,
        );
        if cm > rival_coarse_limit {
            continue;
        }
        let rival_mad = full_overlap_mad(
            &edge_win.luma,
            curr_luma,
            sampled_w,
            win_off,
            dyn_top + curr_off,
            ov,
        );
        let mean_close = rival_mad <= EDGE_OVERHANG_MAX_MAD
            && (rival_mad <= winner.mad + AMBIGUITY_MAD_MARGIN
                || (winner.mad <= EXACT_ALIAS_MAD && rival_mad <= EXACT_ALIAS_MAD));
        if !mean_close {
            continue;
        }
        let Some(rival_am) = active_overlap_mad(
            &edge_win.luma,
            curr_luma,
            sampled_w,
            win_off,
            dyn_top + curr_off,
            ov,
            &edge_win.active[win_off as usize..(win_off + ov) as usize],
            &curr_active[curr_off as usize..(curr_off + ov) as usize],
        ) else {
            continue;
        };
        let active_close = match winner.active_mad {
            Some(wam) => {
                rival_am <= wam + ACTIVE_MAD_MARGIN
                    || (wam <= EXACT_ALIAS_MAD && rival_am <= EXACT_ALIAS_MAD)
            }
            None => true,
        };
        if active_close {
            return None;
        }
    }

    Some(winner)
}

/// Attempt to relocate `curr_luma[dyn_top .. dyn_bottom)` against bounded windows of the
/// committed dynamic canvas (around `viewport_y`, top edge, and bottom edge).
#[allow(clippy::too_many_arguments)]
pub(super) fn relocate_in_canvas(
    canvas: &StitchedCanvas,
    curr_luma: &[u8],
    sampling: LumaSampling,
    viewport_y: u32,
    dyn_top: u32,
    dyn_bottom: u32,
) -> Option<RelocationMatch> {
    let sampled_w = sampling.sampled_w;
    let dyn_h = dyn_bottom.saturating_sub(dyn_top);
    let canvas_dyn_h = canvas.dynamic_body_height();
    if sampled_w == 0 || dyn_h < 16 || canvas_dyn_h < 16 {
        return None;
    }

    // Never relocate a uniform/blank or strictly self-periodic viewport.
    let (curr_active, max_vgrad, max_span) =
        analyze_vertical_texture(curr_luma, sampled_w, dyn_top, dyn_h);
    if is_flat_metrics(max_vgrad, max_span) {
        return None;
    }
    let curr_sigs = compute_row_signatures(curr_luma, sampled_w, dyn_top, dyn_h);
    if is_region_self_periodic(
        curr_luma,
        sampled_w,
        dyn_top,
        dyn_h,
        &curr_sigs,
        &curr_active,
    ) {
        return None;
    }

    let intervals = build_search_intervals(canvas_dyn_h, viewport_y, dyn_h);
    let mut windows: Vec<SampledWindow> = Vec::with_capacity(intervals.len());
    for (start, end) in intervals {
        let count = end.saturating_sub(start);
        if count == 0 {
            continue;
        }
        let luma = canvas.sample_dynamic_luma_range(start, count, sampling);
        let sigs = compute_row_signatures(&luma, sampled_w, 0, count);
        let (active, _, _) = analyze_vertical_texture(&luma, sampled_w, 0, count);
        windows.push(SampledWindow {
            start_row: start,
            row_count: count,
            luma,
            sigs,
            active,
        });
    }
    if windows.is_empty() {
        return None;
    }

    let contained = find_contained_match(
        &windows,
        curr_luma,
        sampled_w,
        dyn_top,
        dyn_h,
        &curr_sigs,
        &curr_active,
    );

    let bot_edge = windows
        .iter()
        .find(|w| w.start_row + w.row_count == canvas_dyn_h)
        .and_then(|w| {
            find_edge_overhang_match(
                w,
                curr_luma,
                sampled_w,
                dyn_top,
                dyn_h,
                &curr_sigs,
                &curr_active,
                true,
            )
        });

    let top_edge = windows.iter().find(|w| w.start_row == 0).and_then(|w| {
        find_edge_overhang_match(
            w,
            curr_luma,
            sampled_w,
            dyn_top,
            dyn_h,
            &curr_sigs,
            &curr_active,
            false,
        )
    });

    let best_edge = match (bot_edge, top_edge) {
        (Some(b), Some(t)) => {
            if (b.mad - t.mad).abs() <= AMBIGUITY_MAD_MARGIN
                || (b.mad <= EXACT_ALIAS_MAD && t.mad <= EXACT_ALIAS_MAD)
            {
                None
            } else if b.mad < t.mad {
                Some((
                    RelocationMatch::ExtendBottom {
                        overflow: b.overflow,
                    },
                    b.mad,
                ))
            } else {
                Some((
                    RelocationMatch::ExtendTop {
                        overflow: t.overflow,
                    },
                    t.mad,
                ))
            }
        }
        (Some(b), None) => Some((
            RelocationMatch::ExtendBottom {
                overflow: b.overflow,
            },
            b.mad,
        )),
        (None, Some(t)) => Some((
            RelocationMatch::ExtendTop {
                overflow: t.overflow,
            },
            t.mad,
        )),
        (None, None) => None,
    };

    match (contained, best_edge) {
        (Some(c), Some((edge_match, edge_mad))) => {
            if edge_mad + AMBIGUITY_MAD_MARGIN < c.mad {
                Some(edge_match)
            } else {
                Some(RelocationMatch::Contained {
                    canvas_y: c.canvas_y,
                })
            }
        }
        (Some(c), None) => Some(RelocationMatch::Contained {
            canvas_y: c.canvas_y,
        }),
        (None, Some((edge_match, _))) => Some(edge_match),
        (None, None) => None,
    }
}

/// Perform a tiny local drift-free check against the committed dynamic canvas around `viewport_y`
/// (`±ANCHOR_REFINE_RADIUS` px) so cumulative drift cannot build up across repeated backtracking.
pub(super) fn refine_viewport_anchor(
    canvas: &StitchedCanvas,
    curr_luma: &[u8],
    sampling: LumaSampling,
    viewport_y: u32,
    dyn_top: u32,
    dyn_bottom: u32,
) -> u32 {
    let sampled_w = sampling.sampled_w;
    let dyn_h = dyn_bottom.saturating_sub(dyn_top);
    let canvas_dyn_h = canvas.dynamic_body_height();
    if sampled_w == 0 || dyn_h < 16 || viewport_y.saturating_add(dyn_h) > canvas_dyn_h {
        return viewport_y;
    }

    let win_start = viewport_y.saturating_sub(ANCHOR_REFINE_RADIUS);
    let win_end = viewport_y
        .saturating_add(dyn_h)
        .saturating_add(ANCHOR_REFINE_RADIUS)
        .min(canvas_dyn_h);
    let win_len = win_end.saturating_sub(win_start);
    if win_len < dyn_h {
        return viewport_y;
    }

    let win_luma = canvas.sample_dynamic_luma_range(win_start, win_len, sampling);
    let cur_off = viewport_y - win_start;
    let cur_mad = full_overlap_mad(&win_luma, curr_luma, sampled_w, cur_off, dyn_top, dyn_h);
    if cur_mad <= 1.0 {
        return viewport_y;
    }

    let max_off = win_len - dyn_h;
    let mut best_off = cur_off;
    let mut best_mad = cur_mad;
    for off in 0..=max_off {
        if off == cur_off {
            continue;
        }
        let m = full_overlap_mad(&win_luma, curr_luma, sampled_w, off, dyn_top, dyn_h);
        if m < best_mad {
            best_mad = m;
            best_off = off;
        }
    }

    if best_off != cur_off && best_mad <= ANCHOR_REFINE_MAX_MAD && best_mad + 0.5 < cur_mad {
        win_start + best_off
    } else {
        viewport_y
    }
}
