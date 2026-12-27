//! Shared dual-capsule annotation toolbar (`Main` + secondary `Attributes` capsule +
//! collapsible HSV free-color picker popover + magnetic [`SnapSlider`] controls).
//!
//! Used uniformly by [`super::overlay::CaptureOverlay`] (screen capture & standalone `scene annotate`)
//! and [`super::pin::PinToolbarSurface`] (in-place second-pass pin annotation).

use std::path::PathBuf;

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    action::{Action, Keymap},
    annotate::{
        AnnotationStyle, AnnotationTool, LOUPE_ZOOM_MAX, LOUPE_ZOOM_MIN, LoupeShape, PICKER_PRESETS,
    },
    config::RecordConfig,
    geometry::RectI,
    ime::{CaretRectLogical, ComposedView},
    record::{AudioMode, RecordFormat, RecordOptions},
    text::TextEngine,
    theme::{self, ACCENT_LIME, IconKind, ON_ACCENT, STATUS_RED, TEXT_PRIMARY, TEXT_SECONDARY},
};

use super::record_hud::{RECORD_CORAL, format_badge_label};

/// Toolbar action-cluster layout variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarMode {
    /// Capture overlay: `[播放/定格]`, `[贴图]`, `[保存]`, `[复制 ✓]`, `[取消 ×]`.
    Overlay,
    /// Standalone `scene annotate`: `[贴图]`, `[保存]`, `[复制 ✓]`, `[取消 ×]`.
    Standalone,
    /// Pin in-place annotation: `[保存]`, `[复制 ✓]`, `[完成]`.
    Pin,
}

/// Action button inside the right-hand cluster of the main capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    LiveToggle,
    Record,
    Pin,
    Save,
    Copy,
    Cancel,
    Done,
}

/// Which color channel is currently selected for editing in the attribute bar & HSV picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ColorChannel {
    /// Stroke / outline / primary ink color (`style.color`).
    #[default]
    Stroke,
    /// Interior fill color for closed shapes (`style.fill_color`).
    Fill,
}

/// Continuous magnetic-snap slider parameter inside the secondary attribute capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SliderKind {
    StrokeWidth,
    StrokeOpacity,
    FillOpacity,
    FontSize,
    MosaicBlock,
    LoupeZoom,
}

/// Active pointer drag inside the toolbar or HSV color picker popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarDrag {
    Slider(SliderKind),
    SvSquare,
    HueBar,
}

/// Number of visible rows in the scrollable font picker list.
pub const FONT_VISIBLE_ROWS: usize = 7;

/// Single row displayed inside the searchable font picker popover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontPickerEntry {
    /// `None` represents `"默认字体"` (clears explicit font override);
    /// `Some(name)` is an installed system font family name.
    pub family: Option<String>,
    /// `true` when this system font is in the user's `recent_fonts` MRU list.
    pub is_recent: bool,
}

/// Interactive hit-test result across main capsule, secondary attribute capsule, HSV picker,
/// font picker, and pre-record setup popover.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarHit {
    DragHandle,
    Tool(AnnotationTool),
    Undo,
    Redo,
    Action(ToolbarAction),
    ColorSlot(ColorChannel),
    LinkFillColor,
    Eyedropper,
    FontButton,
    FontPickerPanel,
    FontSearchInput,
    FontSearchClear,
    FontListItem(usize),
    Slider(SliderKind),
    LoupeShape(LoupeShape),
    LoupeBadgeToggle,
    PickerSv,
    PickerHue,
    PickerPreset(usize),
    RecordPopoverPanel,
    RecordFormat(RecordFormat),
    RecordFps(u32),
    RecordSystemAudio,
    RecordMicAudio,
    RecordCursor,
    RecordStart,
}

/// Interactive state for the Pre-Record Setup Popover anchored to [`ToolbarAction::Record`].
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

/// Read-only snapshot of editor state driving toolbar layout, slider readouts, and popovers.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarState {
    pub active_tool: Option<AnnotationTool>,
    pub selected_item_tool: Option<AnnotationTool>,
    pub style: AnnotationStyle,
    pub can_undo: bool,
    pub can_redo: bool,
    pub active_color_channel: ColorChannel,
    pub color_picker_open: bool,
    pub font_picker_open: bool,
    pub font_search_view: ComposedView,
    pub font_entries: Vec<FontPickerEntry>,
    pub font_highlighted: usize,
    pub font_scroll_offset: usize,
    pub font_caret_visible: bool,
    pub eyedropper_active: bool,
    pub picker_hsv: (f32, f32, f32),
    pub live_mode: bool,
    pub record: RecordPopoverState,
}

impl ToolbarState {
    /// Effective tool driving the secondary attribute capsule (selected item takes priority).
    pub fn effective_tool(&self) -> Option<AnnotationTool> {
        self.selected_item_tool.or(self.active_tool)
    }

    /// Show the secondary attribute capsule when a drawing tool is active or an item is selected.
    pub fn show_attributes(&self) -> bool {
        !self.live_mode && matches!(self.effective_tool(), Some(t) if t != AnnotationTool::Select)
    }

    /// Show dual `Stroke` + `Fill` color slots (for `Rect` and `Ellipse`).
    pub fn has_dual_color_slots(&self) -> bool {
        matches!(
            self.effective_tool(),
            Some(AnnotationTool::Rect | AnnotationTool::Ellipse)
        )
    }

    /// Show at least one color slot and allow opening the HSV color picker.
    pub fn has_color_control(&self) -> bool {
        self.show_attributes() && self.effective_tool() != Some(AnnotationTool::Mosaic)
    }

    /// Show the font selector pill in the secondary attribute capsule (for `Text`).
    pub fn has_font_control(&self) -> bool {
        self.effective_tool() == Some(AnnotationTool::Text)
    }

    /// Whether the Pre-Record Setup Popover should currently be rendered.
    pub fn show_record_popover(&self) -> bool {
        !self.live_mode && self.record.open
    }

    /// Whether the searchable font picker popover should currently be rendered.
    pub fn show_font_picker(&self) -> bool {
        !self.live_mode && !self.record.open && self.font_picker_open && self.has_font_control()
    }

    /// Whether the collapsible HSV color picker popover should currently be rendered.
    pub fn show_color_picker(&self) -> bool {
        !self.live_mode
            && !self.record.open
            && self.color_picker_open
            && self.has_color_control()
            && !self.show_font_picker()
    }

    /// Effective active color channel (forced to `Stroke` when tool has no fill channel).
    pub fn active_channel(&self) -> ColorChannel {
        if self.has_dual_color_slots() {
            self.active_color_channel
        } else {
            ColorChannel::Stroke
        }
    }

    /// Straight RGBA8 value of the currently edited color channel.
    pub fn active_channel_rgba(&self) -> [u8; 4] {
        match self.active_channel() {
            ColorChannel::Stroke => self.style.color,
            ColorChannel::Fill => self.style.effective_fill_color(),
        }
    }

    /// Current value of `kind` reflected by `self.style`.
    pub fn slider_value(&self, kind: SliderKind) -> f32 {
        match kind {
            SliderKind::StrokeWidth => self.style.stroke_width,
            SliderKind::StrokeOpacity => (f32::from(self.style.color[3]) * 100.0 / 255.0).round(),
            SliderKind::FillOpacity => {
                (f32::from(self.style.fill_color[3]) * 100.0 / 255.0).round()
            }
            SliderKind::FontSize => self.style.font_size,
            SliderKind::MosaicBlock => self.style.mosaic_block as f32,
            SliderKind::LoupeZoom => self.style.loupe_zoom,
        }
    }
}

/// Magnetic snap nodes for each slider type.
pub const SNAPS_STROKE_CLOSED: &[f32] = &[0.0, 2.0, 4.0, 8.0, 14.0];
pub const SNAPS_STROKE_OPEN: &[f32] = &[1.0, 2.0, 4.0, 8.0, 14.0];
pub const SNAPS_OPACITY: &[f32] = &[0.0, 25.0, 50.0, 75.0, 100.0];
pub const SNAPS_FONT: &[f32] = &[14.0, 20.0, 28.0, 36.0];
pub const SNAPS_MOSAIC: &[f32] = &[6.0, 12.0, 20.0, 28.0];
pub const SNAPS_LOUPE_ZOOM: &[f32] = &[1.5, 2.0, 2.5, 3.0, 4.0];

/// Magnetic snap threshold in logical pixels along a [`SnapSlider`] track.
pub const SNAP_THRESHOLD_PX: f32 = 6.0;

/// Reusable magnetic-snap slider geometry & value mapping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapSlider {
    pub kind: SliderKind,
    pub min: f32,
    pub max: f32,
    pub snaps: &'static [f32],
    pub label: &'static str,
    pub label_x: f32,
    pub label_w: f32,
    pub track_x: f32,
    pub track_w: f32,
    pub center_y: f32,
    pub val_x: f32,
    pub val_w: f32,
    pub hit_x: f32,
    pub hit_y: f32,
    pub hit_w: f32,
    pub hit_h: f32,
}

impl SnapSlider {
    /// Map a logical value in `[min, max]` to its track X coordinate.
    #[inline]
    pub fn x_from_value(&self, value: f32) -> f32 {
        let span = (self.max - self.min).max(f32::EPSILON);
        let t = ((value - self.min) / span).clamp(0.0, 1.0);
        self.track_x + t * self.track_w
    }

    /// Map a pointer logical X coordinate to a snapped or smooth continuous value.
    ///
    /// When `px` falls within [`SNAP_THRESHOLD_PX`] (6 logical px) of any tick in `self.snaps`,
    /// snaps cleanly to the closest tick; otherwise interpolates smoothly across `[min, max]`.
    pub fn value_from_x(&self, px: f32) -> f32 {
        let mut best_snap: Option<(f32, f32)> = None;
        for &snap in self.snaps {
            if snap < self.min - 1e-4 || snap > self.max + 1e-4 {
                continue;
            }
            let sx = self.x_from_value(snap);
            let dist = (px - sx).abs();
            if dist <= SNAP_THRESHOLD_PX && best_snap.is_none_or(|(best_d, _)| dist < best_d) {
                best_snap = Some((dist, snap));
            }
        }
        if let Some((_, snap)) = best_snap {
            return snap.clamp(self.min, self.max);
        }

        let t = ((px - self.track_x) / self.track_w.max(1.0)).clamp(0.0, 1.0);
        let raw = self.min + t * (self.max - self.min);
        let rounded = match self.kind {
            SliderKind::StrokeWidth => {
                if raw < 0.25 && self.min <= 0.0 {
                    0.0
                } else {
                    (raw * 2.0).round() * 0.5
                }
            }
            SliderKind::StrokeOpacity
            | SliderKind::FillOpacity
            | SliderKind::FontSize
            | SliderKind::MosaicBlock => raw.round(),
            SliderKind::LoupeZoom => (raw * 10.0).round() * 0.1,
        };
        rounded.clamp(self.min, self.max)
    }

    /// Format a compact monospace readout string for `value`.
    pub fn format_value(&self, value: f32) -> String {
        match self.kind {
            SliderKind::StrokeWidth => {
                if (value - value.round()).abs() < 0.05 {
                    format!("{}px", value.round() as i32)
                } else {
                    format!("{value:.1}px")
                }
            }
            SliderKind::StrokeOpacity | SliderKind::FillOpacity => {
                format!("{}%", value.round().clamp(0.0, 100.0) as u32)
            }
            SliderKind::FontSize | SliderKind::MosaicBlock => {
                format!("{}px", value.round() as i32)
            }
            SliderKind::LoupeZoom => {
                if (value - value.round()).abs() < 0.05 {
                    format!("{}×", value.round() as u32)
                } else {
                    format!("{value:.1}×")
                }
            }
        }
    }
}

/// Convert sRGB8 `(r, g, b)` into HSV `(hue_deg 0..360, sat 0..=1, val 0..=1)`.
pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let rf = f32::from(r) / 255.0;
    let gf = f32::from(g) / 255.0;
    let bf = f32::from(b) / 255.0;
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let h = if delta <= 1e-6 {
        0.0
    } else if (max - rf).abs() <= 1e-6 {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() <= 1e-6 {
        60.0 * (((bf - rf) / delta) + 2.0)
    } else {
        60.0 * (((rf - gf) / delta) + 4.0)
    };
    let s = if max <= 1e-6 { 0.0 } else { delta / max };
    (h.rem_euclid(360.0), s.clamp(0.0, 1.0), max.clamp(0.0, 1.0))
}

