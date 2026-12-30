//! Compact on-demand popovers anchored to [`super::deck`]:
//! - Delay Timer Popover (`254 × 118`, presets `0/1/3/5/10/15s` + custom `1–15s` numeric input +
//!   full-width recapture / pre-record CTA).
//! - Record Settings Popover (`254 × 114`, Format + FPS segmented rows + 2 symmetric audio pills).

use tiny_skia::{FillRule, Pixmap, Rect, Stroke, Transform};

use crate::{
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, rgba_tuple},
    wayland::record_hud::format_badge_label,
};

use super::{
    DeckMode, HitItem, POPOVER_GAP_Y, RECORD_FORMATS, RECORD_FPS_OPTIONS, ToolbarHit, ToolbarState,
    deck::{DECK_SUMMARY_X, DECK_TIMER_X, aa_paint, hairline_stroke},
    record_popover::{
        draw_record_option_pill, draw_segment_slot_label, draw_segmented_track,
        draw_sliding_segment_pill,
    },
};

/// Maximum selectable delay timer duration in seconds (`0..=15`).
pub const DELAY_MAX_SECS: u8 = 15;
/// Preset delay durations displayed in Row 1 of the Delay Timer Popover.
pub const DELAY_PRESETS: [u8; 6] = [0, 1, 3, 5, 10, 15];

/// Logical width of the compact Delay Timer Popover.
pub const DELAY_POPOVER_W: f32 = 254.0;
/// Logical height of the compact Delay Timer Popover.
pub const DELAY_POPOVER_H: f32 = 118.0;

/// Logical width of the compact Record Settings Popover.
pub const RECORD_POPOVER_W: f32 = 254.0;
/// Logical height of the compact Record Settings Popover.
pub const RECORD_POPOVER_H: f32 = 114.0;

const POP_EDGE_MARGIN: f32 = 10.0;
const POP_PAD_X: f32 = 10.0;
const STEPPER_BTN_SIZE: f32 = 24.0;
const STEPPER_INPUT_W: f32 = 52.0;
const STEPPER_GAP: f32 = 3.0;
const STEPPER_TOTAL_W: f32 = STEPPER_BTN_SIZE * 2.0 + STEPPER_INPUT_W + STEPPER_GAP * 2.0;

/// Read-only snapshot of the Delay Timer Popover state rendered by [`super::ToolbarLayout`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DelayPopoverState {
    pub open: bool,
    pub delay_secs: u8,
    pub input_focused: bool,
    pub input_text: String,
    pub caret_visible: bool,
}

impl Default for DelayPopoverState {
    fn default() -> Self {
        Self {
            open: false,
            delay_secs: 0,
            input_focused: false,
            input_text: "0".to_owned(),
            caret_visible: true,
        }
    }
}

impl DelayPopoverState {
    /// Set `delay_secs` clamped to `0..=15` and synchronize `input_text`.
    pub fn set_delay(&mut self, secs: u8) {
        self.delay_secs = secs.min(DELAY_MAX_SECS);
        self.input_text = self.delay_secs.to_string();
    }

    /// Step `delay_secs` by `delta` clamped to `0..=15`. Returns `true` when the value changed.
    pub fn step(&mut self, delta: i32) -> bool {
        let next = (i32::from(self.delay_secs) + delta).clamp(0, i32::from(DELAY_MAX_SECS)) as u8;
        let changed = next != self.delay_secs;
        self.set_delay(next);
        changed
    }

    /// Focus the custom numeric duration input box.
    pub fn focus_input(&mut self) {
        self.input_focused = true;
        self.caret_visible = true;
        if self.delay_secs == 0 {
            self.input_text.clear();
        } else {
            self.input_text = self.delay_secs.to_string();
        }
    }

    /// Commit any typed digits, clamp into `0..=15`, synchronize `input_text`, and release focus.
    pub fn commit_and_unfocus(&mut self) {
        self.apply_live_buffer();
        self.input_text = self.delay_secs.to_string();
        self.input_focused = false;
    }

    /// Insert an ASCII digit (`'0'..='9'`, max 2 digits) and live-apply `0..=15` to `delay_secs`.
    pub fn push_digit(&mut self, ch: char) -> bool {
        if !ch.is_ascii_digit() {
            return false;
        }
        if self.input_text == "0" {
            self.input_text.clear();
        }
        if self.input_text.len() >= 2 {
            return false;
        }
        self.input_text.push(ch);
        self.apply_live_buffer();
        true
    }

