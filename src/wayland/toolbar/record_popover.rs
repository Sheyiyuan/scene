//! Pre-record settings state and shared segmented-control rendering helpers for `CaptureDeck`
//! and its on-demand popovers.

use std::path::PathBuf;

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::{
    config::RecordConfig,
    record::{AudioMode, RecordFormat, RecordOptions},
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, rgba_tuple},
    wayland::record_hud::format_badge_label,
};

use super::{
    DELAY_PRESETS, DeckMode, HitItem, ToolbarHit, ToolbarLayout, ToolbarState,
    deck::{self, CTRL_H, DECK_SUMMARY_X, ROW_Y, aa_paint, hairline_stroke},
    deck_popovers,
};

/// Ordered format presets displayed in Record mode and the Record Settings popover.
pub const RECORD_FORMATS: [RecordFormat; 4] = [
    RecordFormat::Mp4,
    RecordFormat::Gif,
    RecordFormat::Webp,
    RecordFormat::Webm,
];

/// Ordered frame-rate presets displayed in Record mode and the Record Settings popover.
pub const RECORD_FPS_OPTIONS: [u32; 4] = [15, 24, 30, 60];

/// Interactive pre-record configuration state for `CaptureDeck` and its Record Settings popover.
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
    /// Seed pre-record defaults from [`RecordConfig`] (popover initially closed).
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

    /// Circularly cycle recording format through [`RECORD_FORMATS`] (`MP4 -> GIF -> WebP -> WebM -> MP4`
    /// and reverse) and auto-adjust FPS to the new format's recommended default.
    pub fn cycle_format(&mut self, delta: i32) -> bool {
        if delta == 0 {
            return false;
        }
        let len = RECORD_FORMATS.len() as i32;
        let cur = RECORD_FORMATS
            .iter()
            .position(|&f| f == self.format)
            .unwrap_or(0) as i32;
        let next = (cur + delta).rem_euclid(len) as usize;
        let next_fmt = RECORD_FORMATS[next];
        if next_fmt == self.format {
            return false;
        }
        self.select_format(next_fmt);
        true
    }

    /// Step recording FPS through [`RECORD_FPS_OPTIONS`] (`15 <-> 24 <-> 30 <-> 60`), clamped at ends.
    pub fn step_fps(&mut self, delta: i32) -> bool {
        if delta == 0 {
            return false;
        }
        let cur = RECORD_FPS_OPTIONS
            .iter()
            .enumerate()
            .min_by_key(|(_, f)| f.abs_diff(self.fps))
            .map_or(0, |(i, _)| i) as i32;
        let max_idx = (RECORD_FPS_OPTIONS.len() - 1) as i32;
        let next = (cur + delta).clamp(0, max_idx) as usize;
        let next_fps = RECORD_FPS_OPTIONS[next];
        if next_fps == self.fps {
            return false;
        }
        self.fps = next_fps;
        true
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

/// Linearly blend two RGBA8 palette colors by `t` in `0.0..=1.0`.
#[inline]
pub(super) fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> (u8, u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let mix = |ca: u8, cb: u8| {
        (f32::from(ca) + (f32::from(cb) - f32::from(ca)) * t)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (
        mix(a[0], b[0]),
        mix(a[1], b[1]),
        mix(a[2], b[2]),
        mix(a[3], b[3]),
    )
}

/// Draw a single smoothly sliding accent indicator pill inside a segmented control track.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_sliding_segment_pill(
    pixmap: &mut Pixmap,
    first_x: f32,
    y: f32,
    pill_w: f32,
    pill_h: f32,
    step_x: f32,
    pos_idx: f32,
    alpha: f32,
    radius: f32,
    scale: f32,
) {
    let a = alpha.clamp(0.0, 1.0);
    if a <= 0.01 {
        return;
    }
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let x = first_x + pos_idx * step_x;
    if let Some(path) = theme::rounded_rect_path(x, y, pill_w, pill_h, radius) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        let pill_alpha = (f32::from(pal.accent[3]) * a).round().clamp(0.0, 255.0) as u8;
        p.set_color_rgba8(pal.accent[0], pal.accent[1], pal.accent[2], pill_alpha);
        pixmap.fill_path(&path, &p, FillRule::Winding, xf, None);
    }
}

