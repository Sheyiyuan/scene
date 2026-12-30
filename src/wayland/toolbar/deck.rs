//! GNOME-style decoupled constant-width `CaptureDeck` card for `ToolbarMode::Overlay`.
//!
//! Switches cleanly between `Photo` (`324 × 84`) and `Record` (`324 × 224`) modes at the exact
//! same `324px` width so toggling tabs produces zero horizontal layout shift.

use tiny_skia::{FillRule, Paint, Pixmap, Rect, Stroke, Transform};

use crate::{
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, rgba_tuple},
    wayland::record_hud::format_badge_label,
};

use super::{
    HitItem, RECORD_FORMATS, RECORD_FPS_OPTIONS, ToolbarAction, ToolbarHit, ToolbarState,
    record_popover::{
        draw_record_body_chrome, draw_record_option_pill, draw_record_start_cta, draw_segment_pill,
        draw_segmented_track,
    },
};

/// Constant logical width of the `CaptureDeck` card in both `Photo` and `Record` modes.
pub const CAPTURE_DECK_W: f32 = 324.0;
/// Logical height of `CaptureDeck` in `Photo` mode (`36` header + `1` divider + `47` body).
pub const CAPTURE_DECK_PHOTO_H: f32 = 84.0;
/// Logical height of `CaptureDeck` in `Record` mode (`36` header + `1` divider + `187` body).
pub const CAPTURE_DECK_RECORD_H: f32 = 224.0;
/// Corner radius of the `CaptureDeck` card (logical px).
pub const CAPTURE_DECK_RADIUS: f32 = 12.0;
/// Logical height of the shared deck header bar.
pub const DECK_HEADER_H: f32 = 36.0;

const DECK_DIVIDER_H: f32 = 1.0;
const PHOTO_PAD_X: f32 = 10.0;
const PHOTO_BTN_H: f32 = 30.0;
const PHOTO_ANNOTATE_W: f32 = 72.0;
const PHOTO_SEP_W: f32 = 11.0;
const PHOTO_PIN_W: f32 = 66.0;
const PHOTO_SAVE_W: f32 = 66.0;
const PHOTO_COPY_W: f32 = 77.0;
const PHOTO_ACT_GAP: f32 = 6.0;
const REC_PAD_X: f32 = 12.0;

/// Active capture mode tab displayed inside `CaptureDeck`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
pub enum DeckMode {
    #[default]
    Photo,
    Record,
}

impl DeckMode {
    /// Logical `(width, height)` of the `CaptureDeck` card for this mode.
    pub const fn deck_size(self) -> (f32, f32) {
        match self {
            Self::Photo => (CAPTURE_DECK_W, CAPTURE_DECK_PHOTO_H),
            Self::Record => (CAPTURE_DECK_W, CAPTURE_DECK_RECORD_H),
        }
    }
}

pub(super) struct DeckLayoutData {
    pub rect: Option<(f32, f32, f32, f32)>,
    pub photo_sep_x: Option<f32>,
}