    /// Delete the last character in the custom duration input box and live-update `delay_secs`.
    pub fn backspace(&mut self) -> bool {
        if self.input_text.pop().is_none() {
            return false;
        }
        self.apply_live_buffer();
        true
    }

    fn apply_live_buffer(&mut self) {
        if self.input_text.is_empty() {
            self.delay_secs = 0;
        } else if let Ok(val) = self.input_text.parse::<u16>() {
            self.delay_secs = if val == 0 {
                0
            } else {
                val.clamp(1, u16::from(DELAY_MAX_SECS)) as u8
            };
        }
    }
}

/// Place a compact deck popover above or below `deck_rect`, aligned horizontally with `anchor_x`
/// and avoiding `palette_rect` whenever possible.
pub(super) fn place_deck_popover(
    deck_rect: (f32, f32, f32, f32),
    anchor_x: f32,
    pop_w: f32,
    pop_h: f32,
    bw: f32,
    bh: f32,
    avoid_rect: Option<(f32, f32, f32, f32)>,
) -> (f32, f32) {
    let (_, dy, _, dh) = deck_rect;
    let ox = anchor_x.clamp(
        POP_EDGE_MARGIN,
        (bw - pop_w - POP_EDGE_MARGIN).max(POP_EDGE_MARGIN),
    );
    let below_y = dy + dh + POPOVER_GAP_Y;
    let above_y = dy - POPOVER_GAP_Y - pop_h;
    let hits_avoid = |y: f32| {
        avoid_rect.is_some_and(|(ax, ay, aw, ah)| {
            ox < ax + aw + 4.0 && ox + pop_w + 4.0 > ax && y < ay + ah + 4.0 && y + pop_h + 4.0 > ay
        })
    };
    let below_fits = below_y + pop_h + POP_EDGE_MARGIN <= bh;
    let above_fits = above_y >= POP_EDGE_MARGIN;
    let oy = if below_fits && !hits_avoid(below_y) {
        below_y
    } else if above_fits && !hits_avoid(above_y) {
        above_y
    } else if below_fits {
        below_y
    } else if above_fits {
        above_y
    } else {
        (bh - pop_h - POP_EDGE_MARGIN).max(POP_EDGE_MARGIN)
    };
    (ox, oy)
}

pub(super) struct DeckPopoverOrigins {
    pub delay: Option<(f32, f32)>,
    pub record: Option<(f32, f32)>,
}

/// Compute origins for the active deck popover (mutually exclusive Delay vs Record Settings).
pub(super) fn compute_deck_popover_origins(
    deck_rect: Option<(f32, f32, f32, f32)>,
    palette_rect: Option<(f32, f32, f32, f32)>,
    bw: f32,
    bh: f32,
    mode: super::ToolbarMode,
    state: &ToolbarState,
) -> DeckPopoverOrigins {
    let Some(dr) = deck_rect else {
        return DeckPopoverOrigins {
            delay: None,
            record: None,
        };
    };
    if state.show_delay_popover(mode) {
        let anchor_x = dr.0 + DECK_TIMER_X + 13.0 - DELAY_POPOVER_W * 0.5;
        let origin = place_deck_popover(
            dr,
            anchor_x,
            DELAY_POPOVER_W,
            DELAY_POPOVER_H,
            bw,
            bh,
            palette_rect,
        );
        return DeckPopoverOrigins {
            delay: Some(origin),
            record: None,
        };
    }
    if state.show_record_popover(mode) {
        let anchor_x = dr.0 + DECK_SUMMARY_X + 37.0 - RECORD_POPOVER_W * 0.5;
        let origin = place_deck_popover(
            dr,
            anchor_x,
            RECORD_POPOVER_W,
            RECORD_POPOVER_H,
            bw,
            bh,
            palette_rect,
        );
        return DeckPopoverOrigins {
            delay: None,
            record: Some(origin),
        };
    }
    DeckPopoverOrigins {
        delay: None,
        record: None,
    }
}

