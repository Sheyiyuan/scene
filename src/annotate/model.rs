//! Data model definitions, palette constants, and geometry variants for annotations.

use serde::{Deserialize, Serialize};

use super::style::AnnotationStyle;

/// Maximum number of undo/redo snapshots retained by [`super::AnnotationDoc`].
pub const MAX_UNDO_STEPS: usize = 64;
/// Maximum number of recently used font families persisted in `style.json`.
pub const MAX_RECENT_FONTS: usize = 6;

/// Default annotation ink color (vivid red `#ef4444`).
pub const DEFAULT_COLOR: [u8; 4] = [239, 68, 68, 255];
/// Legacy Scene red (`#ff453a`).
pub const COLOR_RED: [u8; 4] = [255, 69, 58, 255];
/// Warm amber (`#f5b82e`).
pub const COLOR_AMBER: [u8; 4] = [245, 184, 46, 255];
/// Scene fluorescent lime (`#c8f526`).
pub const COLOR_LIME: [u8; 4] = [200, 245, 38, 255];
/// Vivid sky cyan (`#38bdf8`).
pub const COLOR_CYAN: [u8; 4] = [56, 189, 248, 255];
/// Soft ivory white (`#f4f3ec`).
pub const COLOR_IVORY: [u8; 4] = [244, 243, 236, 255];

/// Curated 5-color annotation palette.
pub const PALETTE: [[u8; 4]; 5] = [
    DEFAULT_COLOR,
    COLOR_AMBER,
    COLOR_LIME,
    COLOR_CYAN,
    COLOR_IVORY,
];

/// Extended 9-color quick preset swatches for the HSV color picker popover.
pub const PICKER_PRESETS: [[u8; 4]; 9] = [
    DEFAULT_COLOR,
    [255, 149, 0, 255], // Orange
    COLOR_AMBER,
    COLOR_LIME,
    COLOR_CYAN,
    [59, 130, 246, 255], // Blue
    [168, 85, 247, 255], // Purple
    COLOR_IVORY,
    [24, 26, 32, 255], // Deep charcoal
];

/// Default interior fill color for shapes (vivid red `#ef4444`, alpha = 0 means no fill).
pub const DEFAULT_FILL_COLOR: [u8; 4] = [DEFAULT_COLOR[0], DEFAULT_COLOR[1], DEFAULT_COLOR[2], 0];
/// Default unlinked interior fill RGB (vivid red `#ef4444`).
pub const DEFAULT_UNLINKED_FILL_RGB: [u8; 3] =
    [DEFAULT_COLOR[0], DEFAULT_COLOR[1], DEFAULT_COLOR[2]];

/// Minimum allowed sampled source half-width / half-height for [`AnnotationKind::Loupe`] (logical px).
pub const LOUPE_SRC_MIN_HALF: f32 = 6.0;
/// Maximum allowed sampled source half-width / half-height for [`AnnotationKind::Loupe`] (logical px).
pub const LOUPE_SRC_MAX_HALF: f32 = 1500.0;
/// Maximum rendered viewport half-width / half-height for [`AnnotationKind::Loupe`] (logical px).
pub const LOUPE_VIEW_MAX_HALF: f32 = 2400.0;

/// Minimum magnification factor for [`AnnotationKind::Loupe`].
pub const LOUPE_ZOOM_MIN: f32 = 1.2;
/// Maximum magnification factor for [`AnnotationKind::Loupe`].
pub const LOUPE_ZOOM_MAX: f32 = 6.0;

/// Magnetic snap magnification levels for [`AnnotationKind::Loupe`].
pub const LOUPE_ZOOM_PRESETS: [f32; 5] = [1.5, 2.0, 2.5, 3.0, 4.0];

/// Distance threshold (in logical pixels) beyond which a [`AnnotationKind::Loupe`]
/// automatically switches from in-place mode to callout mode.
pub const LOUPE_CALLOUT_THRESHOLD: f32 = 8.0;

/// Lens geometry variant for [`AnnotationKind::Loupe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum LoupeShape {
    /// Free-aspect ellipse (or circle when constrained with `Shift`).
    #[default]
    #[serde(alias = "Circle")]
    Ellipse,
    /// Free-aspect rounded rectangle (or square when constrained with `Shift`).
    RoundedRect,
}