/// Convert HSV `(hue_deg 0..360, sat 0..=1, val 0..=1)` into sRGB8 `[r, g, b]`.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = if h.is_finite() {
        h.rem_euclid(360.0)
    } else {
        0.0
    };
    let s = if s.is_finite() {
        s.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let v = if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        0.0
    };

    let c = v * s;
    let x = c * (1.0 - (((h / 60.0) % 2.0) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match (h / 60.0).floor() as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

const MAIN_PAD: f32 = 6.0;
const MAIN_H: f32 = 40.0;
const GRIP_W: f32 = 18.0;
const GRIP_GAP: f32 = 2.0;
const TOOL_SIZE: f32 = 28.0;
const TOOL_GAP: f32 = 3.0;
const SEP_W: f32 = 9.0;
const ACT_GAP: f32 = 5.0;

const BTN_LIVE_W: f32 = 28.0;
const BTN_RECORD_W: f32 = 28.0;
const BTN_PIN_W: f32 = 58.0;
const BTN_SAVE_W: f32 = 58.0;
const BTN_COPY_W: f32 = 64.0;
const BTN_CANCEL_W: f32 = 28.0;
const BTN_DONE_W: f32 = 58.0;

const ATTR_GAP_Y: f32 = 8.0;
const ATTR_PAD_X: f32 = 10.0;
const ATTR_H: f32 = 36.0;
const COLOR_SLOT_SIZE: f32 = 24.0;
const LINK_BTN_SIZE: f32 = 20.0;
const COLOR_SLOT_GAP: f32 = 4.0;
const PICKER_BTN_SIZE: f32 = 22.0;
const FONT_BTN_W: f32 = 116.0;
const LOUPE_SHAPE_W: f32 = 40.0;
const LOUPE_BADGE_W: f32 = 48.0;
const PILL_H: f32 = 22.0;

const SLIDER_TRACK_COMPACT: f32 = 62.0;
const SLIDER_TRACK_STD: f32 = 84.0;
const SLIDER_TRACK_WIDE: f32 = 122.0;
const SLIDER_TRACK_LOUPE: f32 = 96.0;
const SLIDER_VAL_W: f32 = 32.0;
const SLIDER_HIT_H: f32 = 26.0;

const PICKER_W: f32 = 216.0;
const PICKER_H: f32 = 212.0;
const PICKER_PAD: f32 = 12.0;
const PICKER_SV_W: f32 = PICKER_W - PICKER_PAD * 2.0; // 192.0
const PICKER_SV_H: f32 = 114.0;
const PICKER_HUE_H: f32 = 14.0;
const PICKER_PRESET_SIZE: f32 = 18.0;
const PICKER_PRESET_GAP: f32 = 3.75; // 9 * 18 + 8 * 3.75 = 192.0

const FONT_PICKER_W: f32 = 244.0;
const FONT_PICKER_H: f32 = 260.0;
const FONT_PICKER_PAD: f32 = 10.0;
const FONT_SEARCH_H: f32 = 28.0;
const FONT_LIST_TOP_OFF: f32 = 48.0;
const FONT_ROW_H: f32 = 28.0;

const RECORD_POPOVER_W: f32 = 256.0;
const RECORD_POPOVER_H: f32 = 188.0;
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

/// Ordered list of the 11 tool buttons in the main capsule.
pub const TOOLBAR_TOOLS: [(AnnotationTool, IconKind); 11] = [
    (AnnotationTool::Select, IconKind::Select),
    (AnnotationTool::Rect, IconKind::Rect),
    (AnnotationTool::Ellipse, IconKind::Ellipse),
    (AnnotationTool::Line, IconKind::Line),
    (AnnotationTool::Arrow, IconKind::Arrow),
    (AnnotationTool::Freehand, IconKind::Pen),
    (AnnotationTool::Highlighter, IconKind::Highlighter),
    (AnnotationTool::StepBadge, IconKind::StepBadge),
    (AnnotationTool::Mosaic, IconKind::Mosaic),
    (AnnotationTool::Loupe, IconKind::Loupe),
    (AnnotationTool::Text, IconKind::Text),
];

#[derive(Debug, Clone, Copy)]
struct HitItem {
    hit: ToolbarHit,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl HitItem {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

struct AttrBlueprint {
    has_stroke_slot: bool,
    has_fill_slot: bool,
    has_picker_btn: bool,
    has_font_picker: bool,
    has_loupe_shapes: bool,
    has_loupe_badge_toggle: bool,
    sliders: Vec<SliderBlueprint>,
}

struct SliderBlueprint {
    kind: SliderKind,
    label: &'static str,
    label_w: f32,
    track_w: f32,
    min: f32,
    max: f32,
    snaps: &'static [f32],
}

impl AttrBlueprint {
    fn for_state(state: &ToolbarState) -> Self {
        match state.effective_tool() {
            Some(AnnotationTool::Rect | AnnotationTool::Ellipse) => Self {
                has_stroke_slot: true,
                has_fill_slot: true,
                has_picker_btn: true,
                has_font_picker: false,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: vec![
                    SliderBlueprint {
                        kind: SliderKind::StrokeWidth,
                        label: "粗细",
                        label_w: 24.0,
                        track_w: SLIDER_TRACK_COMPACT,
                        min: 0.0,
                        max: 24.0,
                        snaps: SNAPS_STROKE_CLOSED,
                    },
                    SliderBlueprint {
                        kind: SliderKind::StrokeOpacity,
                        label: "边透",
                        label_w: 24.0,
                        track_w: SLIDER_TRACK_COMPACT,
                        min: 0.0,
                        max: 100.0,
                        snaps: SNAPS_OPACITY,
                    },
                    SliderBlueprint {
                        kind: SliderKind::FillOpacity,
                        label: "填透",
                        label_w: 24.0,
                        track_w: SLIDER_TRACK_COMPACT,
                        min: 0.0,
                        max: 100.0,
                        snaps: SNAPS_OPACITY,
                    },
                ],
            },
            Some(
                AnnotationTool::Line
                | AnnotationTool::Arrow
                | AnnotationTool::Freehand
                | AnnotationTool::Highlighter,
            ) => Self {
                has_stroke_slot: true,
                has_fill_slot: false,
                has_picker_btn: true,
                has_font_picker: false,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: vec![
                    SliderBlueprint {
                        kind: SliderKind::StrokeWidth,
                        label: "粗细",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 1.0,
                        max: 24.0,
                        snaps: SNAPS_STROKE_OPEN,
                    },
                    SliderBlueprint {
                        kind: SliderKind::StrokeOpacity,
                        label: "透明",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 0.0,
                        max: 100.0,
                        snaps: SNAPS_OPACITY,
                    },
                ],
            },
            Some(AnnotationTool::Text) => Self {
                has_stroke_slot: true,
                has_fill_slot: false,
                has_picker_btn: true,
                has_font_picker: true,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: vec![
                    SliderBlueprint {
                        kind: SliderKind::FontSize,
                        label: "字号",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 12.0,
                        max: 48.0,
                        snaps: SNAPS_FONT,
                    },
                    SliderBlueprint {
                        kind: SliderKind::StrokeOpacity,
                        label: "透明",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 0.0,
                        max: 100.0,
                        snaps: SNAPS_OPACITY,
                    },
                ],
            },
            Some(AnnotationTool::StepBadge) => Self {
                has_stroke_slot: true,
                has_fill_slot: false,
                has_picker_btn: true,
                has_font_picker: false,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: vec![
                    SliderBlueprint {
                        kind: SliderKind::FontSize,
                        label: "字号",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 12.0,
                        max: 48.0,
                        snaps: SNAPS_FONT,
                    },
                    SliderBlueprint {
                        kind: SliderKind::StrokeOpacity,
                        label: "透明",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 0.0,
                        max: 100.0,
                        snaps: SNAPS_OPACITY,
                    },
                ],
            },
            Some(AnnotationTool::Mosaic) => Self {
                has_stroke_slot: false,
                has_fill_slot: false,
                has_picker_btn: false,
                has_font_picker: false,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: vec![SliderBlueprint {
                    kind: SliderKind::MosaicBlock,
                    label: "块度",
                    label_w: 26.0,
                    track_w: SLIDER_TRACK_WIDE,
                    min: 4.0,
                    max: 32.0,
                    snaps: SNAPS_MOSAIC,
                }],
            },
            Some(AnnotationTool::Loupe) => Self {
                has_stroke_slot: true,
                has_fill_slot: false,
                has_picker_btn: true,
                has_font_picker: false,
                has_loupe_shapes: true,
                has_loupe_badge_toggle: true,
                sliders: vec![SliderBlueprint {
                    kind: SliderKind::LoupeZoom,
                    label: "倍率",
                    label_w: 26.0,
                    track_w: SLIDER_TRACK_LOUPE,
                    min: LOUPE_ZOOM_MIN,
                    max: LOUPE_ZOOM_MAX,
                    snaps: SNAPS_LOUPE_ZOOM,
                }],
            },
            Some(AnnotationTool::Select) | None => Self {
                has_stroke_slot: false,
                has_fill_slot: false,
                has_picker_btn: false,
                has_font_picker: false,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: Vec::new(),
            },
        }
    }

    fn color_cluster_width(&self) -> f32 {
        let mut color_w = 0.0_f32;
        if self.has_stroke_slot {
            color_w += COLOR_SLOT_SIZE;
        }
        if self.has_fill_slot {
            if color_w > 0.0 {
                color_w += COLOR_SLOT_GAP + LINK_BTN_SIZE + COLOR_SLOT_GAP;
            }
            color_w += COLOR_SLOT_SIZE;
        }
        if self.has_picker_btn {
            if color_w > 0.0 {
                color_w += COLOR_SLOT_GAP;
            }
            color_w += PICKER_BTN_SIZE;
        }
        color_w
    }

    fn font_btn_offset_x(&self) -> Option<f32> {
        if !self.has_font_picker {
            return None;
        }
        let mut x = ATTR_PAD_X;
        let color_w = self.color_cluster_width();
        if color_w > 0.0 {
            x += color_w + SEP_W;
        }
        Some(x)
    }

    fn width(&self) -> f32 {
        let mut w = ATTR_PAD_X * 2.0;
        let mut need_sep = false;

        let color_w = self.color_cluster_width();
        if color_w > 0.0 {
            w += color_w;
            need_sep = true;
        }

        if self.has_font_picker {
            if need_sep {
                w += SEP_W;
            }
            w += FONT_BTN_W;
            need_sep = true;
        }

        if self.has_loupe_shapes {
            if need_sep {
                w += SEP_W;
            }
            w += LOUPE_SHAPE_W * 2.0 + 4.0;
            need_sep = true;
        }

        for sl in &self.sliders {
            if need_sep {
                w += SEP_W;
            }
            w += sl.label_w + 6.0 + sl.track_w + 6.0 + SLIDER_VAL_W;
            need_sep = true;
        }
        if self.has_loupe_badge_toggle {
            if need_sep {
                w += SEP_W;
            }
            w += LOUPE_BADGE_W;
        }
        w
    }
}

/// Computed logical geometry for main capsule, secondary attribute capsule, HSV picker,
/// font picker, and pre-record setup popover.
#[derive(Debug, Clone)]
pub struct ToolbarLayout {
    pub main_rect: (f32, f32, f32, f32),
    pub attr_rect: Option<(f32, f32, f32, f32)>,
    pub picker_rect: Option<(f32, f32, f32, f32)>,
    pub font_picker_rect: Option<(f32, f32, f32, f32)>,
    pub record_popover_rect: Option<(f32, f32, f32, f32)>,
    live_mode: bool,
    record_audio_supported: bool,
    main_seps: [f32; 2],
    attr_seps: Vec<f32>,
    sliders: Vec<SnapSlider>,
    sv_rect: Option<(f32, f32, f32, f32)>,
    hue_rect: Option<(f32, f32, f32, f32)>,
    font_search_rect: Option<(f32, f32, f32, f32)>,
    font_list_rect: Option<(f32, f32, f32, f32)>,
    items: Vec<HitItem>,
}

impl ToolbarLayout {
    /// Horizontal offset of [`ToolbarAction::Record`] inside the main capsule in `Overlay` mode.
    fn record_btn_offset_x() -> f32 {
        let count = TOOLBAR_TOOLS.len() as f32;
        let tools_w = count * TOOL_SIZE + (count - 1.0).max(0.0) * TOOL_GAP;
        let undo_redo_w = 2.0 * TOOL_SIZE + TOOL_GAP;
        MAIN_PAD + GRIP_W + GRIP_GAP + tools_w + SEP_W + undo_redo_w + SEP_W + BTN_LIVE_W + ACT_GAP
    }

    /// Main capsule logical dimensions `(width, height)` for `mode`.
    pub fn main_size(mode: ToolbarMode) -> (f32, f32) {
        let count = TOOLBAR_TOOLS.len() as f32;
        let tools_w = count * TOOL_SIZE + (count - 1.0).max(0.0) * TOOL_GAP;
        let undo_redo_w = 2.0 * TOOL_SIZE + TOOL_GAP;
        let actions_w = match mode {
            ToolbarMode::Overlay => {
                BTN_LIVE_W
                    + BTN_RECORD_W
                    + BTN_PIN_W
                    + BTN_SAVE_W
                    + BTN_COPY_W
                    + BTN_CANCEL_W
                    + 5.0 * ACT_GAP
            }
            ToolbarMode::Standalone => {
                BTN_PIN_W + BTN_SAVE_W + BTN_COPY_W + BTN_CANCEL_W + 3.0 * ACT_GAP
            }
            ToolbarMode::Pin => BTN_SAVE_W + BTN_COPY_W + BTN_DONE_W + 2.0 * ACT_GAP,
        };
        let w =
            MAIN_PAD * 2.0 + GRIP_W + GRIP_GAP + tools_w + SEP_W + undo_redo_w + SEP_W + actions_w;
        (w, MAIN_H)
    }

    /// Secondary attribute capsule logical dimensions `(width, height)`.
    pub fn attr_size(state: &ToolbarState) -> (f32, f32) {
        let bp = AttrBlueprint::for_state(state);
        (bp.width(), ATTR_H)
    }

    /// Total logical bounding size `(width, height)` needed for a standalone floating surface
    /// with `shadow_pad` logical margin on every side.
    pub fn standalone_surface_size(
        mode: ToolbarMode,
        state: &ToolbarState,
        shadow_pad: u32,
    ) -> (u32, u32) {
        Self::standalone_surface_size_with_top_pad(mode, state, shadow_pad, 0)
    }

    /// Total logical bounding size `(width, height)` needed for a standalone floating surface
    /// with `shadow_pad` on all sides plus `extra_top_pad` transparent headroom for hover tooltips.
    pub fn standalone_surface_size_with_top_pad(
        mode: ToolbarMode,
        state: &ToolbarState,
        shadow_pad: u32,
        extra_top_pad: u32,
    ) -> (u32, u32) {
        let (mw, mh) = Self::main_size(mode);
        let (aw, ah) = if state.show_attributes() {
            let (w, h) = Self::attr_size(state);
            (w, ATTR_GAP_Y + h)
        } else {
            (0.0, 0.0)
        };
        let (pw, ph) = if state.show_color_picker() {
            (PICKER_W, ATTR_GAP_Y + PICKER_H)
        } else if state.show_font_picker() {
            (FONT_PICKER_W, ATTR_GAP_Y + FONT_PICKER_H)
        } else {
            (0.0, 0.0)
        };
        let total_w = mw.max(aw).max(pw).ceil() as u32 + shadow_pad * 2;
        let total_h = (mh + ah + ph).ceil() as u32 + shadow_pad * 2 + extra_top_pad;
        (total_w, total_h)
    }

    /// Compute layout anchored near `selection` within monitor `(bounds_w, bounds_h)` at default offset `(0.0, 0.0)`.
    pub fn compute_for_overlay(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
    ) -> Self {
        Self::compute_for_overlay_with_offset(
            selection,
            bounds_w,
            bounds_h,
            mode,
            state,
            (0.0, 0.0),
        )
    }

    /// Compute the default anchor `(base_x, base_y, default_attr_above)` for `selection` inside
    /// `(bounds_w, bounds_h)`.
    fn default_overlay_anchor(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mw: f32,
        mh: f32,
        show_attr: bool,
        ah: f32,
    ) -> (f32, f32, bool) {
        let stack_h = if show_attr { mh + ATTR_GAP_Y + ah } else { mh };
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let margin = 10.0_f32;

        // Right-align to selection when it fits, else clamp inside monitor bounds.
        let desired_x = (selection.right() as f32 - mw).max(selection.x as f32);
        let base_x = desired_x.clamp(margin, (bw - mw - margin).max(margin));

        let below_y = selection.bottom() as f32 + margin;
        let above_y = selection.y as f32 - margin - stack_h;

        let (base_y, attr_above) = if below_y + stack_h + margin <= bh {
            (below_y, false)
        } else if above_y >= margin {
            (above_y, false)
        } else if below_y + mh + margin <= bh {
            (below_y, true)
        } else {
            let inside_y = (selection.bottom() as f32 - margin - stack_h)
                .clamp(margin, (bh - stack_h - margin).max(margin));
            (inside_y, false)
        };
        (base_x, base_y, attr_above)
    }

    /// Clamp a user drag `offset` so the primary capsule stays cleanly within monitor bounds
    /// without accumulating dead-zone overrun past edges.
    pub fn clamp_overlay_offset(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> (f32, f32) {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let ah = if show_attr { ATTR_H } else { 0.0 };
        let (base_x, base_y, _) =
            Self::default_overlay_anchor(selection, bounds_w, bounds_h, mw, mh, show_attr, ah);
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let margin = 10.0_f32;
        let clamped_x = (base_x + offset.0).clamp(margin, (bw - mw - margin).max(margin));
        let clamped_y = (base_y + offset.1).clamp(margin, (bh - mh - margin).max(margin));
        (clamped_x - base_x, clamped_y - base_y)
    }

    /// Compute layout anchored near `selection` within monitor `(bounds_w, bounds_h)`, shifted by
    /// user drag `offset` and clamped strictly within monitor bounds.
    pub fn compute_for_overlay_with_offset(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let bp = AttrBlueprint::for_state(state);
        let (aw, ah) = if show_attr {
            (bp.width(), ATTR_H)
        } else {
            (0.0, 0.0)
        };

        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let margin = 10.0_f32;

        let (base_x, base_y, default_attr_above) =
            Self::default_overlay_anchor(selection, bounds_w, bounds_h, mw, mh, show_attr, ah);

        let has_offset = offset.0.abs() > 1e-4 || offset.1.abs() > 1e-4;
        let main_x = (base_x + offset.0).clamp(margin, (bw - mw - margin).max(margin));
        let main_y = (base_y + offset.1).clamp(margin, (bh - mh - margin).max(margin));

        let attr_above = if !has_offset {
            default_attr_above
        } else if main_y + mh + ATTR_GAP_Y + ah + margin <= bh {
            false
        } else if main_y - ATTR_GAP_Y - ah >= margin {
            true
        } else {
            default_attr_above
        };

        let attr_origin = if show_attr {
            let ax = (main_x + (mw - aw) * 0.5).clamp(margin, (bw - aw - margin).max(margin));
            let ay = if attr_above {
                (main_y - ATTR_GAP_Y - ah).max(margin)
            } else {
                (main_y + mh + ATTR_GAP_Y).min((bh - ah - margin).max(margin))
            };
            Some((ax, ay))
        } else {
            None
        };

        let place_popover = |anchor_x: f32, ay: f32, pop_w: f32, pop_h: f32| {
            let px = anchor_x.clamp(margin, (bw - pop_w - margin).max(margin));
            let below_attr = ay + ah + ATTR_GAP_Y;
            let top_most = main_y.min(ay);
            let py = if !attr_above && below_attr + pop_h + margin <= bh {
                below_attr
            } else if top_most - ATTR_GAP_Y - pop_h >= margin {
                top_most - ATTR_GAP_Y - pop_h
            } else if below_attr + pop_h + margin <= bh {
                below_attr
            } else {
                (bh - pop_h - margin).max(margin)
            };
            (px, py)
        };

        let picker_origin = if let Some((ax, ay)) = attr_origin
            && state.show_color_picker()
        {
            Some(place_popover(ax, ay, PICKER_W, PICKER_H))
        } else {
            None
        };

        let font_picker_origin = if let Some((ax, ay)) = attr_origin
            && state.show_font_picker()
        {
            let anchor_x = ax + bp.font_btn_offset_x().unwrap_or(0.0);
            Some(place_popover(anchor_x, ay, FONT_PICKER_W, FONT_PICKER_H))
        } else {
            None
        };

        let record_popover_origin = if mode == ToolbarMode::Overlay && state.show_record_popover() {
            let rec_center_x = main_x + Self::record_btn_offset_x() + BTN_RECORD_W * 0.5;
            let px = (rec_center_x - RECORD_POPOVER_W * 0.5)
                .clamp(margin, (bw - RECORD_POPOVER_W - margin).max(margin));
            let bottom_most = attr_origin.map_or(main_y + mh, |(_, ay)| (ay + ah).max(main_y + mh));
            let top_most = attr_origin.map_or(main_y, |(_, ay)| main_y.min(ay));
            let below_y = bottom_most + ATTR_GAP_Y;
            let py = if below_y + RECORD_POPOVER_H + margin <= bh {
                below_y
            } else if top_most - ATTR_GAP_Y - RECORD_POPOVER_H >= margin {
                top_most - ATTR_GAP_Y - RECORD_POPOVER_H
            } else {
                (bh - RECORD_POPOVER_H - margin).max(margin)
            };
            Some((px, py))
        } else {
            None
        };

        Self::build(
            main_x,
            main_y,
            attr_origin,
            picker_origin,
            font_picker_origin,
            record_popover_origin,
            mode,
            state,
        )
    }

    /// Compute layout inside a standalone floating surface starting at `(pad, pad)`.
    pub fn compute_standalone(
        pad: f32,
        mode: ToolbarMode,
        state: &ToolbarState,
        attr_above: bool,
    ) -> Self {
        Self::compute_standalone_with_top_pad(pad, pad, mode, state, attr_above)
    }

    /// Compute layout inside a standalone floating surface starting at `(pad_x, pad_top)`.
    pub fn compute_standalone_with_top_pad(
        pad_x: f32,
        pad_top: f32,
        mode: ToolbarMode,
        state: &ToolbarState,
        attr_above: bool,
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let show_color = state.show_color_picker();
        let show_font = state.show_font_picker();
        let bp = AttrBlueprint::for_state(state);
        let (aw, ah) = if show_attr {
            (bp.width(), ATTR_H)
        } else {
            (0.0, 0.0)
        };
        let pop_w = if show_color {
            PICKER_W
        } else if show_font {
            FONT_PICKER_W
        } else {
            0.0
        };
        let outer_w = mw.max(aw).max(pop_w);
        let main_x = pad_x + (outer_w - mw) * 0.5;
        let ax = pad_x + (outer_w - aw) * 0.5;
        let px = ax.clamp(pad_x, (pad_x + outer_w - PICKER_W).max(pad_x));
        let fx = (ax + bp.font_btn_offset_x().unwrap_or(0.0))
            .clamp(pad_x, (pad_x + outer_w - FONT_PICKER_W).max(pad_x));

        let (main_y, attr_origin, picker_origin, font_picker_origin) = if show_attr {
            if attr_above {
                if show_color {
                    let py = pad_top;
                    let ay = py + PICKER_H + ATTR_GAP_Y;
                    let my = ay + ah + ATTR_GAP_Y;
                    (my, Some((ax, ay)), Some((px, py)), None)
                } else if show_font {
                    let fy = pad_top;
                    let ay = fy + FONT_PICKER_H + ATTR_GAP_Y;
                    let my = ay + ah + ATTR_GAP_Y;
                    (my, Some((ax, ay)), None, Some((fx, fy)))
                } else {
                    let ay = pad_top;
                    let my = ay + ah + ATTR_GAP_Y;
                    (my, Some((ax, ay)), None, None)
                }
            } else {
                let my = pad_top;
                let ay = my + mh + ATTR_GAP_Y;
                let picker = if show_color {
                    Some((px, ay + ah + ATTR_GAP_Y))
                } else {
                    None
                };
                let font_picker = if show_font {
                    Some((fx, ay + ah + ATTR_GAP_Y))
                } else {
                    None
                };
                (my, Some((ax, ay)), picker, font_picker)
            }
        } else {
            (pad_top, None, None, None)
        };

        Self::build(
            main_x,
            main_y,
            attr_origin,
            picker_origin,
            font_picker_origin,
            None,
            mode,
            state,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        main_x: f32,
        main_y: f32,
        attr_origin: Option<(f32, f32)>,
        picker_origin: Option<(f32, f32)>,
        font_picker_origin: Option<(f32, f32)>,
        record_popover_origin: Option<(f32, f32)>,
        mode: ToolbarMode,
        state: &ToolbarState,
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let mut items = Vec::with_capacity(36);

        let mut cx = main_x + MAIN_PAD;
        let cy = main_y + MAIN_PAD;

        items.push(HitItem {
            hit: ToolbarHit::DragHandle,
            x: cx,
            y: cy,
            w: GRIP_W,
            h: TOOL_SIZE,
        });
        cx += GRIP_W + GRIP_GAP;

        for (i, &(tool, _)) in TOOLBAR_TOOLS.iter().enumerate() {
            items.push(HitItem {
                hit: ToolbarHit::Tool(tool),
                x: cx,
                y: cy,
                w: TOOL_SIZE,
                h: TOOL_SIZE,
            });
            cx += TOOL_SIZE;
            if i + 1 < TOOLBAR_TOOLS.len() {
                cx += TOOL_GAP;
            }
        }

        let sep1 = cx + SEP_W * 0.5;
        cx += SEP_W;

        items.push(HitItem {
            hit: ToolbarHit::Undo,
            x: cx,
            y: cy,
            w: TOOL_SIZE,
            h: TOOL_SIZE,
        });
        cx += TOOL_SIZE + TOOL_GAP;
        items.push(HitItem {
            hit: ToolbarHit::Redo,
            x: cx,
            y: cy,
            w: TOOL_SIZE,
            h: TOOL_SIZE,
        });
        cx += TOOL_SIZE;

        let sep2 = cx + SEP_W * 0.5;
        cx += SEP_W;

        match mode {
            ToolbarMode::Overlay => {
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::LiveToggle),
                    x: cx,
                    y: cy,
                    w: BTN_LIVE_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_LIVE_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Record),
                    x: cx,
                    y: cy,
                    w: BTN_RECORD_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_RECORD_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Pin),
                    x: cx,
                    y: cy,
                    w: BTN_PIN_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_PIN_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Save),
                    x: cx,
                    y: cy,
                    w: BTN_SAVE_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_SAVE_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Copy),
                    x: cx,
                    y: cy,
                    w: BTN_COPY_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_COPY_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Cancel),
                    x: cx,
                    y: cy,
                    w: BTN_CANCEL_W,
                    h: TOOL_SIZE,
                });
            }
            ToolbarMode::Standalone => {
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Pin),
                    x: cx,
                    y: cy,
                    w: BTN_PIN_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_PIN_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Save),
                    x: cx,
                    y: cy,
                    w: BTN_SAVE_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_SAVE_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Copy),
                    x: cx,
                    y: cy,
                    w: BTN_COPY_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_COPY_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Cancel),
                    x: cx,
                    y: cy,
                    w: BTN_CANCEL_W,
                    h: TOOL_SIZE,
                });
            }
            ToolbarMode::Pin => {
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Save),
                    x: cx,
                    y: cy,
                    w: BTN_SAVE_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_SAVE_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Copy),
                    x: cx,
                    y: cy,
                    w: BTN_COPY_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_COPY_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Done),
                    x: cx,
                    y: cy,
                    w: BTN_DONE_W,
                    h: TOOL_SIZE,
                });
            }
        }

        let mut attr_rect = None;
        let mut attr_seps = Vec::new();
        let mut sliders = Vec::new();
        if let Some((ax, ay)) = attr_origin {
            let bp = AttrBlueprint::for_state(state);
            let aw = bp.width();
            let ah = ATTR_H;
            attr_rect = Some((ax, ay, aw, ah));

            let mut acx = ax + ATTR_PAD_X;
            let mut need_sep = false;

            if bp.has_stroke_slot {
                items.push(HitItem {
                    hit: ToolbarHit::ColorSlot(ColorChannel::Stroke),
                    x: acx,
                    y: ay + (ah - COLOR_SLOT_SIZE) * 0.5,
                    w: COLOR_SLOT_SIZE,
                    h: COLOR_SLOT_SIZE,
                });
                acx += COLOR_SLOT_SIZE;
                need_sep = true;
            }
            if bp.has_fill_slot {
                if need_sep {
                    acx += COLOR_SLOT_GAP;
                    items.push(HitItem {
                        hit: ToolbarHit::LinkFillColor,
                        x: acx,
                        y: ay + (ah - LINK_BTN_SIZE) * 0.5,
                        w: LINK_BTN_SIZE,
                        h: LINK_BTN_SIZE,
                    });
                    acx += LINK_BTN_SIZE + COLOR_SLOT_GAP;
                }
                items.push(HitItem {
                    hit: ToolbarHit::ColorSlot(ColorChannel::Fill),
                    x: acx,
                    y: ay + (ah - COLOR_SLOT_SIZE) * 0.5,
                    w: COLOR_SLOT_SIZE,
                    h: COLOR_SLOT_SIZE,
                });
                acx += COLOR_SLOT_SIZE;
                need_sep = true;
            }
            if bp.has_picker_btn {
                if need_sep {
                    acx += COLOR_SLOT_GAP;
                }
                items.push(HitItem {
                    hit: ToolbarHit::Eyedropper,
                    x: acx,
                    y: ay + (ah - PICKER_BTN_SIZE) * 0.5,
                    w: PICKER_BTN_SIZE,
                    h: PICKER_BTN_SIZE,
                });
                acx += PICKER_BTN_SIZE;
                need_sep = true;
            }

            if bp.has_font_picker {
                if need_sep {
                    attr_seps.push(acx + SEP_W * 0.5);
                    acx += SEP_W;
                }
                items.push(HitItem {
                    hit: ToolbarHit::FontButton,
                    x: acx,
                    y: ay + (ah - PILL_H) * 0.5,
                    w: FONT_BTN_W,
                    h: PILL_H,
                });
                acx += FONT_BTN_W;
                need_sep = true;
            }

            if bp.has_loupe_shapes {
                if need_sep {
                    attr_seps.push(acx + SEP_W * 0.5);
                    acx += SEP_W;
                }
                let py = ay + (ah - PILL_H) * 0.5;
                for (i, shape) in [LoupeShape::Ellipse, LoupeShape::RoundedRect]
                    .into_iter()
                    .enumerate()
                {
                    items.push(HitItem {
                        hit: ToolbarHit::LoupeShape(shape),
                        x: acx,
                        y: py,
                        w: LOUPE_SHAPE_W,
                        h: PILL_H,
                    });
                    acx += LOUPE_SHAPE_W;
                    if i == 0 {
                        acx += 4.0;
                    }
                }
                need_sep = true;
            }

            for sl in &bp.sliders {
                if need_sep {
                    attr_seps.push(acx + SEP_W * 0.5);
                    acx += SEP_W;
                }
                let label_x = acx;
                let track_x = label_x + sl.label_w + 6.0;
                let val_x = track_x + sl.track_w + 6.0;
                let hit_x = track_x - 6.0;
                let hit_w = sl.track_w + 12.0;
                let hit_y = ay + (ah - SLIDER_HIT_H) * 0.5;
                let slider = SnapSlider {
                    kind: sl.kind,
                    min: sl.min,
                    max: sl.max,
                    snaps: sl.snaps,
                    label: sl.label,
                    label_x,
                    label_w: sl.label_w,
                    track_x,
                    track_w: sl.track_w,
                    center_y: ay + ah * 0.5,
                    val_x,
                    val_w: SLIDER_VAL_W,
                    hit_x,
                    hit_y,
                    hit_w,
                    hit_h: SLIDER_HIT_H,
                };
                items.push(HitItem {
                    hit: ToolbarHit::Slider(sl.kind),
                    x: hit_x,
                    y: hit_y,
                    w: hit_w,
                    h: SLIDER_HIT_H,
                });
                sliders.push(slider);
                acx = val_x + SLIDER_VAL_W;
                need_sep = true;
            }

            if bp.has_loupe_badge_toggle {
                if need_sep {
                    attr_seps.push(acx + SEP_W * 0.5);
                    acx += SEP_W;
                }
                items.push(HitItem {
                    hit: ToolbarHit::LoupeBadgeToggle,
                    x: acx,
                    y: ay + (ah - PILL_H) * 0.5,
                    w: LOUPE_BADGE_W,
                    h: PILL_H,
                });
            }
        }

        let mut picker_rect = None;
        let mut sv_rect = None;
        let mut hue_rect = None;
        if let Some((px, py)) = picker_origin {
            picker_rect = Some((px, py, PICKER_W, PICKER_H));
            let sv = (px + PICKER_PAD, py + PICKER_PAD, PICKER_SV_W, PICKER_SV_H);
            sv_rect = Some(sv);
            items.push(HitItem {
                hit: ToolbarHit::PickerSv,
                x: sv.0,
                y: sv.1,
                w: sv.2,
                h: sv.3,
            });

            let hue_y = sv.1 + sv.3 + 10.0;
            let hue = (px + PICKER_PAD, hue_y, PICKER_SV_W, PICKER_HUE_H);
            hue_rect = Some(hue);
            items.push(HitItem {
                hit: ToolbarHit::PickerHue,
                x: hue.0 - 4.0,
                y: hue.1 - 4.0,
                w: hue.2 + 8.0,
                h: hue.3 + 8.0,
            });

            let preset_y = hue_y + PICKER_HUE_H + 10.0;
            let mut sx = px + PICKER_PAD;
            for i in 0..PICKER_PRESETS.len() {
                items.push(HitItem {
                    hit: ToolbarHit::PickerPreset(i),
                    x: sx,
                    y: preset_y,
                    w: PICKER_PRESET_SIZE,
                    h: PICKER_PRESET_SIZE,
                });
                sx += PICKER_PRESET_SIZE + PICKER_PRESET_GAP;
            }
        }

        let mut font_picker_rect = None;
        let mut font_search_rect = None;
        let mut font_list_rect = None;
        if let Some((fx, fy)) = font_picker_origin {
            font_picker_rect = Some((fx, fy, FONT_PICKER_W, FONT_PICKER_H));
            // Panel background hit item goes first so child controls pushed after take top priority.
            items.push(HitItem {
                hit: ToolbarHit::FontPickerPanel,
                x: fx,
                y: fy,
                w: FONT_PICKER_W,
                h: FONT_PICKER_H,
            });

            let sx = fx + FONT_PICKER_PAD;
            let sy = fy + FONT_PICKER_PAD;
            let sw = FONT_PICKER_W - FONT_PICKER_PAD * 2.0;
            let sh = FONT_SEARCH_H;
            font_search_rect = Some((sx, sy, sw, sh));
            items.push(HitItem {
                hit: ToolbarHit::FontSearchInput,
                x: sx,
                y: sy,
                w: sw,
                h: sh,
            });

            if !state.font_search_view.full_text.is_empty() {
                items.push(HitItem {
                    hit: ToolbarHit::FontSearchClear,
                    x: sx + sw - 22.0,
                    y: sy + 3.0,
                    w: 20.0,
                    h: sh - 6.0,
                });
            }

            let lx = fx + 8.0;
            let ly = fy + FONT_LIST_TOP_OFF;
            let lw = FONT_PICKER_W - 16.0;
            let lh = FONT_VISIBLE_ROWS as f32 * FONT_ROW_H;
            font_list_rect = Some((lx, ly, lw, lh));

            let has_scrollbar = state.font_entries.len() > FONT_VISIBLE_ROWS;
            let row_w = lw - if has_scrollbar { 7.0 } else { 0.0 };
            let max_scroll = state.font_entries.len().saturating_sub(FONT_VISIBLE_ROWS);
            let start_idx = state.font_scroll_offset.min(max_scroll);
            for vis_i in 0..FONT_VISIBLE_ROWS {
                let entry_idx = start_idx + vis_i;
                if entry_idx >= state.font_entries.len() {
                    break;
                }
                items.push(HitItem {
                    hit: ToolbarHit::FontListItem(entry_idx),
                    x: lx,
                    y: ly + vis_i as f32 * FONT_ROW_H,
                    w: row_w,
                    h: FONT_ROW_H,
                });
            }
        }

        let mut record_popover_rect = None;
        if let Some((rx, ry)) = record_popover_origin {
            record_popover_rect = Some((rx, ry, RECORD_POPOVER_W, RECORD_POPOVER_H));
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
        }

        Self {
            main_rect: (main_x, main_y, mw, mh),
            attr_rect,
            picker_rect,
            font_picker_rect,
            record_popover_rect,
            live_mode: state.live_mode,
            record_audio_supported: state.record.format.supports_audio(),
            main_seps: [sep1, sep2],
            attr_seps,
            sliders,
            sv_rect,
            hue_rect,
            font_search_rect,
            font_list_rect,
            items,
        }
    }

    /// Logical bounding rect `(x, y, w, h)` of the primary toolbar capsule.
    pub fn primary_rect(&self) -> (f32, f32, f32, f32) {
        self.main_rect
    }

    /// Return `true` when `(px, py)` lies inside the primary toolbar capsule.
    pub fn contains_primary_capsule(&self, px: f64, py: f64) -> bool {
        let px = px as f32;
        let py = py as f32;
        let (x, y, w, h) = self.main_rect;
        px >= x && px <= x + w && py >= y && py <= y + h
    }

    /// Look up a laid-out [`SnapSlider`] by kind.
    pub fn slider(&self, kind: SliderKind) -> Option<SnapSlider> {
        self.sliders.iter().copied().find(|s| s.kind == kind)
    }

    /// Logical bounding rect `(x, y, w, h)` of the HSV Saturation-Value square when open.
    pub fn sv_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.sv_rect
    }

    /// Logical bounding rect `(x, y, w, h)` of the HSV Hue rainbow bar when open.
    pub fn hue_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.hue_rect
    }

    /// Logical bounding rect `(x, y, w, h)` of the font picker search input when open.
    pub fn font_search_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.font_search_rect
    }

    /// Logical bounding rect `(x, y, w, h)` of the scrollable font list area when open.
    pub fn font_list_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.font_list_rect
    }

    /// Hit-test a surface-local logical point `(px, py)` against all interactive controls.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<ToolbarHit> {
        let px = px as f32;
        let py = py as f32;
        // Iterate in reverse so popover items (appended last) take top hit priority.
        for item in self.items.iter().rev() {
            if self.live_mode
                && matches!(
                    item.hit,
                    ToolbarHit::Tool(_)
                        | ToolbarHit::Undo
                        | ToolbarHit::Redo
                        | ToolbarHit::Action(ToolbarAction::Record)
                )
            {
                continue;
            }
            if !self.record_audio_supported
                && matches!(
                    item.hit,
                    ToolbarHit::RecordSystemAudio | ToolbarHit::RecordMicAudio
                )
            {
                continue;
            }
            if item.contains(px, py) {
                return Some(item.hit);
            }
        }
        None
    }

    /// Return the logical bounding rectangle `(x, y, w, h)` of a specific [`ToolbarHit`] item.
    pub fn item_rect(&self, hit: ToolbarHit) -> Option<(f32, f32, f32, f32)> {
        self.items
            .iter()
            .find(|item| item.hit == hit)
            .map(|item| (item.x, item.y, item.w, item.h))
    }

    /// Return `true` when `(px, py)` lies inside the main capsule, secondary attribute capsule,
    /// open HSV color picker popover, or open font picker popover.
    pub fn contains_any_capsule(&self, px: f64, py: f64) -> bool {
        let px = px as f32;
        let py = py as f32;
        let in_rect =
            |(x, y, w, h): (f32, f32, f32, f32)| px >= x && px <= x + w && py >= y && py <= y + h;
        in_rect(self.main_rect)
            || self.attr_rect.is_some_and(in_rect)
            || self.picker_rect.is_some_and(in_rect)
            || self.font_picker_rect.is_some_and(in_rect)
            || self.record_popover_rect.is_some_and(in_rect)
    }

    /// Draw a floating hover tooltip bubble for `hovered` clamped within `(bounds_w, bounds_h)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_hover_tooltip(
        &self,
        pixmap: &mut Pixmap,
        hovered: Option<ToolbarHit>,
        mode: ToolbarMode,
        keymap: &Keymap,
        bounds_w: f32,
        bounds_h: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let Some(hit) = hovered else {
            return;
        };
        // Avoid obscuring the SV square or Hue bar with a tooltip while directly hovering inside them.
        if matches!(hit, ToolbarHit::PickerSv | ToolbarHit::PickerHue) {
            return;
        }
        let Some(anchor) = self.item_rect(hit) else {
            return;
        };
        let Some((label, shortcut)) = tooltip_for_hit(hit, mode, self.live_mode, keymap) else {
            return;
        };
        draw_tooltip(
            pixmap,
            anchor,
            bounds_w,
            bounds_h,
            &label,
            shortcut.as_deref(),
            text,
            scale,
        );
    }

    /// Render main capsule, attribute capsule (color slots, font selector, sliders, shape pills),
    /// and optional HSV color picker or searchable font picker popover onto `pixmap`.
    ///
    /// Returns the surface-logical [`CaretRectLogical`] of the font search input box when the font
    /// picker popover is open, so the Wayland host can position Fcitx5's candidate window cleanly.
    pub fn draw(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) -> Option<CaretRectLogical> {
        let (mx, my, mw, mh) = self.main_rect;
        theme::draw_capsule(pixmap, mx, my, mw, mh, mh * 0.5, true, scale);

        let xf = Transform::from_scale(scale, scale);
        let sep_w = (1.0 / scale).max(0.8);
        let mut sep_paint = Paint::default();
        sep_paint.set_color_rgba8(255, 255, 255, 34);
        for sx in self.main_seps {
            if let Some(r) = Rect::from_xywh(sx - sep_w * 0.5, my + 9.0, sep_w, mh - 18.0) {
                pixmap.fill_rect(r, &sep_paint, xf, None);
            }
        }

        if let Some((ax, ay, aw, ah)) = self.attr_rect {
            theme::draw_capsule(pixmap, ax, ay, aw, ah, ah * 0.5, true, scale);
            for &sx in &self.attr_seps {
                if let Some(r) = Rect::from_xywh(sx - sep_w * 0.5, ay + 8.0, sep_w, ah - 16.0) {
                    pixmap.fill_rect(r, &sep_paint, xf, None);
                }
            }
        }

        let active_channel = state.active_channel();
        let show_dual = state.has_dual_color_slots();

        for item in &self.items {
            let is_hovered = hovered == Some(item.hit);
            match item.hit {
                ToolbarHit::DragHandle => {
                    let cx = item.x + item.w * 0.5;
                    let cy = item.y + item.h * 0.5;
                    if is_hovered
                        && let Some(bg) = theme::rounded_rect_path(
                            item.x + 1.0,
                            item.y + 2.0,
                            (item.w - 2.0).max(4.0),
                            (item.h - 4.0).max(4.0),
                            5.0,
                        )
                    {
                        let mut p = Paint {
                            anti_alias: true,
                            ..Paint::default()
                        };
                        p.set_color_rgba8(255, 255, 255, 24);
                        pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
                    }
                    let fg = if is_hovered {
                        TEXT_PRIMARY
                    } else {
                        (TEXT_SECONDARY.0, TEXT_SECONDARY.1, TEXT_SECONDARY.2, 165)
                    };
                    theme::draw_icon(pixmap, IconKind::GripVertical, cx, cy, 13.5, fg, scale);
                }
                ToolbarHit::Tool(tool) => {
                    let icon = TOOLBAR_TOOLS
                        .iter()
                        .find(|(t, _)| *t == tool)
                        .map_or(IconKind::Select, |(_, ic)| *ic);
                    if state.live_mode {
                        theme::draw_icon(
                            pixmap,
                            icon,
                            item.x + item.w * 0.5,
                            item.y + item.h * 0.5,
                            item.w * 0.54,
                            (232, 238, 246, 96),
                            scale,
                        );
                    } else {
                        let active = state.active_tool == Some(tool);
                        theme::draw_tool_button(
                            pixmap, item.x, item.y, item.w, icon, active, is_hovered, false, scale,
                        );
                    }
                }
                ToolbarHit::Undo => {
                    if state.live_mode {
                        theme::draw_icon(
                            pixmap,
                            IconKind::Undo,
                            item.x + item.w * 0.5,
                            item.y + item.h * 0.5,
                            item.w * 0.54,
                            (232, 238, 246, 96),
                            scale,
                        );
                    } else {
                        theme::draw_tool_button(
                            pixmap,
                            item.x,
                            item.y,
                            item.w,
                            IconKind::Undo,
                            false,
                            is_hovered,
                            !state.can_undo,
                            scale,
                        );
                    }
                }
                ToolbarHit::Redo => {
                    if state.live_mode {
                        theme::draw_icon(
                            pixmap,
                            IconKind::Redo,
                            item.x + item.w * 0.5,
                            item.y + item.h * 0.5,
                            item.w * 0.54,
                            (232, 238, 246, 96),
                            scale,
                        );
                    } else {
                        theme::draw_tool_button(
                            pixmap,
                            item.x,
                            item.y,
                            item.w,
                            IconKind::Redo,
                            false,
                            is_hovered,
                            !state.can_redo,
                            scale,
                        );
                    }
                }
                ToolbarHit::Action(ToolbarAction::Record) => {
                    if state.live_mode {
                        theme::draw_icon(
                            pixmap,
                            IconKind::Record,
                            item.x + item.w * 0.5,
                            item.y + item.h * 0.5,
                            13.0,
                            (232, 238, 246, 96),
                            scale,
                        );
                    } else if state.record.open {
                        let r = item.h * 0.5;
                        if let Some(path) =
                            theme::rounded_rect_path(item.x, item.y, item.w, item.h, r)
                        {
                            let mut fill = Paint {
                                anti_alias: true,
                                ..Paint::default()
                            };
                            fill.set_color_rgba8(
                                RECORD_CORAL.0,
                                RECORD_CORAL.1,
                                RECORD_CORAL.2,
                                if is_hovered { 255 } else { 232 },
                            );
                            pixmap.fill_path(&path, &fill, FillRule::Winding, xf, None);
                        }
                        theme::draw_icon(
                            pixmap,
                            IconKind::Record,
                            item.x + item.w * 0.5,
                            item.y + item.h * 0.5,
                            13.0,
                            (255, 255, 255, 255),
                            scale,
                        );
                    } else {
                        theme::draw_pill_button(
                            pixmap, item.x, item.y, item.w, item.h, is_hovered, false, false, scale,
                        );
                        let fg = if is_hovered {
                            RECORD_CORAL
                        } else {
                            TEXT_PRIMARY
                        };
                        theme::draw_icon(
                            pixmap,
                            IconKind::Record,
                            item.x + item.w * 0.5,
                            item.y + item.h * 0.5,
                            13.0,
                            fg,
                            scale,
                        );
                    }
                }
                ToolbarHit::Action(act) => {
                    let primary = act == ToolbarAction::Copy
                        || (act == ToolbarAction::LiveToggle && state.live_mode);
                    let danger = act == ToolbarAction::Cancel;
                    theme::draw_pill_button(
                        pixmap, item.x, item.y, item.w, item.h, is_hovered, primary, danger, scale,
                    );
                    match act {
                        ToolbarAction::Record => unreachable!(),
                        ToolbarAction::LiveToggle => {
                            let (icon, fg) = if state.live_mode {
                                (IconKind::Pause, ON_ACCENT)
                            } else {
                                (IconKind::Play, TEXT_PRIMARY)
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
                        ToolbarAction::Pin => {
                            theme::draw_icon(
                                pixmap,
                                IconKind::Pin,
                                item.x + 14.0,
                                item.y + item.h * 0.5,
                                12.5,
                                TEXT_PRIMARY,
                                scale,
                            );
                            text.draw_label_centered(
                                pixmap,
                                "贴图",
                                item.x + 21.0,
                                item.y,
                                item.w - 24.0,
                                item.h,
                                11.5,
                                false,
                                TEXT_PRIMARY,
                                scale,
                            );
                        }
                        ToolbarAction::Save => {
                            theme::draw_icon(
                                pixmap,
                                IconKind::Save,
                                item.x + 14.0,
                                item.y + item.h * 0.5,
                                12.5,
                                TEXT_PRIMARY,
                                scale,
                            );
                            text.draw_label_centered(
                                pixmap,
                                "保存",
                                item.x + 21.0,
                                item.y,
                                item.w - 24.0,
                                item.h,
                                11.5,
                                false,
                                TEXT_PRIMARY,
                                scale,
                            );
                        }
                        ToolbarAction::Copy => {
                            theme::draw_icon(
                                pixmap,
                                IconKind::CopyCheck,
                                item.x + 15.0,
                                item.y + item.h * 0.5,
                                13.0,
                                ON_ACCENT,
                                scale,
                            );
                            text.draw_label_centered(
                                pixmap,
                                "复制",
                                item.x + 22.0,
                                item.y,
                                item.w - 25.0,
                                item.h,
                                11.5,
                                false,
                                ON_ACCENT,
                                scale,
                            );
                        }
                        ToolbarAction::Cancel => {
                            let color = if is_hovered {
                                (255, 255, 255, 255)
                            } else {
                                STATUS_RED
                            };
                            theme::draw_icon(
                                pixmap,
                                IconKind::Cancel,
                                item.x + item.w * 0.5,
                                item.y + item.h * 0.5,
                                12.0,
                                color,
                                scale,
                            );
                        }
                        ToolbarAction::Done => {
                            text.draw_label_centered(
                                pixmap,
                                "完成",
                                item.x,
                                item.y,
                                item.w,
                                item.h,
                                11.5,
                                false,
                                TEXT_PRIMARY,
                                scale,
                            );
                        }
                    }
                }
                ToolbarHit::ColorSlot(channel) => {
                    let is_active = active_channel == channel;
                    let rgba = match channel {
                        ColorChannel::Stroke => state.style.color,
                        ColorChannel::Fill => state.style.effective_fill_color(),
                    };
                    let hollow_ring = channel == ColorChannel::Stroke && show_dual;
                    draw_color_slot_badge(
                        pixmap,
                        item.x + item.w * 0.5,
                        item.y + item.h * 0.5,
                        9.0,
                        rgba,
                        hollow_ring,
                        is_active,
                        is_hovered,
                        scale,
                    );
                }
                ToolbarHit::LinkFillColor => {
                    let linked = state.style.link_fill_color;
                    let icon = if linked {
                        IconKind::Link
                    } else {
                        IconKind::Unlink
                    };
                    let cx = item.x + item.w * 0.5;
                    let cy = item.y + item.h * 0.5;
                    if (linked || is_hovered)
                        && let Some(bg) = PathBuilder::from_circle(cx, cy, item.w * 0.5)
                    {
                        let mut p = Paint {
                            anti_alias: true,
                            ..Paint::default()
                        };
                        if linked {
                            p.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 40);
                        } else {
                            p.set_color_rgba8(255, 255, 255, 28);
                        }
                        pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
                    }
                    let fg = if linked { ACCENT_LIME } else { TEXT_SECONDARY };
                    theme::draw_icon(pixmap, icon, cx, cy, 12.0, fg, scale);
                }
                ToolbarHit::Eyedropper => {
                    let active = state.eyedropper_active;
                    let cx = item.x + item.w * 0.5;
                    let cy = item.y + item.h * 0.5;
                    if (active || is_hovered)
                        && let Some(bg) = PathBuilder::from_circle(cx, cy, item.w * 0.5)
                    {
                        let mut p = Paint {
                            anti_alias: true,
                            ..Paint::default()
                        };
                        if active {
                            p.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 255);
                        } else {
                            p.set_color_rgba8(255, 255, 255, 32);
                        }
                        pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
                    }
                    let fg = if active { ON_ACCENT } else { TEXT_PRIMARY };
                    theme::draw_icon(pixmap, IconKind::Eyedropper, cx, cy, 13.0, fg, scale);
                }
                ToolbarHit::FontButton => {
                    draw_font_selector_pill(
                        pixmap,
                        item.x,
                        item.y,
                        item.w,
                        item.h,
                        state.style.font_family.as_deref(),
                        state.show_font_picker(),
                        is_hovered,
                        text,
                        scale,
                    );
                }
                ToolbarHit::LoupeShape(shape) => {
                    let selected = state.style.loupe_shape == shape;
                    draw_compact_pill(
                        pixmap, item.x, item.y, item.w, item.h, selected, is_hovered, scale,
                    );
                    let label = match shape {
                        LoupeShape::Ellipse => "椭圆",
                        LoupeShape::RoundedRect => "矩形",
                    };
                    let fg = if selected { ON_ACCENT } else { TEXT_PRIMARY };
                    text.draw_label_centered(
                        pixmap, label, item.x, item.y, item.w, item.h, 10.5, false, fg, scale,
                    );
                }
                ToolbarHit::LoupeBadgeToggle => {
                    let selected = state.style.loupe_show_badge;
                    draw_compact_pill(
                        pixmap, item.x, item.y, item.w, item.h, selected, is_hovered, scale,
                    );
                    let fg = if selected { ON_ACCENT } else { TEXT_SECONDARY };
                    text.draw_label_centered(
                        pixmap,
                        "倍率标",
                        item.x,
                        item.y,
                        item.w,
                        item.h,
                        10.5,
                        false,
                        fg,
                        scale,
                    );
                }
                ToolbarHit::Slider(_)
                | ToolbarHit::PickerSv
                | ToolbarHit::PickerHue
                | ToolbarHit::PickerPreset(_)
                | ToolbarHit::FontPickerPanel
                | ToolbarHit::FontSearchInput
                | ToolbarHit::FontSearchClear
                | ToolbarHit::FontListItem(_)
                | ToolbarHit::RecordPopoverPanel
                | ToolbarHit::RecordFormat(_)
                | ToolbarHit::RecordFps(_)
                | ToolbarHit::RecordSystemAudio
                | ToolbarHit::RecordMicAudio
                | ToolbarHit::RecordCursor
                | ToolbarHit::RecordStart => {}
            }
        }

        // Draw magnetic snap sliders inside the attribute capsule.
        for slider in &self.sliders {
            let val = state.slider_value(slider.kind);
            let is_hovered = hovered == Some(ToolbarHit::Slider(slider.kind));
            draw_snap_slider(pixmap, *slider, val, is_hovered, text, scale);
        }

        // Draw collapsible HSV color picker popover on top.
        if let (Some(pr), Some(sv), Some(hue)) = (self.picker_rect, self.sv_rect, self.hue_rect) {
            draw_hsv_picker_popover(
                pixmap,
                pr,
                sv,
                hue,
                state,
                hovered,
                &self.items,
                text,
                scale,
            );
        }

        // Draw Pre-Record Setup Popover on top when open.
        if let Some(rr) = self.record_popover_rect {
            draw_record_popover(pixmap, rr, state, hovered, &self.items, text, scale);
        }

        // Draw searchable system font picker popover on top.
        if let (Some(fr), Some(sr), Some(lr)) = (
            self.font_picker_rect,
            self.font_search_rect,
            self.font_list_rect,
        ) {
            return Some(draw_font_picker_popover(
                pixmap, fr, sr, lr, state, hovered, text, scale,
            ));
        }
        None
    }
}

