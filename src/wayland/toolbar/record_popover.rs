//! Pre-Record Setup Popover state, layout, and rendering (format, FPS, audio, cursor, CTA).

use std::path::PathBuf;

use tiny_skia::{FillRule, Paint, Pixmap, Rect, Stroke, Transform};

use crate::{
    config::RecordConfig,
    record::{AudioMode, RecordFormat, RecordOptions},
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, rgba_tuple},
    wayland::record_hud::format_badge_label,
};

use super::{HitItem, ToolbarHit, ToolbarState, draw::draw_compact_pill};

pub(super) const RECORD_POPOVER_W: f32 = 256.0;
pub(super) const RECORD_POPOVER_H: f32 = 188.0;
const RECORD_POPOVER_PAD: f32 = 12.0;

/// Ordered format pills displayed in Row 1 of the Pre-Record Setup Popover.
pub const RECORD_FORMATS: [RecordFormat; 4] = [
    RecordFormat::Mp4,
    RecordFormat::Gif,
    RecordFormat::Webp,
    RecordFormat::Webm,
];

/// Ordered frame-rate presets displayed in Row 2 of the Pre-Record Setup Popover.
pub const RECORD_FPS_OPTIONS: [u32; 4] = [15, 24, 30, 60];

/// Interactive state for the Pre-Record Setup Popover anchored to [`super::ToolbarAction::Record`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordPopoverState {
    pub open: bool,
    pub format: RecordFormat,
    pub fps: u32,
    pub system_audio: bool,
    pub mic_audio: bool,
    pub show_cursor: bool,
}

impl Default for RecordPopoverState {
    fn default() -> Self {
        Self {
            open: false,
            format: RecordFormat::Mp4,
            fps: RecordFormat::Mp4.default_fps(),
            system_audio: false,
            mic_audio: false,
            show_cursor: true,
        }
    }
}

impl RecordPopoverState {
    /// Seed popover defaults from [`RecordConfig`] (initially closed).
    pub fn from_config(cfg: &RecordConfig) -> Self {
        let opts = RecordOptions::from_config(cfg);
        Self::from_options(&opts, false)
    }

    /// Seed popover state from an explicit [`RecordOptions`] payload.
    pub fn from_options(opts: &RecordOptions, open: bool) -> Self {
        Self {
            open,
            format: opts.format,
            fps: opts.fps.clamp(RecordConfig::MIN_FPS, RecordConfig::MAX_FPS),
            system_audio: opts.audio.has_system(),
            mic_audio: opts.audio.has_mic(),
            show_cursor: opts.show_cursor,
        }
    }

    /// Switch recording format and auto-adjust FPS to the format's recommended default
    /// (`GIF -> 15`, `WebP -> 24`, `MP4/WebM -> 60`).
    pub fn select_format(&mut self, format: RecordFormat) {
        self.format = format;
        self.fps = format.default_fps();
    }

    /// Materialize [`RecordOptions`] from the current popover toggles.
    pub fn to_options(&self, out_path: Option<PathBuf>, encoder: Option<String>) -> RecordOptions {
        let audio = if self.format.supports_audio() {
            AudioMode::from_flags(self.system_audio, self.mic_audio)
        } else {
            AudioMode::None
        };
        RecordOptions {
            format: self.format,
            fps: self.fps.clamp(RecordConfig::MIN_FPS, RecordConfig::MAX_FPS),
            audio,
            show_cursor: self.show_cursor,
            out_path,
            encoder,
        }
    }
}

