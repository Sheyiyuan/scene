//! Decoupled GNOME-style `CaptureDeck` (Photo/Record inline switch) + unified single-card
//! `AnnotationPalette` (merged Tools row + 1px divider + Attributes row + collapsible HSV color
//! picker and searchable font picker popovers + magnetic [`SnapSlider`] controls).
//!
//! Used uniformly by [`super::overlay::CaptureOverlay`] (screen capture & standalone `scene annotate`),
//! [`super::pin::PinToolbarSurface`] (in-place second-pass pin annotation), and [`super::record_hud`].

mod anim;
mod attributes;
mod color_picker;
mod deck;
mod deck_clusters;
mod deck_popovers;
mod draw;
mod font_picker;
mod hit_test;
mod layout;
mod record_popover;

#[cfg(test)]
mod tests;

use crate::{
    annotate::{AnnotationStyle, AnnotationTool, LoupeShape},
    ime::ComposedView,
    record::RecordFormat,
    theme::IconKind,
};

pub use anim::ToolbarAnimState;

pub use attributes::{
    SNAP_THRESHOLD_PX, SNAPS_FONT, SNAPS_LOUPE_ZOOM, SNAPS_MOSAIC, SNAPS_OPACITY,
    SNAPS_STROKE_CLOSED, SNAPS_STROKE_OPEN, SnapSlider,
};
pub use deck::{
    CAPTURE_DECK_H, CAPTURE_DECK_PHOTO_H, CAPTURE_DECK_RADIUS, CAPTURE_DECK_RECORD_H,
    CAPTURE_DECK_W, DECK_HEADER_H, DeckMode,
};
pub use deck_popovers::{
    DELAY_MAX_SECS, DELAY_POPOVER_H, DELAY_POPOVER_W, DELAY_PRESETS, DelayPopoverState,
    RECORD_POPOVER_H, RECORD_POPOVER_W,
};
pub use hit_test::{
    cursor_shape_for_toolbar_drag, cursor_shape_for_toolbar_hit, draw_tooltip, place_tooltip_rect,
    tooltip_for_hit,
};
pub use record_popover::{RECORD_FORMATS, RECORD_FPS_OPTIONS, RecordPopoverState};

/// Toolbar layout variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarMode {
    /// Capture overlay: decoupled `CaptureDeck` + on-demand `AnnotationPalette`.
    Overlay,
    /// Standalone `scene annotate`: unified `AnnotationPalette` with `[贴图]`, `[保存]`, `[复制]`, `[取消]`.
    Standalone,
    /// Pin in-place annotation: unified `AnnotationPalette` with `[保存]`, `[复制]`, `[完成]`.
    Pin,
    /// Recording HUD live screen annotation: unified `AnnotationPalette` with `[清空]`
    /// (anchored directly to the draggable HUD capsule; no duplicate `Done` or second drag grip).
    Record,
}

/// Action button inside `CaptureDeck` or the right-hand cluster of `AnnotationPalette`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    LiveToggle,
    ToggleAnnotate,
    Ocr,
    Pin,
    Save,
    Copy,
    Cancel,
    ClearAll,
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

/// Interactive hit-test result across `CaptureDeck`, unified `AnnotationPalette`, HSV picker,
/// and searchable font picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarHit {
    DeckDragHandle,
    DeckPanel,
    DeckMode(DeckMode),
    DeckCursorToggle,
    DeckTimerToggle,
    RecordSummaryFormat,
    RecordSummaryFps,
    DelayPopoverPanel,
    DelayPreset(u8),
    DelayStep(i8),
    DelayCustomInput,
    DelayRecapture,
    RecordPopoverPanel,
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
    RecordFormat(RecordFormat),
    RecordFps(u32),
    RecordSystemAudio,
    RecordMicAudio,
    RecordStart,
    ScrollStart,
}

/// Read-only snapshot of editor & overlay state driving `CaptureDeck` and `AnnotationPalette`.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolbarState {
    pub active_tool: Option<AnnotationTool>,
    pub selected_item_tool: Option<AnnotationTool>,
    pub style: AnnotationStyle,
    pub can_undo: bool,
    pub can_redo: bool,
    pub has_annotations: bool,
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
    pub deck_mode: DeckMode,
    pub annotate_open: bool,
    pub capture_show_cursor: bool,
    pub delay: DelayPopoverState,
    pub record: RecordPopoverState,
    pub record_countdown_remaining: Option<u8>,
    pub scroll_countdown_remaining: Option<u8>,
}

impl ToolbarState {
    /// Whether cursor capture is enabled for the active `CaptureDeck` mode.
    pub fn active_cursor_enabled(&self) -> bool {
        match self.deck_mode {
            DeckMode::Photo | DeckMode::Scroll => self.capture_show_cursor,
            DeckMode::Record => self.record.show_cursor,
        }
    }

    /// Whether the compact Delay Timer Popover should currently be rendered.
    pub fn show_delay_popover(&self, mode: ToolbarMode) -> bool {
        mode == ToolbarMode::Overlay && !self.live_mode && self.delay.open
    }