/// Return the appropriate Wayland cursor [`Shape`] when hovering `hit`.
pub fn cursor_shape_for_toolbar_hit(hit: ToolbarHit, can_undo: bool, can_redo: bool) -> Shape {
    match hit {
        ToolbarHit::DragHandle => Shape::Grab,
        ToolbarHit::Undo if !can_undo => Shape::Default,
        ToolbarHit::Redo if !can_redo => Shape::Default,
        ToolbarHit::PickerSv => Shape::Crosshair,
        ToolbarHit::FontSearchInput => Shape::Text,
        ToolbarHit::FontPickerPanel | ToolbarHit::RecordPopoverPanel => Shape::Default,
        _ => Shape::Pointer,
    }
}

/// Return the appropriate Wayland cursor [`Shape`] while actively dragging a toolbar slider or picker.
pub fn cursor_shape_for_toolbar_drag(drag: ToolbarDrag) -> Shape {
    match drag {
        ToolbarDrag::SvSquare => Shape::Crosshair,
        ToolbarDrag::Slider(_) | ToolbarDrag::HueBar => Shape::Grabbing,
    }
}

/// Return `(concise Chinese label, optional live shortcut label)` for any [`ToolbarHit`].
pub fn tooltip_for_hit(
    hit: ToolbarHit,
    mode: ToolbarMode,
    live_mode: bool,
    keymap: &Keymap,
) -> Option<(String, Option<String>)> {
    match hit {
        ToolbarHit::DragHandle => Some(("拖动工具栏".to_owned(), None)),
        ToolbarHit::Tool(tool) => {
            let (label, action) = match tool {
                AnnotationTool::Select => ("选择", Action::AnnotateToolSelect),
                AnnotationTool::Rect => ("矩形", Action::AnnotateToolRect),
                AnnotationTool::Ellipse => ("椭圆", Action::AnnotateToolEllipse),
                AnnotationTool::Line => ("直线", Action::AnnotateToolLine),
                AnnotationTool::Arrow => ("箭头", Action::AnnotateToolArrow),
                AnnotationTool::Freehand => ("画笔", Action::AnnotateToolPen),
                AnnotationTool::Highlighter => ("荧光笔", Action::AnnotateToolHighlighter),
                AnnotationTool::StepBadge => ("序号", Action::AnnotateToolStep),
                AnnotationTool::Mosaic => ("马赛克", Action::AnnotateToolMosaic),
                AnnotationTool::Loupe => ("放大镜", Action::AnnotateToolLoupe),
                AnnotationTool::Text => ("文字", Action::AnnotateToolText),
            };
            Some((label.to_owned(), keymap.display_shortcut(action)))
        }
        ToolbarHit::Undo => Some((
            "撤销".to_owned(),
            keymap.display_shortcut(Action::AnnotateUndo),
        )),
        ToolbarHit::Redo => Some((
            "重做".to_owned(),
            keymap.display_shortcut(Action::AnnotateRedo),
        )),
        ToolbarHit::Action(act) => match act {
            ToolbarAction::LiveToggle => {
                let label = if live_mode { "定格" } else { "播放" };
                Some((label.to_owned(), None))
            }
            ToolbarAction::Record => Some((
                "录屏".to_owned(),
                keymap.display_shortcut(Action::RecordRegion),
            )),
            ToolbarAction::Pin => Some((
                "贴图".to_owned(),
                keymap.display_shortcut(Action::OverlayPin),
            )),
            ToolbarAction::Save => {
                let action = match mode {
                    ToolbarMode::Overlay | ToolbarMode::Standalone => Action::OverlaySave,
                    ToolbarMode::Pin => Action::PinSave,
                };
                Some(("保存".to_owned(), keymap.display_shortcut(action)))
            }
            ToolbarAction::Copy => {
                let action = match mode {
                    ToolbarMode::Overlay | ToolbarMode::Standalone => Action::OverlayCopy,
                    ToolbarMode::Pin => Action::PinCopy,
                };
                Some(("复制".to_owned(), keymap.display_shortcut(action)))
            }
            ToolbarAction::Cancel => Some((
                "取消".to_owned(),
                keymap.display_shortcut(Action::OverlayCancel),
            )),
            ToolbarAction::Done => Some((
                "完成".to_owned(),
                keymap.display_shortcut(Action::PinAnnotateToggle),
            )),
        },
        ToolbarHit::ColorSlot(ColorChannel::Stroke) => Some(("描边".to_owned(), None)),
        ToolbarHit::ColorSlot(ColorChannel::Fill) => Some(("填充".to_owned(), None)),
        ToolbarHit::LinkFillColor => Some(("关联颜色".to_owned(), None)),
        ToolbarHit::Eyedropper => Some(("吸管".to_owned(), None)),
        ToolbarHit::FontButton => Some(("字体".to_owned(), None)),
        ToolbarHit::FontSearchClear => Some(("清空".to_owned(), None)),
        ToolbarHit::FontPickerPanel
        | ToolbarHit::FontSearchInput
        | ToolbarHit::FontListItem(_)
        | ToolbarHit::RecordPopoverPanel
        | ToolbarHit::RecordFormat(_)
        | ToolbarHit::RecordFps(_) => None,
        ToolbarHit::RecordSystemAudio => Some(("系统音".to_owned(), None)),
        ToolbarHit::RecordMicAudio => Some(("麦克风".to_owned(), None)),
        ToolbarHit::RecordCursor => Some(("录制光标".to_owned(), None)),
        ToolbarHit::RecordStart => Some(("开始录制".to_owned(), None)),
        ToolbarHit::Slider(kind) => {
            let label = match kind {
                SliderKind::StrokeWidth => "粗细",
                SliderKind::StrokeOpacity => "边透",
                SliderKind::FillOpacity => "填透",
                SliderKind::FontSize => "字号",
                SliderKind::MosaicBlock => "块度",
                SliderKind::LoupeZoom => "倍率",
            };
            Some((label.to_owned(), None))
        }
        ToolbarHit::LoupeShape(shape) => {
            let label = match shape {
                LoupeShape::Ellipse => "椭圆",
                LoupeShape::RoundedRect => "矩形",
            };
            Some((label.to_owned(), None))
        }
        ToolbarHit::LoupeBadgeToggle => Some(("倍率标".to_owned(), None)),
        ToolbarHit::PickerSv => Some(("色域".to_owned(), None)),
        ToolbarHit::PickerHue => Some(("色相".to_owned(), None)),
        ToolbarHit::PickerPreset(idx) => {
            let name = match idx {
                0 => "红",
                1 => "橙",
                2 => "琥珀",
                3 => "稀音绿",
                4 => "青",
                5 => "蓝",
                6 => "紫",
                7 => "象牙白",
                8 => "炭黑",
                _ => "配色",
            };
            Some((name.to_owned(), None))
        }
    }
}

