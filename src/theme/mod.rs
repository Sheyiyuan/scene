//! Flat-minimal dual Dark/Light visual rendering engine built on `tiny-skia`.
//!
//! Provides exact Dark and Light [`UiPalette`] tokens with restrained white/charcoal accent,
//! thread-safe process-wide theme switching, crisp fractional-scale vector UI primitives,
//! high-performance RGBA8 image blitting (bilinear / nearest / flip / alpha / rounded-corner clip),
//! `wl_shm::Format::Argb8888` pixel conversion, and the 8x pixel magnifier card.

mod anim;
mod blit;
mod primitives;
#[cfg(test)]
mod tests;

use std::sync::atomic::{AtomicU8, Ordering};

use tiny_skia::Paint;

pub use anim::{
    ANIM_SHADOW_MARGIN, MENU_ANIM_DURATION, MENU_SLIDE_PX, ScalarAnim, SlideFadeAnim,
    draw_clipped_fade_region, draw_slide_fade_layer,
};

pub use blit::{
    blit_rgba_scaled, blit_rgba_scaled_rounded, copy_pixmap_to_shm_argb8888, draw_magnifier_card,
};
pub use primitives::{
    draw_capsule, draw_close_badge, draw_color_swatch, draw_dashed_rounded_rect, draw_icon,
    draw_pill_button, draw_selection_border_only, draw_selection_chrome, draw_soft_shadow,
    draw_tool_button, rounded_rect_path,
};

// ── Geometry & Layout Tokens ─────────────────────────────────────────────────

/// Flat-minimal corner radius for floating panels, popovers, and cards (logical px).
pub const PANEL_RADIUS: f32 = 10.0;
/// Flat-minimal corner radius for buttons, inputs, and compact controls (logical px).
pub const CONTROL_RADIUS: f32 = 6.0;

/// Screen capture dim mask outside the active selection (`rgba(0, 0, 0, 0.46)`).
pub const DIM_OVERLAY: (u8, u8, u8, u8) = (0, 0, 0, 118);

/// Standard logical width of [`draw_magnifier_card`].
pub const MAGNIFIER_CARD_W: f32 = 148.0;
/// Standard logical height of [`draw_magnifier_card`].
pub const MAGNIFIER_CARD_H: f32 = 168.0;

// ── Dual Dark / Light UiPalette ──────────────────────────────────────────────

/// Active UI theme mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
}

impl ThemeMode {
    #[inline]
    const fn to_u8(self) -> u8 {
        match self {
            Self::Dark => 0,
            Self::Light => 1,
        }
    }

    #[inline]
    const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::Light,
            _ => Self::Dark,
        }
    }

    /// Return the static [`UiPalette`] for this theme mode.
    #[inline]
    pub fn palette(self) -> &'static UiPalette {
        match self {
            Self::Dark => &DARK_PALETTE,
            Self::Light => &LIGHT_PALETTE,
        }
    }
}

/// Semantic RGBA8 color palette for all Scene floating UI surfaces, controls, and chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UiPalette {
    pub surface_bg: [u8; 4],
    pub surface_inner: [u8; 4],
    pub surface_hover: [u8; 4],
    pub surface_active: [u8; 4],
    pub border_subtle: [u8; 4],
    pub border_strong: [u8; 4],
    pub sep: [u8; 4],
    pub accent: [u8; 4],
    pub on_accent: [u8; 4],
    pub text_primary: [u8; 4],
    pub text_secondary: [u8; 4],
    pub text_muted: [u8; 4],
    pub record_coral: [u8; 4],
    pub record_coral_hover: [u8; 4],
    pub record_amber: [u8; 4],
    pub status_red: [u8; 4],
    pub shadow_color: [u8; 4],
    pub selection_stroke: [u8; 4],
    pub selection_outer: [u8; 4],
    pub handle_fill: [u8; 4],
    pub handle_stroke: [u8; 4],

    // Helper semantic tokens derived for crisp WCAG contrast in both Dark and Light modes.
    pub specular_top: [u8; 4],
    pub accent_hover: [u8; 4],
    pub icon_default: [u8; 4],
    pub icon_disabled: [u8; 4],
    pub slider_track: [u8; 4],
    pub slider_fill: [u8; 4],
    pub slider_tick_active: [u8; 4],
    pub slider_tick_inactive: [u8; 4],
    pub badge_bg: [u8; 4],
    pub badge_text: [u8; 4],
    pub tooltip_bg: [u8; 4],
    pub input_bg: [u8; 4],
    pub scrollbar_thumb: [u8; 4],
    pub danger_hover_bg: [u8; 4],
    pub danger_hover_fg: [u8; 4],
    pub magnifier_oob_a: [u8; 4],
    pub magnifier_oob_b: [u8; 4],
    pub magnifier_grid: [u8; 4],
    pub checker_light: [u8; 4],
    pub checker_dark: [u8; 4],
}

