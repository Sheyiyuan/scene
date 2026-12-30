//! Ultra-clean single-row constant `384 × 38` `CaptureDeck` bar for `ToolbarMode::Overlay`.
//!
//! Shares identical left-cluster coordinates (`x = 0..171`: drag grip, 3-way Photo/Record/Scroll
//! switch, shared Cursor toggle, animated `0–15s` Delay Timer) and identical right-edge Close
//! button (`x = 358..378`) across all three modes so toggling tabs produces zero horizontal or
//! vertical layout shift.

use std::f32::consts::{FRAC_PI_2, TAU};

use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::{
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, draw_clipped_fade_region, rgba_tuple},
};

use super::{
    HitItem, ToolbarAction, ToolbarHit, ToolbarState,
    deck_clusters::{
        draw_photo_right_cluster, draw_record_right_cluster, draw_scroll_right_cluster,
    },
    deck_popovers::DELAY_MAX_SECS,
    record_popover::{draw_segmented_track, draw_sliding_segment_pill, lerp_rgba},
};

/// Constant logical width of the single-row `CaptureDeck` bar across Photo, Record, and Scroll modes.
pub const CAPTURE_DECK_W: f32 = 384.0;
/// Constant logical height of the single-row `CaptureDeck` bar across all modes.
pub const CAPTURE_DECK_H: f32 = 38.0;
/// Compatibility alias for Photo mode deck height (identical to [`CAPTURE_DECK_H`]).
pub const CAPTURE_DECK_PHOTO_H: f32 = CAPTURE_DECK_H;
/// Compatibility alias for Record mode deck height (identical to [`CAPTURE_DECK_H`]).
pub const CAPTURE_DECK_RECORD_H: f32 = CAPTURE_DECK_H;
/// Corner radius of the `CaptureDeck` bar (logical px, driven by `theme::PANEL_RADIUS`).
pub const CAPTURE_DECK_RADIUS: f32 = PANEL_RADIUS;
/// Logical height of the draggable deck bar (entire single-row card).
pub const DECK_HEADER_H: f32 = CAPTURE_DECK_H;

/// Local X coordinate of the shared Delay Timer button inside `CaptureDeck`.
pub(super) const DECK_TIMER_X: f32 = 139.0;
/// Local X coordinate of the Record split-wheel summary pill / Scroll size pill inside `CaptureDeck`.
pub(super) const DECK_SUMMARY_X: f32 = 177.0;

pub(super) const ROW_Y: f32 = 6.0;
pub(super) const CTRL_H: f32 = 26.0;
const DIV1_X: f32 = 171.0;
pub(super) const PHOTO_DIV2_X: f32 = 237.0;
pub(super) const RECORD_DIV2_X: f32 = 282.0;
const MODE_TAB_X0: f32 = 23.0;
const MODE_TAB_STEP: f32 = 27.0;
const RIGHT_CLUSTER_X: f32 = 172.0;
const RIGHT_CLUSTER_W: f32 = 185.0;
const MODE_CROSSFADE_SLIDE_PX: f32 = 3.0;

/// Active capture mode tab displayed inside `CaptureDeck`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum DeckMode {
    #[default]
    Photo,
    Record,
    Scroll,
}

impl DeckMode {
    /// Constant logical `(width, height)` (`384 × 38`) of the `CaptureDeck` bar.
    pub const fn deck_size(self) -> (f32, f32) {
        (CAPTURE_DECK_W, CAPTURE_DECK_H)
    }

    /// Numeric segmented-switch slot index (`0.0 = Photo`, `1.0 = Record`, `2.0 = Scroll`).
    pub const fn index(self) -> f32 {
        match self {
            Self::Photo => 0.0,
            Self::Record => 1.0,
            Self::Scroll => 2.0,
        }
    }
}

pub(super) struct DeckLayoutData {
    pub rect: Option<(f32, f32, f32, f32)>,
}

#[inline]
pub(super) fn aa_paint(rgba: [u8; 4]) -> Paint<'static> {
    let mut p = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    p.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    p
}

#[inline]
pub(super) fn hairline_stroke(scale: f32) -> Stroke {
    Stroke {
        width: (1.0 / scale.max(0.5)).max(0.75),
        ..Stroke::default()
    }
}

