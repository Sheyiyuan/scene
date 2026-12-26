//! Shared dual-capsule annotation toolbar (`Main` + secondary `Attributes` capsule +
//! collapsible HSV free-color picker popover + magnetic [`SnapSlider`] controls).
//!
//! Used uniformly by [`super::overlay::CaptureOverlay`] (screen capture & standalone `scene annotate`)
//! and [`super::pin::PinToolbarSurface`] (in-place second-pass pin annotation).

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    action::{Action, Keymap},
    annotate::{
        AnnotationStyle, AnnotationTool, LOUPE_ZOOM_MAX, LOUPE_ZOOM_MIN, LoupeShape, PICKER_PRESETS,
    },
    geometry::RectI,
    text::TextEngine,
    theme::{self, ACCENT_LIME, IconKind, ON_ACCENT, STATUS_RED, TEXT_PRIMARY, TEXT_SECONDARY},
};

/// Toolbar action-cluster layout variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarMode {
    /// Overlay / standalone annotate: `[贴图]`, `[保存]`, `[复制 ✓]`, `[取消 ×]`.
    Overlay,
    /// Pin in-place annotation: `[保存]`, `[复制 ✓]`, `[完成]`.
    Pin,
}

/// Action button inside the right-hand cluster of the main capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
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

/// Interactive hit-test result across main capsule, secondary attribute capsule, and HSV picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarHit {
    Tool(AnnotationTool),
    Undo,
    Redo,
    Action(ToolbarAction),
    ColorSlot(ColorChannel),
    LinkFillColor,
    Eyedropper,
    Slider(SliderKind),
    LoupeShape(LoupeShape),
    LoupeBadgeToggle,
    PickerSv,
    PickerHue,
    PickerPreset(usize),
}

/// Read-only snapshot of editor state driving toolbar layout, slider readouts, and picker UI.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarState {
    pub active_tool: Option<AnnotationTool>,
    pub selected_item_tool: Option<AnnotationTool>,
    pub style: AnnotationStyle,
    pub can_undo: bool,
    pub can_redo: bool,
    pub active_color_channel: ColorChannel,
    pub color_picker_open: bool,
    pub eyedropper_active: bool,
    pub picker_hsv: (f32, f32, f32),
}

impl ToolbarState {
    /// Effective tool driving the secondary attribute capsule (selected item takes priority).
    pub fn effective_tool(&self) -> Option<AnnotationTool> {
        self.selected_item_tool.or(self.active_tool)
    }