/// Compute clamped `(x, y)` origin for a tooltip of size `(tip_w, tip_h)` anchored to `anchor`.
pub fn place_tooltip_rect(
    anchor: (f32, f32, f32, f32),
    tip_w: f32,
    tip_h: f32,
    bounds_w: f32,
    bounds_h: f32,
) -> (f32, f32) {
    const MARGIN: f32 = 6.0;
    const GAP: f32 = 8.0;

    let (ax, ay, aw, ah) = anchor;
    let max_x = (bounds_w - tip_w - MARGIN).max(MARGIN);
    let max_y = (bounds_h - tip_h - MARGIN).max(MARGIN);

    let x = (ax + aw * 0.5 - tip_w * 0.5).clamp(MARGIN, max_x);
    let above_y = ay - GAP - tip_h;
    let y = if above_y >= MARGIN {
        above_y
    } else {
        (ay + ah + GAP).clamp(MARGIN, max_y)
    };
    (x, y)
}

/// Render a SkyPath Apple Modern Dark + Scene fluorescent-lime tooltip bubble anchored to `anchor`.
#[allow(clippy::too_many_arguments)]
pub fn draw_tooltip(
    pixmap: &mut Pixmap,
    anchor: (f32, f32, f32, f32),
    bounds_w: f32,
    bounds_h: f32,
    label: &str,
    shortcut: Option<&str>,
    text: &mut TextEngine,
    scale: f32,
) {
    let label_font = 11.5_f32;
    let sc_font = 10.0_f32;
    let pad_x = 9.0_f32;
    let tip_h = 26.0_f32;
    let gap_sc = 7.0_f32;
    let sc_pad_x = 5.5_f32;
    let sc_h = 16.5_f32;

    let (lw, _) = text.measure_label(label, label_font, false);
    let sc_badge_w = shortcut.map(|sc| {
        let (sw, _) = text.measure_label(sc, sc_font, true);
        (sw + sc_pad_x * 2.0).max(18.0)
    });

    let tip_w = match sc_badge_w {
        Some(bw) => pad_x * 2.0 + lw + gap_sc + bw,
        None => pad_x * 2.0 + lw,
    };

    let (tx, ty) = place_tooltip_rect(anchor, tip_w, tip_h, bounds_w, bounds_h);
    let xf = Transform::from_scale(scale, scale);
    let r = 8.0_f32;

    for (spread, dy, alpha) in [(5.0_f32, 2.5_f32, 26u8), (2.2_f32, 1.2_f32, 46u8)] {
        if let Some(sh) = theme::rounded_rect_path(
            tx - spread,
            ty - spread + dy,
            tip_w + spread * 2.0,
            tip_h + spread * 2.0,
            r + spread * 0.5,
        ) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color_rgba8(0, 0, 0, alpha);
            pixmap.fill_path(&sh, &p, FillRule::Winding, xf, None);
        }
    }

    if let Some(bg) = theme::rounded_rect_path(tx, ty, tip_w, tip_h, r) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(18, 20, 24, 245);
        pixmap.fill_path(&bg, &fill, FillRule::Winding, xf, None);

        let px = 1.0 / scale.max(0.5);
        let mut border = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        border.set_color_rgba8(255, 255, 255, 46);
        let st = Stroke {
            width: px.max(0.85),
            ..Stroke::default()
        };
        pixmap.stroke_path(&bg, &border, &st, xf, None);
    }

    text.draw_label(
        pixmap,
        label,
        tx + pad_x,
        ty + (tip_h - label_font * 1.35) * 0.5,
        lw + 4.0,
        label_font,
        false,
        (244, 243, 236, 255),
        scale,
    );

    if let (Some(sc), Some(bw)) = (shortcut, sc_badge_w) {
        let bx = tx + pad_x + lw + gap_sc;
        let by = ty + (tip_h - sc_h) * 0.5;
        if let Some(badge) = theme::rounded_rect_path(bx, by, bw, sc_h, 4.5) {
            let mut fill = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            fill.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 36);
            pixmap.fill_path(&badge, &fill, FillRule::Winding, xf, None);

            let mut border = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            border.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 108);
            let st = Stroke {
                width: (1.0 / scale.max(0.5)).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&badge, &border, &st, xf, None);
        }
        text.draw_label_centered(
            pixmap,
            sc,
            bx,
            by,
            bw,
            sc_h,
            sc_font,
            true,
            ACCENT_LIME,
            scale,
        );
    }
}