/// Active interactive annotation tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AnnotationTool {
    Select,
    Rect,
    Ellipse,
    Line,
    Arrow,
    Freehand,
    Highlighter,
    StepBadge,
    Mosaic,
    Loupe,
    Text,
}

/// Three-tier stroke width and typography size preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StrokePreset {
    Small,
    Medium,
    Large,
}

impl StrokePreset {
    /// Logical stroke width for this preset (`S = 2.0`, `M = 3.5`, `L = 6.0`).
    #[inline]
    pub const fn stroke_width(self) -> f32 {
        match self {
            Self::Small => 2.0,
            Self::Medium => 3.5,
            Self::Large => 6.0,
        }
    }

    /// Logical font size for this preset (`S = 15.0`, `M = 20.0`, `L = 28.0`).
    #[inline]
    pub const fn font_size(self) -> f32 {
        match self {
            Self::Small => 15.0,
            Self::Medium => 20.0,
            Self::Large => 28.0,
        }
    }

    /// Infer the closest preset for an arbitrary logical stroke width.
    #[inline]
    pub fn from_stroke_width(width: f32) -> Self {
        if width <= 2.75 {
            Self::Small
        } else if width <= 4.75 {
            Self::Medium
        } else {
            Self::Large
        }
    }
}

/// Distinguishes which handle of a [`AnnotationKind::Loupe`] is targeted during hit-testing or drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LoupePart {
    /// The magnified viewport lens (dragging pulls an in-place loupe into callout mode).
    View,
    /// The sampled source region ring/box (dragging shifts what area is being magnified).
    Source,
    /// Bottom-right resize handle (dragging scales `src_rx` / `src_ry` while tracking cursor 1:1).
    ResizeHandle,
}

/// Single vector annotation item stored inside [`super::AnnotationDoc`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: u64,
    pub style: AnnotationStyle,
    pub kind: AnnotationKind,
}

/// Geometry variants for non-destructive annotations in base-image logical coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AnnotationKind {
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Ellipse {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
    },
    Line {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    Arrow {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    Freehand {
        points: Vec<(f32, f32)>,
    },
    Highlighter {
        points: Vec<(f32, f32)>,
    },
    StepBadge {
        cx: f32,
        cy: f32,
        number: u32,
    },
    Mosaic {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        block_size: u32,
    },
    Loupe {
        #[serde(default)]
        shape: LoupeShape,
        src_cx: f32,
        src_cy: f32,
        /// Selected source region half-width (`6.0..=1500.0` logical px).
        src_rx: f32,
        /// Selected source region half-height (`6.0..=1500.0` logical px; equals `src_rx` for `Circle`).
        src_ry: f32,
        view_cx: f32,
        view_cy: f32,
        zoom: f32,
    },
    Text {
        x: f32,
        y: f32,
        content: String,
        #[serde(default)]
        font_family: Option<String>,
    },
}

impl AnnotationKind {
    /// Construct an in-place elliptical [`AnnotationKind::Loupe`] centered at `(cx, cy)` with source radius `src_radius`.
    pub fn loupe_in_place(cx: f32, cy: f32, src_radius: f32, zoom: f32) -> Self {
        Self::loupe_in_place_shaped(LoupeShape::Ellipse, cx, cy, src_radius, src_radius, zoom)
    }

    /// Construct an in-place [`AnnotationKind::Loupe`] with explicit shape and sampled source half-extents.
    pub fn loupe_in_place_shaped(
        shape: LoupeShape,
        cx: f32,
        cy: f32,
        src_rx: f32,
        src_ry: f32,
        zoom: f32,
    ) -> Self {
        let rx = src_rx.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
        let ry = src_ry.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
        let z = sanitize_loupe_zoom(zoom);
        Self::Loupe {
            shape,
            src_cx: cx,
            src_cy: cy,
            src_rx: rx,
            src_ry: ry,
            view_cx: cx,
            view_cy: cy,
            zoom: z,
        }
    }
}

#[inline]
pub(crate) fn sanitize_loupe_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(LOUPE_ZOOM_MIN, LOUPE_ZOOM_MAX)
    } else {
        2.5
    }
}

#[inline]
pub(crate) fn normalize_opt_font(raw: Option<String>) -> Option<String> {
    raw.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else if trimmed.len() == s.len() {
            Some(s)
        } else {
            Some(trimmed.to_owned())
        }
    })
}
