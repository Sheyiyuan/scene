//! Ultra-clean single-row constant `332 × 38` `CaptureDeck` bar for `ToolbarMode::Overlay`.
//!
//! Shares identical left-cluster coordinates (`x = 0..145`: drag grip, icon-only Photo/Record
//! switch, shared Cursor toggle, animated `0–15s` Delay Timer) and identical right-edge Close
//! button (`x = 306..326`) across both `Photo` and `Record` modes so toggling tabs produces zero
//! horizontal or vertical layout shift.

use std::f32::consts::{FRAC_PI_2, TAU};

use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::{
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, draw_clipped_fade_region, rgba_tuple},
};

use super::{
    HitItem, ToolbarAction, ToolbarHit, ToolbarState,
    deck_popovers::DELAY_MAX_SECS,
    record_popover::{
        draw_compact_record_cta, draw_record_summary_pill, draw_segmented_track,
        draw_sliding_segment_pill, lerp_rgba,
    },
};

/// Constant logical width of the single-row `CaptureDeck` bar in both `Photo` and `Record` modes.
pub const CAPTURE_DECK_W: f32 = 332.0;
/// Constant logical height of the single-row `CaptureDeck` bar in both `Photo` and `Record` modes.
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
pub(super) const DECK_TIMER_X: f32 = 113.0;
/// Local X coordinate of the Record split-wheel summary pill inside `CaptureDeck`.
pub(super) const DECK_SUMMARY_X: f32 = 151.0;

pub(super) const ROW_Y: f32 = 6.0;
pub(super) const CTRL_H: f32 = 26.0;
const DIV1_X: f32 = 145.0;
const PHOTO_DIV2_X: f32 = 211.0;
const RECORD_DIV2_X: f32 = 230.0;
const MODE_TAB_X0: f32 = 23.0;
const MODE_TAB_STEP: f32 = 28.0;
const RIGHT_CLUSTER_X: f32 = 146.0;
const RIGHT_CLUSTER_W: f32 = 159.0;
const MODE_CROSSFADE_SLIDE_PX: f32 = 3.0;

/// Active capture mode tab displayed inside `CaptureDeck`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum DeckMode {
    #[default]
    Photo,
    Record,
}