// ── Custom Controls Rendering ────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn draw_compact_pill(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    selected: bool,
    hovered: bool,
    scale: f32,
) {
    let xf = Transform::from_scale(scale, scale);
    let r = h * 0.5;
    let fill = if selected {
        ACCENT_LIME
    } else if hovered {
        (255, 255, 255, 38)
    } else {
        (255, 255, 255, 16)
    };
    if let Some(path) = theme::rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color_rgba8(fill.0, fill.1, fill.2, fill.3);
        pixmap.fill_path(&path, &paint, FillRule::Winding, xf, None);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_color_slot_badge(
    pixmap: &mut Pixmap,
    cx: f32,
    cy: f32,
    radius: f32,
    rgba: [u8; 4],
    hollow_ring: bool,
    active: bool,
    hovered: bool,
    scale: f32,
) {
    let xf = Transform::from_scale(scale, scale);

    // Outer focus ring when this color channel is active or hovered.
    // Use crisp white for active focus so it never visually collides with Scene lime swatches.
    if (active || hovered)
        && let Some(ring) = PathBuilder::from_circle(cx, cy, radius + 2.6)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        if active {
            p.set_color_rgba8(255, 255, 255, 245);
        } else {
            p.set_color_rgba8(255, 255, 255, 130);
        }
        let st = Stroke {
            width: if active { 1.7 } else { 1.1 },
            ..Stroke::default()
        };
        pixmap.stroke_path(&ring, &p, &st, xf, None);
    }

    // Subtle checkerboard disc backing to clearly visualize semi-transparent / zero alpha.
    fill_checker_circle(pixmap, cx, cy, radius, scale);

    if hollow_ring {
        // Stroke channel: vivid colored ring + dark inner hole (opacity is controlled by 边透 slider).
        if let Some(ring) = PathBuilder::from_circle(cx, cy, radius - 2.0) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color_rgba8(rgba[0], rgba[1], rgba[2], 255);
            let st = Stroke {
                width: 4.0,
                ..Stroke::default()
            };
            pixmap.stroke_path(&ring, &p, &st, xf, None);
        }
        if let Some(hole) = PathBuilder::from_circle(cx, cy, (radius - 4.1).max(2.0)) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color_rgba8(20, 22, 26, 238);
            pixmap.fill_path(&hole, &p, FillRule::Winding, xf, None);
        }
    } else {
        // Fill / primary channel: always show the direct vivid RGB swatch (opacity has its own slider).
        if let Some(disc) = PathBuilder::from_circle(cx, cy, radius) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color_rgba8(rgba[0], rgba[1], rgba[2], 255);
            pixmap.fill_path(&disc, &p, FillRule::Winding, xf, None);
        }
    }

    // Crisp hairline border around disc.
    if let Some(rim) = PathBuilder::from_circle(cx, cy, radius) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(255, 255, 255, 76);
        let st = Stroke {
            width: 0.9,
            ..Stroke::default()
        };
        pixmap.stroke_path(&rim, &p, &st, xf, None);
    }
}

fn draw_snap_slider(
    pixmap: &mut Pixmap,
    slider: SnapSlider,
    value: f32,
    hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let xf = Transform::from_scale(scale, scale);

    // 1. Left short CJK label.
    text.draw_label_centered(
        pixmap,
        slider.label,
        slider.label_x,
        slider.center_y - 10.0,
        slider.label_w,
        20.0,
        10.5,
        false,
        TEXT_SECONDARY,
        scale,
    );

    // 2. Grooved dark track.
    let track_h = 4.0_f32;
    let track_y = slider.center_y - track_h * 0.5;
    if let Some(bg) =
        theme::rounded_rect_path(slider.track_x, track_y, slider.track_w, track_h, 2.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(255, 255, 255, 32);
        pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
    }

    // 3. Scene lime filled progress track.
    let thumb_x = slider.x_from_value(value);
    let fill_w = (thumb_x - slider.track_x).clamp(0.0, slider.track_w);
    if fill_w > 0.5
        && let Some(fg) = theme::rounded_rect_path(slider.track_x, track_y, fill_w, track_h, 2.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 230);
        pixmap.fill_path(&fg, &p, FillRule::Winding, xf, None);
    }

    // 4. Magnetic snap tick dots along the track.
    for &snap in slider.snaps {
        if snap < slider.min - 1e-4 || snap > slider.max + 1e-4 {
            continue;
        }
        let sx = slider.x_from_value(snap);
        let active_tick = sx <= thumb_x + 0.5;
        let is_snapped = (value - snap).abs() < 0.06;
        let tick_r = if is_snapped { 2.4 } else { 1.75 };
        if let Some(dot) = PathBuilder::from_circle(sx, slider.center_y, tick_r) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            if active_tick {
                p.set_color_rgba8(20, 22, 26, 175);
            } else {
                p.set_color_rgba8(255, 255, 255, 92);
            }
            pixmap.fill_path(&dot, &p, FillRule::Winding, xf, None);
        }
    }

    // 5. White-core Scene-lime-rimmed thumb handle.
    let thumb_r = if hovered { 6.2 } else { 5.4 };
    if let Some(sh) = PathBuilder::from_circle(thumb_x, slider.center_y + 0.8, thumb_r + 1.0) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(0, 0, 0, 90);
        pixmap.fill_path(&sh, &p, FillRule::Winding, xf, None);
    }
    if let Some(knob) = PathBuilder::from_circle(thumb_x, slider.center_y, thumb_r) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(248, 248, 245, 255);
        pixmap.fill_path(&knob, &fill, FillRule::Winding, xf, None);

        let mut rim = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        rim.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 255);
        let st = Stroke {
            width: 1.6,
            ..Stroke::default()
        };
        pixmap.stroke_path(&knob, &rim, &st, xf, None);
    }

    // 6. Right monospace live value readout.
    let readout = slider.format_value(value);
    text.draw_label_centered(
        pixmap,
        &readout,
        slider.val_x,
        slider.center_y - 10.0,
        slider.val_w,
        20.0,
        10.5,
        true,
        TEXT_PRIMARY,
        scale,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_hsv_picker_popover(
    pixmap: &mut Pixmap,
    picker_rect: (f32, f32, f32, f32),
    sv_rect: (f32, f32, f32, f32),
    hue_rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    items: &[HitItem],
    text: &mut TextEngine,
    scale: f32,
) {
    let (px, py, pw, ph) = picker_rect;
    theme::draw_capsule(pixmap, px, py, pw, ph, 12.0, true, scale);

    let (hue, sat, val) = state.picker_hsv;
    let xf = Transform::from_scale(scale, scale);

    // 1. SV 2D gradient square rendered at crisp physical resolution.
    fill_sv_square(pixmap, sv_rect, hue, 6.0, scale);
    if let Some(sv_border) =
        theme::rounded_rect_path(sv_rect.0, sv_rect.1, sv_rect.2, sv_rect.3, 6.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(255, 255, 255, 42);
        let st = Stroke {
            width: 0.9,
            ..Stroke::default()
        };
        pixmap.stroke_path(&sv_border, &p, &st, xf, None);
    }

    // Current SV crosshair reticle.
    let rx = sv_rect.0 + sat.clamp(0.0, 1.0) * sv_rect.2;
    let ry = sv_rect.1 + (1.0 - val.clamp(0.0, 1.0)) * sv_rect.3;
    if let Some(outer) = PathBuilder::from_circle(rx, ry, 6.0) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(0, 0, 0, 175);
        let st = Stroke {
            width: 2.2,
            ..Stroke::default()
        };
        pixmap.stroke_path(&outer, &p, &st, xf, None);
    }
    if let Some(inner) = PathBuilder::from_circle(rx, ry, 5.2) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(255, 255, 255, 255);
        let st = Stroke {
            width: 1.6,
            ..Stroke::default()
        };
        pixmap.stroke_path(&inner, &p, &st, xf, None);
    }

    // 2. Hue rainbow slider bar.
    fill_hue_bar(pixmap, hue_rect, scale);
    let hx = hue_rect.0 + (hue.rem_euclid(360.0) / 360.0) * hue_rect.2;
    let hy = hue_rect.1 + hue_rect.3 * 0.5;
    let [hr, hg, hb] = hsv_to_rgb(hue, 1.0, 1.0);
    if let Some(hknob) = PathBuilder::from_circle(hx, hy, 6.8) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(hr, hg, hb, 255);
        pixmap.fill_path(&hknob, &fill, FillRule::Winding, xf, None);

        let mut rim = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        rim.set_color_rgba8(255, 255, 255, 250);
        let st = Stroke {
            width: 1.8,
            ..Stroke::default()
        };
        pixmap.stroke_path(&hknob, &rim, &st, xf, None);
    }

    // 3. 9 Quick preset color swatches.
    let active_rgba = state.active_channel_rgba();
    for item in items {
        if let ToolbarHit::PickerPreset(idx) = item.hit
            && let Some(&preset) = PICKER_PRESETS.get(idx)
        {
            let selected = active_rgba[0] == preset[0]
                && active_rgba[1] == preset[1]
                && active_rgba[2] == preset[2];
            let is_hov = hovered == Some(item.hit);
            theme::draw_color_swatch(
                pixmap,
                item.x + item.w * 0.5,
                item.y + item.h * 0.5,
                7.0,
                preset,
                selected,
                is_hov,
                scale,
            );
        }
    }

    // 4. Bottom live swatch + `#RRGGBB` & opacity readout.
    let foot_y = hue_rect.1 + hue_rect.3 + 10.0 + PICKER_PRESET_SIZE + 8.0;
    let sw_x = px + PICKER_PAD;
    let sw_w = 28.0_f32;
    let sw_h = 16.0_f32;
    fill_checker_rect(pixmap, (sw_x, foot_y, sw_w, sw_h), 4.0, scale);
    if active_rgba[3] > 0
        && let Some(rpath) = theme::rounded_rect_path(sw_x, foot_y, sw_w, sw_h, 4.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(
            active_rgba[0],
            active_rgba[1],
            active_rgba[2],
            active_rgba[3],
        );
        pixmap.fill_path(&rpath, &p, FillRule::Winding, xf, None);
    }
    if let Some(rpath) = theme::rounded_rect_path(sw_x, foot_y, sw_w, sw_h, 4.0) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(255, 255, 255, 62);
        let st = Stroke {
            width: 0.9,
            ..Stroke::default()
        };
        pixmap.stroke_path(&rpath, &p, &st, xf, None);
    }

    let pct = (f32::from(active_rgba[3]) * 100.0 / 255.0).round() as u32;
    let channel_tag = match state.active_channel() {
        ColorChannel::Stroke => "描边",
        ColorChannel::Fill => "填充",
    };
    let hex = format!(
        "#{:02X}{:02X}{:02X} · {}%",
        active_rgba[0], active_rgba[1], active_rgba[2], pct
    );
    text.draw_label(
        pixmap,
        &hex,
        sw_x + sw_w + 8.0,
        foot_y + 1.0,
        122.0,
        11.0,
        true,
        TEXT_PRIMARY,
        scale,
    );
    text.draw_label_centered(
        pixmap,
        channel_tag,
        px + pw - PICKER_PAD - 28.0,
        foot_y,
        28.0,
        sw_h,
        10.0,
        false,
        ACCENT_LIME,
        scale,
    );
}

fn truncate_ui_label(text: &mut TextEngine, raw: &str, font_size: f32, max_w: f32) -> String {
    if text.measure_label(raw, font_size, false).0 <= max_w {
        return raw.to_owned();
    }
    let ellipsis = "…";
    let ell_w = text.measure_label(ellipsis, font_size, false).0;
    let budget = (max_w - ell_w).max(0.0);
    let mut end = 0usize;
    for (idx, ch) in raw.char_indices() {
        let next_end = idx + ch.len_utf8();
        if text.measure_label(&raw[..next_end], font_size, false).0 > budget {
            break;
        }
        end = next_end;
    }
    let mut out = raw[..end].trim_end().to_owned();
    out.push_str(ellipsis);
    out
}