    /// Show the secondary attribute capsule when a drawing tool is active or an item is selected.
    pub fn show_attributes(&self) -> bool {
        matches!(self.effective_tool(), Some(t) if t != AnnotationTool::Select)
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

    /// Whether the collapsible HSV color picker popover should currently be rendered.
    pub fn show_color_picker(&self) -> bool {
        self.color_picker_open && self.has_color_control()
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
const TOOL_SIZE: f32 = 28.0;
const TOOL_GAP: f32 = 3.0;
const SEP_W: f32 = 9.0;
const ACT_GAP: f32 = 5.0;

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
    fn for_state(state: ToolbarState) -> Self {
        match state.effective_tool() {
            Some(AnnotationTool::Rect | AnnotationTool::Ellipse) => Self {
                has_stroke_slot: true,
                has_fill_slot: true,
                has_picker_btn: true,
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
            Some(AnnotationTool::Text | AnnotationTool::StepBadge) => Self {
                has_stroke_slot: true,
                has_fill_slot: false,
                has_picker_btn: true,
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
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: Vec::new(),
            },
        }
    }

    fn width(&self) -> f32 {
        let mut w = ATTR_PAD_X * 2.0;
        let mut need_sep = false;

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
        if color_w > 0.0 {
            w += color_w;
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

/// Computed logical geometry for main capsule, secondary attribute capsule, and HSV picker popover.
#[derive(Debug, Clone)]
pub struct ToolbarLayout {
    pub main_rect: (f32, f32, f32, f32),
    pub attr_rect: Option<(f32, f32, f32, f32)>,
    pub picker_rect: Option<(f32, f32, f32, f32)>,
    main_seps: [f32; 2],
    attr_seps: Vec<f32>,
    sliders: Vec<SnapSlider>,
    sv_rect: Option<(f32, f32, f32, f32)>,
    hue_rect: Option<(f32, f32, f32, f32)>,
    items: Vec<HitItem>,
}

impl ToolbarLayout {
    /// Main capsule logical dimensions `(width, height)` for `mode`.
    pub fn main_size(mode: ToolbarMode) -> (f32, f32) {
        let count = TOOLBAR_TOOLS.len() as f32;
        let tools_w = count * TOOL_SIZE + (count - 1.0).max(0.0) * TOOL_GAP;
        let undo_redo_w = 2.0 * TOOL_SIZE + TOOL_GAP;
        let actions_w = match mode {
            ToolbarMode::Overlay => {
                BTN_PIN_W + BTN_SAVE_W + BTN_COPY_W + BTN_CANCEL_W + 3.0 * ACT_GAP
            }
            ToolbarMode::Pin => BTN_SAVE_W + BTN_COPY_W + BTN_DONE_W + 2.0 * ACT_GAP,
        };
        let w = MAIN_PAD * 2.0 + tools_w + SEP_W + undo_redo_w + SEP_W + actions_w;
        (w, MAIN_H)
    }

    /// Secondary attribute capsule logical dimensions `(width, height)`.
    pub fn attr_size(state: ToolbarState) -> (f32, f32) {
        let bp = AttrBlueprint::for_state(state);
        (bp.width(), ATTR_H)
    }

    /// Total logical bounding size `(width, height)` needed for a standalone floating surface
    /// with `shadow_pad` logical margin on every side.
    pub fn standalone_surface_size(
        mode: ToolbarMode,
        state: ToolbarState,
        shadow_pad: u32,
    ) -> (u32, u32) {
        Self::standalone_surface_size_with_top_pad(mode, state, shadow_pad, 0)
    }

    /// Total logical bounding size `(width, height)` needed for a standalone floating surface
    /// with `shadow_pad` on all sides plus `extra_top_pad` transparent headroom for hover tooltips.
    pub fn standalone_surface_size_with_top_pad(
        mode: ToolbarMode,
        state: ToolbarState,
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
        } else {
            (0.0, 0.0)
        };
        let total_w = mw.max(aw).max(pw).ceil() as u32 + shadow_pad * 2;
        let total_h = (mh + ah + ph).ceil() as u32 + shadow_pad * 2 + extra_top_pad;
        (total_w, total_h)
    }

    /// Compute layout anchored near `selection` within monitor `(bounds_w, bounds_h)`.
    pub fn compute_for_overlay(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: ToolbarState,
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let (aw, ah) = if show_attr {
            Self::attr_size(state)
        } else {
            (0.0, 0.0)
        };
        let stack_h = if show_attr { mh + ATTR_GAP_Y + ah } else { mh };

        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let margin = 10.0_f32;

        // Right-align to selection when it fits, else clamp inside monitor bounds.
        let desired_x = (selection.right() as f32 - mw).max(selection.x as f32);
        let main_x = desired_x.clamp(margin, (bw - mw - margin).max(margin));

        let below_y = selection.bottom() as f32 + margin;
        let above_y = selection.y as f32 - margin - stack_h;

        let (main_y, attr_above) = if below_y + stack_h + margin <= bh {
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

        let picker_origin = if let Some((ax, ay)) = attr_origin
            && state.show_color_picker()
        {
            let px = ax.clamp(margin, (bw - PICKER_W - margin).max(margin));
            let below_attr = ay + ah + ATTR_GAP_Y;
            let top_most = main_y.min(ay);
            let py = if !attr_above && below_attr + PICKER_H + margin <= bh {
                below_attr
            } else if top_most - ATTR_GAP_Y - PICKER_H >= margin {
                top_most - ATTR_GAP_Y - PICKER_H
            } else if below_attr + PICKER_H + margin <= bh {
                below_attr
            } else {
                (bh - PICKER_H - margin).max(margin)
            };
            Some((px, py))
        } else {
            None
        };

        Self::build(main_x, main_y, attr_origin, picker_origin, mode, state)
    }

    /// Compute layout inside a standalone floating surface starting at `(pad, pad)`.
    pub fn compute_standalone(
        pad: f32,
        mode: ToolbarMode,
        state: ToolbarState,
        attr_above: bool,
    ) -> Self {
        Self::compute_standalone_with_top_pad(pad, pad, mode, state, attr_above)
    }

    /// Compute layout inside a standalone floating surface starting at `(pad_x, pad_top)`.
    pub fn compute_standalone_with_top_pad(
        pad_x: f32,
        pad_top: f32,
        mode: ToolbarMode,
        state: ToolbarState,
        attr_above: bool,
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let show_picker = state.show_color_picker();
        let (aw, ah) = if show_attr {
            Self::attr_size(state)
        } else {
            (0.0, 0.0)
        };
        let outer_w = mw.max(aw).max(if show_picker { PICKER_W } else { 0.0 });
        let main_x = pad_x + (outer_w - mw) * 0.5;
        let ax = pad_x + (outer_w - aw) * 0.5;
        let px = ax.clamp(pad_x, (pad_x + outer_w - PICKER_W).max(pad_x));

        let (main_y, attr_origin, picker_origin) = if show_attr {
            if attr_above {
                if show_picker {
                    let py = pad_top;
                    let ay = py + PICKER_H + ATTR_GAP_Y;
                    let my = ay + ah + ATTR_GAP_Y;
                    (my, Some((ax, ay)), Some((px, py)))
                } else {
                    let ay = pad_top;
                    let my = ay + ah + ATTR_GAP_Y;
                    (my, Some((ax, ay)), None)
                }
            } else {
                let my = pad_top;
                let ay = my + mh + ATTR_GAP_Y;
                let picker = if show_picker {
                    Some((px, ay + ah + ATTR_GAP_Y))
                } else {
                    None
                };
                (my, Some((ax, ay)), picker)
            }
        } else {
            (pad_top, None, None)
        };

        Self::build(main_x, main_y, attr_origin, picker_origin, mode, state)
    }

    fn build(
        main_x: f32,
        main_y: f32,
        attr_origin: Option<(f32, f32)>,
        picker_origin: Option<(f32, f32)>,
        mode: ToolbarMode,
        state: ToolbarState,
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let mut items = Vec::with_capacity(36);

        let mut cx = main_x + MAIN_PAD;
        let cy = main_y + MAIN_PAD;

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

        Self {
            main_rect: (main_x, main_y, mw, mh),
            attr_rect,
            picker_rect,
            main_seps: [sep1, sep2],
            attr_seps,
            sliders,
            sv_rect,
            hue_rect,
            items,
        }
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

    /// Hit-test a surface-local logical point `(px, py)` against all interactive controls.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<ToolbarHit> {
        let px = px as f32;
        let py = py as f32;
        // Iterate in reverse so popover items (appended last) take top hit priority.
        for item in self.items.iter().rev() {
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
    /// or open HSV color picker popover.
    pub fn contains_any_capsule(&self, px: f64, py: f64) -> bool {
        let px = px as f32;
        let py = py as f32;
        let in_rect =
            |(x, y, w, h): (f32, f32, f32, f32)| px >= x && px <= x + w && py >= y && py <= y + h;
        in_rect(self.main_rect)
            || self.attr_rect.is_some_and(in_rect)
            || self.picker_rect.is_some_and(in_rect)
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
        let Some((label, shortcut)) = tooltip_for_hit(hit, mode, keymap) else {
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

    /// Render main capsule, attribute capsule (color slots, sliders, shape pills), and optional
    /// HSV color picker popover onto `pixmap`.
    pub fn draw(
        &self,
        pixmap: &mut Pixmap,
        state: ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) {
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
                ToolbarHit::Tool(tool) => {
                    let icon = TOOLBAR_TOOLS
                        .iter()
                        .find(|(t, _)| *t == tool)
                        .map_or(IconKind::Select, |(_, ic)| *ic);
                    let active = state.active_tool == Some(tool);
                    theme::draw_tool_button(
                        pixmap, item.x, item.y, item.w, icon, active, is_hovered, false, scale,
                    );
                }
                ToolbarHit::Undo => {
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
                ToolbarHit::Redo => {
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
                ToolbarHit::Action(act) => {
                    let primary = act == ToolbarAction::Copy;
                    let danger = act == ToolbarAction::Cancel;
                    theme::draw_pill_button(
                        pixmap, item.x, item.y, item.w, item.h, is_hovered, primary, danger, scale,
                    );
                    match act {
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
                | ToolbarHit::PickerPreset(_) => {}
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
    }
}

/// Return the appropriate Wayland cursor [`Shape`] when hovering `hit`.
pub fn cursor_shape_for_toolbar_hit(hit: ToolbarHit, can_undo: bool, can_redo: bool) -> Shape {
    match hit {
        ToolbarHit::Undo if !can_undo => Shape::Default,
        ToolbarHit::Redo if !can_redo => Shape::Default,
        ToolbarHit::PickerSv => Shape::Crosshair,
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
    keymap: &Keymap,
) -> Option<(String, Option<String>)> {
    match hit {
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
            ToolbarAction::Pin => Some((
                "贴图".to_owned(),
                keymap.display_shortcut(Action::OverlayPin),
            )),
            ToolbarAction::Save => {
                let action = match mode {
                    ToolbarMode::Overlay => Action::OverlaySave,
                    ToolbarMode::Pin => Action::PinSave,
                };
                Some(("保存".to_owned(), keymap.display_shortcut(action)))
            }
            ToolbarAction::Copy => {
                let action = match mode {
                    ToolbarMode::Overlay => Action::OverlayCopy,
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
    state: ToolbarState,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_state(tool: Option<AnnotationTool>, picker_open: bool) -> ToolbarState {
        ToolbarState {
            active_tool: tool,
            selected_item_tool: None,
            style: AnnotationStyle::default(),
            can_undo: true,
            can_redo: false,
            active_color_channel: ColorChannel::Stroke,
            color_picker_open: picker_open,
            eyedropper_active: false,
            picker_hsv: rgb_to_hsv(200, 245, 38),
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
            rect_state,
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
            loupe_state,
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
        let (sw, sh) = ToolbarLayout::standalone_surface_size(ToolbarMode::Pin, rect_state, 16);
        let standalone =
            ToolbarLayout::compute_standalone(16.0, ToolbarMode::Pin, rect_state, false);
        let mut pix = Pixmap::new((sw as f32 * 1.25) as u32, (sh as f32 * 1.25) as u32).unwrap();
        let mut text = TextEngine::new();
        standalone.draw(
            &mut pix,
            rect_state,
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
            state,
        );
        assert!(layout.attr_rect.is_none());
        assert!(layout.picker_rect.is_none());
    }

    #[test]
    fn tooltip_covers_all_hits_and_clamps_within_bounds() {
        let km = Keymap::default_map();
        let all_hits = [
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
            ToolbarHit::Action(ToolbarAction::Pin),
            ToolbarHit::Action(ToolbarAction::Save),
            ToolbarHit::Action(ToolbarAction::Copy),
            ToolbarHit::Action(ToolbarAction::Cancel),
            ToolbarHit::Action(ToolbarAction::Done),
            ToolbarHit::ColorSlot(ColorChannel::Stroke),
            ToolbarHit::ColorSlot(ColorChannel::Fill),
            ToolbarHit::LinkFillColor,
            ToolbarHit::Eyedropper,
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
            let (label, _) = tooltip_for_hit(hit, ToolbarMode::Overlay, &km)
                .expect("every toolbar hit must have a tooltip");
            assert!(!label.is_empty());
            assert!(
                !label.contains('（') && !label.contains('('),
                "tooltip must stay concise without parentheses: {label}"
            );
        }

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
            eyedropper_active: false,
            picker_hsv: rgb_to_hsv(0xF5, 0xB8, 0x2E),
        };
        assert_eq!(state.active_channel_rgba(), [0xF5, 0xB8, 0x2E, 128]);

        let (sw, sh) = ToolbarLayout::standalone_surface_size(ToolbarMode::Pin, state, 16);
        let layout = ToolbarLayout::compute_standalone(16.0, ToolbarMode::Pin, state, false);
        let mut pix = Pixmap::new(sw, sh).unwrap();
        let mut text = TextEngine::new();
        layout.draw(&mut pix, state, None, &mut text, 1.0);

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
}