pub(super) fn build_layout(
    deck_origin: Option<(f32, f32)>,
    state: &ToolbarState,
    items: &mut Vec<HitItem>,
) -> DeckLayoutData {
    let Some((dx, dy)) = deck_origin else {
        return DeckLayoutData { rect: None };
    };

    let (dw, dh) = state.deck_mode.deck_size();
    let y = dy + ROW_Y;
    let push = |items: &mut Vec<HitItem>, hit, x, y, w, h| items.push(HitItem { hit, x, y, w, h });

    // Background panel hit item first so child controls pushed after take top priority.
    push(items, ToolbarHit::DeckPanel, dx, dy, dw, dh);

    // Shared Left Cluster (x = 0..171, identical across Photo, Record, and Scroll modes).
    push(items, ToolbarHit::DeckDragHandle, dx + 6.0, y, 12.0, CTRL_H);
    push(
        items,
        ToolbarHit::DeckMode(DeckMode::Photo),
        dx + 23.0,
        dy + 8.0,
        26.0,
        22.0,
    );
    push(
        items,
        ToolbarHit::DeckMode(DeckMode::Record),
        dx + 50.0,
        dy + 8.0,
        26.0,
        22.0,
    );
    push(
        items,
        ToolbarHit::DeckMode(DeckMode::Scroll),
        dx + 77.0,
        dy + 8.0,
        26.0,
        22.0,
    );
    push(
        items,
        ToolbarHit::DeckCursorToggle,
        dx + 109.0,
        y,
        26.0,
        CTRL_H,
    );
    push(
        items,
        ToolbarHit::DeckTimerToggle,
        dx + DECK_TIMER_X,
        y,
        26.0,
        CTRL_H,
    );

    // Mode-specific Right Cluster (x = 172..384).
    match state.deck_mode {
        DeckMode::Photo => {
            push(
                items,
                ToolbarHit::Action(ToolbarAction::ToggleAnnotate),
                dx + 177.0,
                y,
                26.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::Action(ToolbarAction::LiveToggle),
                dx + 206.0,
                y,
                26.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::Action(ToolbarAction::Ocr),
                dx + 243.0,
                y,
                24.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::Action(ToolbarAction::Pin),
                dx + 269.0,
                y,
                24.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::Action(ToolbarAction::Save),
                dx + 295.0,
                y,
                24.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::Action(ToolbarAction::Copy),
                dx + 323.0,
                y,
                32.0,
                CTRL_H,
            );
        }
        DeckMode::Record => {
            push(
                items,
                ToolbarHit::RecordSummaryFormat,
                dx + DECK_SUMMARY_X,
                y,
                52.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::RecordSummaryFps,
                dx + 229.0,
                y,
                48.0,
                CTRL_H,
            );
            push(items, ToolbarHit::RecordStart, dx + 288.0, y, 67.0, CTRL_H);
        }
        DeckMode::Scroll => {
            push(items, ToolbarHit::ScrollStart, dx + 288.0, y, 67.0, CTRL_H);
        }
    }

    // Shared Close button (x = 358..378, 20 x 26, identical position in all modes).
    push(
        items,
        ToolbarHit::Action(ToolbarAction::Cancel),
        dx + 358.0,
        y,
        20.0,
        CTRL_H,
    );

    DeckLayoutData {
        rect: Some((dx, dy, dw, dh)),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_capture_deck(
    pixmap: &mut Pixmap,
    deck_rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    items: &[HitItem],
    selection_size: Option<(u32, u32)>,
    mode_t: f32,
    prev_mode: DeckMode,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let (dx, dy, dw, dh) = deck_rect;
    let xf = Transform::from_scale(scale, scale);
    let px = (1.0 / scale.max(0.5)).max(0.8);
    let t = mode_t.clamp(0.0, 2.0);

    theme::draw_capsule(pixmap, dx, dy, dw, dh, CAPTURE_DECK_RADIUS, true, scale);
    draw_segmented_track(pixmap, dx + 21.0, dy + ROW_Y, 84.0, CTRL_H, 7.0, scale);

    // Shared divider after left cluster (x = 171).
    if let Some(r) = Rect::from_xywh(dx + DIV1_X - px * 0.5, dy + 9.0, px, dh - 18.0) {
        pixmap.fill_rect(r, &aa_paint(pal.sep), xf, None);
    }

    // Hover background on inactive mode tabs before drawing the sliding accent pill.
    for mode in [DeckMode::Photo, DeckMode::Record, DeckMode::Scroll] {
        let slot_x = dx + MODE_TAB_X0 + mode.index() * MODE_TAB_STEP;
        let active_w = (1.0 - (t - mode.index()).abs()).clamp(0.0, 1.0);
        if hovered == Some(ToolbarHit::DeckMode(mode))
            && active_w < 0.5
            && let Some(path) = theme::rounded_rect_path(slot_x, dy + 8.0, 26.0, 22.0, 5.5)
        {
            pixmap.fill_path(
                &path,
                &aa_paint(pal.surface_hover),
                FillRule::Winding,
                xf,
                None,
            );
        }
    }

    // Smoothly sliding [Camera | Video | Scroll] active segmented pill.
    draw_sliding_segment_pill(
        pixmap,
        dx + MODE_TAB_X0,
        dy + 8.0,
        26.0,
        22.0,
        MODE_TAB_STEP,
        t,
        1.0,
        5.5,
        scale,
    );

    // Shared left cluster + shared right-edge Close button (0px shift across modes).
    for item in items {
        let is_hov = hovered == Some(item.hit);
        match item.hit {
            ToolbarHit::DeckDragHandle => draw_deck_grip(pixmap, *item, is_hov, scale),
            ToolbarHit::DeckMode(mode) => {
                let weight = (1.0 - (t - mode.index()).abs()).clamp(0.0, 1.0);
                draw_deck_mode_icon(pixmap, *item, mode, weight, is_hov, scale);
            }
            ToolbarHit::DeckCursorToggle => {
                draw_deck_cursor_toggle(pixmap, *item, state, is_hov, scale);
            }
            ToolbarHit::DeckTimerToggle => {
                draw_deck_timer_button(pixmap, *item, state, is_hov, text, scale);
            }
            ToolbarHit::Action(ToolbarAction::Cancel) => {
                draw_deck_close(pixmap, *item, is_hov, scale);
            }
            _ => {}
        }
    }

    // Mode-specific right cluster (x = 172..357): smooth opacity + 3px settle crossfade.
    let cluster_bounds = (dx + RIGHT_CLUSTER_X, dy, RIGHT_CLUSTER_W, dh);
    let target = state.deck_mode;
    let from_idx = prev_mode.index();
    let to_idx = target.index();
    let draw_cluster = |pm: &mut Pixmap,
                        mode: DeckMode,
                        ox: f32,
                        alpha: f32,
                        hov: Option<ToolbarHit>,
                        text: &mut TextEngine| {
        if alpha <= 0.01 {
            return;
        }
        let _ = draw_clipped_fade_region(
            pm,
            cluster_bounds,
            alpha,
            ox,
            0.0,
            scale,
            |sub, sdx, sdy| match mode {
                DeckMode::Photo => {
                    draw_photo_right_cluster(sub, dx + sdx, dy + sdy, dh, state, hov, scale);
                }
                DeckMode::Record => {
                    draw_record_right_cluster(sub, dx + sdx, dy + sdy, dh, state, hov, text, scale);
                }
                DeckMode::Scroll => {
                    draw_scroll_right_cluster(
                        sub,
                        dx + sdx,
                        dy + sdy,
                        dh,
                        state,
                        hov,
                        selection_size,
                        text,
                        scale,
                    );
                }
            },
        );
    };

    if prev_mode == target || (t - to_idx).abs() <= 1e-3 {
        draw_cluster(pixmap, target, 0.0, 1.0, hovered, text);
    } else {
        let p = ((t - from_idx) / (to_idx - from_idx)).clamp(0.0, 1.0);
        let dir = if to_idx > from_idx { 1.0 } else { -1.0 };
        draw_cluster(
            pixmap,
            prev_mode,
            -dir * MODE_CROSSFADE_SLIDE_PX * p,
            1.0 - p,
            None,
            text,
        );
        draw_cluster(
            pixmap,
            target,
            dir * MODE_CROSSFADE_SLIDE_PX * (1.0 - p),
            p,
            hovered,
            text,
        );
    }
}

fn draw_deck_grip(pixmap: &mut Pixmap, item: HitItem, is_hovered: bool, scale: f32) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    if is_hovered
        && let Some(bg) = theme::rounded_rect_path(item.x, item.y + 1.0, item.w, item.h - 2.0, 4.0)
    {
        pixmap.fill_path(
            &bg,
            &aa_paint(pal.surface_hover),
            FillRule::Winding,
            xf,
            None,
        );
    }
    let fg = rgba_tuple(if is_hovered {
        pal.text_primary
    } else {
        pal.text_muted
    });
    theme::draw_icon(
        pixmap,
        IconKind::GripVertical,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        12.5,
        fg,
        scale,
    );
}

fn draw_deck_mode_icon(
    pixmap: &mut Pixmap,
    item: HitItem,
    mode: DeckMode,
    active_weight: f32,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let icon = match mode {
        DeckMode::Photo => IconKind::Camera,
        DeckMode::Record => IconKind::Record,
        DeckMode::Scroll => IconKind::Scroll,
    };
    let inactive = if is_hovered {
        pal.text_primary
    } else {
        pal.text_secondary
    };
    let fg = lerp_rgba(inactive, pal.on_accent, active_weight);
    theme::draw_icon(
        pixmap,
        icon,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        13.0,
        fg,
        scale,
    );
}

pub(super) fn draw_deck_toggle_box(
    pixmap: &mut Pixmap,
    item: HitItem,
    active: bool,
    hovered: bool,
    disabled: bool,
    scale: f32,
) {
    if disabled {
        return;
    }
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let (fill, border) = if active {
        (Some(pal.surface_active), Some(pal.border_strong))
    } else if hovered {
        (Some(pal.surface_hover), Some(pal.border_subtle))
    } else {
        (None, None)
    };
    if let Some(fill_c) = fill
        && let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, CONTROL_RADIUS)
    {
        pixmap.fill_path(&path, &aa_paint(fill_c), FillRule::Winding, xf, None);
        if let Some(b_c) = border {
            pixmap.stroke_path(&path, &aa_paint(b_c), &hairline_stroke(scale), xf, None);
        }
    }
}