fn truncate_family_label(
    text: &mut TextEngine,
    raw: &str,
    family: &str,
    font_size: f32,
    max_w: f32,
) -> String {
    if text.measure_annotation_text(raw, font_size, Some(family)).0 <= max_w {
        return raw.to_owned();
    }
    let ellipsis = "…";
    let ell_w = text
        .measure_annotation_text(ellipsis, font_size, Some(family))
        .0;
    let budget = (max_w - ell_w).max(0.0);
    let mut end = 0usize;
    for (idx, ch) in raw.char_indices() {
        let next_end = idx + ch.len_utf8();
        if text
            .measure_annotation_text(&raw[..next_end], font_size, Some(family))
            .0
            > budget
        {
            break;
        }
        end = next_end;
    }
    let mut out = raw[..end].trim_end().to_owned();
    out.push_str(ellipsis);
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_font_selector_pill(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    font_family: Option<&str>,
    open: bool,
    hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let xf = Transform::from_scale(scale, scale);
    let r = h * 0.5;
    let (fill, border, fg, chevron_fg) = if open {
        (
            (ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 46),
            (ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 188),
            ACCENT_LIME,
            ACCENT_LIME,
        )
    } else if hovered {
        (
            (255, 255, 255, 36),
            (255, 255, 255, 58),
            TEXT_PRIMARY,
            TEXT_PRIMARY,
        )
    } else {
        (
            (255, 255, 255, 18),
            (255, 255, 255, 32),
            TEXT_PRIMARY,
            TEXT_SECONDARY,
        )
    };

    if let Some(path) = theme::rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color_rgba8(fill.0, fill.1, fill.2, fill.3);
        pixmap.fill_path(&path, &paint, FillRule::Winding, xf, None);

        let px = 1.0 / scale.max(0.5);
        let mut bpaint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        bpaint.set_color_rgba8(border.0, border.1, border.2, border.3);
        let st = Stroke {
            width: px.max(0.85),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &bpaint, &st, xf, None);
    }

    let raw_label = font_family.unwrap_or("默认字体");
    let label_max_w = (w - 26.0).max(24.0);
    let label = truncate_ui_label(text, raw_label, 11.0, label_max_w);
    let line_h = 11.0 * 1.35;
    text.draw_label(
        pixmap,
        &label,
        x + 8.0,
        y + (h - line_h) * 0.5,
        label_max_w,
        11.0,
        false,
        fg,
        scale,
    );

    theme::draw_icon(
        pixmap,
        IconKind::ChevronDown,
        x + w - 11.0,
        y + h * 0.5,
        11.0,
        chevron_fg,
        scale,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_font_picker_popover(
    pixmap: &mut Pixmap,
    panel_rect: (f32, f32, f32, f32),
    search_rect: (f32, f32, f32, f32),
    list_rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    text: &mut TextEngine,
    scale: f32,
) -> CaretRectLogical {
    let (fx, fy, fw, fh) = panel_rect;
    let (sx, sy, sw, sh) = search_rect;
    let (lx, ly, lw, lh) = list_rect;
    let xf = Transform::from_scale(scale, scale);

    // 1. SkyPath Apple Modern Dark floating popover card.
    theme::draw_capsule(pixmap, fx, fy, fw, fh, 12.0, true, scale);

    // 2. Inset search input row with magnifying glass icon, live query + preedit, caret, and clear `×`.
    if let Some(bg) = theme::rounded_rect_path(sx, sy, sw, sh, 7.0) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(14, 16, 20, 228);
        pixmap.fill_path(&bg, &fill, FillRule::Winding, xf, None);

        let px = 1.0 / scale.max(0.5);
        let mut border = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        border.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 138);
        let st = Stroke {
            width: px.max(0.95),
            ..Stroke::default()
        };
        pixmap.stroke_path(&bg, &border, &st, xf, None);
    }

    theme::draw_icon(
        pixmap,
        IconKind::Search,
        sx + 13.0,
        sy + sh * 0.5,
        12.5,
        TEXT_SECONDARY,
        scale,
    );

    let composed = &state.font_search_view;
    let has_text = !composed.full_text.is_empty();
    let text_x = sx + 24.0;
    let text_max_w = (sw - 24.0 - if has_text { 24.0 } else { 8.0 }).max(32.0);
    let search_font = 11.5_f32;
    let search_line_h = search_font * 1.35;
    let text_y = sy + (sh - search_line_h) * 0.5;

    let caret_surf_x = if !has_text {
        text.draw_label(
            pixmap,
            "搜索字体…",
            text_x,
            text_y,
            text_max_w,
            search_font,
            false,
            (TEXT_SECONDARY.0, TEXT_SECONDARY.1, TEXT_SECONDARY.2, 155),
            scale,
        );
        text_x
    } else {
        let full = &composed.full_text;
        let caret_idx = composed.caret_byte_index.min(full.len());
        let caret_prefix_w = if caret_idx > 0 && full.is_char_boundary(caret_idx) {
            text.measure_label(&full[..caret_idx], search_font, false).0
        } else {
            0.0
        };

        // Keep caret inside visible search input field when query overflows.
        let scroll_x = if caret_prefix_w > text_max_w - 4.0 {
            caret_prefix_w - (text_max_w - 4.0)
        } else {
            0.0
        };

        // Determine visible slice starting near scroll_x to keep text cleanly clipped on left too.
        let mut slice_start = 0usize;
        if scroll_x > 0.5 {
            for (idx, _) in full.char_indices() {
                if text.measure_label(&full[..idx], search_font, false).0 >= scroll_x {
                    slice_start = idx;
                    break;
                }
            }
        }
        let visible_str = &full[slice_start..];
        let vis_caret_rel = caret_idx.saturating_sub(slice_start).min(visible_str.len());
        let vis_caret_w = if vis_caret_rel > 0 && visible_str.is_char_boundary(vis_caret_rel) {
            text.measure_label(&visible_str[..vis_caret_rel], search_font, false)
                .0
        } else {
            0.0
        };

        // Highlight preedit selection range if present.
        if let Some((sel_s, sel_e)) = composed.preedit_selection_range {
            let ov_s = sel_s.max(slice_start);
            let ov_e = sel_e.min(full.len());
            if ov_s < ov_e
                && visible_str.is_char_boundary(ov_s - slice_start)
                && visible_str.is_char_boundary(ov_e - slice_start)
            {
                let pre_w = text
                    .measure_label(&visible_str[..ov_s - slice_start], search_font, false)
                    .0;
                let seg_w = text
                    .measure_label(
                        &visible_str[ov_s - slice_start..ov_e - slice_start],
                        search_font,
                        false,
                    )
                    .0;
                let rx = text_x + pre_w;
                let rw = seg_w.min((text_x + text_max_w - rx).max(0.0));
                if rw > 0.5
                    && let Some(hl) = Rect::from_xywh(rx, text_y, rw, search_line_h)
                {
                    let mut hl_paint = Paint::default();
                    hl_paint.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 62);
                    pixmap.fill_rect(hl, &hl_paint, xf, None);
                }
            }
        }

        text.draw_label(
            pixmap,
            visible_str,
            text_x,
            text_y,
            text_max_w,
            search_font,
            false,
            TEXT_PRIMARY,
            scale,
        );

        // Crisp lime underline beneath active Fcitx5 preedit string.
        if let Some((pre_s, pre_e)) = composed.preedit_range {
            let ov_s = pre_s.max(slice_start);
            let ov_e = pre_e.min(full.len());
            if ov_s < ov_e
                && visible_str.is_char_boundary(ov_s - slice_start)
                && visible_str.is_char_boundary(ov_e - slice_start)
            {
                let pre_w = text
                    .measure_label(&visible_str[..ov_s - slice_start], search_font, false)
                    .0;
                let seg_w = text
                    .measure_label(
                        &visible_str[ov_s - slice_start..ov_e - slice_start],
                        search_font,
                        false,
                    )
                    .0;
                let ux0 = text_x + pre_w;
                let ux1 = (ux0 + seg_w.max(4.0)).min(text_x + text_max_w);
                let uy = sy + sh - 5.0;
                if ux1 > ux0 {
                    let mut pb = PathBuilder::new();
                    pb.move_to(ux0, uy);
                    pb.line_to(ux1, uy);
                    if let Some(ul) = pb.finish() {
                        let mut ul_paint = Paint {
                            anti_alias: true,
                            ..Paint::default()
                        };
                        ul_paint.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 255);
                        let st = Stroke {
                            width: 1.6,
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(&ul, &ul_paint, &st, xf, None);
                    }
                }
            }
        }

        (text_x + vis_caret_w).min(text_x + text_max_w)
    };

    // Blinking search input caret.
    if state.font_caret_visible
        && !composed.caret_hidden
        && let Some(cr) = Rect::from_xywh(caret_surf_x, sy + 6.0, 1.6, sh - 12.0)
    {
        let mut cp = Paint::default();
        cp.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 255);
        pixmap.fill_rect(cr, &cp, xf, None);
    }

    // Optional clear `×` button when query is non-empty.
    if has_text {
        let clear_cx = sx + sw - 12.0;
        let clear_cy = sy + sh * 0.5;
        let clear_hov = hovered == Some(ToolbarHit::FontSearchClear);
        if clear_hov && let Some(bg) = PathBuilder::from_circle(clear_cx, clear_cy, 8.0) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            p.set_color_rgba8(255, 255, 255, 34);
            pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
        }
        let fg = if clear_hov {
            TEXT_PRIMARY
        } else {
            TEXT_SECONDARY
        };
        theme::draw_icon(
            pixmap,
            IconKind::Cancel,
            clear_cx,
            clear_cy,
            10.5,
            fg,
            scale,
        );
    }

    // 3. Subtle horizontal divider between search bar and list.
    let div_y = sy + sh + 5.0;
    if let Some(div) = Rect::from_xywh(
        fx + FONT_PICKER_PAD,
        div_y,
        fw - FONT_PICKER_PAD * 2.0,
        (1.0 / scale.max(0.5)).max(0.75),
    ) {
        let mut p = Paint::default();
        p.set_color_rgba8(255, 255, 255, 24);
        pixmap.fill_rect(div, &p, xf, None);
    }

    // 4. Scrollable font list (or empty state).
    let total = state.font_entries.len();
    if total == 0 {
        text.draw_label_centered(
            pixmap,
            "未找到匹配字体",
            lx,
            ly,
            lw,
            lh,
            12.0,
            false,
            TEXT_SECONDARY,
            scale,
        );
    } else {
        let has_scrollbar = total > FONT_VISIBLE_ROWS;
        let row_w = lw - if has_scrollbar { 7.0 } else { 0.0 };
        let max_scroll = total.saturating_sub(FONT_VISIBLE_ROWS);
        let start_idx = state.font_scroll_offset.min(max_scroll);
        let cfg_default_label = text.font_config().annotation_family().map(str::to_owned);

        for vis_i in 0..FONT_VISIBLE_ROWS {
            let entry_idx = start_idx + vis_i;
            let Some(entry) = state.font_entries.get(entry_idx) else {
                break;
            };
            let ry = ly + vis_i as f32 * FONT_ROW_H;
            let is_selected = match (&entry.family, &state.style.font_family) {
                (None, None) => true,
                (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
                _ => false,
            };
            let is_highlighted = entry_idx == state.font_highlighted;
            let is_hovered = hovered == Some(ToolbarHit::FontListItem(entry_idx));

            if (is_highlighted || is_hovered)
                && let Some(hl) =
                    theme::rounded_rect_path(lx, ry + 1.0, row_w, FONT_ROW_H - 2.0, 6.0)
            {
                let mut fill = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                if is_highlighted {
                    fill.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 34);
                } else {
                    fill.set_color_rgba8(255, 255, 255, 24);
                }
                pixmap.fill_path(&hl, &fill, FillRule::Winding, xf, None);

                if is_highlighted {
                    let mut border = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    border.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 128);
                    let st = Stroke {
                        width: (1.0 / scale.max(0.5)).max(0.85),
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&hl, &border, &st, xf, None);
                }
            }

            if is_selected {
                theme::draw_icon(
                    pixmap,
                    IconKind::CopyCheck,
                    lx + 11.0,
                    ry + FONT_ROW_H * 0.5,
                    12.0,
                    ACCENT_LIME,
                    scale,
                );
            }

            // Optional right-aligned subtle tag ("最近" or configured default family name).
            let mut right_tag_w = 0.0_f32;
            if entry.is_recent {
                let tag_w = 26.0;
                right_tag_w = tag_w + 4.0;
                text.draw_label_centered(
                    pixmap,
                    "最近",
                    lx + row_w - tag_w - 4.0,
                    ry,
                    tag_w,
                    FONT_ROW_H,
                    9.5,
                    false,
                    TEXT_SECONDARY,
                    scale,
                );
            } else if entry.family.is_none()
                && let Some(cfg_fam) = cfg_default_label.as_deref()
            {
                let max_tag = 72.0_f32;
                let tag = truncate_ui_label(text, cfg_fam, 9.5, max_tag);
                let (tw, _) = text.measure_label(&tag, 9.5, false);
                let tag_w = tw.min(max_tag);
                right_tag_w = tag_w + 8.0;
                text.draw_label(
                    pixmap,
                    &tag,
                    lx + row_w - tag_w - 6.0,
                    ry + (FONT_ROW_H - 9.5 * 1.35) * 0.5,
                    tag_w + 2.0,
                    9.5,
                    false,
                    (TEXT_SECONDARY.0, TEXT_SECONDARY.1, TEXT_SECONDARY.2, 190),
                    scale,
                );
            }

            let label_x = lx + 23.0;
            let label_max_w = (row_w - 23.0 - right_tag_w - 6.0).max(40.0);
            let fg = if is_selected {
                ACCENT_LIME
            } else {
                TEXT_PRIMARY
            };
            let row_font = 12.0_f32;
            let row_y_text = ry + (FONT_ROW_H - row_font * 1.35) * 0.5;

            match &entry.family {
                None => {
                    text.draw_label(
                        pixmap,
                        "默认字体",
                        label_x,
                        row_y_text,
                        label_max_w,
                        row_font,
                        false,
                        fg,
                        scale,
                    );
                }
                Some(fam) => {
                    let display = truncate_family_label(text, fam, fam, row_font, label_max_w);
                    text.draw_label_with_family(
                        pixmap,
                        &display,
                        label_x,
                        row_y_text,
                        label_max_w,
                        row_font,
                        Some(fam),
                        fg,
                        scale,
                    );
                }
            }
        }

        // 5. Thin subtle scrollbar indicator when list overflows.
        if has_scrollbar {
            let track_x = lx + lw - 3.5;
            let track_y = ly + 2.0;
            let track_h = (lh - 4.0).max(20.0);
            let thumb_h =
                ((FONT_VISIBLE_ROWS as f32 / total as f32) * track_h).clamp(18.0, track_h);
            let ratio = if max_scroll > 0 {
                start_idx as f32 / max_scroll as f32
            } else {
                0.0
            };
            let thumb_y = track_y + ratio * (track_h - thumb_h);

            if let Some(track_p) = theme::rounded_rect_path(track_x, track_y, 3.0, track_h, 1.5) {
                let mut tp = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                tp.set_color_rgba8(255, 255, 255, 20);
                pixmap.fill_path(&track_p, &tp, FillRule::Winding, xf, None);
            }
            if let Some(thumb_p) = theme::rounded_rect_path(track_x, thumb_y, 3.0, thumb_h, 1.5) {
                let mut thp = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                thp.set_color_rgba8(255, 255, 255, 96);
                pixmap.fill_path(&thumb_p, &thp, FillRule::Winding, xf, None);
            }
        }
    }

    CaretRectLogical::new(
        caret_surf_x.round() as i32,
        sy.round() as i32,
        2,
        sh.round().max(18.0) as i32,
    )
}

#[inline]
fn blend_premul(dst: &mut [u8], r: u8, g: u8, b: u8, a: u8) {
    let au = u32::from(a);
    let inv = 255 - au;
    let rp = (u32::from(r) * au + 127) / 255;
    let gp = (u32::from(g) * au + 127) / 255;
    let bp = (u32::from(b) * au + 127) / 255;
    dst[0] = (rp + (u32::from(dst[0]) * inv + 127) / 255).min(255) as u8;
    dst[1] = (gp + (u32::from(dst[1]) * inv + 127) / 255).min(255) as u8;
    dst[2] = (bp + (u32::from(dst[2]) * inv + 127) / 255).min(255) as u8;
    dst[3] = (au + (u32::from(dst[3]) * inv + 127) / 255).min(255) as u8;
}

#[inline]
fn rounded_rect_sdf(dx: f32, dy: f32, hx: f32, hy: f32, r: f32) -> f32 {
    let rr = r.min(hx).min(hy).max(0.0);
    let qx = dx.abs() - (hx - rr);
    let qy = dy.abs() - (hy - rr);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rr
}

fn fill_sv_square(
    pixmap: &mut Pixmap,
    rect: (f32, f32, f32, f32),
    hue: f32,
    corner_r: f32,
    scale: f32,
) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x0 = rect.0 * scale;
    let y0 = rect.1 * scale;
    let w = (rect.2 * scale).max(1.0);
    let h = (rect.3 * scale).max(1.0);
    let cx = x0 + w * 0.5;
    let cy = y0 + h * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;
    let rr = corner_r * scale;

    let min_x = (x0.floor() as i32 - 1).clamp(0, pw);
    let max_x = ((x0 + w).ceil() as i32 + 1).clamp(0, pw);
    let min_y = (y0.floor() as i32 - 1).clamp(0, ph);
    let max_y = ((y0 + h).ceil() as i32 + 1).clamp(0, ph);

    let [hr, hg, hb] = hsv_to_rgb(hue, 1.0, 1.0);
    let hrf = f32::from(hr);
    let hgf = f32::from(hg);
    let hbf = f32::from(hb);

    let stride = pixmap.width() as usize;
    let data = pixmap.data_mut();

    for py in min_y..max_y {
        let fy = py as f32 + 0.5;
        let v = (1.0 - (fy - y0) / h).clamp(0.0, 1.0);
        let dy = fy - cy;
        let row = (py as usize) * stride;
        for px in min_x..max_x {
            let fx = px as f32 + 0.5;
            let cov = (0.5 - rounded_rect_sdf(fx - cx, dy, hx, hy, rr)).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let s = ((fx - x0) / w).clamp(0.0, 1.0);
            let r = ((255.0 * (1.0 - s) + hrf * s) * v)
                .round()
                .clamp(0.0, 255.0) as u8;
            let g = ((255.0 * (1.0 - s) + hgf * s) * v)
                .round()
                .clamp(0.0, 255.0) as u8;
            let b = ((255.0 * (1.0 - s) + hbf * s) * v)
                .round()
                .clamp(0.0, 255.0) as u8;
            let a = (cov * 255.0).round() as u8;
            let idx = (row + px as usize) * 4;
            blend_premul(&mut data[idx..idx + 4], r, g, b, a);
        }
    }
}

fn fill_hue_bar(pixmap: &mut Pixmap, rect: (f32, f32, f32, f32), scale: f32) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x0 = rect.0 * scale;
    let y0 = rect.1 * scale;
    let w = (rect.2 * scale).max(1.0);
    let h = (rect.3 * scale).max(1.0);
    let cx = x0 + w * 0.5;
    let cy = y0 + h * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;
    let rr = hy;

    let min_x = (x0.floor() as i32 - 1).clamp(0, pw);
    let max_x = ((x0 + w).ceil() as i32 + 1).clamp(0, pw);
    let min_y = (y0.floor() as i32 - 1).clamp(0, ph);
    let max_y = ((y0 + h).ceil() as i32 + 1).clamp(0, ph);

    let stride = pixmap.width() as usize;
    let data = pixmap.data_mut();

    for py in min_y..max_y {
        let fy = py as f32 + 0.5;
        let dy = fy - cy;
        let row = (py as usize) * stride;
        for px in min_x..max_x {
            let fx = px as f32 + 0.5;
            let cov = (0.5 - rounded_rect_sdf(fx - cx, dy, hx, hy, rr)).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let hue = (((fx - x0) / w).clamp(0.0, 1.0)) * 360.0;
            let [r, g, b] = hsv_to_rgb(hue, 1.0, 1.0);
            let a = (cov * 255.0).round() as u8;
            let idx = (row + px as usize) * 4;
            blend_premul(&mut data[idx..idx + 4], r, g, b, a);
        }
    }
}