pub(super) fn build_delay_popover_layout(
    origin: Option<(f32, f32)>,
    items: &mut Vec<HitItem>,
) -> Option<(f32, f32, f32, f32)> {
    let (px, py) = origin?;
    let inner_x = px + POP_PAD_X;
    let inner_w = DELAY_POPOVER_W - POP_PAD_X * 2.0;

    items.push(HitItem {
        hit: ToolbarHit::DelayPopoverPanel,
        x: px,
        y: py,
        w: DELAY_POPOVER_W,
        h: DELAY_POPOVER_H,
    });

    let seg_gap = 2.0_f32;
    let pill_w = (inner_w - 4.0 - seg_gap * 5.0) / 6.0;
    for (i, &secs) in DELAY_PRESETS.iter().enumerate() {
        items.push(HitItem {
            hit: ToolbarHit::DelayPreset(secs),
            x: inner_x + 2.0 + i as f32 * (pill_w + seg_gap),
            y: py + 12.0,
            w: pill_w,
            h: 22.0,
        });
    }

    // Compact, tightly grouped right-aligned stepper: [− 24×24] 3px [52×24 input] 3px [+ 24×24].
    let row2_y = py + 45.0;
    let stepper_x = inner_x + inner_w - STEPPER_TOTAL_W;
    for (hit, dx, w) in [
        (ToolbarHit::DelayStep(-1), 0.0, STEPPER_BTN_SIZE),
        (
            ToolbarHit::DelayCustomInput,
            STEPPER_BTN_SIZE + STEPPER_GAP,
            STEPPER_INPUT_W,
        ),
        (
            ToolbarHit::DelayStep(1),
            STEPPER_BTN_SIZE + STEPPER_GAP + STEPPER_INPUT_W + STEPPER_GAP,
            STEPPER_BTN_SIZE,
        ),
    ] {
        items.push(HitItem {
            hit,
            x: stepper_x + dx,
            y: row2_y,
            w,
            h: STEPPER_BTN_SIZE,
        });
    }

    items.push(HitItem {
        hit: ToolbarHit::DelayRecapture,
        x: inner_x,
        y: py + 78.0,
        w: inner_w,
        h: 30.0,
    });

    Some((px, py, DELAY_POPOVER_W, DELAY_POPOVER_H))
}