pub(super) fn build_layout(
    record_popover_origin: Option<(f32, f32)>,
    items: &mut Vec<HitItem>,
) -> Option<(f32, f32, f32, f32)> {
    let (rx, ry) = record_popover_origin?;

    items.push(HitItem {
        hit: ToolbarHit::RecordPopoverPanel,
        x: rx,
        y: ry,
        w: RECORD_POPOVER_W,
        h: RECORD_POPOVER_H,
    });

    let inner_x = rx + RECORD_POPOVER_PAD;
    let inner_w = RECORD_POPOVER_W - RECORD_POPOVER_PAD * 2.0; // 232.0
    let label_w = 34.0_f32;
    let seg_x0 = inner_x + label_w + 4.0;
    let seg_total_w = inner_w - label_w - 4.0; // 194.0
    let seg_gap = 4.0_f32;
    let seg_w = (seg_total_w - seg_gap * 3.0) / 4.0; // 45.5

    // Row 1: Format segmented pills (MP4, GIF, WebP, WebM).
    let row1_y = ry + 14.0;
    let seg_h = 26.0_f32;
    for (i, &fmt) in RECORD_FORMATS.iter().enumerate() {
        items.push(HitItem {
            hit: ToolbarHit::RecordFormat(fmt),
            x: seg_x0 + i as f32 * (seg_w + seg_gap),
            y: row1_y,
            w: seg_w,
            h: seg_h,
        });
    }

    // Row 2: FPS pills (15, 24, 30, 60).
    let row2_y = ry + 48.0;
    for (i, &fps) in RECORD_FPS_OPTIONS.iter().enumerate() {
        items.push(HitItem {
            hit: ToolbarHit::RecordFps(fps),
            x: seg_x0 + i as f32 * (seg_w + seg_gap),
            y: row2_y,
            w: seg_w,
            h: seg_h,
        });
    }

    // Row 3: Option toggles (系统音, 麦克风, 光标).
    let row3_y = ry + 86.0;
    let opt_h = 34.0_f32;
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
            y: row3_y,
            w: opt_w,
            h: opt_h,
        });
    }

    // Row 4: Primary CTA ("开始录制").
    items.push(HitItem {
        hit: ToolbarHit::RecordStart,
        x: inner_x,
        y: ry + 136.0,
        w: inner_w,
        h: 36.0,
    });

    Some((rx, ry, RECORD_POPOVER_W, RECORD_POPOVER_H))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_record_popover(
    pixmap: &mut Pixmap,
    panel_rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    items: &[HitItem],
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let (rx, ry, rw, rh) = panel_rect;
    let xf = Transform::from_scale(scale, scale);

    // 1. Flat-minimal floating popover card.
    theme::draw_capsule(pixmap, rx, ry, rw, rh, PANEL_RADIUS, true, scale);

    let inner_x = rx + RECORD_POPOVER_PAD;
    let inner_w = rw - RECORD_POPOVER_PAD * 2.0;

    // Row 1 & Row 2 section labels.
    text.draw_label(
        pixmap,
        "格式",
        inner_x,
        ry + 19.0,
        34.0,
        11.5,
        false,
        rgba_tuple(pal.text_secondary),
        scale,
    );
    text.draw_label(
        pixmap,
        "帧率",
        inner_x,
        ry + 53.0,
        34.0,
        11.5,
        false,
        rgba_tuple(pal.text_secondary),
        scale,
    );

    // Subtle divider before Row 3 options.
    let px = 1.0 / scale.max(0.5);
    if let Some(div) = Rect::from_xywh(inner_x, ry + 79.0, inner_w, px.max(0.75)) {
        let mut dp = Paint::default();
        dp.set_color_rgba8(pal.sep[0], pal.sep[1], pal.sep[2], pal.sep[3]);
        pixmap.fill_rect(div, &dp, xf, None);
    }

    let audio_supported = state.record.format.supports_audio();

    for item in items {
        let is_hov = hovered == Some(item.hit);
        match item.hit {
            ToolbarHit::RecordFormat(fmt) => {
                let selected = state.record.format == fmt;
                draw_compact_pill(
                    pixmap, item.x, item.y, item.w, item.h, selected, is_hov, scale,
                );
                let fg = if selected {
                    rgba_tuple(pal.on_accent)
                } else {
                    rgba_tuple(pal.text_primary)
                };
                text.draw_label_centered(
                    pixmap,
                    format_badge_label(fmt),
                    item.x,
                    item.y,
                    item.w,
                    item.h,
                    10.5,
                    true,
                    fg,
                    scale,
                );
            }
            ToolbarHit::RecordFps(fps) => {
                let selected = state.record.fps == fps;
                draw_compact_pill(
                    pixmap, item.x, item.y, item.w, item.h, selected, is_hov, scale,
                );
                let fg = if selected {
                    rgba_tuple(pal.on_accent)
                } else {
                    rgba_tuple(pal.text_primary)
                };
                let label = format!("{fps}");
                text.draw_label_centered(
                    pixmap, &label, item.x, item.y, item.w, item.h, 10.5, true, fg, scale,
                );
            }
            ToolbarHit::RecordSystemAudio => {
                draw_record_option_pill(
                    pixmap,
                    item,
                    if state.record.system_audio && audio_supported {
                        IconKind::VolumeOn
                    } else {
                        IconKind::VolumeOff
                    },
                    "系统音",
                    state.record.system_audio && audio_supported,
                    is_hov,
                    !audio_supported,
                    text,
                    scale,
                );
            }
            ToolbarHit::RecordMicAudio => {
                draw_record_option_pill(
                    pixmap,
                    item,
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
                );
            }
            ToolbarHit::RecordCursor => {
                draw_record_option_pill(
                    pixmap,
                    item,
                    IconKind::CursorToggle,
                    "光标",
                    state.record.show_cursor,
                    is_hov,
                    false,
                    text,
                    scale,
                );
            }
            ToolbarHit::RecordStart => {
                theme::draw_pill_button(
                    pixmap, item.x, item.y, item.w, item.h, is_hov, true, false, scale,
                );
                let icon_x = item.x + item.w * 0.5 - 32.0;
                let center_y = item.y + item.h * 0.5;
                theme::draw_icon(
                    pixmap,
                    IconKind::Record,
                    icon_x,
                    center_y,
                    14.0,
                    rgba_tuple(pal.on_accent),
                    scale,
                );
                text.draw_label_centered(
                    pixmap,
                    "开始录制",
                    item.x + 14.0,
                    item.y,
                    item.w - 14.0,
                    item.h,
                    12.5,
                    false,
                    rgba_tuple(pal.on_accent),
                    scale,
                );
            }
            _ => {}
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_record_option_pill(
    pixmap: &mut Pixmap,
    item: &HitItem,
    icon: IconKind,
    label: &str,
    active: bool,
    hovered: bool,
    disabled: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let r = CONTROL_RADIUS;
    let (fill, border, fg) = if disabled {
        (
            pal.surface_inner,
            Some(pal.border_subtle),
            rgba_tuple(pal.icon_disabled),
        )
    } else if active {
        (
            pal.surface_active,
            Some(pal.border_strong),
            rgba_tuple(pal.text_primary),
        )
    } else if hovered {
        (
            pal.surface_hover,
            Some(pal.border_strong),
            rgba_tuple(pal.text_primary),
        )
    } else {
        (
            pal.surface_inner,
            Some(pal.border_subtle),
            rgba_tuple(pal.text_secondary),
        )
    };

    if let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, r) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(fill[0], fill[1], fill[2], fill[3]);
        pixmap.fill_path(&path, &p, FillRule::Winding, xf, None);

        if let Some(b_rgba) = border {
            let mut bp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            bp.set_color_rgba8(b_rgba[0], b_rgba[1], b_rgba[2], b_rgba[3]);
            let st = Stroke {
                width: (1.0 / scale.max(0.5)).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&path, &bp, &st, xf, None);
        }
    }

    theme::draw_icon(
        pixmap,
        icon,
        item.x + 15.0,
        item.y + item.h * 0.5,
        13.0,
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
        10.5,
        false,
        fg,
        scale,
    );
}