fn fill_checker_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, radius: f32, scale: f32) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let pcx = cx * scale;
    let pcy = cy * scale;
    let pr = radius * scale;
    let cell = (3.5 * scale).max(2.0);

    let min_x = ((pcx - pr).floor() as i32 - 1).clamp(0, pw);
    let max_x = ((pcx + pr).ceil() as i32 + 1).clamp(0, pw);
    let min_y = ((pcy - pr).floor() as i32 - 1).clamp(0, ph);
    let max_y = ((pcy + pr).ceil() as i32 + 1).clamp(0, ph);

    let stride = pixmap.width() as usize;
    let data = pixmap.data_mut();

    for py in min_y..max_y {
        let dy = (py as f32 + 0.5) - pcy;
        let cy_idx = (py as f32 / cell).floor() as i32;
        let row = (py as usize) * stride;
        for px in min_x..max_x {
            let dx = (px as f32 + 0.5) - pcx;
            let cov = (0.5 - (dx.hypot(dy) - pr)).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let cx_idx = (px as f32 / cell).floor() as i32;
            let shade = if (cx_idx + cy_idx) % 2 == 0 {
                96u8
            } else {
                54u8
            };
            let a = (cov * 255.0).round() as u8;
            let idx = (row + px as usize) * 4;
            blend_premul(&mut data[idx..idx + 4], shade, shade, shade + 4, a);
        }
    }
}