pub(super) fn build_record_popover_layout(
    origin: Option<(f32, f32)>,
    items: &mut Vec<HitItem>,
) -> Option<(f32, f32, f32, f32)> {
    let (px, py) = origin?;
    let inner_x = px + POP_PAD_X;
    let inner_w = RECORD_POPOVER_W - POP_PAD_X * 2.0;
    let seg_x0 = inner_x + 36.0;
    let seg_w = inner_w - 36.0;
    let seg_gap = 2.0_f32;
    let pill_w = (seg_w - 4.0 - seg_gap * 3.0) / 4.0;

    items.push(HitItem {
        hit: ToolbarHit::RecordPopoverPanel,
        x: px,
        y: py,
        w: RECORD_POPOVER_W,
        h: RECORD_POPOVER_H,
    });

    for (i, &fmt) in RECORD_FORMATS.iter().enumerate() {
        items.push(HitItem {
            hit: ToolbarHit::RecordFormat(fmt),
            x: seg_x0 + 2.0 + i as f32 * (pill_w + seg_gap),
            y: py + 12.0,
            w: pill_w,
            h: 22.0,
        });
    }
    for (i, &fps) in RECORD_FPS_OPTIONS.iter().enumerate() {
        items.push(HitItem {
            hit: ToolbarHit::RecordFps(fps),
            x: seg_x0 + 2.0 + i as f32 * (pill_w + seg_gap),
            y: py + 44.0,
            w: pill_w,
            h: 22.0,
        });
    }

    let opt_gap = 6.0_f32;
    let opt_w = (inner_w - opt_gap) * 0.5;
    for (i, hit) in [ToolbarHit::RecordSystemAudio, ToolbarHit::RecordMicAudio]
        .into_iter()
        .enumerate()
    {
        items.push(HitItem {
            hit,
            x: inner_x + i as f32 * (opt_w + opt_gap),
            y: py + 79.0,
            w: opt_w,
            h: 25.0,
        });
    }

    Some((px, py, RECORD_POPOVER_W, RECORD_POPOVER_H))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_delay_popover(
    pixmap: &mut Pixmap,
    rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    items: &[HitItem],
    preset_pos: f32,
    preset_alpha: f32,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let (px, py, pw, ph) = rect;
    let inner_x = px + POP_PAD_X;
    let inner_w = pw - POP_PAD_X * 2.0;
    let seg_gap = 2.0_f32;
    let pill_w = (inner_w - 4.0 - seg_gap * 5.0) / 6.0;

    theme::draw_capsule(pixmap, px, py, pw, ph, PANEL_RADIUS, true, scale);
    draw_segmented_track(pixmap, inner_x, py + 10.0, inner_w, 26.0, 7.0, scale);
    draw_sliding_segment_pill(
        pixmap,
        inner_x + 2.0,
        py + 12.0,
        pill_w,
        22.0,
        pill_w + seg_gap,
        preset_pos,
        preset_alpha,
        5.0,
        scale,
    );
    text.draw_label_centered(
        pixmap,
        "自定义",
        inner_x,
        py + 45.0,
        42.0,
        STEPPER_BTN_SIZE,
        11.0,
        false,
        rgba_tuple(pal.text_secondary),
        scale,
    );

    for item in items {
        let is_hov = hovered == Some(item.hit);
        match item.hit {
            ToolbarHit::DelayPreset(secs) => {
                let idx = DELAY_PRESETS.iter().position(|&s| s == secs).unwrap_or(0) as f32;
                let active_w =
                    (1.0 - (preset_pos - idx).abs()).clamp(0.0, 1.0) * preset_alpha.clamp(0.0, 1.0);
                let label = if secs == 0 {
                    "关".to_owned()
                } else {
                    format!("{secs}s")
                };
                draw_segment_slot_label(pixmap, *item, &label, active_w, is_hov, text, scale);
            }
            ToolbarHit::DelayStep(delta) => {
                let disabled = (delta < 0 && state.delay.delay_secs == 0)
                    || (delta > 0 && state.delay.delay_secs >= DELAY_MAX_SECS);
                draw_stepper_button(pixmap, *item, delta > 0, is_hov, disabled, text, scale);
            }
            ToolbarHit::DelayCustomInput => {
                draw_delay_input_box(pixmap, *item, state, is_hov, text, scale);
            }
            ToolbarHit::DelayRecapture => {
                draw_delay_cta(pixmap, *item, state, is_hov, text, scale);
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_record_popover(
    pixmap: &mut Pixmap,
    rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    items: &[HitItem],
    format_pos: f32,
    fps_pos: f32,
    fps_alpha: f32,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let (px, py, pw, ph) = rect;
    let xf = Transform::from_scale(scale, scale);
    let px_line = (1.0 / scale.max(0.5)).max(0.8);
    let inner_x = px + POP_PAD_X;
    let inner_w = pw - POP_PAD_X * 2.0;
    let seg_x0 = inner_x + 36.0;
    let seg_w = inner_w - 36.0;
    let seg_gap = 2.0_f32;
    let pill_w = (seg_w - 4.0 - seg_gap * 3.0) / 4.0;

    theme::draw_capsule(pixmap, px, py, pw, ph, PANEL_RADIUS, true, scale);
    for (label, row_y) in [("格式", py + 10.0), ("帧率", py + 42.0)] {
        text.draw_label_centered(
            pixmap,
            label,
            inner_x,
            row_y,
            32.0,
            26.0,
            11.0,
            false,
            rgba_tuple(pal.text_secondary),
            scale,
        );
        draw_segmented_track(pixmap, seg_x0, row_y, seg_w, 26.0, 7.0, scale);
    }
    draw_sliding_segment_pill(
        pixmap,
        seg_x0 + 2.0,
        py + 12.0,
        pill_w,
        22.0,
        pill_w + seg_gap,
        format_pos,
        1.0,
        5.0,
        scale,
    );
    draw_sliding_segment_pill(
        pixmap,
        seg_x0 + 2.0,
        py + 44.0,
        pill_w,
        22.0,
        pill_w + seg_gap,
        fps_pos,
        fps_alpha,
        5.0,
        scale,
    );

    if let Some(div) = Rect::from_xywh(inner_x, py + 73.0, inner_w, px_line) {
        pixmap.fill_rect(div, &aa_paint(pal.sep), xf, None);
    }

    let audio_supported = state.record.format.supports_audio();
    for item in items {
        let is_hov = hovered == Some(item.hit);
        match item.hit {
            ToolbarHit::RecordFormat(fmt) => {
                let idx = RECORD_FORMATS.iter().position(|&f| f == fmt).unwrap_or(0) as f32;
                let active_w = (1.0 - (format_pos - idx).abs()).clamp(0.0, 1.0);
                draw_segment_slot_label(
                    pixmap,
                    *item,
                    format_badge_label(fmt),
                    active_w,
                    is_hov,
                    text,
                    scale,
                );
            }
            ToolbarHit::RecordFps(fps) => {
                let idx = RECORD_FPS_OPTIONS
                    .iter()
                    .position(|&f| f == fps)
                    .unwrap_or(0) as f32;
                let active_w =
                    (1.0 - (fps_pos - idx).abs()).clamp(0.0, 1.0) * fps_alpha.clamp(0.0, 1.0);
                let label = format!("{fps}");
                draw_segment_slot_label(pixmap, *item, &label, active_w, is_hov, text, scale);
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
            _ => {}
        }
    }
}

fn draw_stepper_button(
    pixmap: &mut Pixmap,
    item: HitItem,
    plus: bool,
    is_hovered: bool,
    disabled: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let (fill, border, fg) = if disabled {
        (
            pal.surface_inner,
            pal.border_subtle,
            rgba_tuple(pal.icon_disabled),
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
        pixmap.fill_path(&path, &aa_paint(fill), FillRule::Winding, xf, None);
        pixmap.stroke_path(&path, &aa_paint(border), &hairline_stroke(scale), xf, None);
    }
    text.draw_label_centered(
        pixmap,
        if plus { "+" } else { "−" },
        item.x,
        item.y,
        item.w,
        item.h,
        13.0,
        true,
        fg,
        scale,
    );
}

fn draw_delay_input_box(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let focused = state.delay.input_focused;
    let border = if focused {
        pal.accent
    } else if is_hovered {
        pal.border_strong
    } else {
        pal.border_subtle
    };

    if let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, CONTROL_RADIUS) {
        pixmap.fill_path(&path, &aa_paint(pal.input_bg), FillRule::Winding, xf, None);
        let st = Stroke {
            width: if focused {
                1.35_f32.max(1.0 / scale.max(0.5))
            } else {
                (1.0 / scale.max(0.5)).max(0.75)
            },
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &aa_paint(border), &st, xf, None);
    }

    let display = if focused || !state.delay.input_text.is_empty() {
        state.delay.input_text.as_str()
    } else {
        "0"
    };
    let font_size = 11.5_f32;
    let (tw, _) = text.measure_label(display, font_size, true);
    let val_box_w = item.w - 17.0;
    let text_x = item.x + (val_box_w - tw).max(4.0) * 0.5;
    if !display.is_empty() {
        text.draw_label_centered(
            pixmap,
            display,
            item.x,
            item.y,
            val_box_w,
            item.h,
            font_size,
            true,
            rgba_tuple(pal.text_primary),
            scale,
        );
    }

    if focused && state.delay.caret_visible {
        let caret_x = if display.is_empty() {
            item.x + val_box_w * 0.5
        } else {
            (text_x + tw + 1.5).min(item.x + val_box_w - 2.0)
        };
        if let Some(caret) = Rect::from_xywh(caret_x, item.y + 5.0, 1.4, item.h - 10.0) {
            pixmap.fill_rect(caret, &aa_paint(pal.accent), xf, None);
        }
    }

    text.draw_label_centered(
        pixmap,
        "s",
        item.x + item.w - 17.0,
        item.y,
        14.0,
        item.h,
        10.5,
        true,
        rgba_tuple(pal.text_muted),
        scale,
    );
}

/// Concise CTA label for the Delay Timer Popover (zero parenthetical hints).
pub(crate) fn delay_cta_label(mode: DeckMode, delay_secs: u8) -> String {
    match (mode, delay_secs > 0) {
        (DeckMode::Photo, true) => format!("{delay_secs}s 后重新截取当前画面"),
        (DeckMode::Photo, false) => "延时重抓".to_owned(),
        (DeckMode::Record, true) => format!("{delay_secs}s 后开始录制"),
        (DeckMode::Record, false) => "延时录制".to_owned(),
        (DeckMode::Scroll, true) => format!("{delay_secs}s 后开始长截"),
        (DeckMode::Scroll, false) => "延时滚动".to_owned(),
    }
}

fn draw_delay_cta(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let secs = state.delay.delay_secs;
    let label = delay_cta_label(state.deck_mode, secs);
    let (fill, border, fg) = match (state.deck_mode, secs > 0) {
        (DeckMode::Photo | DeckMode::Scroll, true) => (
            if is_hovered {
                pal.accent_hover
            } else {
                pal.accent
            },
            None,
            rgba_tuple(pal.on_accent),
        ),
        (_, false) => (
            pal.surface_inner,
            Some(pal.border_subtle),
            rgba_tuple(pal.text_muted),
        ),
        (DeckMode::Record, true) => (
            if is_hovered {
                pal.record_coral_hover
            } else {
                pal.record_coral
            },
            None,
            (255, 255, 255, 255),
        ),
    };

    if let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, CONTROL_RADIUS) {
        pixmap.fill_path(&path, &aa_paint(fill), FillRule::Winding, xf, None);
        if let Some(b_c) = border {
            pixmap.stroke_path(&path, &aa_paint(b_c), &hairline_stroke(scale), xf, None);
        }
    }

    text.draw_label_centered(
        pixmap,
        &label,
        item.x + 6.0,
        item.y,
        item.w - 12.0,
        item.h,
        11.0,
        false,
        fg,
        scale,
    );
}
