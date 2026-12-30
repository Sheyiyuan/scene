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
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, rgba_tuple},
    wayland::record_hud::format_badge_label,
};

use super::{
    HitItem, ToolbarAction, ToolbarHit, ToolbarState, deck_popovers::DELAY_MAX_SECS,
    record_popover::draw_segmented_track,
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

const ROW_Y: f32 = 6.0;
const CTRL_H: f32 = 26.0;
const DIV1_X: f32 = 145.0;
const PHOTO_DIV2_X: f32 = 211.0;
const RECORD_DIV2_X: f32 = 230.0;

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
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let (dx, dy, dw, dh) = deck_rect;
    let xf = Transform::from_scale(scale, scale);
    let px = (1.0 / scale.max(0.5)).max(0.8);

    theme::draw_capsule(pixmap, dx, dy, dw, dh, CAPTURE_DECK_RADIUS, true, scale);
    draw_segmented_track(pixmap, dx + 21.0, dy + ROW_Y, 58.0, CTRL_H, 7.0, scale);

    let sep_paint = aa_paint(pal.sep);
    let div2_x = match state.deck_mode {
        DeckMode::Photo => PHOTO_DIV2_X,
        DeckMode::Record => RECORD_DIV2_X,
    };
    for sx in [dx + DIV1_X, dx + div2_x] {
        if let Some(r) = Rect::from_xywh(sx - px * 0.5, dy + 9.0, px, dh - 18.0) {
            pixmap.fill_rect(r, &sep_paint, xf, None);
        }
    }

    if state.deck_mode == DeckMode::Record {
        draw_record_summary_pill(pixmap, dx, dy, state, hovered, text, scale);
    }

    for item in items {
        let is_hov = hovered == Some(item.hit);
        match item.hit {
            ToolbarHit::DeckDragHandle => draw_deck_grip(pixmap, *item, is_hov, scale),
            ToolbarHit::DeckMode(mode) => {
                draw_deck_mode_tab(pixmap, *item, mode, state.deck_mode == mode, is_hov, scale);
            }
            ToolbarHit::DeckCursorToggle => {
                draw_deck_cursor_toggle(pixmap, *item, state, is_hov, scale);
            }
            ToolbarHit::DeckTimerToggle => {
                draw_deck_timer_button(pixmap, *item, state, is_hov, text, scale);
            }
            ToolbarHit::Action(ToolbarAction::ToggleAnnotate) => {
                draw_annotate_toggle(pixmap, *item, state, is_hov, scale);
            }
            ToolbarHit::Action(ToolbarAction::LiveToggle) => {
                draw_deck_live_toggle(pixmap, *item, state, is_hov, scale);
            }
            ToolbarHit::Action(ToolbarAction::Pin) => {
                draw_icon_action(pixmap, *item, IconKind::Pin, false, is_hov, scale);
            }
            ToolbarHit::Action(ToolbarAction::Save) => {
                draw_icon_action(pixmap, *item, IconKind::Save, false, is_hov, scale);
            }
            ToolbarHit::Action(ToolbarAction::Copy) => {
                draw_icon_action(pixmap, *item, IconKind::CopyCheck, true, is_hov, scale);
            }
            ToolbarHit::RecordStart => {
                draw_compact_record_cta(pixmap, *item, state, is_hov, text, scale);
            }
            ToolbarHit::Action(ToolbarAction::Cancel) => {
                draw_deck_close(pixmap, *item, is_hov, scale);
            }
            _ => {}
        }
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

fn draw_deck_mode_tab(
    pixmap: &mut Pixmap,
    item: HitItem,
    mode: DeckMode,
    active: bool,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    if (active || is_hovered)
        && let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, 5.5)
    {
        let c = if active {
            pal.accent
        } else {
            pal.surface_hover
        };
        pixmap.fill_path(&path, &aa_paint(c), FillRule::Winding, xf, None);
    }
    let icon = match mode {
        DeckMode::Photo => IconKind::Camera,
        DeckMode::Record => IconKind::Record,
    };
    let fg = rgba_tuple(if active {
        pal.on_accent
    } else if is_hovered {
        pal.text_primary
    } else {
        pal.text_secondary
    });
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

fn draw_record_summary_pill(
    pixmap: &mut Pixmap,
    dx: f32,
    dy: f32,
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let px = (1.0 / scale.max(0.5)).max(0.8);
    let sx = dx + DECK_SUMMARY_X;
    let sy = dy + ROW_Y;
    let (sw, sh) = (74.0_f32, CTRL_H);
    let open = state.record.open;
    let fmt_hov = hovered == Some(ToolbarHit::RecordSummaryFormat);
    let fps_hov = hovered == Some(ToolbarHit::RecordSummaryFps);

    let bg = if open {
        pal.surface_active
    } else {
        pal.surface_inner
    };
    let border = if open || fmt_hov || fps_hov {
        pal.border_strong
    } else {
        pal.border_subtle
    };

    if let Some(path) = theme::rounded_rect_path(sx, sy, sw, sh, CONTROL_RADIUS) {
        pixmap.fill_path(&path, &aa_paint(bg), FillRule::Winding, xf, None);
    }
    let hover_hl = if fmt_hov && !open {
        Some((sx + 1.0, 39.0))
    } else if fps_hov && !open {
        Some((sx + 40.0, 33.0))
    } else {
        None
    };
    if let Some((hx, hw)) = hover_hl
        && let Some(hl) = theme::rounded_rect_path(hx, sy + 1.0, hw, sh - 2.0, 5.0)
    {
        pixmap.fill_path(
            &hl,
            &aa_paint(pal.surface_hover),
            FillRule::Winding,
            xf,
            None,
        );
    }
    if let Some(path) = theme::rounded_rect_path(sx, sy, sw, sh, CONTROL_RADIUS) {
        pixmap.stroke_path(&path, &aa_paint(border), &hairline_stroke(scale), xf, None);
    }
    if let Some(inner_div) = Rect::from_xywh(dx + 191.0 - px * 0.5, sy + 5.0, px, sh - 10.0) {
        pixmap.fill_rect(inner_div, &aa_paint(pal.sep), xf, None);
    }

    let fmt_fg = rgba_tuple(if open || fmt_hov {
        pal.text_primary
    } else {
        pal.icon_default
    });
    text.draw_label_centered(
        pixmap,
        format_badge_label(state.record.format),
        sx + 1.0,
        sy,
        39.0,
        sh,
        10.0,
        true,
        fmt_fg,
        scale,
    );

    let fps_fg = rgba_tuple(if open || fps_hov {
        pal.text_primary
    } else {
        pal.icon_default
    });
    let fps_label = format!("{}", state.record.fps);
    text.draw_label_centered(
        pixmap,
        &fps_label,
        dx + 192.0,
        sy,
        22.0,
        sh,
        10.0,
        true,
        fps_fg,
        scale,
    );
    theme::draw_icon(
        pixmap,
        IconKind::ChevronDown,
        dx + 217.5,
        sy + sh * 0.5,
        9.5,
        rgba_tuple(pal.text_secondary),
        scale,
    );
}

fn draw_compact_record_cta(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let fill = if is_hovered {
        pal.record_coral_hover
    } else {
        pal.record_coral
    };
    if let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, CONTROL_RADIUS) {
        pixmap.fill_path(&path, &aa_paint(fill), FillRule::Winding, xf, None);
    }

    let white = (255, 255, 255, 255);
    if let Some(rem) = state.record_countdown_remaining {
        let label = format!("{rem}s");
        text.draw_label_centered(
            pixmap, &label, item.x, item.y, item.w, item.h, 12.0, true, white, scale,
        );
    } else {
        if let Some(dot) = PathBuilder::from_circle(item.x + 15.0, item.y + item.h * 0.5, 3.6) {
            pixmap.fill_path(
                &dot,
                &aa_paint([255, 255, 255, 255]),
                FillRule::Winding,
                xf,
                None,
            );
        }
        text.draw_label_centered(
            pixmap,
            "录制",
            item.x + 21.0,
            item.y,
            item.w - 25.0,
            item.h,
            11.5,
            false,
            white,
            scale,
        );
    }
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