fn fill_checker_rect(pixmap: &mut Pixmap, rect: (f32, f32, f32, f32), corner_r: f32, scale: f32) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    let x0 = rect.0 * scale;
    let y0 = rect.1 * scale;
    let w = (rect.2 * scale).max(1.0);
    let h = (rect.3 * scale).max(1.0);
    let cx = x0 + w * 0.5;
    let cy = y0 + h * 0.5;
    let hx = w * 0.5;
    let hy = h * 0.5;
    let rr = corner_r * scale;
    let cell = (4.0 * scale).max(2.0);

    let min_x = (x0.floor() as i32 - 1).clamp(0, pw);
    let max_x = ((x0 + w).ceil() as i32 + 1).clamp(0, pw);
    let min_y = (y0.floor() as i32 - 1).clamp(0, ph);
    let max_y = ((y0 + h).ceil() as i32 + 1).clamp(0, ph);

    let stride = pixmap.width() as usize;
    let data = pixmap.data_mut();

    for py in min_y..max_y {
        let fy = py as f32 + 0.5;
        let dy = fy - cy;
        let cy_idx = (fy / cell).floor() as i32;
        let row = (py as usize) * stride;
        for px in min_x..max_x {
            let fx = px as f32 + 0.5;
            let cov = (0.5 - rounded_rect_sdf(fx - cx, dy, hx, hy, rr)).clamp(0.0, 1.0);
            if cov <= 0.0 {
                continue;
            }
            let cx_idx = (fx / cell).floor() as i32;
            let shade = if (cx_idx + cy_idx) % 2 == 0 {
                96u8
            } else {
                54u8
            };
            let a = (cov * 255.0).round() as u8;
            let idx = (row + px as usize) * 4;
            blend_premul(&mut data[idx..idx + 4], shade, shade, shade + 4, a);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_record_popover(
    pixmap: &mut Pixmap,
    panel_rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    items: &[HitItem],
    text: &mut TextEngine,
    scale: f32,
) {
    let (rx, ry, rw, rh) = panel_rect;
    let xf = Transform::from_scale(scale, scale);

    // 1. SkyPath Apple Modern Dark floating popover card.
    theme::draw_capsule(pixmap, rx, ry, rw, rh, 12.0, true, scale);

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
        TEXT_SECONDARY,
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
        TEXT_SECONDARY,
        scale,
    );

    // Subtle divider before Row 3 options.
    let px = 1.0 / scale.max(0.5);
    if let Some(div) = Rect::from_xywh(inner_x, ry + 79.0, inner_w, px.max(0.75)) {
        let mut dp = Paint::default();
        dp.set_color_rgba8(255, 255, 255, 22);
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
                let fg = if selected { ON_ACCENT } else { TEXT_PRIMARY };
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
                let fg = if selected { ON_ACCENT } else { TEXT_PRIMARY };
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
                    ON_ACCENT,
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
                    ON_ACCENT,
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
    let xf = Transform::from_scale(scale, scale);
    let r = 8.0_f32;
    let (fill, border, fg) = if disabled {
        (
            (255, 255, 255, 10),
            Some((255, 255, 255, 16)),
            (248, 250, 252, 74),
        )
    } else if active {
        (
            (
                ACCENT_LIME.0,
                ACCENT_LIME.1,
                ACCENT_LIME.2,
                if hovered { 68 } else { 50 },
            ),
            Some((ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 178)),
            ACCENT_LIME,
        )
    } else if hovered {
        ((255, 255, 255, 34), Some((255, 255, 255, 52)), TEXT_PRIMARY)
    } else {
        (
            (255, 255, 255, 16),
            Some((255, 255, 255, 26)),
            TEXT_SECONDARY,
        )
    };

    if let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, r) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(fill.0, fill.1, fill.2, fill.3);
        pixmap.fill_path(&path, &p, FillRule::Winding, xf, None);

        if let Some(b_rgba) = border {
            let mut bp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            bp.set_color_rgba8(b_rgba.0, b_rgba.1, b_rgba.2, b_rgba.3);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_composed_view() -> ComposedView {
        ComposedView {
            full_text: String::new(),
            preedit_range: None,
            preedit_selection_range: None,
            caret_byte_index: 0,
            caret_hidden: false,
        }
    }

    fn sample_state(tool: Option<AnnotationTool>, picker_open: bool) -> ToolbarState {
        ToolbarState {
            active_tool: tool,
            selected_item_tool: None,
            style: AnnotationStyle::default(),
            can_undo: true,
            can_redo: false,
            active_color_channel: ColorChannel::Stroke,
            color_picker_open: picker_open,
            font_picker_open: false,
            font_search_view: empty_composed_view(),
            font_entries: Vec::new(),
            font_highlighted: 0,
            font_scroll_offset: 0,
            font_caret_visible: true,
            eyedropper_active: false,
            picker_hsv: rgb_to_hsv(200, 245, 38),
            live_mode: false,
            record: RecordPopoverState::default(),
        }
    }

    #[test]
    fn hsv_rgb_roundtrip_accuracy() {
        let samples = [
            [255, 69, 58],
            [200, 245, 38], // Scene lime #c8f526
            [56, 189, 248],
            [168, 85, 247],
            [244, 243, 236],
            [0, 0, 0],
            [255, 255, 255],
            [128, 128, 128],
        ];
        for [r, g, b] in samples {
            let (h, s, v) = rgb_to_hsv(r, g, b);
            let [r2, g2, b2] = hsv_to_rgb(h, s, v);
            assert!(
                (i16::from(r) - i16::from(r2)).abs() <= 1
                    && (i16::from(g) - i16::from(g2)).abs() <= 1
                    && (i16::from(b) - i16::from(b2)).abs() <= 1,
                "roundtrip mismatch for [{r},{g},{b}] -> ({h},{s},{v}) -> [{r2},{g2},{b2}]"
            );
        }
    }

    #[test]
    fn snap_slider_magnetically_snaps_and_smoothly_interpolates() {
        let slider = SnapSlider {
            kind: SliderKind::FillOpacity,
            min: 0.0,
            max: 100.0,
            snaps: SNAPS_OPACITY,
            label: "填透",
            label_x: 0.0,
            label_w: 26.0,
            track_x: 100.0,
            track_w: 100.0,
            center_y: 20.0,
            val_x: 206.0,
            val_w: 34.0,
            hit_x: 94.0,
            hit_y: 7.0,
            hit_w: 112.0,
            hit_h: 26.0,
        };

        // Within 6px of 50% (x=150) snaps cleanly to exact 50.0.
        assert_eq!(slider.value_from_x(150.0), 50.0);
        assert_eq!(slider.value_from_x(155.0), 50.0);
        assert_eq!(slider.value_from_x(145.0), 50.0);

        // Farther away (>6px) smoothly interpolates without snapping.
        let smooth = slider.value_from_x(163.0);
        assert_eq!(smooth, 63.0);

        // Loupe zoom snaps accurately to 2.5x and interpolates smoothly in between.
        let zoom_slider = SnapSlider {
            kind: SliderKind::LoupeZoom,
            min: LOUPE_ZOOM_MIN,
            max: LOUPE_ZOOM_MAX,
            snaps: SNAPS_LOUPE_ZOOM,
            label: "倍率",
            label_x: 0.0,
            label_w: 26.0,
            track_x: 0.0,
            track_w: 240.0,
            center_y: 20.0,
            val_x: 246.0,
            val_w: 34.0,
            hit_x: -6.0,
            hit_y: 7.0,
            hit_w: 252.0,
            hit_h: 26.0,
        };
        let x25 = zoom_slider.x_from_value(2.5);
        assert!((zoom_slider.value_from_x(x25 + 4.0) - 2.5).abs() < 1e-4);
        let x52 = zoom_slider.x_from_value(5.2);
        assert!((zoom_slider.value_from_x(x52) - 5.2).abs() < 0.05);
    }

    #[test]
    fn overlay_and_pin_layouts_render_all_controls_and_hsv_picker() {
        // Rect with HSV picker open exposes dual color slots, stroke/opacity sliders, SV/Hue/presets.
        let rect_state = sample_state(Some(AnnotationTool::Rect), true);
        assert!(rect_state.show_attributes());
        assert!(rect_state.has_dual_color_slots());
        assert!(rect_state.show_color_picker());

        let layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 150, 600, 400),
            1920,
            1080,
            ToolbarMode::Overlay,
            &rect_state,
        );
        assert!(layout.attr_rect.is_some());
        assert!(layout.picker_rect.is_some());
        assert!(layout.item_rect(ToolbarHit::LinkFillColor).is_some());
        assert!(layout.item_rect(ToolbarHit::Eyedropper).is_some());
        assert!(layout.slider(SliderKind::StrokeWidth).is_some());
        assert!(layout.slider(SliderKind::StrokeOpacity).is_some());
        assert!(layout.slider(SliderKind::FillOpacity).is_some());
        assert!(layout.sv_rect().is_some());
        assert!(layout.hue_rect().is_some());

        for item in &layout.items {
            let cx = (item.x + item.w * 0.5) as f64;
            let cy = (item.y + item.h * 0.5) as f64;
            assert_eq!(layout.hit_test(cx, cy), Some(item.hit));
            assert!(layout.contains_any_capsule(cx, cy));
        }

        // Loupe exposes Ellipse/RoundedRect pills + LoupeZoom slider.
        let loupe_state = sample_state(Some(AnnotationTool::Loupe), false);
        let loupe_layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 150, 600, 400),
            1920,
            1080,
            ToolbarMode::Overlay,
            &loupe_state,
        );
        assert!(
            loupe_layout
                .item_rect(ToolbarHit::LoupeShape(LoupeShape::Ellipse))
                .is_some()
        );
        assert!(
            loupe_layout
                .item_rect(ToolbarHit::LoupeShape(LoupeShape::RoundedRect))
                .is_some()
        );
        assert!(
            loupe_layout
                .item_rect(ToolbarHit::LoupeBadgeToggle)
                .is_some()
        );
        assert!(loupe_layout.slider(SliderKind::LoupeZoom).is_some());

        // Standalone pin toolbar with picker open renders cleanly at fractional scale 1.25x.
        let (sw, sh) = ToolbarLayout::standalone_surface_size(ToolbarMode::Pin, &rect_state, 16);
        let standalone =
            ToolbarLayout::compute_standalone(16.0, ToolbarMode::Pin, &rect_state, false);
        let mut pix = Pixmap::new((sw as f32 * 1.25) as u32, (sh as f32 * 1.25) as u32).unwrap();
        let mut text = TextEngine::new();
        standalone.draw(
            &mut pix,
            &rect_state,
            Some(ToolbarHit::ColorSlot(ColorChannel::Fill)),
            &mut text,
            1.25,
        );
        assert!(pix.data().iter().any(|&b| b != 0));
    }

    #[test]
    fn secondary_capsule_hides_when_no_drawing_tool_and_no_selection() {
        let state = sample_state(None, false);
        assert!(!state.show_attributes());
        let layout = ToolbarLayout::compute_for_overlay(
            RectI::new(100, 100, 300, 200),
            1280,
            720,
            ToolbarMode::Overlay,
            &state,
        );
        assert!(layout.attr_rect.is_none());
        assert!(layout.picker_rect.is_none());
        assert!(layout.font_picker_rect.is_none());
    }

    #[test]
    fn tooltip_covers_all_hits_and_clamps_within_bounds() {
        let km = Keymap::default_map();
        let all_hits = [
            ToolbarHit::DragHandle,
            ToolbarHit::Tool(AnnotationTool::Select),
            ToolbarHit::Tool(AnnotationTool::Rect),
            ToolbarHit::Tool(AnnotationTool::Ellipse),
            ToolbarHit::Tool(AnnotationTool::Line),
            ToolbarHit::Tool(AnnotationTool::Arrow),
            ToolbarHit::Tool(AnnotationTool::Freehand),
            ToolbarHit::Tool(AnnotationTool::Highlighter),
            ToolbarHit::Tool(AnnotationTool::StepBadge),
            ToolbarHit::Tool(AnnotationTool::Mosaic),
            ToolbarHit::Tool(AnnotationTool::Loupe),
            ToolbarHit::Tool(AnnotationTool::Text),
            ToolbarHit::Undo,
            ToolbarHit::Redo,
            ToolbarHit::Action(ToolbarAction::LiveToggle),
            ToolbarHit::Action(ToolbarAction::Pin),
            ToolbarHit::Action(ToolbarAction::Save),
            ToolbarHit::Action(ToolbarAction::Copy),
            ToolbarHit::Action(ToolbarAction::Cancel),
            ToolbarHit::Action(ToolbarAction::Done),
            ToolbarHit::ColorSlot(ColorChannel::Stroke),
            ToolbarHit::ColorSlot(ColorChannel::Fill),
            ToolbarHit::LinkFillColor,
            ToolbarHit::Eyedropper,
            ToolbarHit::FontButton,
            ToolbarHit::FontSearchClear,
            ToolbarHit::Slider(SliderKind::StrokeWidth),
            ToolbarHit::Slider(SliderKind::StrokeOpacity),
            ToolbarHit::Slider(SliderKind::FillOpacity),
            ToolbarHit::Slider(SliderKind::FontSize),
            ToolbarHit::Slider(SliderKind::MosaicBlock),
            ToolbarHit::Slider(SliderKind::LoupeZoom),
            ToolbarHit::LoupeShape(LoupeShape::Ellipse),
            ToolbarHit::LoupeShape(LoupeShape::RoundedRect),
            ToolbarHit::LoupeBadgeToggle,
            ToolbarHit::PickerSv,
            ToolbarHit::PickerHue,
            ToolbarHit::PickerPreset(0),
            ToolbarHit::PickerPreset(3),
            ToolbarHit::PickerPreset(8),
        ];

        for hit in all_hits {
            let (label, _) = tooltip_for_hit(hit, ToolbarMode::Overlay, false, &km)
                .expect("every toolbar hit must have a tooltip");
            assert!(!label.is_empty());
            assert!(
                !label.contains('（') && !label.contains('('),
                "tooltip must stay concise without parentheses: {label}"
            );
        }

        assert_eq!(
            tooltip_for_hit(ToolbarHit::DragHandle, ToolbarMode::Overlay, false, &km),
            Some(("拖动工具栏".to_owned(), None))
        );
        assert_eq!(
            tooltip_for_hit(
                ToolbarHit::Action(ToolbarAction::LiveToggle),
                ToolbarMode::Overlay,
                false,
                &km
            ),
            Some(("播放".to_owned(), None))
        );
        assert_eq!(
            tooltip_for_hit(
                ToolbarHit::Action(ToolbarAction::LiveToggle),
                ToolbarMode::Overlay,
                true,
                &km
            ),
            Some(("定格".to_owned(), None))
        );
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::DragHandle, false, false),
            Shape::Grab
        );

        // Placement prefers above anchor and clamps cleanly near all edges.
        let (x_above, y_above) =
            place_tooltip_rect((200.0, 120.0, 28.0, 28.0), 120.0, 26.0, 800.0, 600.0);
        assert!(y_above < 120.0);
        assert!(x_above >= 6.0 && x_above + 120.0 <= 794.0);
        let (_, y_below) = place_tooltip_rect((200.0, 10.0, 28.0, 28.0), 120.0, 26.0, 800.0, 600.0);
        assert!(y_below >= 38.0);
        assert_eq!(
            place_tooltip_rect((2.0, 120.0, 20.0, 28.0), 140.0, 26.0, 400.0, 300.0).0,
            6.0
        );
        assert_eq!(
            place_tooltip_rect((380.0, 120.0, 20.0, 28.0), 140.0, 26.0, 400.0, 300.0).0,
            400.0 - 140.0 - 6.0
        );

        assert_eq!(
            tooltip_for_hit(ToolbarHit::FontButton, ToolbarMode::Overlay, false, &km),
            Some(("字体".to_owned(), None))
        );
        assert_eq!(
            tooltip_for_hit(
                ToolbarHit::FontPickerPanel,
                ToolbarMode::Overlay,
                false,
                &km
            ),
            None
        );
        assert_eq!(
            tooltip_for_hit(
                ToolbarHit::FontSearchInput,
                ToolbarMode::Overlay,
                false,
                &km
            ),
            None
        );
        assert_eq!(
            tooltip_for_hit(
                ToolbarHit::FontListItem(0),
                ToolbarMode::Overlay,
                false,
                &km
            ),
            None
        );
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::FontSearchInput, false, false),
            Shape::Text
        );
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::FontPickerPanel, false, false),
            Shape::Default
        );
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::FontButton, false, false),
            Shape::Pointer
        );

        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::Undo, false, true),
            Shape::Default
        );
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::PickerSv, false, false),
            Shape::Crosshair
        );
        assert_eq!(
            cursor_shape_for_toolbar_drag(ToolbarDrag::Slider(SliderKind::FillOpacity)),
            Shape::Grabbing
        );
    }

    #[test]
    fn stroke_and_fill_color_slots_render_independent_channel_colors_accurately() {
        // Stroke stays Scene lime (#c8f526), Fill is explicitly Amber (#f5b82e, 50% alpha).
        let mut style = AnnotationStyle::default();
        style.set_fill_rgb(0xF5, 0xB8, 0x2E);
        style.set_fill_alpha(128);
        assert_eq!(&style.color[..3], &[200, 245, 38]);
        assert_eq!(&style.effective_fill_color()[..3], &[0xF5, 0xB8, 0x2E]);
        assert!(!style.link_fill_color);

        let state = ToolbarState {
            active_tool: Some(AnnotationTool::Rect),
            selected_item_tool: None,
            style,
            can_undo: false,
            can_redo: false,
            active_color_channel: ColorChannel::Fill,
            color_picker_open: true,
            font_picker_open: false,
            font_search_view: empty_composed_view(),
            font_entries: Vec::new(),
            font_highlighted: 0,
            font_scroll_offset: 0,
            font_caret_visible: true,
            eyedropper_active: false,
            picker_hsv: rgb_to_hsv(0xF5, 0xB8, 0x2E),
            live_mode: false,
            record: RecordPopoverState::default(),
        };
        assert_eq!(state.active_channel_rgba(), [0xF5, 0xB8, 0x2E, 128]);

        let (sw, sh) = ToolbarLayout::standalone_surface_size(ToolbarMode::Pin, &state, 16);
        let layout = ToolbarLayout::compute_standalone(16.0, ToolbarMode::Pin, &state, false);
        let mut pix = Pixmap::new(sw, sh).unwrap();
        let mut text = TextEngine::new();
        layout.draw(&mut pix, &state, None, &mut text, 1.0);

        // Inspect actual pixel on Stroke slot's ring (offset +7px from center): must be Scene lime!
        let sr = layout
            .item_rect(ToolbarHit::ColorSlot(ColorChannel::Stroke))
            .unwrap();
        let sx = (sr.0 + sr.2 * 0.5 + 7.0).round() as u32;
        let sy = (sr.1 + sr.3 * 0.5).round() as u32;
        let s_px = pix.pixel(sx, sy).unwrap();
        assert!(
            s_px.green() > 210 && s_px.red() > 170 && s_px.blue() < 80,
            "Stroke slot ring must remain Scene lime, got {s_px:?}"
        );

        // Inspect actual pixel at Fill slot's center: must be Amber (#F5B82E)!
        let fr = layout
            .item_rect(ToolbarHit::ColorSlot(ColorChannel::Fill))
            .unwrap();
        let fx = (fr.0 + fr.2 * 0.5).round() as u32;
        let fy = (fr.1 + fr.3 * 0.5).round() as u32;
        let f_px = pix.pixel(fx, fy).unwrap();
        assert!(
            f_px.red() > 225 && (160..=205).contains(&f_px.green()) && f_px.blue() < 70,
            "Fill slot disc must render Amber #F5B82E, got {f_px:?}"
        );
    }

    #[test]
    fn text_tool_font_picker_layout_hit_testing_and_render() {
        let mut state = sample_state(Some(AnnotationTool::Text), false);
        state.font_picker_open = true;
        state.font_search_view = ComposedView {
            full_text: "sans".to_owned(),
            preedit_range: None,
            preedit_selection_range: None,
            caret_byte_index: 4,
            caret_hidden: false,
        };
        state.font_entries = (0..12)
            .map(|i| FontPickerEntry {
                family: if i == 0 {
                    None
                } else {
                    Some(format!("FontFamily {i}"))
                },
                is_recent: i == 1,
            })
            .collect();
        state.font_scroll_offset = 2;
        state.font_highlighted = 3;

        assert!(state.has_font_control());
        assert!(state.show_font_picker());
        assert!(!state.show_color_picker());

        // Overlay layout places FontButton between Eyedropper and FontSize slider.
        let layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 120, 640, 320),
            1920,
            1080,
            ToolbarMode::Overlay,
            &state,
        );
        let eye = layout.item_rect(ToolbarHit::Eyedropper).unwrap();
        let font_btn = layout.item_rect(ToolbarHit::FontButton).unwrap();
        let font_size = layout.slider(SliderKind::FontSize).unwrap();
        assert!(font_btn.0 > eye.0 + eye.2);
        assert!(font_btn.0 + font_btn.2 < font_size.label_x);

        let panel = layout.font_picker_rect.expect("font picker popover rect");
        assert!((panel.2 - FONT_PICKER_W).abs() < 0.1);
        assert!((panel.3 - FONT_PICKER_H).abs() < 0.1);
        assert!(layout.contains_any_capsule((panel.0 + 4.0) as f64, (panel.1 + 4.0) as f64));
        // Padding edge hits FontPickerPanel so clicks don't fall through to canvas.
        assert_eq!(
            layout.hit_test((panel.0 + 3.0) as f64, (panel.1 + panel.3 - 3.0) as f64),
            Some(ToolbarHit::FontPickerPanel)
        );
        // Search input & clear button hit-test accurately.
        let sr = layout.font_search_rect().unwrap();
        assert_eq!(
            layout.hit_test((sr.0 + 30.0) as f64, (sr.1 + sr.3 * 0.5) as f64),
            Some(ToolbarHit::FontSearchInput)
        );
        let clear = layout.item_rect(ToolbarHit::FontSearchClear).unwrap();
        assert_eq!(
            layout.hit_test(
                (clear.0 + clear.2 * 0.5) as f64,
                (clear.1 + clear.3 * 0.5) as f64
            ),
            Some(ToolbarHit::FontSearchClear)
        );
        // Visible rows correspond to scroll_offset..(scroll_offset + FONT_VISIBLE_ROWS).
        assert!(layout.item_rect(ToolbarHit::FontListItem(1)).is_none());
        let row2 = layout.item_rect(ToolbarHit::FontListItem(2)).unwrap();
        assert_eq!(
            layout.hit_test((row2.0 + 20.0) as f64, (row2.1 + row2.3 * 0.5) as f64),
            Some(ToolbarHit::FontListItem(2))
        );
        assert!(
            layout
                .item_rect(ToolbarHit::FontListItem(2 + FONT_VISIBLE_ROWS - 1))
                .is_some()
        );
        assert!(
            layout
                .item_rect(ToolbarHit::FontListItem(2 + FONT_VISIBLE_ROWS))
                .is_none()
        );

        // Standalone PinToolbarSurface sizing expands to accommodate font picker popover & renders cleanly.
        let (sw, sh) =
            ToolbarLayout::standalone_surface_size_with_top_pad(ToolbarMode::Pin, &state, 16, 36);
        let standalone = ToolbarLayout::compute_standalone_with_top_pad(
            16.0,
            52.0,
            ToolbarMode::Pin,
            &state,
            false,
        );
        let mut pix = Pixmap::new(sw, sh).unwrap();
        let mut text = TextEngine::new();
        let caret = standalone
            .draw(
                &mut pix,
                &state,
                Some(ToolbarHit::FontListItem(3)),
                &mut text,
                1.0,
            )
            .expect("search caret rect returned when font picker is open");
        assert!(caret.w >= 2 && caret.h >= 18);
        assert!(pix.data().iter().any(|&b| b != 0));

        // StepBadge does NOT show FontButton.
        let badge_state = sample_state(Some(AnnotationTool::StepBadge), false);
        assert!(!badge_state.has_font_control());
        let badge_layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 120, 640, 320),
            1920,
            1080,
            ToolbarMode::Overlay,
            &badge_state,
        );
        assert!(badge_layout.item_rect(ToolbarHit::FontButton).is_none());
    }

    #[test]
    fn toolbar_offset_clamps_to_bounds_and_flips_secondary_capsule() {
        let state = sample_state(Some(AnnotationTool::Rect), true);
        let sel = RectI::new(300, 200, 500, 300);

        // Huge negative offset clamps primary capsule cleanly to top-left margin (10, 10).
        let clamped_tl = ToolbarLayout::clamp_overlay_offset(
            sel,
            1280,
            720,
            ToolbarMode::Overlay,
            &state,
            (-5000.0, -5000.0),
        );
        let top_left = ToolbarLayout::compute_for_overlay_with_offset(
            sel,
            1280,
            720,
            ToolbarMode::Overlay,
            &state,
            clamped_tl,
        );
        assert!((top_left.primary_rect().0 - 10.0).abs() < 0.01);
        assert!((top_left.primary_rect().1 - 10.0).abs() < 0.01);
        let attr_tl = top_left.attr_rect.expect("attr rect below near top edge");
        assert!(attr_tl.1 > top_left.primary_rect().1);

        // Huge positive offset clamps primary capsule cleanly to bottom-right margin and flips attr above.
        let clamped_br = ToolbarLayout::clamp_overlay_offset(
            sel,
            1280,
            720,
            ToolbarMode::Overlay,
            &state,
            (5000.0, 5000.0),
        );
        let bot_right = ToolbarLayout::compute_for_overlay_with_offset(
            sel,
            1280,
            720,
            ToolbarMode::Overlay,
            &state,
            clamped_br,
        );
        let (mx, my, mw, mh) = bot_right.primary_rect();
        assert!((mx + mw - (1280.0 - 10.0)).abs() < 0.01);
        assert!((my + mh - (720.0 - 10.0)).abs() < 0.01);
        let attr_br = bot_right
            .attr_rect
            .expect("attr rect flips above near bottom edge");
        assert!(attr_br.1 + attr_br.3 < my);
    }

    #[test]
    fn live_mode_suppresses_attr_dims_tools_and_keeps_actions_interactive() {
        let mut state = sample_state(Some(AnnotationTool::Rect), true);
        state.live_mode = true;
        assert!(!state.show_attributes());
        assert!(!state.show_color_picker());
        assert!(!state.show_font_picker());

        let layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 150, 600, 400),
            1920,
            1080,
            ToolbarMode::Overlay,
            &state,
        );
        assert!(layout.attr_rect.is_none());
        assert!(layout.picker_rect.is_none());
        assert!(layout.font_picker_rect.is_none());

        // Tool buttons & Undo/Redo are ignored by hit_test in Live Mode.
        for &(tool, _) in &TOOLBAR_TOOLS {
            let r = layout.item_rect(ToolbarHit::Tool(tool)).unwrap();
            assert_eq!(
                layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
                None,
                "tool {tool:?} must not be clickable in Live Mode"
            );
        }
        for hit in [ToolbarHit::Undo, ToolbarHit::Redo] {
            let r = layout.item_rect(hit).unwrap();
            assert_eq!(
                layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
                None
            );
        }

        // DragHandle, LiveToggle, Pin, Save, Copy, Cancel remain fully hit-testable!
        for hit in [
            ToolbarHit::DragHandle,
            ToolbarHit::Action(ToolbarAction::LiveToggle),
            ToolbarHit::Action(ToolbarAction::Pin),
            ToolbarHit::Action(ToolbarAction::Save),
            ToolbarHit::Action(ToolbarAction::Copy),
            ToolbarHit::Action(ToolbarAction::Cancel),
        ] {
            let r = layout.item_rect(hit).unwrap();
            assert_eq!(
                layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
                Some(hit),
                "{hit:?} must remain interactive in Live Mode"
            );
        }

        // Standalone and Pin modes omit LiveToggle while keeping DragHandle.
        let standalone_layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 150, 600, 400),
            1920,
            1080,
            ToolbarMode::Standalone,
            &sample_state(Some(AnnotationTool::Arrow), false),
        );
        assert!(
            standalone_layout
                .item_rect(ToolbarHit::DragHandle)
                .is_some()
        );
        assert!(
            standalone_layout
                .item_rect(ToolbarHit::Action(ToolbarAction::LiveToggle))
                .is_none()
        );

        // Render Live Mode toolbar and confirm LiveToggle pill renders Scene lime highlight.
        let (mx, my, mw, mh) = layout.primary_rect();
        let mut pix = Pixmap::new((mx + mw + 32.0) as u32, (my + mh + 32.0) as u32).unwrap();
        let mut text = TextEngine::new();
        layout.draw(&mut pix, &state, None, &mut text, 1.0);
        let lr = layout
            .item_rect(ToolbarHit::Action(ToolbarAction::LiveToggle))
            .unwrap();
        let px = pix
            .pixel(
                (lr.0 + 4.0).round() as u32,
                (lr.1 + lr.3 * 0.5).round() as u32,
            )
            .unwrap();
        assert!(
            px.green() > 210 && px.red() > 170 && px.blue() < 80,
            "LiveToggle in live_mode must render Scene lime pill, got {px:?}"
        );
    }

    #[test]
    fn record_popover_layout_hit_test_format_fps_audio_disabling_and_exclusivity() {
        let mut state = sample_state(Some(AnnotationTool::Text), true);
        state.font_picker_open = true;
        state.record.open = true;

        // Mutual exclusivity: opening Record popover hides both HSV Color Picker and Font Picker.
        assert!(state.show_record_popover());
        assert!(!state.show_color_picker());
        assert!(!state.show_font_picker());

        // Overlay mode includes Record button & popover; Standalone & Pin omit Record button.
        let layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 140, 640, 360),
            1920,
            1080,
            ToolbarMode::Overlay,
            &state,
        );
        assert!(
            layout
                .item_rect(ToolbarHit::Action(ToolbarAction::Record))
                .is_some()
        );
        let panel = layout.record_popover_rect.expect("record popover rect");
        assert!((panel.2 - RECORD_POPOVER_W).abs() < 0.1);
        assert!((panel.3 - RECORD_POPOVER_H).abs() < 0.1);
        assert!(layout.picker_rect.is_none());
        assert!(layout.font_picker_rect.is_none());
        assert!(layout.contains_any_capsule((panel.0 + 4.0) as f64, (panel.1 + 4.0) as f64));

        // Standalone & Pin modes omit Record button and record popover.
        for mode in [ToolbarMode::Standalone, ToolbarMode::Pin] {
            let other = ToolbarLayout::compute_for_overlay(
                RectI::new(200, 140, 640, 360),
                1920,
                1080,
                mode,
                &state,
            );
            assert!(
                other
                    .item_rect(ToolbarHit::Action(ToolbarAction::Record))
                    .is_none()
            );
            assert!(other.record_popover_rect.is_none());
        }

        // MP4 supports audio: all format, fps, option, and Start buttons hit-test cleanly.
        for hit in [
            ToolbarHit::RecordFormat(RecordFormat::Mp4),
            ToolbarHit::RecordFormat(RecordFormat::Gif),
            ToolbarHit::RecordFormat(RecordFormat::Webp),
            ToolbarHit::RecordFormat(RecordFormat::Webm),
            ToolbarHit::RecordFps(15),
            ToolbarHit::RecordFps(24),
            ToolbarHit::RecordFps(30),
            ToolbarHit::RecordFps(60),
            ToolbarHit::RecordSystemAudio,
            ToolbarHit::RecordMicAudio,
            ToolbarHit::RecordCursor,
            ToolbarHit::RecordStart,
        ] {
            let r = layout.item_rect(hit).unwrap();
            assert_eq!(
                layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
                Some(hit)
            );
        }

        // Format -> FPS auto-adjustment & GIF/WebP audio disabling.
        state.record.system_audio = true;
        state.record.mic_audio = true;
        state.record.select_format(RecordFormat::Gif);
        assert_eq!(state.record.fps, 15);
        assert_eq!(state.record.to_options(None, None).audio, AudioMode::None);

        let gif_layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 140, 640, 360),
            1920,
            1080,
            ToolbarMode::Overlay,
            &state,
        );
        // Audio toggles are non-interactive when GIF is selected (fall through to panel).
        let sys_r = gif_layout.item_rect(ToolbarHit::RecordSystemAudio).unwrap();
        assert_eq!(
            gif_layout.hit_test(
                (sys_r.0 + sys_r.2 * 0.5) as f64,
                (sys_r.1 + sys_r.3 * 0.5) as f64
            ),
            Some(ToolbarHit::RecordPopoverPanel)
        );
        let mic_r = gif_layout.item_rect(ToolbarHit::RecordMicAudio).unwrap();
        assert_eq!(
            gif_layout.hit_test(
                (mic_r.0 + mic_r.2 * 0.5) as f64,
                (mic_r.1 + mic_r.3 * 0.5) as f64
            ),
            Some(ToolbarHit::RecordPopoverPanel)
        );
        // Cursor toggle & Start remain interactive in GIF mode.
        let cur_r = gif_layout.item_rect(ToolbarHit::RecordCursor).unwrap();
        assert_eq!(
            gif_layout.hit_test(
                (cur_r.0 + cur_r.2 * 0.5) as f64,
                (cur_r.1 + cur_r.3 * 0.5) as f64
            ),
            Some(ToolbarHit::RecordCursor)
        );

        state.record.select_format(RecordFormat::Webp);
        assert_eq!(state.record.fps, 24);
        assert_eq!(state.record.to_options(None, None).audio, AudioMode::None);

        state.record.select_format(RecordFormat::Webm);
        assert_eq!(state.record.fps, 60);
        assert_eq!(state.record.to_options(None, None).audio, AudioMode::Both);

        // Concise tooltips have zero parentheses.
        let km = Keymap::default_map();
        for hit in [
            ToolbarHit::Action(ToolbarAction::Record),
            ToolbarHit::RecordSystemAudio,
            ToolbarHit::RecordMicAudio,
            ToolbarHit::RecordCursor,
            ToolbarHit::RecordStart,
        ] {
            let (label, _) = tooltip_for_hit(hit, ToolbarMode::Overlay, false, &km).unwrap();
            assert!(!label.is_empty());
            assert!(!label.contains('(') && !label.contains(')') && !label.contains('（'));
        }

        // Render popover cleanly into a pixmap.
        let mut pix = Pixmap::new(1920, 1080).unwrap();
        let mut text = TextEngine::new();
        layout.draw(
            &mut pix,
            &state,
            Some(ToolbarHit::RecordStart),
            &mut text,
            1.0,
        );
        let start_r = layout.item_rect(ToolbarHit::RecordStart).unwrap();
        let px = pix
            .pixel(
                (start_r.0 + 12.0).round() as u32,
                (start_r.1 + start_r.3 * 0.5).round() as u32,
            )
            .unwrap();
        assert!(
            px.green() > 210 && px.red() > 170 && px.blue() < 80,
            "RecordStart CTA must render Scene lime fill, got {px:?}"
        );
    }
}