    /// Whether the compact Record Settings Popover should currently be rendered.
    pub fn show_record_popover(&self, mode: ToolbarMode) -> bool {
        mode == ToolbarMode::Overlay
            && !self.live_mode
            && self.deck_mode == DeckMode::Record
            && self.record.open
            && !self.delay.open
    }
    /// Whether the unified `AnnotationPalette` card should be shown for `mode`.
    pub fn show_palette(&self, mode: ToolbarMode) -> bool {
        match mode {
            ToolbarMode::Overlay => {
                !self.live_mode && self.deck_mode == DeckMode::Photo && self.annotate_open
            }
            ToolbarMode::Standalone | ToolbarMode::Pin | ToolbarMode::Record => true,
        }
    }

    /// Effective tool driving the attached attributes row (selected item takes priority).
    pub fn effective_tool(&self) -> Option<AnnotationTool> {
        self.selected_item_tool.or(self.active_tool)
    }

    /// Show the attached attributes row inside `AnnotationPalette` when a drawing tool is active
    /// or an annotation item is selected.
    pub fn show_attributes(&self) -> bool {
        !self.live_mode
            && self.deck_mode == DeckMode::Photo
            && self.annotate_open
            && matches!(self.effective_tool(), Some(t) if t != AnnotationTool::Select)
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

    /// Show the font selector pill in the attached attributes row (for `Text`).
    pub fn has_font_control(&self) -> bool {
        self.effective_tool() == Some(AnnotationTool::Text)
    }

    /// Whether `CaptureDeck` is currently displaying inline Record settings.
    pub fn show_record_controls(&self) -> bool {
        !self.live_mode && self.deck_mode == DeckMode::Record
    }

    /// Whether the searchable font picker popover should currently be rendered.
    pub fn show_font_picker(&self) -> bool {
        !self.live_mode
            && self.deck_mode == DeckMode::Photo
            && self.annotate_open
            && self.font_picker_open
            && self.has_font_control()
            && !self.delay.open
    }

    /// Whether the collapsible HSV color picker popover should currently be rendered.
    pub fn show_color_picker(&self) -> bool {
        !self.live_mode
            && self.deck_mode == DeckMode::Photo
            && self.annotate_open
            && self.color_picker_open
            && self.has_color_control()
            && !self.show_font_picker()
            && !self.delay.open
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
const MAIN_PAD_Y: f32 = 5.0;
const TOOLS_ROW_H: f32 = 38.0;
const ATTR_DIVIDER_H: f32 = 1.0;
const FULL_PALETTE_H: f32 = TOOLS_ROW_H + ATTR_DIVIDER_H + ATTR_H;
const GRIP_W: f32 = 18.0;
const GRIP_GAP: f32 = 2.0;
const TOOL_SIZE: f32 = 28.0;
const TOOL_GAP: f32 = 2.0;
const SEP_W: f32 = 9.0;
const ACT_GAP: f32 = 5.0;

const BTN_PIN_W: f32 = 58.0;
const BTN_SAVE_W: f32 = 58.0;
const BTN_COPY_W: f32 = 64.0;
const BTN_CANCEL_W: f32 = 28.0;
const BTN_CLEAR_W: f32 = 28.0;
const BTN_DONE_W: f32 = 58.0;

const POPOVER_GAP_Y: f32 = 8.0;
const ATTR_PAD_X: f32 = 10.0;
const ATTR_H: f32 = 34.0;
const COLOR_SLOT_SIZE: f32 = 24.0;
const LINK_BTN_SIZE: f32 = 20.0;
const COLOR_SLOT_GAP: f32 = 4.0;
const PICKER_BTN_SIZE: f32 = 22.0;
const FONT_BTN_W: f32 = 116.0;
const LOUPE_SHAPE_W: f32 = 40.0;
const LOUPE_BADGE_W: f32 = 48.0;
const PILL_H: f32 = 22.0;

const SLIDER_TRACK_STD: f32 = 84.0;
const SLIDER_TRACK_COMFORT: f32 = 100.0;
const SLIDER_TRACK_WIDE: f32 = 122.0;
const SLIDER_TRACK_LOUPE: f32 = 96.0;
const SLIDER_VAL_W: f32 = 32.0;
const SLIDER_HIT_H: f32 = 26.0;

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

/// Ordered list of the 9 live-video-compatible vector tools shown in [`ToolbarMode::Record`].
///
/// Omits [`AnnotationTool::Mosaic`] and [`AnnotationTool::Loupe`], which require static base
/// pixel sampling.
pub const RECORD_TOOLBAR_TOOLS: [(AnnotationTool, IconKind); 9] = [
    (AnnotationTool::Select, IconKind::Select),
    (AnnotationTool::Rect, IconKind::Rect),
    (AnnotationTool::Ellipse, IconKind::Ellipse),
    (AnnotationTool::Line, IconKind::Line),
    (AnnotationTool::Arrow, IconKind::Arrow),
    (AnnotationTool::Freehand, IconKind::Pen),
    (AnnotationTool::Highlighter, IconKind::Highlighter),
    (AnnotationTool::StepBadge, IconKind::StepBadge),
    (AnnotationTool::Text, IconKind::Text),
];

/// Return the ordered tool slice displayed in the main capsule for `mode`.
pub const fn toolbar_tools_for_mode(mode: ToolbarMode) -> &'static [(AnnotationTool, IconKind)] {
    match mode {
        ToolbarMode::Record => &RECORD_TOOLBAR_TOOLS,
        ToolbarMode::Overlay | ToolbarMode::Standalone | ToolbarMode::Pin => &TOOLBAR_TOOLS,
    }
}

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

/// Computed logical geometry for `CaptureDeck`, unified `AnnotationPalette` (tools row +
/// optional attached attributes row), HSV color picker popover, and searchable font picker.
#[derive(Debug, Clone)]
pub struct ToolbarLayout {
    /// Unified `AnnotationPalette` card bounding rect `(x, y, w, h)` when visible.
    pub palette_rect: Option<(f32, f32, f32, f32)>,
    /// Top tools row rect `(x, y, w, h)` inside `AnnotationPalette` (or `deck_rect` when palette
    /// is hidden in `Overlay` mode).
    pub main_rect: (f32, f32, f32, f32),
    /// Attached attributes row rect `(x, y, w, h)` inside the unified `AnnotationPalette` card.
    pub attr_rect: Option<(f32, f32, f32, f32)>,
    /// Single-row `CaptureDeck` card bounding rect `(x, y, w, h)` (`Overlay` mode only).
    pub deck_rect: Option<(f32, f32, f32, f32)>,
    /// Compact Delay Timer Popover bounding rect `(x, y, w, h)` when open.
    pub delay_popover_rect: Option<(f32, f32, f32, f32)>,
    /// Compact Record Settings Popover bounding rect `(x, y, w, h)` when open.
    pub record_popover_rect: Option<(f32, f32, f32, f32)>,
    pub picker_rect: Option<(f32, f32, f32, f32)>,
    pub font_picker_rect: Option<(f32, f32, f32, f32)>,
    mode: ToolbarMode,
    live_mode: bool,
    deck_mode: DeckMode,
    has_annotations: bool,
    record_audio_supported: bool,
    delay_secs: u8,
    selection_size: Option<(u32, u32)>,
    main_seps: [f32; 2],
    attr_seps: Vec<f32>,
    sliders: Vec<SnapSlider>,
    sv_rect: Option<(f32, f32, f32, f32)>,
    hue_rect: Option<(f32, f32, f32, f32)>,
    font_search_rect: Option<(f32, f32, f32, f32)>,
    font_list_rect: Option<(f32, f32, f32, f32)>,
    items: Vec<HitItem>,
}

fn build_tools_row_items(
    tools_row: (f32, f32, f32, f32),
    mode: ToolbarMode,
    items: &mut Vec<HitItem>,
) -> [f32; 2] {
    let (row_x, row_y, row_w, _) = tools_row;
    let (content_w, _) = ToolbarLayout::tools_row_size(mode);
    let offset_x = ((row_w - content_w) * 0.5).max(0.0);

    let mut cx = row_x + offset_x + MAIN_PAD;
    let cy = row_y + MAIN_PAD_Y;

    if mode != ToolbarMode::Record {
        items.push(HitItem {
            hit: ToolbarHit::DragHandle,
            x: cx,
            y: cy,
            w: GRIP_W,
            h: TOOL_SIZE,
        });
        cx += GRIP_W + GRIP_GAP;
    }

    let tools = toolbar_tools_for_mode(mode);
    for (i, &(tool, _)) in tools.iter().enumerate() {
        items.push(HitItem {
            hit: ToolbarHit::Tool(tool),
            x: cx,
            y: cy,
            w: TOOL_SIZE,
            h: TOOL_SIZE,
        });
        cx += TOOL_SIZE;
        if i + 1 < tools.len() {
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

    let actions: &[(ToolbarAction, f32)] = match mode {
        ToolbarMode::Overlay | ToolbarMode::Record => &[(ToolbarAction::ClearAll, BTN_CLEAR_W)],
        ToolbarMode::Standalone => &[
            (ToolbarAction::Pin, BTN_PIN_W),
            (ToolbarAction::Save, BTN_SAVE_W),
            (ToolbarAction::Copy, BTN_COPY_W),
            (ToolbarAction::Cancel, BTN_CANCEL_W),
        ],
        ToolbarMode::Pin => &[
            (ToolbarAction::Save, BTN_SAVE_W),
            (ToolbarAction::Copy, BTN_COPY_W),
            (ToolbarAction::Done, BTN_DONE_W),
        ],
    };

    for &(act, w) in actions {
        items.push(HitItem {
            hit: ToolbarHit::Action(act),
            x: cx,
            y: cy,
            w,
            h: TOOL_SIZE,
        });
        cx += w + ACT_GAP;
    }

    [sep1, sep2]
}