/// Draw an individual segment slot's optional hover fill and pill-overlap-blended label.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_segment_slot_label(
    pixmap: &mut Pixmap,
    item: HitItem,
    label: &str,
    active_weight: f32,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    if is_hovered
        && active_weight < 0.5
        && let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, 5.0)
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
        pixmap.fill_path(&path, &p, FillRule::Winding, xf, None);
    }
    let fg = lerp_rgba(pal.text_primary, pal.on_accent, active_weight);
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

pub(super) fn draw_record_summary_pill(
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
    let (sw, sh) = (100.0_f32, CTRL_H);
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
        Some((sx + 1.0, 51.0))
    } else if fps_hov && !open {
        Some((sx + 52.0, 47.0))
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
    if let Some(inner_div) = Rect::from_xywh(sx + 52.0 - px * 0.5, sy + 5.0, px, sh - 10.0) {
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
        51.0,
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
        sx + 53.0,
        sy,
        31.0,
        sh,
        10.0,
        true,
        fps_fg,
        scale,
    );
    theme::draw_icon(
        pixmap,
        IconKind::ChevronDown,
        sx + 91.0,
        sy + sh * 0.5,
        9.5,
        rgba_tuple(pal.text_secondary),
        scale,
    );
}

pub(super) fn draw_compact_record_cta(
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

impl ToolbarLayout {
    pub(crate) fn draw_deck_layer(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) {
        self.draw_deck_layer_animated(
            pixmap,
            state,
            hovered,
            state.deck_mode.index(),
            state.deck_mode,
            text,
            scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_deck_layer_animated(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        mode_t: f32,
        prev_mode: DeckMode,
        text: &mut TextEngine,
        scale: f32,
    ) {
        if let Some(deck_rect) = self.deck_rect {
            deck::draw_capture_deck(
                pixmap,
                deck_rect,
                state,
                hovered,
                &self.items,
                self.selection_size,
                mode_t,
                prev_mode,
                text,
                scale,
            );
        }
    }

    pub(crate) fn draw_delay_popover_layer(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let (pos, alpha) = DELAY_PRESETS
            .iter()
            .position(|&s| s == state.delay.delay_secs)
            .map_or((0.0, 0.0), |i| (i as f32, 1.0));
        self.draw_delay_popover_layer_animated(pixmap, state, hovered, pos, alpha, text, scale);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_delay_popover_layer_animated(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        preset_pos: f32,
        preset_alpha: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        if let Some(dr) = self.delay_popover_rect {
            deck_popovers::draw_delay_popover(
                pixmap,
                dr,
                state,
                hovered,
                &self.items,
                preset_pos,
                preset_alpha,
                text,
                scale,
            );
        }
    }

    pub(crate) fn draw_record_popover_layer(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let fmt_pos = RECORD_FORMATS
            .iter()
            .position(|&f| f == state.record.format)
            .unwrap_or(0) as f32;
        let (fps_pos, fps_alpha) = RECORD_FPS_OPTIONS
            .iter()
            .position(|&f| f == state.record.fps)
            .map_or((0.0, 0.0), |i| (i as f32, 1.0));
        self.draw_record_popover_layer_animated(
            pixmap, state, hovered, fmt_pos, fps_pos, fps_alpha, text, scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_record_popover_layer_animated(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        format_pos: f32,
        fps_pos: f32,
        fps_alpha: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        if let Some(rr) = self.record_popover_rect {
            deck_popovers::draw_record_popover(
                pixmap,
                rr,
                state,
                hovered,
                &self.items,
                format_pos,
                fps_pos,
                fps_alpha,
                text,
                scale,
            );
        }
    }
}
