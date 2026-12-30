//! Pre-record settings state and Record-mode body rendering helpers for [`super::deck`].

use std::path::PathBuf;

use tiny_skia::{FillRule, Paint, Pixmap, Rect, Stroke, Transform};

use crate::{
    config::RecordConfig,
    record::{AudioMode, RecordFormat, RecordOptions},
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, rgba_tuple},
};

use super::HitItem;

/// Ordered format presets displayed in the Record mode of `CaptureDeck`.
pub const RECORD_FORMATS: [RecordFormat; 4] = [
    RecordFormat::Mp4,
    RecordFormat::Gif,
    RecordFormat::Webp,
    RecordFormat::Webm,
];

/// Ordered frame-rate presets displayed in the Record mode of `CaptureDeck`.
pub const RECORD_FPS_OPTIONS: [u32; 4] = [15, 24, 30, 60];

/// Interactive pre-record configuration state rendered inline inside `CaptureDeck` in Record mode.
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
    /// Seed pre-record defaults from [`RecordConfig`] (initially closed).
    pub fn from_config(cfg: &RecordConfig) -> Self {
        let opts = RecordOptions::from_config(cfg);
        Self::from_options(&opts, false)
    }

    /// Seed pre-record state from an explicit [`RecordOptions`] payload.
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

    /// Materialize [`RecordOptions`] from the current pre-record toggles.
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

pub(super) fn draw_segmented_track(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let Some(path) = theme::rounded_rect_path(x, y, w, h, radius) else {
        return;
    };
    let mut fill = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    fill.set_color_rgba8(
        pal.surface_inner[0],
        pal.surface_inner[1],
        pal.surface_inner[2],
        pal.surface_inner[3],
    );
    pixmap.fill_path(&path, &fill, FillRule::Winding, xf, None);

    let mut border = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    border.set_color_rgba8(
        pal.border_subtle[0],
        pal.border_subtle[1],
        pal.border_subtle[2],
        pal.border_subtle[3],
    );
    let st = Stroke {
        width: (1.0 / scale.max(0.5)).max(0.75),
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &border, &st, xf, None);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_record_body_chrome(
    pixmap: &mut Pixmap,
    dx: f32,
    dy: f32,
    dw: f32,
    pad_x: f32,
    px: f32,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let inner_x = dx + pad_x;
    let inner_w = dw - pad_x * 2.0;
    let seg_x0 = inner_x + 38.0;
    let seg_box_w = inner_w - 38.0;

    text.draw_label_centered(
        pixmap,
        "格式",
        inner_x,
        dy + 47.0,
        34.0,
        26.0,
        11.5,
        false,
        rgba_tuple(pal.text_secondary),
        scale,
    );
    draw_segmented_track(pixmap, seg_x0, dy + 47.0, seg_box_w, 26.0, 7.0, scale);

    text.draw_label_centered(
        pixmap,
        "帧率",
        inner_x,
        dy + 81.0,
        34.0,
        26.0,
        11.5,
        false,
        rgba_tuple(pal.text_secondary),
        scale,
    );
    draw_segmented_track(pixmap, seg_x0, dy + 81.0, seg_box_w, 26.0, 7.0, scale);

    if let Some(div) = Rect::from_xywh(inner_x, dy + 115.0, inner_w, px) {
        let mut p = Paint::default();
        p.set_color_rgba8(pal.sep[0], pal.sep[1], pal.sep[2], pal.sep[3]);
        pixmap.fill_rect(div, &p, xf, None);
    }
}

pub(super) fn draw_segment_pill(
    pixmap: &mut Pixmap,
    item: HitItem,
    label: &str,
    selected: bool,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    if (selected || is_hovered)
        && let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, 5.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        let c = if selected {
            pal.accent
        } else {
            pal.surface_hover
        };
        p.set_color_rgba8(c[0], c[1], c[2], c[3]);
        pixmap.fill_path(&path, &p, FillRule::Winding, xf, None);
    }
    let fg = if selected {
        rgba_tuple(pal.on_accent)
    } else {
        rgba_tuple(pal.text_primary)
    };
    text.draw_label_centered(
        pixmap, label, item.x, item.y, item.w, item.h, 10.5, true, fg, scale,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_record_option_pill(
    pixmap: &mut Pixmap,
    item: HitItem,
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
    } else if hovered {
        (
            pal.surface_hover,
            pal.border_strong,
            rgba_tuple(pal.text_primary),
        )
    } else {
        (
            pal.surface_inner,
            pal.border_subtle,
            rgba_tuple(pal.text_secondary),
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
            width: (1.0 / scale.max(0.5)).max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &b, &st, xf, None);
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

pub(super) fn draw_record_start_cta(
    pixmap: &mut Pixmap,
    item: HitItem,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let fill_rgba = if is_hovered {
        pal.record_coral_hover
    } else {
        pal.record_coral
    };
    if let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, 8.0) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(fill_rgba[0], fill_rgba[1], fill_rgba[2], fill_rgba[3]);
        pixmap.fill_path(&path, &fill, FillRule::Winding, xf, None);
    }

    let white = (255, 255, 255, 255);
    theme::draw_icon(
        pixmap,
        IconKind::Record,
        item.x + item.w * 0.5 - 32.0,
        item.y + item.h * 0.5,
        14.0,
        white,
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
        white,
        scale,
    );
}