impl DeckMode {
    /// Constant logical `(width, height)` (`332 × 38`) of the `CaptureDeck` bar.
    pub const fn deck_size(self) -> (f32, f32) {
        (CAPTURE_DECK_W, CAPTURE_DECK_H)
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

    // Shared Left Cluster (x = 0..145, identical in Photo & Record modes).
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
        dx + 51.0,
        dy + 8.0,
        26.0,
        22.0,
    );
    push(
        items,
        ToolbarHit::DeckCursorToggle,
        dx + 83.0,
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

    // Mode-specific Right Cluster (x = 146..332).
    match state.deck_mode {
        DeckMode::Photo => {
            push(
                items,
                ToolbarHit::Action(ToolbarAction::ToggleAnnotate),
                dx + 151.0,
                y,
                26.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::Action(ToolbarAction::LiveToggle),
                dx + 180.0,
                y,
                26.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::Action(ToolbarAction::Pin),
                dx + 217.0,
                y,
                24.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::Action(ToolbarAction::Save),
                dx + 243.0,
                y,
                24.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::Action(ToolbarAction::Copy),
                dx + 271.0,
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
                40.0,
                CTRL_H,
            );
            push(
                items,
                ToolbarHit::RecordSummaryFps,
                dx + 191.0,
                y,
                34.0,
                CTRL_H,
            );
            push(items, ToolbarHit::RecordStart, dx + 236.0, y, 67.0, CTRL_H);
        }
    }

    // Shared Close button (x = 306..326, 20 x 26, identical position in both modes).
    push(
        items,
        ToolbarHit::Action(ToolbarAction::Cancel),
        dx + 306.0,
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
    mode_t: f32,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let (dx, dy, dw, dh) = deck_rect;
    let xf = Transform::from_scale(scale, scale);
    let px = (1.0 / scale.max(0.5)).max(0.8);
    let t = mode_t.clamp(0.0, 1.0);

    theme::draw_capsule(pixmap, dx, dy, dw, dh, CAPTURE_DECK_RADIUS, true, scale);
    draw_segmented_track(pixmap, dx + 21.0, dy + ROW_Y, 58.0, CTRL_H, 7.0, scale);

    // Shared divider after left cluster (x = 145).
    if let Some(r) = Rect::from_xywh(dx + DIV1_X - px * 0.5, dy + 9.0, px, dh - 18.0) {
        pixmap.fill_rect(r, &aa_paint(pal.sep), xf, None);
    }

    // Hover background on inactive mode tab before drawing the sliding accent pill.
    for (mode, slot_x, active_w) in [
        (DeckMode::Photo, dx + MODE_TAB_X0, 1.0 - t),
        (DeckMode::Record, dx + MODE_TAB_X0 + MODE_TAB_STEP, t),
    ] {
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

    // Smoothly sliding [Camera | Video] active segmented pill.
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
                let weight = if mode == DeckMode::Photo { 1.0 - t } else { t };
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

    // Mode-specific right cluster (x = 146..305): smooth opacity + 3px settle crossfade.
    let cluster_bounds = (dx + RIGHT_CLUSTER_X, dy, RIGHT_CLUSTER_W, dh);
    let photo_alpha = 1.0 - t;
    if photo_alpha > 0.01 {
        let photo_hov = if state.deck_mode == DeckMode::Photo {
            hovered
        } else {
            None
        };
        let ox = -MODE_CROSSFADE_SLIDE_PX * t;
        let _ = draw_clipped_fade_region(
            pixmap,
            cluster_bounds,
            photo_alpha,
            ox,
            0.0,
            scale,
            |pm, sdx, sdy| {
                draw_photo_right_cluster(pm, dx + sdx, dy + sdy, dh, state, photo_hov, scale);
            },
        );
    }
    if t > 0.01 {
        let rec_hov = if state.deck_mode == DeckMode::Record {
            hovered
        } else {
            None
        };
        let ox = MODE_CROSSFADE_SLIDE_PX * (1.0 - t);
        let _ =
            draw_clipped_fade_region(pixmap, cluster_bounds, t, ox, 0.0, scale, |pm, sdx, sdy| {
                draw_record_right_cluster(pm, dx + sdx, dy + sdy, dh, state, rec_hov, text, scale);
            });
    }
}

fn draw_photo_right_cluster(
    pixmap: &mut Pixmap,
    dx: f32,
    dy: f32,
    dh: f32,
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let px = (1.0 / scale.max(0.5)).max(0.8);
    let y = dy + ROW_Y;
    if let Some(r) = Rect::from_xywh(dx + PHOTO_DIV2_X - px * 0.5, dy + 9.0, px, dh - 18.0) {
        pixmap.fill_rect(r, &aa_paint(pal.sep), xf, None);
    }
    let item = |hit, ox, w| HitItem {
        hit,
        x: dx + ox,
        y,
        w,
        h: CTRL_H,
    };
    let ann = item(
        ToolbarHit::Action(ToolbarAction::ToggleAnnotate),
        151.0,
        26.0,
    );
    draw_annotate_toggle(pixmap, ann, state, hovered == Some(ann.hit), scale);
    let live = item(ToolbarHit::Action(ToolbarAction::LiveToggle), 180.0, 26.0);
    draw_deck_live_toggle(pixmap, live, state, hovered == Some(live.hit), scale);
    let pin = item(ToolbarHit::Action(ToolbarAction::Pin), 217.0, 24.0);
    draw_icon_action(
        pixmap,
        pin,
        IconKind::Pin,
        false,
        hovered == Some(pin.hit),
        scale,
    );
    let save = item(ToolbarHit::Action(ToolbarAction::Save), 243.0, 24.0);
    draw_icon_action(
        pixmap,
        save,
        IconKind::Save,
        false,
        hovered == Some(save.hit),
        scale,
    );
    let copy = item(ToolbarHit::Action(ToolbarAction::Copy), 271.0, 32.0);
    draw_icon_action(
        pixmap,
        copy,
        IconKind::CopyCheck,
        true,
        hovered == Some(copy.hit),
        scale,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_record_right_cluster(
    pixmap: &mut Pixmap,
    dx: f32,
    dy: f32,
    dh: f32,
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let px = (1.0 / scale.max(0.5)).max(0.8);
    if let Some(r) = Rect::from_xywh(dx + RECORD_DIV2_X - px * 0.5, dy + 9.0, px, dh - 18.0) {
        pixmap.fill_rect(r, &aa_paint(pal.sep), xf, None);
    }
    draw_record_summary_pill(pixmap, dx, dy, state, hovered, text, scale);
    let start = HitItem {
        hit: ToolbarHit::RecordStart,
        x: dx + 236.0,
        y: dy + ROW_Y,
        w: 67.0,
        h: CTRL_H,
    };
    draw_compact_record_cta(
        pixmap,
        start,
        state,
        hovered == Some(start.hit),
        text,
        scale,
    );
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

fn draw_deck_toggle_box(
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

fn draw_annotate_toggle(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let disabled = state.live_mode;
    let active = !disabled && state.annotate_open;
    draw_deck_toggle_box(pixmap, item, active, is_hovered, disabled, scale);
    let fg = rgba_tuple(if disabled {
        pal.icon_disabled
    } else if active || is_hovered {
        pal.text_primary
    } else {
        pal.icon_default
    });
    theme::draw_icon(
        pixmap,
        IconKind::Pen,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        13.5,
        fg,
        scale,
    );
}

fn draw_deck_live_toggle(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let (icon, fg) = if state.live_mode {
        theme::draw_pill_button(
            pixmap, item.x, item.y, item.w, item.h, is_hovered, true, false, scale,
        );
        (IconKind::Pause, rgba_tuple(pal.on_accent))
    } else {
        draw_deck_toggle_box(pixmap, item, false, is_hovered, false, scale);
        let c = if is_hovered {
            pal.text_primary
        } else {
            pal.icon_default
        };
        (IconKind::Play, rgba_tuple(c))
    };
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

fn draw_icon_action(
    pixmap: &mut Pixmap,
    item: HitItem,
    icon: IconKind,
    primary: bool,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let (size, fg) = if primary {
        theme::draw_pill_button(
            pixmap, item.x, item.y, item.w, item.h, is_hovered, true, false, scale,
        );
        (14.0, rgba_tuple(pal.on_accent))
    } else {
        draw_deck_toggle_box(pixmap, item, false, is_hovered, false, scale);
        let c = if is_hovered {
            pal.text_primary
        } else {
            pal.icon_default
        };
        (13.5, rgba_tuple(c))
    };
    theme::draw_icon(
        pixmap,
        icon,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        size,
        fg,
        scale,
    );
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