fn draw_deck_cursor_toggle(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let active = state.active_cursor_enabled();
    draw_deck_toggle_box(pixmap, item, active, is_hovered, false, scale);
    let fg = rgba_tuple(if active || is_hovered {
        pal.text_primary
    } else {
        pal.text_secondary
    });
    theme::draw_icon(
        pixmap,
        IconKind::CursorToggle,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        13.5,
        fg,
        scale,
    );
}

fn draw_deck_timer_button(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let disabled = state.live_mode;
    let secs = state.delay.delay_secs.min(DELAY_MAX_SECS);
    let active = !disabled && (secs > 0 || state.delay.open);
    draw_deck_toggle_box(pixmap, item, active, is_hovered, disabled, scale);

    let cx = item.x + item.w * 0.5;
    let cy = item.y + item.h * 0.5;
    if disabled || secs == 0 {
        let fg = rgba_tuple(if disabled {
            pal.icon_disabled
        } else if state.delay.open || is_hovered {
            pal.text_primary
        } else {
            pal.text_secondary
        });
        theme::draw_icon(pixmap, IconKind::Delay, cx, cy, 13.5, fg, scale);
        return;
    }

    let xf = Transform::from_scale(scale, scale);
    let radius = 9.5_f32;
    if let Some(track) = PathBuilder::from_circle(cx, cy, radius) {
        let st = Stroke {
            width: 1.5,
            ..Stroke::default()
        };
        pixmap.stroke_path(&track, &aa_paint(pal.slider_track), &st, xf, None);
    }

    let fraction = (f32::from(secs) / f32::from(DELAY_MAX_SECS)).clamp(0.0, 1.0);
    if let Some(arc) = build_clockwise_arc(cx, cy, radius, fraction) {
        let st = Stroke {
            width: 1.8,
            line_cap: LineCap::Round,
            ..Stroke::default()
        };
        pixmap.stroke_path(&arc, &aa_paint(pal.accent), &st, xf, None);
    }

    let label = format!("{secs}");
    let font_size = if secs >= 10 { 8.5 } else { 9.5 };
    text.draw_label_centered(
        pixmap,
        &label,
        item.x,
        item.y,
        item.w,
        item.h,
        font_size,
        true,
        rgba_tuple(pal.text_primary),
        scale,
    );
}

fn build_clockwise_arc(cx: f32, cy: f32, radius: f32, fraction: f32) -> Option<tiny_skia::Path> {
    if fraction <= 0.0 || radius <= 0.5 {
        return None;
    }
    let sweep = fraction.clamp(0.0, 1.0) * TAU;
    let steps = ((fraction * 48.0).ceil() as usize).max(8);
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let angle = -FRAC_PI_2 + sweep * (i as f32 / steps as f32);
        let x = cx + radius * angle.cos();
        let y = cy + radius * angle.sin();
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    pb.finish()
}

fn draw_deck_close(pixmap: &mut Pixmap, item: HitItem, is_hovered: bool, scale: f32) {
    let pal = theme::palette();
    if is_hovered {
        theme::draw_pill_button(
            pixmap, item.x, item.y, item.w, item.h, true, false, true, scale,
        );
    }
    let fg = rgba_tuple(if is_hovered {
        pal.danger_hover_fg
    } else {
        pal.text_secondary
    });
    theme::draw_icon(
        pixmap,
        IconKind::Cancel,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        12.0,
        fg,
        scale,
    );
}