pub(super) fn build_layout(
    deck_origin: Option<(f32, f32)>,
    state: &ToolbarState,
    items: &mut Vec<HitItem>,
) -> DeckLayoutData {
    let Some((dx, dy)) = deck_origin else {
        return DeckLayoutData {
            rect: None,
            photo_sep_x: None,
        };
    };

    let (dw, dh) = state.deck_mode.deck_size();

    // Background panel hit item first so child controls pushed after take top priority.
    items.push(HitItem {
        hit: ToolbarHit::DeckPanel,
        x: dx,
        y: dy,
        w: dw,
        h: dh,
    });

    // Header (36px tall): left drag grip, centered segmented 2-tab switch, right LiveToggle + Close.
    items.push(HitItem {
        hit: ToolbarHit::DeckDragHandle,
        x: dx + 6.0,
        y: dy + 5.0,
        w: 20.0,
        h: 26.0,
    });

    let seg_w = 136.0_f32;
    let seg_x = dx + (dw - seg_w) * 0.5;
    let seg_y = dy + 5.0;
    let tab_w = (seg_w - 6.0) * 0.5;
    items.push(HitItem {
        hit: ToolbarHit::DeckMode(DeckMode::Photo),
        x: seg_x + 2.0,
        y: seg_y + 2.0,
        w: tab_w,
        h: 22.0,
    });
    items.push(HitItem {
        hit: ToolbarHit::DeckMode(DeckMode::Record),
        x: seg_x + 4.0 + tab_w,
        y: seg_y + 2.0,
        w: tab_w,
        h: 22.0,
    });

    let close_x = dx + dw - 8.0 - 26.0;
    let live_x = close_x - 4.0 - 26.0;
    items.push(HitItem {
        hit: ToolbarHit::Action(ToolbarAction::LiveToggle),
        x: live_x,
        y: dy + 5.0,
        w: 26.0,
        h: 26.0,
    });
    items.push(HitItem {
        hit: ToolbarHit::Action(ToolbarAction::Cancel),
        x: close_x,
        y: dy + 5.0,
        w: 26.0,
        h: 26.0,
    });

    let photo_sep_x = match state.deck_mode {
        DeckMode::Photo => {
            let body_y = dy + DECK_HEADER_H + DECK_DIVIDER_H;
            let body_h = dh - DECK_HEADER_H - DECK_DIVIDER_H;
            let btn_y = body_y + (body_h - PHOTO_BTN_H) * 0.5;
            let mut cx = dx + PHOTO_PAD_X;

            items.push(HitItem {
                hit: ToolbarHit::Action(ToolbarAction::ToggleAnnotate),
                x: cx,
                y: btn_y,
                w: PHOTO_ANNOTATE_W,
                h: PHOTO_BTN_H,
            });
            cx += PHOTO_ANNOTATE_W;

            let sep_x = cx + PHOTO_SEP_W * 0.5;
            cx += PHOTO_SEP_W;

            for (act, w) in [
                (ToolbarAction::Pin, PHOTO_PIN_W),
                (ToolbarAction::Save, PHOTO_SAVE_W),
                (ToolbarAction::Copy, PHOTO_COPY_W),
            ] {
                items.push(HitItem {
                    hit: ToolbarHit::Action(act),
                    x: cx,
                    y: btn_y,
                    w,
                    h: PHOTO_BTN_H,
                });
                cx += w + PHOTO_ACT_GAP;
            }
            Some(sep_x)
        }
        DeckMode::Record => {
            let inner_x = dx + REC_PAD_X;
            let inner_w = dw - REC_PAD_X * 2.0;
            let seg_x0 = inner_x + 38.0;
            let seg_box_w = inner_w - 38.0;
            let seg_gap = 2.0_f32;
            let pill_w = (seg_box_w - 4.0 - seg_gap * 3.0) / 4.0;
            let pill_h = 22.0_f32;

            for (i, &fmt) in RECORD_FORMATS.iter().enumerate() {
                items.push(HitItem {
                    hit: ToolbarHit::RecordFormat(fmt),
                    x: seg_x0 + 2.0 + i as f32 * (pill_w + seg_gap),
                    y: dy + 49.0,
                    w: pill_w,
                    h: pill_h,
                });
            }
            for (i, &fps) in RECORD_FPS_OPTIONS.iter().enumerate() {
                items.push(HitItem {
                    hit: ToolbarHit::RecordFps(fps),
                    x: seg_x0 + 2.0 + i as f32 * (pill_w + seg_gap),
                    y: dy + 83.0,
                    w: pill_w,
                    h: pill_h,
                });
            }

            let opt_gap = 6.0_f32;
            let opt_w = (inner_w - opt_gap * 2.0) / 3.0;
            for (i, hit) in [
                ToolbarHit::RecordSystemAudio,
                ToolbarHit::RecordMicAudio,
                ToolbarHit::RecordCursor,
            ]
            .into_iter()
            .enumerate()
            {
                items.push(HitItem {
                    hit,
                    x: inner_x + i as f32 * (opt_w + opt_gap),
                    y: dy + 123.0,
                    w: opt_w,
                    h: 34.0,
                });
            }

            items.push(HitItem {
                hit: ToolbarHit::RecordStart,
                x: inner_x,
                y: dy + 170.0,
                w: inner_w,
                h: 40.0,
            });
            None
        }
    };

    DeckLayoutData {
        rect: Some((dx, dy, dw, dh)),
        photo_sep_x,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_capture_deck(
    pixmap: &mut Pixmap,
    deck_rect: (f32, f32, f32, f32),
    photo_sep_x: Option<f32>,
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

    let seg_w = 136.0_f32;
    let seg_x = dx + (dw - seg_w) * 0.5;
    draw_segmented_track(pixmap, seg_x, dy + 5.0, seg_w, 26.0, 7.0, scale);

    if let Some(div) = Rect::from_xywh(dx + 1.0, dy + DECK_HEADER_H, dw - 2.0, px) {
        let mut p = Paint::default();
        p.set_color_rgba8(
            pal.border_subtle[0],
            pal.border_subtle[1],
            pal.border_subtle[2],
            pal.border_subtle[3],
        );
        pixmap.fill_rect(div, &p, xf, None);
    }

    match state.deck_mode {
        DeckMode::Photo => {
            if let Some(sx) = photo_sep_x {
                let body_y = dy + DECK_HEADER_H + DECK_DIVIDER_H;
                let body_h = dh - DECK_HEADER_H - DECK_DIVIDER_H;
                if let Some(r) = Rect::from_xywh(sx - px * 0.5, body_y + 11.0, px, body_h - 22.0) {
                    let mut p = Paint::default();
                    p.set_color_rgba8(pal.sep[0], pal.sep[1], pal.sep[2], pal.sep[3]);
                    pixmap.fill_rect(r, &p, xf, None);
                }
            }
        }
        DeckMode::Record => {
            draw_record_body_chrome(pixmap, dx, dy, dw, REC_PAD_X, px, text, scale);
        }
    }

    let audio_supported = state.record.format.supports_audio();
    for item in items {
        let is_hov = hovered == Some(item.hit);
        match item.hit {
            ToolbarHit::DeckDragHandle => draw_deck_grip(pixmap, *item, is_hov, scale),
            ToolbarHit::DeckMode(mode) => draw_deck_mode_tab(
                pixmap,
                *item,
                mode,
                state.deck_mode == mode,
                is_hov,
                text,
                scale,
            ),
            ToolbarHit::Action(ToolbarAction::LiveToggle) => {
                draw_deck_live_toggle(pixmap, *item, state, is_hov, scale);
            }
            ToolbarHit::Action(ToolbarAction::Cancel) => {
                draw_deck_close(pixmap, *item, is_hov, scale);
            }
            ToolbarHit::Action(ToolbarAction::ToggleAnnotate) => {
                draw_annotate_toggle(pixmap, *item, state, is_hov, text, scale);
            }
            ToolbarHit::Action(ToolbarAction::Pin) => {
                draw_photo_action(
                    pixmap,
                    *item,
                    IconKind::Pin,
                    "贴图",
                    false,
                    is_hov,
                    text,
                    scale,
                );
            }
            ToolbarHit::Action(ToolbarAction::Save) => {
                draw_photo_action(
                    pixmap,
                    *item,
                    IconKind::Save,
                    "保存",
                    false,
                    is_hov,
                    text,
                    scale,
                );
            }
            ToolbarHit::Action(ToolbarAction::Copy) => {
                draw_photo_action(
                    pixmap,
                    *item,
                    IconKind::CopyCheck,
                    "复制",
                    true,
                    is_hov,
                    text,
                    scale,
                );
            }
            ToolbarHit::RecordFormat(fmt) => draw_segment_pill(
                pixmap,
                *item,
                format_badge_label(fmt),
                state.record.format == fmt,
                is_hov,
                text,
                scale,
            ),
            ToolbarHit::RecordFps(fps) => {
                let label = format!("{fps}");
                draw_segment_pill(
                    pixmap,
                    *item,
                    &label,
                    state.record.fps == fps,
                    is_hov,
                    text,
                    scale,
                );
            }
            ToolbarHit::RecordSystemAudio => draw_record_option_pill(
                pixmap,
                *item,
                if state.record.system_audio && audio_supported {
                    IconKind::VolumeOn
                } else {
                    IconKind::VolumeOff
                },
                "系统音频",
                state.record.system_audio && audio_supported,
                is_hov,
                !audio_supported,
                text,
                scale,
            ),
            ToolbarHit::RecordMicAudio => draw_record_option_pill(
                pixmap,
                *item,
                if state.record.mic_audio && audio_supported {
                    IconKind::MicOn
                } else {
                    IconKind::MicOff
                },
                "麦克风",
                state.record.mic_audio && audio_supported,
                is_hov,
                !audio_supported,
                text,
                scale,
            ),
            ToolbarHit::RecordCursor => draw_record_option_pill(
                pixmap,
                *item,
                IconKind::CursorToggle,
                "录制光标",
                state.record.show_cursor,
                is_hov,
                false,
                text,
                scale,
            ),
            ToolbarHit::RecordStart => draw_record_start_cta(pixmap, *item, is_hov, text, scale),
            _ => {}
        }
    }
}

fn draw_deck_grip(pixmap: &mut Pixmap, item: HitItem, is_hovered: bool, scale: f32) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    if is_hovered
        && let Some(bg) =
            theme::rounded_rect_path(item.x + 1.0, item.y + 1.0, item.w - 2.0, item.h - 2.0, 5.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(
            pal.surface_hover[0],
            pal.surface_hover[1],
            pal.surface_hover[2],
            pal.surface_hover[3],
        );
        pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
    }
    let fg = if is_hovered {
        rgba_tuple(pal.text_primary)
    } else {
        rgba_tuple(pal.text_muted)
    };
    theme::draw_icon(
        pixmap,
        IconKind::GripVertical,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        13.0,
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
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    if (active || is_hovered)
        && let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, 5.5)
    {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        let c = if active {
            pal.surface_active
        } else {
            pal.surface_hover
        };
        fill.set_color_rgba8(c[0], c[1], c[2], c[3]);
        pixmap.fill_path(&path, &fill, FillRule::Winding, xf, None);

        if active {
            let mut border = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            border.set_color_rgba8(
                pal.border_strong[0],
                pal.border_strong[1],
                pal.border_strong[2],
                pal.border_strong[3],
            );
            let st = Stroke {
                width: (1.0 / scale.max(0.5)).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &border, &st, xf, None);
        }
    }

    let (icon, label) = match mode {
        DeckMode::Photo => (IconKind::Camera, "拍照"),
        DeckMode::Record => (IconKind::Record, "录屏"),
    };
    let fg = if active || is_hovered {
        rgba_tuple(pal.text_primary)
    } else {
        rgba_tuple(pal.text_secondary)
    };
    theme::draw_icon(
        pixmap,
        icon,
        item.x + 17.0,
        item.y + item.h * 0.5,
        12.0,
        fg,
        scale,
    );
    text.draw_label_centered(
        pixmap,
        label,
        item.x + 24.0,
        item.y,
        item.w - 28.0,
        item.h,
        11.0,
        false,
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
    if state.deck_mode == DeckMode::Record {
        theme::draw_icon(
            pixmap,
            IconKind::Play,
            item.x + item.w * 0.5,
            item.y + item.h * 0.5,
            12.5,
            rgba_tuple(pal.icon_disabled),
            scale,
        );
        return;
    }
    theme::draw_pill_button(
        pixmap,
        item.x,
        item.y,
        item.w,
        item.h,
        is_hovered,
        state.live_mode,
        false,
        scale,
    );
    let (icon, fg) = if state.live_mode {
        (IconKind::Pause, rgba_tuple(pal.on_accent))
    } else {
        (IconKind::Play, rgba_tuple(pal.text_primary))
    };
    theme::draw_icon(
        pixmap,
        icon,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        12.5,
        fg,
        scale,
    );
}

fn draw_deck_close(pixmap: &mut Pixmap, item: HitItem, is_hovered: bool, scale: f32) {
    let pal = theme::palette();
    theme::draw_pill_button(
        pixmap, item.x, item.y, item.w, item.h, is_hovered, false, true, scale,
    );
    let fg = if is_hovered {
        rgba_tuple(pal.danger_hover_fg)
    } else {
        rgba_tuple(pal.text_secondary)
    };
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

fn draw_annotate_toggle(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let disabled = state.live_mode;
    let active = !disabled && state.annotate_open;

    let (fill, border, fg) = if disabled {
        (
            pal.surface_inner,
            pal.border_subtle,
            rgba_tuple(pal.icon_disabled),
        )
    } else if active {
        (
            pal.surface_active,
            pal.border_strong,
            rgba_tuple(pal.text_primary),
        )
    } else if is_hovered {
        (
            pal.surface_hover,
            pal.border_strong,
            rgba_tuple(pal.text_primary),
        )
    } else {
        (
            pal.surface_inner,
            pal.border_subtle,
            rgba_tuple(pal.text_primary),
        )
    };

    if let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, CONTROL_RADIUS) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(fill[0], fill[1], fill[2], fill[3]);
        pixmap.fill_path(&path, &p, FillRule::Winding, xf, None);

        let mut b = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        b.set_color_rgba8(border[0], border[1], border[2], border[3]);
        let st = Stroke {
            width: (1.0 / scale.max(0.5)).max(0.8),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &b, &st, xf, None);
    }

    let label = if active { "批注中" } else { "批注" };
    theme::draw_icon(
        pixmap,
        IconKind::Pen,
        item.x + 15.0,
        item.y + item.h * 0.5,
        12.5,
        fg,
        scale,
    );
    text.draw_label_centered(
        pixmap,
        label,
        item.x + 22.0,
        item.y,
        item.w - 25.0,
        item.h,
        11.0,
        false,
        fg,
        scale,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_photo_action(
    pixmap: &mut Pixmap,
    item: HitItem,
    icon: IconKind,
    label: &str,
    primary: bool,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    theme::draw_pill_button(
        pixmap, item.x, item.y, item.w, item.h, is_hovered, primary, false, scale,
    );
    let fg = if primary {
        rgba_tuple(pal.on_accent)
    } else {
        rgba_tuple(pal.text_primary)
    };
    theme::draw_icon(
        pixmap,
        icon,
        item.x + 16.0,
        item.y + item.h * 0.5,
        13.0,
        fg,
        scale,
    );
    text.draw_label_centered(
        pixmap,
        label,
        item.x + 23.0,
        item.y,
        item.w - 27.0,
        item.h,
        11.5,
        false,
        fg,
        scale,
    );
}
