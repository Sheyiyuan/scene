//! SkyPath Apple Modern Dark visual rendering engine built on `tiny-skia`.
//!
//! Provides exact palette constants matching `skypath-ui/src/style.css`, crisp fractional-scale
//! vector UI primitives, high-performance RGBA8 image blitting (bilinear / nearest / flip /
//! alpha / rounded-corner clip), `wl_shm::Format::Argb8888` pixel conversion, and the 8x pixel
//! magnifier card.

mod blit;
mod primitives;
#[cfg(test)]
mod tests;

use tiny_skia::Paint;

pub use blit::{
    blit_rgba_scaled, blit_rgba_scaled_rounded, copy_pixmap_to_shm_argb8888, draw_magnifier_card,
};
pub use primitives::{
    draw_capsule, draw_close_badge, draw_color_swatch, draw_dashed_rounded_rect, draw_icon,
    draw_pill_button, draw_selection_border_only, draw_selection_chrome, draw_soft_shadow,
    draw_tool_button, rounded_rect_path,
};

// ── SkyPath Apple Modern Dark Palette ────────────────────────────────────────

/// Floating capsule / floating card dark translucent surface (`rgba(28, 28, 31, 0.90)`).
pub const CAPSULE_BG: (u8, u8, u8, u8) = (28, 28, 31, 230);
/// Active / hovered capsule dark translucent surface (`rgba(30, 30, 34, 0.94)`).
pub const CAPSULE_BG_ACTIVE: (u8, u8, u8, u8) = (30, 30, 34, 240);
/// Subtle 1px capsule hairline border (`rgba(255, 255, 255, 0.14)`).
pub const CAPSULE_BORDER: (u8, u8, u8, u8) = (255, 255, 255, 36);
/// Active capsule hairline border (`rgba(255, 255, 255, 0.24)`).
pub const CAPSULE_BORDER_ACTIVE: (u8, u8, u8, u8) = (255, 255, 255, 61);
/// Top 1px specular glass highlight rim (`rgba(255, 255, 255, 0.11)`).
pub const CAPSULE_SPECULAR_TOP: (u8, u8, u8, u8) = (255, 255, 255, 28);

/// Scene fluorescent lime accent (`#c8f526`).
pub const ACCENT_LIME: (u8, u8, u8, u8) = (200, 245, 38, 255);
/// Primary theme accent alias (`ACCENT_LIME`).
pub const ACCENT: (u8, u8, u8, u8) = ACCENT_LIME;
/// High-contrast dark charcoal foreground (`#14161a`) for icons/text on solid `ACCENT_LIME`.
pub const ON_ACCENT: (u8, u8, u8, u8) = (20, 22, 26, 255);
/// Apple System Green (`#30d158`).
pub const STATUS_GREEN: (u8, u8, u8, u8) = (48, 209, 88, 255);
/// Apple System Yellow (`#ffd60a`).
pub const STATUS_YELLOW: (u8, u8, u8, u8) = (255, 214, 10, 255);
/// Apple System Red (`#ff453a`).
pub const STATUS_RED: (u8, u8, u8, u8) = (255, 69, 58, 255);

/// Screen capture dim mask outside the active selection (`rgba(0, 0, 0, 0.46)`).
pub const DIM_OVERLAY: (u8, u8, u8, u8) = (0, 0, 0, 118);

/// Primary crisp light text (`#f8fafc`).
pub const TEXT_PRIMARY: (u8, u8, u8, u8) = (248, 250, 252, 255);
/// Secondary muted slate text (`#94a3b8`).
pub const TEXT_SECONDARY: (u8, u8, u8, u8) = (148, 163, 184, 255);

/// Standard logical width of [`draw_magnifier_card`].
pub const MAGNIFIER_CARD_W: f32 = 148.0;
/// Standard logical height of [`draw_magnifier_card`].
pub const MAGNIFIER_CARD_H: f32 = 168.0;

/// Official Lucide vector icon set used across toolbar pills, context menus, and pin controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconKind {
    Pin,
    Save,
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
}

impl IconKind {
    /// Complete list of all [`IconKind`] variants (used for verification and contact-sheet tests).
    pub const ALL: &'static [Self] = &[
        Self::Pin,
        Self::Save,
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
pub(super) fn safe_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.01 {
        scale
    } else {
        1.0
    }
}