impl UiPalette {
    /// Restrained Apple-minimal Dark palette with crisp white accent.
    pub const fn dark() -> Self {
        Self {
            surface_bg: [22, 23, 27, 242],
            surface_inner: [255, 255, 255, 14],
            surface_hover: [255, 255, 255, 26],
            surface_active: [255, 255, 255, 41],
            border_subtle: [255, 255, 255, 28],
            border_strong: [255, 255, 255, 61],
            sep: [255, 255, 255, 26],
            accent: [248, 250, 252, 255],
            on_accent: [17, 19, 24, 255],
            text_primary: [248, 250, 252, 255],
            text_secondary: [148, 163, 184, 255],
            text_muted: [100, 116, 139, 255],
            record_coral: [244, 63, 94, 255],
            record_coral_hover: [251, 90, 118, 255],
            record_amber: [245, 158, 11, 255],
            status_red: [255, 69, 58, 255],
            shadow_color: [0, 0, 0, 128],
            selection_stroke: [248, 250, 252, 255],
            selection_outer: [17, 19, 24, 184],
            handle_fill: [248, 250, 252, 255],
            handle_stroke: [17, 19, 24, 224],

            specular_top: [255, 255, 255, 24],
            accent_hover: [226, 232, 240, 255],
            icon_default: [226, 232, 240, 235],
            icon_disabled: [248, 250, 252, 72],
            slider_track: [255, 255, 255, 32],
            slider_fill: [248, 250, 252, 230],
            slider_tick_active: [17, 19, 24, 180],
            slider_tick_inactive: [255, 255, 255, 92],
            badge_bg: [255, 255, 255, 20],
            badge_text: [203, 213, 225, 255],
            tooltip_bg: [22, 23, 27, 246],
            input_bg: [12, 13, 17, 224],
            scrollbar_thumb: [255, 255, 255, 88],
            danger_hover_bg: [255, 69, 58, 228],
            danger_hover_fg: [255, 255, 255, 255],
            magnifier_oob_a: [20, 20, 24, 255],
            magnifier_oob_b: [28, 28, 34, 255],
            magnifier_grid: [255, 255, 255, 22],
            checker_light: [96, 96, 100, 255],
            checker_dark: [54, 54, 58, 255],
        }
    }

    /// Restrained Apple-minimal Light palette with crisp charcoal accent.
    pub const fn light() -> Self {
        Self {
            surface_bg: [255, 255, 255, 244],
            surface_inner: [15, 23, 42, 13],
            surface_hover: [15, 23, 42, 23],
            surface_active: [15, 23, 42, 34],
            border_subtle: [15, 23, 42, 28],
            border_strong: [15, 23, 42, 56],
            sep: [15, 23, 42, 24],
            accent: [17, 19, 24, 255],
            on_accent: [255, 255, 255, 255],
            text_primary: [15, 23, 42, 255],
            text_secondary: [100, 116, 139, 255],
            text_muted: [148, 163, 184, 255],
            record_coral: [225, 29, 72, 255],
            record_coral_hover: [244, 63, 94, 255],
            record_amber: [217, 119, 6, 255],
            status_red: [220, 38, 38, 255],
            shadow_color: [15, 23, 42, 46],
            selection_stroke: [248, 250, 252, 255],
            selection_outer: [17, 19, 24, 184],
            handle_fill: [248, 250, 252, 255],
            handle_stroke: [17, 19, 24, 224],

            specular_top: [255, 255, 255, 210],
            accent_hover: [38, 43, 54, 255],
            icon_default: [51, 65, 85, 235],
            icon_disabled: [15, 23, 42, 68],
            slider_track: [15, 23, 42, 28],
            slider_fill: [17, 19, 24, 224],
            slider_tick_active: [255, 255, 255, 200],
            slider_tick_inactive: [15, 23, 42, 76],
            badge_bg: [15, 23, 42, 16],
            badge_text: [51, 65, 85, 255],
            tooltip_bg: [255, 255, 255, 248],
            input_bg: [15, 23, 42, 14],
            scrollbar_thumb: [15, 23, 42, 76],
            danger_hover_bg: [220, 38, 38, 232],
            danger_hover_fg: [255, 255, 255, 255],
            magnifier_oob_a: [226, 232, 240, 255],
            magnifier_oob_b: [241, 245, 249, 255],
            magnifier_grid: [15, 23, 42, 22],
            checker_light: [226, 232, 240, 255],
            checker_dark: [196, 204, 214, 255],
        }
    }
}

static ACTIVE_THEME: AtomicU8 = AtomicU8::new(0);
static DARK_PALETTE: UiPalette = UiPalette::dark();
static LIGHT_PALETTE: UiPalette = UiPalette::light();

#[cfg(test)]
pub(crate) static TEST_THEME_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

/// Set the active process-wide [`ThemeMode`].
#[inline]
pub fn set_theme_mode(mode: ThemeMode) {
    ACTIVE_THEME.store(mode.to_u8(), Ordering::Relaxed);
}

/// Read the active process-wide [`ThemeMode`] (defaults to [`ThemeMode::Dark`]).
#[inline]
pub fn theme_mode() -> ThemeMode {
    ThemeMode::from_u8(ACTIVE_THEME.load(Ordering::Relaxed))
}

/// Return the [`UiPalette`] for the currently active [`ThemeMode`].
#[inline]
pub fn palette() -> &'static UiPalette {
    theme_mode().palette()
}

/// Convert an `[r, g, b, a]` palette token to a `(u8, u8, u8, u8)` tuple.
#[inline]
pub const fn rgba_tuple(c: [u8; 4]) -> (u8, u8, u8, u8) {
    (c[0], c[1], c[2], c[3])
}

/// Convert an `[r, g, b, _]` palette token to a `(u8, u8, u8, u8)` tuple with overridden alpha.
#[inline]
pub const fn rgba_with_alpha(c: [u8; 4], alpha: u8) -> (u8, u8, u8, u8) {
    (c[0], c[1], c[2], alpha)
}

/// Official Lucide vector icon set used across toolbar pills, context menus, and pin controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconKind {
    Pin,
    Save,
    FolderDown,
    Trash,
    CopyCheck,
    Copy,
    Cancel,
    Close,
    Ghost,
    FlipH,
    ResetZoom,
    Delay,
    Select,
    Rect,
    Ellipse,
    Line,
    Arrow,
    Pen,
    Highlighter,
    StepBadge,
    Mosaic,
    Loupe,
    Text,
    Undo,
    Redo,
    Annotate,
    Link,
    Unlink,
    Eyedropper,
    Collapse,
    Expand,
    ScrollCapture,
    Ocr,
    QrCode,
    Record,
    ChevronDown,
    Search,
    GripVertical,
    Play,
    Pause,
    StopRecord,
    VolumeOn,
    VolumeOff,
    MicOn,
    MicOff,
    CursorToggle,
    Camera,
    Scroll,
}

impl IconKind {
    /// Complete list of all [`IconKind`] variants (used for verification and contact-sheet tests).
    pub const ALL: &'static [Self] = &[
        Self::Pin,
        Self::Save,
        Self::FolderDown,
        Self::Trash,
        Self::CopyCheck,
        Self::Copy,
        Self::Cancel,
        Self::Close,
        Self::Ghost,
        Self::FlipH,
        Self::ResetZoom,
        Self::Delay,
        Self::Select,
        Self::Rect,
        Self::Ellipse,
        Self::Line,
        Self::Arrow,
        Self::Pen,
        Self::Highlighter,
        Self::StepBadge,
        Self::Mosaic,
        Self::Loupe,
        Self::Text,
        Self::Undo,
        Self::Redo,
        Self::Annotate,
        Self::Link,
        Self::Unlink,
        Self::Eyedropper,
        Self::Collapse,
        Self::Expand,
        Self::ScrollCapture,
        Self::Ocr,
        Self::QrCode,
        Self::Record,
        Self::ChevronDown,
        Self::Search,
        Self::GripVertical,
        Self::Play,
        Self::Pause,
        Self::StopRecord,
        Self::VolumeOn,
        Self::VolumeOff,
        Self::MicOn,
        Self::MicOff,
        Self::CursorToggle,
        Self::Camera,
        Self::Scroll,
    ];
}

#[inline]
pub(super) fn aa_paint(rgba: (u8, u8, u8, u8)) -> Paint<'static> {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
    paint
}

#[inline]
pub(super) fn aa_paint4(rgba: [u8; 4]) -> Paint<'static> {
    aa_paint((rgba[0], rgba[1], rgba[2], rgba[3]))
}

#[inline]
pub(super) fn safe_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.01 {
        scale
    } else {
        1.0
    }
}
