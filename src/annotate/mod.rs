//! Non-destructive vector annotation document model (`AnnotationDoc`).
//!
//! All geometry coordinates are stored in base-image logical coordinates
//! (`0.0..base_logical_w`, `0.0..base_logical_h`), enabling lossless scaling during
//! interactive pin-window zoom and full physical-resolution export.

pub mod render;

pub use render::{
    PreviewViewport, render_doc_on_pixmap, render_doc_on_pixmap_opt_base, render_onto_rgba,
};

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

/// Maximum number of undo/redo snapshots retained by [`AnnotationDoc`].
pub const MAX_UNDO_STEPS: usize = 64;
/// Maximum number of recently used font families persisted in `style.json`.
pub const MAX_RECENT_FONTS: usize = 6;

/// Scene red (`#ff453a`), default annotation ink color.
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
pub const PALETTE: [[u8; 4]; 5] = [COLOR_RED, COLOR_AMBER, COLOR_LIME, COLOR_CYAN, COLOR_IVORY];

/// Extended 9-color quick preset swatches for the HSV color picker popover.
pub const PICKER_PRESETS: [[u8; 4]; 9] = [
    COLOR_RED,
    [255, 149, 0, 255], // Orange
    COLOR_AMBER,
    COLOR_LIME,
    COLOR_CYAN,
    [59, 130, 246, 255], // Blue
    [168, 85, 247, 255], // Purple
    COLOR_IVORY,
    [24, 26, 32, 255], // Deep charcoal
];

/// Default interior fill color for shapes (Scene lime RGB, alpha = 0 means no fill).
pub const DEFAULT_FILL_COLOR: [u8; 4] = [COLOR_LIME[0], COLOR_LIME[1], COLOR_LIME[2], 0];
/// Default unlinked interior fill RGB (Scene lime `#c8f526`).
pub const DEFAULT_UNLINKED_FILL_RGB: [u8; 3] = [COLOR_LIME[0], COLOR_LIME[1], COLOR_LIME[2]];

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

#[inline]
const fn default_fill_color() -> [u8; 4] {
    DEFAULT_FILL_COLOR
}

#[inline]
const fn default_link_fill_color() -> bool {
    true
}

#[inline]
const fn default_unlinked_fill_rgb() -> [u8; 3] {
    DEFAULT_UNLINKED_FILL_RGB
}

#[inline]
const fn default_loupe_show_badge() -> bool {
    true
}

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

/// Visual style attached to each [`Annotation`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationStyle {
    /// Straight-alpha RGBA8 stroke / primary ink color (`color[3]` controls stroke/ink opacity).
    pub color: [u8; 4],
    /// Independent straight-alpha RGBA8 interior fill color (`fill_color[3]` controls fill opacity).
    #[serde(default = "default_fill_color")]
    pub fill_color: [u8; 4],
    /// When `true` (default), fill RGB stays synchronized with stroke RGB; opacity stays independent.
    #[serde(default = "default_link_fill_color")]
    pub link_fill_color: bool,
    /// Preserved independent fill RGB restored whenever [`Self::link_fill_color`] is toggled off.
    #[serde(default = "default_unlinked_fill_rgb")]
    pub unlinked_fill_rgb: [u8; 3],
    /// Logical stroke width (`0.0..=24.0`; `0.0` allows borderless filled shapes).
    pub stroke_width: f32,
    /// Logical text/badge font size (`12.0..=48.0`).
    pub font_size: f32,
    /// Optional explicit font family for [`AnnotationKind::Text`] (`None` = "默认字体").
    #[serde(default)]
    pub font_family: Option<String>,
    /// Logical pixel block size for [`AnnotationKind::Mosaic`] (`4..=32`).
    pub mosaic_block: u32,
    /// Magnification factor for [`AnnotationKind::Loupe`] (`1.2..=6.0`).
    pub loupe_zoom: f32,
    /// Lens shape for [`AnnotationKind::Loupe`].
    #[serde(default)]
    pub loupe_shape: LoupeShape,
    /// Whether to display the magnification pill badge at the bottom rim of [`AnnotationKind::Loupe`].
    #[serde(default = "default_loupe_show_badge")]
    pub loupe_show_badge: bool,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: COLOR_LIME,
            fill_color: DEFAULT_FILL_COLOR,
            link_fill_color: true,
            unlinked_fill_rgb: DEFAULT_UNLINKED_FILL_RGB,
            stroke_width: StrokePreset::Medium.stroke_width(),
            font_size: StrokePreset::Medium.font_size(),
            font_family: None,
            mosaic_block: 12,
            loupe_zoom: 2.5,
            loupe_shape: LoupeShape::Ellipse,
            loupe_show_badge: true,
        }
    }
}

impl AnnotationStyle {
    /// Effective straight RGBA8 interior fill color respecting [`Self::link_fill_color`].
    #[inline]
    pub const fn effective_fill_color(&self) -> [u8; 4] {
        if self.link_fill_color {
            [
                self.color[0],
                self.color[1],
                self.color[2],
                self.fill_color[3],
            ]
        } else {
            self.fill_color
        }
    }

    /// Update stroke/primary RGB while preserving stroke opacity.
    ///
    /// When [`Self::link_fill_color`] is `true`, keeps `fill_color[0..3]` synchronized without
    /// altering `fill_color[3]`.
    pub fn set_stroke_rgb(&mut self, r: u8, g: u8, b: u8) {
        self.color[0] = r;
        self.color[1] = g;
        self.color[2] = b;
        if self.link_fill_color {
            self.fill_color[0] = r;
            self.fill_color[1] = g;
            self.fill_color[2] = b;
        }
    }

    /// Update independent fill RGB while preserving fill opacity.
    ///
    /// Automatically unlinks fill color from stroke color and records `[r, g, b]` in
    /// [`Self::unlinked_fill_rgb`].
    pub fn set_fill_rgb(&mut self, r: u8, g: u8, b: u8) {
        self.link_fill_color = false;
        self.unlinked_fill_rgb = [r, g, b];
        self.fill_color[0] = r;
        self.fill_color[1] = g;
        self.fill_color[2] = b;
    }

    /// Toggle [`Self::link_fill_color`] losslessly without altering stroke or fill opacity.
    pub fn toggle_link_fill_color(&mut self) {
        if self.link_fill_color {
            self.fill_color[0] = self.unlinked_fill_rgb[0];
            self.fill_color[1] = self.unlinked_fill_rgb[1];
            self.fill_color[2] = self.unlinked_fill_rgb[2];
            self.link_fill_color = false;
        } else {
            self.unlinked_fill_rgb = [self.fill_color[0], self.fill_color[1], self.fill_color[2]];
            self.fill_color[0] = self.color[0];
            self.fill_color[1] = self.color[1];
            self.fill_color[2] = self.color[2];
            self.link_fill_color = true;
        }
    }

    /// Update stroke/primary alpha independently (`0..=255`).
    #[inline]
    pub fn set_stroke_alpha(&mut self, alpha: u8) {
        self.color[3] = alpha;
    }

    /// Update interior fill alpha independently (`0..=255`).
    #[inline]
    pub fn set_fill_alpha(&mut self, alpha: u8) {
        self.fill_color[3] = alpha;
    }

    /// Apply a [`StrokePreset`] to both `stroke_width` and `font_size`.
    pub fn apply_preset(&mut self, preset: StrokePreset) {
        self.stroke_width = preset.stroke_width();
        self.font_size = preset.font_size();
    }

    /// Return a copy with the specified [`StrokePreset`] applied.
    pub fn with_preset(mut self, preset: StrokePreset) -> Self {
        self.apply_preset(preset);
        self
    }

    /// Return a copy with the specified straight RGBA8 stroke/primary color.
    pub fn with_color(mut self, color: [u8; 4]) -> Self {
        self.color = color;
        if self.link_fill_color {
            self.fill_color[0] = color[0];
            self.fill_color[1] = color[1];
            self.fill_color[2] = color[2];
        }
        self
    }

    /// Return a copy with an explicit independent RGBA8 interior fill color.
    pub fn with_fill_color(mut self, fill_color: [u8; 4]) -> Self {
        self.link_fill_color = false;
        self.unlinked_fill_rgb = [fill_color[0], fill_color[1], fill_color[2]];
        self.fill_color = fill_color;
        self
    }

    /// Update the optional annotation font family, normalizing empty/whitespace values to `None`.
    pub fn set_font_family(&mut self, font_family: Option<String>) {
        self.font_family = normalize_opt_font(font_family);
    }

    /// Return a copy with the specified optional annotation font family.
    pub fn with_font_family(mut self, font_family: Option<String>) -> Self {
        self.set_font_family(font_family);
        self
    }

    /// Clamp numeric fields to valid interactive ranges (used after loading persisted JSON).
    pub fn sanitized(mut self) -> Self {
        self.stroke_width = if self.stroke_width.is_finite() {
            self.stroke_width.clamp(0.0, 24.0)
        } else {
            StrokePreset::Medium.stroke_width()
        };
        self.font_size = if self.font_size.is_finite() {
            self.font_size.clamp(12.0, 48.0)
        } else {
            StrokePreset::Medium.font_size()
        };
        self.font_family = normalize_opt_font(self.font_family);
        self.mosaic_block = self.mosaic_block.clamp(4, 32);
        self.loupe_zoom = sanitize_loupe_zoom(self.loupe_zoom);
        if self.link_fill_color {
            self.fill_color[0] = self.color[0];
            self.fill_color[1] = self.color[1];
            self.fill_color[2] = self.color[2];
        }
        self
    }

    /// Return a copy with the specified clamped stroke width (`0.0..=24.0`).
    pub fn with_stroke_width(mut self, width: f32) -> Self {
        self.stroke_width = if width.is_finite() {
            width.clamp(0.0, 24.0)
        } else {
            StrokePreset::Medium.stroke_width()
        };
        self
    }

    /// Return a copy with the specified clamped font size (`12.0..=48.0`).
    pub fn with_font_size(mut self, size: f32) -> Self {
        self.font_size = if size.is_finite() {
            size.clamp(12.0, 48.0)
        } else {
            StrokePreset::Medium.font_size()
        };
        self
    }

    /// Return a copy with the specified clamped mosaic block size (`4..=32`).
    pub fn with_mosaic_block(mut self, block: u32) -> Self {
        self.mosaic_block = block.clamp(4, 32);
        self
    }

    /// Return a copy with the specified clamped loupe magnification factor (`1.2..=6.0`).
    pub fn with_loupe_zoom(mut self, zoom: f32) -> Self {
        self.loupe_zoom = sanitize_loupe_zoom(zoom);
        self
    }

    /// Return a copy with the specified [`LoupeShape`].
    pub fn with_loupe_shape(mut self, shape: LoupeShape) -> Self {
        self.loupe_shape = shape;
        self
    }

    /// Return a copy with [`Self::loupe_show_badge`] set to `show`.
    pub fn with_loupe_show_badge(mut self, show: bool) -> Self {
        self.loupe_show_badge = show;
        self
    }

    /// Cycle through preset zoom levels and return the new zoom.
    pub fn cycle_loupe_zoom(&mut self) -> f32 {
        let next = if self.loupe_zoom < 1.8 {
            2.5
        } else if self.loupe_zoom < 3.5 {
            4.0
        } else {
            1.5
        };
        self.loupe_zoom = next;
        next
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

/// Single vector annotation item stored inside [`AnnotationDoc`].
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

/// Compute the rendered lens viewport half-extents `(view_rx, view_ry)` from sampled source extents and zoom.
#[inline]
pub fn loupe_view_radii(src_rx: f32, src_ry: f32, zoom: f32) -> (f32, f32) {
    let z = sanitize_loupe_zoom(zoom);
    let sx = src_rx.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
    let sy = src_ry.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
    (
        (sx * z).min(LOUPE_VIEW_MAX_HALF),
        (sy * z).min(LOUPE_VIEW_MAX_HALF),
    )
}

/// Compute the logical `(x, y)` center of the bottom-right resize handle for a [`AnnotationKind::Loupe`].
#[inline]
pub fn loupe_resize_handle_pos(
    view_cx: f32,
    view_cy: f32,
    view_rx: f32,
    view_ry: f32,
    shape: LoupeShape,
) -> (f32, f32) {
    let rx = view_rx.clamp(4.0, LOUPE_VIEW_MAX_HALF);
    let ry = view_ry.clamp(4.0, LOUPE_VIEW_MAX_HALF);
    match shape {
        LoupeShape::Ellipse => (
            view_cx + rx * std::f32::consts::FRAC_1_SQRT_2,
            view_cy + ry * std::f32::consts::FRAC_1_SQRT_2,
        ),
        LoupeShape::RoundedRect => (view_cx + rx, view_cy + ry),
    }
}

/// Return whether a loupe's viewport is displaced enough from its source center to render as a callout.
#[inline]
pub fn is_loupe_callout(src_cx: f32, src_cy: f32, view_cx: f32, view_cy: f32) -> bool {
    (view_cx - src_cx).hypot(view_cy - src_cy) > LOUPE_CALLOUT_THRESHOLD
}

/// Normalize a possibly negative-extent rectangle into `(x, y, w, h)` with `w >= 0`, `h >= 0`.
#[inline]
pub fn normalize_rect(x: f32, y: f32, w: f32, h: f32) -> (f32, f32, f32, f32) {
    let (nx, nw) = if w < 0.0 { (x + w, -w) } else { (x, w) };
    let (ny, nh) = if h < 0.0 { (y + h, -h) } else { (y, h) };
    (nx, ny, nw, nh)
}

/// Compute the logical radius of a [`AnnotationKind::StepBadge`] from its style.
#[inline]
pub fn step_badge_radius(style: &AnnotationStyle) -> f32 {
    (style.font_size * 0.72).clamp(12.0, 22.0)
}

/// Compute the logical stroke width of a [`AnnotationKind::Highlighter`] from its style.
#[inline]
pub fn highlighter_stroke_width(style: &AnnotationStyle) -> f32 {
    (style.stroke_width * 4.2).max(12.0)
}

/// Estimate the logical bounding box `(x, y, w, h)` of a multi-line [`AnnotationKind::Text`] item.
pub fn estimate_text_bounds(x: f32, y: f32, content: &str, font_size: f32) -> (f32, f32, f32, f32) {
    let size = font_size.max(8.0);
    let line_height = (size * 1.35).max(size + 2.0);
    let mut line_count = 0usize;
    let mut max_w = 0.0_f32;

    for line in content.split('\n') {
        line_count += 1;
        let mut line_w = 0.0_f32;
        for ch in line.chars() {
            if ch.is_ascii() {
                line_w += size * 0.60;
            } else {
                line_w += size * 1.02;
            }
        }
        max_w = max_w.max(line_w);
    }

    let lines = line_count.max(1) as f32;
    let w = max_w.max(size * 1.5);
    let h = lines * line_height;
    (x, y, w, h)
}

#[inline]
fn sanitize_loupe_zoom(zoom: f32) -> f32 {
    if zoom.is_finite() {
        zoom.clamp(LOUPE_ZOOM_MIN, LOUPE_ZOOM_MAX)
    } else {
        2.5
    }
}

#[inline]
fn normalize_opt_font(raw: Option<String>) -> Option<String> {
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

/// Insert `family` at the front of `recent` (case-insensitive deduplication, capped at [`MAX_RECENT_FONTS`]).
pub fn record_recent_font(recent: &mut Vec<String>, family: &str) {
    let trimmed = family.trim();
    if trimmed.is_empty() {
        return;
    }
    recent.retain(|item| !item.eq_ignore_ascii_case(trimmed));
    recent.insert(0, trimmed.to_owned());
    if recent.len() > MAX_RECENT_FONTS {
        recent.truncate(MAX_RECENT_FONTS);
    }
}

/// Persisted annotation style and MRU font family list stored in `style.json`.
///
/// Uses `#[serde(flatten)]` on `style` for full backward compatibility with legacy `style.json`
/// files that only stored [`AnnotationStyle`] fields at the top level.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PersistedStyle {
    #[serde(flatten)]
    pub style: AnnotationStyle,
    #[serde(default)]
    pub recent_fonts: Vec<String>,
}

impl PersistedStyle {
    /// Sanitize both `style` and `recent_fonts` (trimming, deduplicating, and capping at [`MAX_RECENT_FONTS`]).
    pub fn sanitized(mut self) -> Self {
        self.style = self.style.sanitized();
        let mut deduped = Vec::with_capacity(self.recent_fonts.len().min(MAX_RECENT_FONTS));
        for raw in self.recent_fonts {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !deduped
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
            {
                deduped.push(trimmed.to_owned());
                if deduped.len() >= MAX_RECENT_FONTS {
                    break;
                }
            }
        }
        self.recent_fonts = deduped;
        self
    }
}

/// Default persistence path for the user's most recent [`PersistedStyle`]:
/// `${XDG_STATE_HOME:-$HOME/.local/state}/scene/style.json`.
pub fn default_style_path() -> PathBuf {
    if let Some(state_dir) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(state_dir).join("scene").join("style.json");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".local/state/scene/style.json");
    }
    PathBuf::from(".local/state/scene/style.json")
}

/// Load a persisted [`PersistedStyle`] from `path`, falling back to [`PersistedStyle::default`]
/// if the file does not exist or cannot be parsed.
pub fn load_persisted_style(path: &Path) -> PersistedStyle {
    let Ok(raw) = fs::read_to_string(path) else {
        return PersistedStyle::default();
    };
    serde_json::from_str::<PersistedStyle>(&raw)
        .map(PersistedStyle::sanitized)
        .unwrap_or_default()
}

/// Atomically persist `persisted` as JSON to `path` (creating parent directories as needed).
pub fn save_persisted_style(path: &Path, persisted: &PersistedStyle) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json =
        serde_json::to_string_pretty(&persisted.clone().sanitized()).map_err(io::Error::other)?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("style.json");
    let tmp = path.with_file_name(format!(".{file_name}.tmp.{}", std::process::id()));
    fs::write(&tmp, json.as_bytes())?;
    fs::rename(&tmp, path)?;
    Ok(())
}

/// Ordered collection of non-destructive vector annotations with bounded Undo/Redo history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnnotationDoc {
    items: Vec<Annotation>,
    #[serde(skip)]
    undo_stack: Vec<Vec<Annotation>>,
    #[serde(skip)]
    redo_stack: Vec<Vec<Annotation>>,
    next_id: u64,
    next_step: u32,
}

impl Default for AnnotationDoc {
    fn default() -> Self {
        Self::new()
    }
}

impl AnnotationDoc {
    /// Create an empty annotation document.
    pub fn new() -> Self {
        Self {
            items: Vec::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            next_id: 1,
            next_step: 1,
        }
    }

    /// Return `true` when there are no annotations in this document.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Return the number of annotations in this document.
    #[inline]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Borrow all annotations in bottom-to-top render order.
    #[inline]
    pub fn items(&self) -> &[Annotation] {
        &self.items
    }

    /// Borrow a single annotation by index.
    #[inline]
    pub fn get(&self, idx: usize) -> Option<&Annotation> {
        self.items.get(idx)
    }

    /// Mutably borrow a single annotation by index.
    #[inline]
    pub fn get_mut(&mut self, idx: usize) -> Option<&mut Annotation> {
        self.items.get_mut(idx)
    }

    /// Record the current item list onto the undo stack and clear the redo stack.
    ///
    /// Call this once at the start of a multi-event drag so the entire drag collapses into
    /// a single undo step.
    pub fn push_snapshot(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            let excess = self.undo_stack.len() + 1 - MAX_UNDO_STEPS;
            self.undo_stack.drain(0..excess);
        }
        self.undo_stack.push(self.items.clone());
        self.redo_stack.clear();
    }

    /// Append a new annotation, pushing an undo snapshot first and returning its index.
    pub fn add(&mut self, style: AnnotationStyle, kind: AnnotationKind) -> usize {
        self.push_snapshot();
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        self.items.push(Annotation { id, style, kind });
        self.recompute_next_step();
        self.items.len() - 1
    }

    /// Return the next sequential number to assign to a newly created [`AnnotationKind::StepBadge`].
    #[inline]
    pub fn next_step_number(&self) -> u32 {
        self.next_step.max(1)
    }

    /// Remove the annotation at `idx`, pushing an undo snapshot first.
    ///
    /// Returns `false` if `idx` is out of bounds.
    pub fn remove(&mut self, idx: usize) -> bool {
        if idx >= self.items.len() {
            return false;
        }
        self.push_snapshot();
        self.items.remove(idx);
        self.recompute_next_step();
        true
    }

    /// Translate the annotation at `idx` by `(dx, dy)` in logical coordinates.
    ///
    /// Does **not** push an undo snapshot automatically; callers should call [`Self::push_snapshot`]
    /// once when a drag begins.
    pub fn translate(&mut self, idx: usize, dx: f32, dy: f32, loupe_part: Option<LoupePart>) {
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        let Some(item) = self.items.get_mut(idx) else {
            return;
        };
        match &mut item.kind {
            AnnotationKind::Rect { x, y, .. }
            | AnnotationKind::Ellipse { x, y, .. }
            | AnnotationKind::Mosaic { x, y, .. }
            | AnnotationKind::Text { x, y, .. } => {
                *x += dx;
                *y += dy;
            }
            AnnotationKind::Line { x0, y0, x1, y1 } | AnnotationKind::Arrow { x0, y0, x1, y1 } => {
                *x0 += dx;
                *y0 += dy;
                *x1 += dx;
                *y1 += dy;
            }
            AnnotationKind::Freehand { points } | AnnotationKind::Highlighter { points } => {
                for (px, py) in points {
                    *px += dx;
                    *py += dy;
                }
            }
            AnnotationKind::StepBadge { cx, cy, .. } => {
                *cx += dx;
                *cy += dy;
            }
            AnnotationKind::Loupe {
                src_cx,
                src_cy,
                view_cx,
                view_cy,
                ..
            } => match loupe_part {
                Some(LoupePart::View) => {
                    *view_cx += dx;
                    *view_cy += dy;
                }
                Some(LoupePart::Source) => {
                    *src_cx += dx;
                    *src_cy += dy;
                }
                Some(LoupePart::ResizeHandle) => {}
                None => {
                    *src_cx += dx;
                    *src_cy += dy;
                    *view_cx += dx;
                    *view_cy += dy;
                }
            },
        }
    }

    /// Resize a [`AnnotationKind::Loupe`] at `idx` interactively from its bottom-right handle.
    ///
    /// Maps the cursor offset from the lens center divided by `zoom` directly into `(src_rx, src_ry)`
    /// so the handle tracks the pointer 1:1. Both [`LoupeShape::Ellipse`] and [`LoupeShape::RoundedRect`]
    /// support independent aspect ratios by default and lock to a circle/square when `constrain_square` is `true`.
    ///
    /// Does **not** push an undo snapshot automatically; callers should call [`Self::push_snapshot`]
    /// once when the resize drag begins.
    pub fn resize_loupe(
        &mut self,
        idx: usize,
        cursor_x: f32,
        cursor_y: f32,
        constrain_square: bool,
    ) {
        if !cursor_x.is_finite() || !cursor_y.is_finite() {
            return;
        }
        let Some(Annotation {
            kind:
                AnnotationKind::Loupe {
                    shape,
                    src_rx,
                    src_ry,
                    view_cx,
                    view_cy,
                    zoom,
                    ..
                },
            ..
        }) = self.items.get_mut(idx)
        else {
            return;
        };
        let z = sanitize_loupe_zoom(*zoom);
        let max_src = (LOUPE_VIEW_MAX_HALF / z).min(LOUPE_SRC_MAX_HALF);
        let dx = (cursor_x - *view_cx).abs();
        let dy = (cursor_y - *view_cy).abs();
        match *shape {
            LoupeShape::Ellipse => {
                if constrain_square {
                    let r = (dx.hypot(dy) / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
                    *src_rx = r;
                    *src_ry = r;
                } else {
                    *src_rx =
                        (dx * std::f32::consts::SQRT_2 / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
                    *src_ry =
                        (dy * std::f32::consts::SQRT_2 / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
                }
            }
            LoupeShape::RoundedRect => {
                let sx = (dx / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
                let sy = (dy / z).clamp(LOUPE_SRC_MIN_HALF, max_src);
                if constrain_square {
                    let s = sx.max(sy);
                    *src_rx = s;
                    *src_ry = s;
                } else {
                    *src_rx = sx;
                    *src_ry = sy;
                }
            }
        }
    }

    /// Replace the string content of a [`AnnotationKind::Text`] annotation at `idx`.
    ///
    /// Pushes an undo snapshot if the content actually changed.
    pub fn update_text(&mut self, idx: usize, content: String) {
        let changed = matches!(
            self.items.get(idx).map(|a| &a.kind),
            Some(AnnotationKind::Text { content: old, .. }) if *old != content
        );
        if !changed {
            return;
        }
        self.push_snapshot();
        if let Some(Annotation {
            kind: AnnotationKind::Text { content: dst, .. },
            ..
        }) = self.items.get_mut(idx)
        {
            *dst = content;
        }
    }

    /// Update the style of the annotation at `idx`, syncing dependent fields such as
    /// `Mosaic::block_size` and `Loupe::zoom` / `Loupe::shape`.
    ///
    /// Pushes an undo snapshot if the style changed.
    pub fn set_item_style(&mut self, idx: usize, style: AnnotationStyle) {
        self.set_item_style_with_snapshot(idx, style, true);
    }

    /// Update the style of the annotation at `idx`, optionally pushing an undo snapshot.
    ///
    /// Pass `push_snapshot = false` during continuous slider or HSV picker drags after pushing
    /// one snapshot at drag start so the entire drag collapses into a single undo step.
    pub fn set_item_style_with_snapshot(
        &mut self,
        idx: usize,
        style: AnnotationStyle,
        push_snapshot: bool,
    ) {
        let Some(existing) = self.items.get(idx) else {
            return;
        };
        if existing.style == style {
            return;
        }
        if push_snapshot {
            self.push_snapshot();
        }
        if let Some(item) = self.items.get_mut(idx) {
            item.style = style.sanitized();
            match &mut item.kind {
                AnnotationKind::Mosaic { block_size, .. } => {
                    *block_size = item.style.mosaic_block.clamp(4, 32);
                }
                AnnotationKind::Loupe { shape, zoom, .. } => {
                    *zoom = sanitize_loupe_zoom(item.style.loupe_zoom);
                    *shape = item.style.loupe_shape;
                }
                AnnotationKind::Text { font_family, .. } => {
                    *font_family = item.style.font_family.clone();
                }
                _ => {}
            }
        }
    }

    /// Undo the most recent change, returning `true` if state was restored.
    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        if self.redo_stack.len() >= MAX_UNDO_STEPS {
            self.redo_stack.remove(0);
        }
        let current = std::mem::replace(&mut self.items, prev);
        self.redo_stack.push(current);
        self.recompute_next_step();
        true
    }

    /// Redo the most recently undone change, returning `true` if state was restored.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        if self.undo_stack.len() >= MAX_UNDO_STEPS {
            self.undo_stack.remove(0);
        }
        let current = std::mem::replace(&mut self.items, next);
        self.undo_stack.push(current);
        self.recompute_next_step();
        true
    }

    /// Return `true` if at least one undo step is available.
    #[inline]
    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    /// Return `true` if at least one redo step is available.
    #[inline]
    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    /// Hit-test annotations in reverse (topmost-first) order at base-image logical point `(px, py)`.
    ///
    /// For [`AnnotationKind::Loupe`], returns `Some(LoupePart::View)` or `Some(LoupePart::Source)`.
    /// In in-place mode (`!is_loupe_callout`), hitting the lens returns `Some(LoupePart::View)`
    /// so dragging immediately pulls the lens outward into callout mode.
    pub fn hit_test(&self, px: f32, py: f32, tolerance: f32) -> Option<(usize, Option<LoupePart>)> {
        if !px.is_finite() || !py.is_finite() {
            return None;
        }
        let tol = if tolerance.is_finite() {
            tolerance.max(2.0)
        } else {
            6.0
        };

        for (idx, item) in self.items.iter().enumerate().rev() {
            if let Some(part) = hit_test_annotation(item, px, py, tol) {
                return Some((idx, part));
            }
        }
        None
    }

    /// Compute the logical axis-aligned bounding box `(x, y, w, h)` of annotation `idx`.
    pub fn bounding_box(&self, idx: usize) -> Option<(f32, f32, f32, f32)> {
        let item = self.items.get(idx)?;
        annotation_bounding_box(item)
    }

    /// Serialize this document to JSON (excluding transient undo/redo stacks).
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }

    /// Deserialize a document from JSON, reconciling `next_id`, `next_step`, and text `font_family`.
    pub fn from_json(s: &str) -> Result<Self, serde_json::Error> {
        let mut doc: Self = serde_json::from_str(s)?;
        for item in &mut doc.items {
            item.style = item.style.clone().sanitized();
            if let AnnotationKind::Text { font_family, .. } = &mut item.kind {
                let normalized = normalize_opt_font(font_family.take())
                    .or_else(|| item.style.font_family.clone());
                *font_family = normalized.clone();
                item.style.font_family = normalized;
            }
        }
        let max_id = doc.items.iter().map(|a| a.id).max().unwrap_or(0);
        if doc.next_id <= max_id {
            doc.next_id = max_id.saturating_add(1).max(1);
        }
        doc.recompute_next_step();
        Ok(doc)
    }

    fn recompute_next_step(&mut self) {
        self.next_step = self
            .items
            .iter()
            .filter_map(|a| match a.kind {
                AnnotationKind::StepBadge { number, .. } => Some(number),
                _ => None,
            })
            .max()
            .map_or(1, |m| m.saturating_add(1));
    }
}

/// Compute the logical bounding box `(x, y, w, h)` for any single [`Annotation`].
pub(crate) fn annotation_bounding_box(item: &Annotation) -> Option<(f32, f32, f32, f32)> {
    match &item.kind {
        AnnotationKind::Rect { x, y, w, h }
        | AnnotationKind::Ellipse { x, y, w, h }
        | AnnotationKind::Mosaic { x, y, w, h, .. } => {
            let (nx, ny, nw, nh) = normalize_rect(*x, *y, *w, *h);
            Some((nx, ny, nw.max(1.0), nh.max(1.0)))
        }
        AnnotationKind::Line { x0, y0, x1, y1 } | AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            let min_x = x0.min(*x1);
            let min_y = y0.min(*y1);
            let max_x = x0.max(*x1);
            let max_y = y0.max(*y1);
            Some((
                min_x,
                min_y,
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            ))
        }
        AnnotationKind::Freehand { points } | AnnotationKind::Highlighter { points } => {
            let &(first_x, first_y) = points.first()?;
            let mut min_x = first_x;
            let mut max_x = first_x;
            let mut min_y = first_y;
            let mut max_y = first_y;
            for &(px, py) in &points[1..] {
                min_x = min_x.min(px);
                max_x = max_x.max(px);
                min_y = min_y.min(py);
                max_y = max_y.max(py);
            }
            Some((
                min_x,
                min_y,
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            ))
        }
        AnnotationKind::StepBadge { cx, cy, .. } => {
            let r = step_badge_radius(&item.style);
            Some((cx - r, cy - r, r * 2.0, r * 2.0))
        }
        AnnotationKind::Loupe {
            src_cx,
            src_cy,
            src_rx,
            src_ry,
            view_cx,
            view_cy,
            zoom,
            ..
        } => {
            let sx = src_rx.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
            let sy = src_ry.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
            let (vx, vy) = loupe_view_radii(sx, sy, *zoom);
            let mut min_x = view_cx - vx;
            let mut max_x = view_cx + vx;
            let mut min_y = view_cy - vy;
            let mut max_y = view_cy + vy;
            if is_loupe_callout(*src_cx, *src_cy, *view_cx, *view_cy) {
                min_x = min_x.min(src_cx - sx);
                max_x = max_x.max(src_cx + sx);
                min_y = min_y.min(src_cy - sy);
                max_y = max_y.max(src_cy + sy);
            }
            Some((
                min_x,
                min_y,
                (max_x - min_x).max(1.0),
                (max_y - min_y).max(1.0),
            ))
        }
        AnnotationKind::Text { x, y, content, .. } => {
            Some(estimate_text_bounds(*x, *y, content, item.style.font_size))
        }
    }
}

fn hit_test_annotation(item: &Annotation, px: f32, py: f32, tol: f32) -> Option<Option<LoupePart>> {
    let half_stroke = item.style.stroke_width.max(1.0) * 0.5;
    match &item.kind {
        AnnotationKind::Rect { x, y, w, h } => {
            let (rx, ry, rw, rh) = normalize_rect(*x, *y, *w, *h);
            let pad = tol + half_stroke;
            if item.style.fill_color[3] > 0 || (rw <= pad * 2.0 && rh <= pad * 2.0) {
                let inside =
                    px >= rx - pad && px <= rx + rw + pad && py >= ry - pad && py <= ry + rh + pad;
                return inside.then_some(None);
            }
            let d_top = dist_point_to_segment(px, py, rx, ry, rx + rw, ry);
            let d_bottom = dist_point_to_segment(px, py, rx, ry + rh, rx + rw, ry + rh);
            let d_left = dist_point_to_segment(px, py, rx, ry, rx, ry + rh);
            let d_right = dist_point_to_segment(px, py, rx + rw, ry, rx + rw, ry + rh);
            let min_d = d_top.min(d_bottom).min(d_left).min(d_right);
            (min_d <= pad).then_some(None)
        }
        AnnotationKind::Ellipse { x, y, w, h } => {
            let (ex, ey, ew, eh) = normalize_rect(*x, *y, *w, *h);
            let pad = tol + half_stroke;
            let cx = ex + ew * 0.5;
            let cy = ey + eh * 0.5;
            let rx = ew * 0.5;
            let ry = eh * 0.5;
            if rx < 1.0 && ry < 1.0 {
                return ((px - cx).hypot(py - cy) <= pad).then_some(None);
            }
            let ox = (px - cx) / (rx + pad).max(1.0);
            let oy = (py - cy) / (ry + pad).max(1.0);
            let inside_outer = ox * ox + oy * oy <= 1.0;
            if !inside_outer {
                return None;
            }
            if item.style.fill_color[3] > 0 {
                return Some(None);
            }
            if rx > pad && ry > pad {
                let ix = (px - cx) / (rx - pad);
                let iy = (py - cy) / (ry - pad);
                let outside_inner = ix * ix + iy * iy >= 1.0;
                outside_inner.then_some(None)
            } else {
                Some(None)
            }
        }
        AnnotationKind::Line { x0, y0, x1, y1 } => {
            let d = dist_point_to_segment(px, py, *x0, *y0, *x1, *y1);
            (d <= tol + half_stroke).then_some(None)
        }
        AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            let d = dist_point_to_segment(px, py, *x0, *y0, *x1, *y1);
            (d <= tol + half_stroke + 3.0).then_some(None)
        }
        AnnotationKind::Freehand { points } => {
            hit_test_polyline(points, px, py, tol + half_stroke).then_some(None)
        }
        AnnotationKind::Highlighter { points } => {
            let half_w = highlighter_stroke_width(&item.style) * 0.5;
            hit_test_polyline(points, px, py, tol + half_w).then_some(None)
        }
        AnnotationKind::StepBadge { cx, cy, .. } => {
            let r = step_badge_radius(&item.style);
            ((px - *cx).hypot(py - *cy) <= r + tol).then_some(None)
        }
        AnnotationKind::Mosaic { x, y, w, h, .. } => {
            let (mx, my, mw, mh) = normalize_rect(*x, *y, *w, *h);
            let hit =
                px >= mx - tol && px <= mx + mw + tol && py >= my - tol && py <= my + mh + tol;
            hit.then_some(None)
        }
        AnnotationKind::Loupe {
            shape,
            src_cx,
            src_cy,
            src_rx,
            src_ry,
            view_cx,
            view_cy,
            zoom,
        } => {
            let sx = src_rx.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
            let sy = src_ry.clamp(LOUPE_SRC_MIN_HALF, LOUPE_SRC_MAX_HALF);
            let (vx, vy) = loupe_view_radii(sx, sy, *zoom);
            // 1. Prioritize the bottom-right resize handle so users can always grab it cleanly.
            let (hx, hy) = loupe_resize_handle_pos(*view_cx, *view_cy, vx, vy, *shape);
            if (px - hx).hypot(py - hy) <= tol + 6.0 {
                return Some(Some(LoupePart::ResizeHandle));
            }

            let hit_shape = |cx: f32, cy: f32, rx: f32, ry: f32, extra: f32| match shape {
                LoupeShape::Ellipse => {
                    let nx = (px - cx) / (rx + extra).max(1.0);
                    let ny = (py - cy) / (ry + extra).max(1.0);
                    nx * nx + ny * ny <= 1.0
                }
                LoupeShape::RoundedRect => {
                    (px - cx).abs() <= rx + extra && (py - cy).abs() <= ry + extra
                }
            };

            let callout = is_loupe_callout(*src_cx, *src_cy, *view_cx, *view_cy);
            if callout {
                if hit_shape(*src_cx, *src_cy, sx, sy, tol) {
                    return Some(Some(LoupePart::Source));
                }
                if hit_shape(*view_cx, *view_cy, vx, vy, tol) {
                    return Some(Some(LoupePart::View));
                }
                None
            } else if hit_shape(*view_cx, *view_cy, vx, vy, tol) {
                Some(Some(LoupePart::View))
            } else {
                None
            }
        }
        AnnotationKind::Text { x, y, content, .. } => {
            let (tx, ty, tw, th) = estimate_text_bounds(*x, *y, content, item.style.font_size);
            let hit =
                px >= tx - tol && px <= tx + tw + tol && py >= ty - tol && py <= ty + th + tol;
            hit.then_some(None)
        }
    }
}

fn hit_test_polyline(points: &[(f32, f32)], px: f32, py: f32, threshold: f32) -> bool {
    match points {
        [] => false,
        [(x, y)] => (px - *x).hypot(py - *y) <= threshold,
        _ => points.windows(2).any(|seg| {
            dist_point_to_segment(px, py, seg[0].0, seg[0].1, seg[1].0, seg[1].1) <= threshold
        }),
    }
}

#[inline]
fn dist_point_to_segment(px: f32, py: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= f32::EPSILON {
        return (px - x0).hypot(py - y0);
    }
    let t = (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0);
    let proj_x = x0 + t * dx;
    let proj_y = y0 + t * dy;
    (px - proj_x).hypot(py - proj_y)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_doc_all_nine() -> AnnotationDoc {
        let mut doc = AnnotationDoc::new();
        let style = AnnotationStyle::default();

        doc.add(
            style.clone(),
            AnnotationKind::Rect {
                x: 10.0,
                y: 10.0,
                w: 80.0,
                h: 50.0,
            },
        );
        doc.add(
            style.clone().with_color(COLOR_AMBER),
            AnnotationKind::Ellipse {
                x: 120.0,
                y: 10.0,
                w: 80.0,
                h: 60.0,
            },
        );
        doc.add(
            style.clone().with_color(COLOR_LIME),
            AnnotationKind::Arrow {
                x0: 220.0,
                y0: 20.0,
                x1: 300.0,
                y1: 70.0,
            },
        );
        doc.add(
            style.clone().with_color(COLOR_CYAN),
            AnnotationKind::Freehand {
                points: vec![(10.0, 100.0), (40.0, 120.0), (80.0, 105.0)],
            },
        );
        doc.add(
            style.clone().with_color(COLOR_AMBER),
            AnnotationKind::Highlighter {
                points: vec![(110.0, 110.0), (190.0, 110.0)],
            },
        );
        let n1 = doc.next_step_number();
        doc.add(
            style.clone().with_color(COLOR_RED),
            AnnotationKind::StepBadge {
                cx: 250.0,
                cy: 120.0,
                number: n1,
            },
        );
        doc.add(
            style.clone(),
            AnnotationKind::Mosaic {
                x: 10.0,
                y: 160.0,
                w: 60.0,
                h: 40.0,
                block_size: 12,
            },
        );
        doc.add(
            style.clone(),
            AnnotationKind::Loupe {
                shape: LoupeShape::Ellipse,
                src_cx: 130.0,
                src_cy: 190.0,
                src_rx: 16.0,
                src_ry: 16.0,
                view_cx: 230.0,
                view_cy: 210.0,
                zoom: 2.5,
            },
        );
        doc.add(
            style
                .with_color(COLOR_IVORY)
                .with_font_family(Some("MiSans".to_owned())),
            AnnotationKind::Text {
                x: 310.0,
                y: 180.0,
                content: "Hello\nScene".to_owned(),
                font_family: Some("MiSans".to_owned()),
            },
        );
        doc
    }

    #[test]
    fn crud_step_numbering_and_style_sync() {
        let mut doc = AnnotationDoc::new();
        assert!(doc.is_empty());
        assert_eq!(doc.next_step_number(), 1);

        let s = AnnotationStyle::default();
        let i0 = doc.add(
            s.clone(),
            AnnotationKind::StepBadge {
                cx: 20.0,
                cy: 20.0,
                number: doc.next_step_number(),
            },
        );
        assert_eq!(i0, 0);
        assert_eq!(doc.next_step_number(), 2);

        let i1 = doc.add(
            s.clone(),
            AnnotationKind::StepBadge {
                cx: 60.0,
                cy: 20.0,
                number: doc.next_step_number(),
            },
        );
        assert_eq!(i1, 1);
        assert_eq!(doc.next_step_number(), 3);

        // Removing the tail step badge lets numbering cleanly continue from 2.
        assert!(doc.remove(i1));
        assert_eq!(doc.next_step_number(), 2);
        assert!(!doc.remove(99));

        // Source-first Loupe: changing zoom preserves src_rx/src_ry while scaling view_radii.
        let i_loupe = doc.add(
            s.clone(),
            AnnotationKind::loupe_in_place(50.0, 50.0, 20.0, 2.5),
        );
        let updated_style = s
            .clone()
            .with_loupe_zoom(4.0)
            .with_loupe_shape(LoupeShape::RoundedRect)
            .with_preset(StrokePreset::Large);
        doc.set_item_style(i_loupe, updated_style.clone());
        match doc.get(i_loupe).unwrap().kind {
            AnnotationKind::Loupe {
                shape,
                zoom,
                src_rx,
                src_ry,
                ..
            } => {
                assert_eq!(shape, LoupeShape::RoundedRect);
                assert!((zoom - 4.0).abs() < 1e-4);
                // Source extent remains untouched when zoom increases!
                assert!((src_rx - 20.0).abs() < 1e-4);
                assert!((src_ry - 20.0).abs() < 1e-4);
                let (vx, vy) = loupe_view_radii(src_rx, src_ry, zoom);
                assert!((vx - 80.0).abs() < 1e-4);
                assert!((vy - 80.0).abs() < 1e-4);
            }
            _ => panic!("expected loupe"),
        }

        // Resize RoundedRect Loupe via cursor at (650, 450) -> view=(600, 400), src=(150, 100) at 4x.
        doc.resize_loupe(i_loupe, 650.0, 450.0, false);
        match doc.get(i_loupe).unwrap().kind {
            AnnotationKind::Loupe {
                src_rx,
                src_ry,
                zoom,
                ..
            } => {
                assert!((src_rx - 150.0).abs() < 1e-3);
                assert!((src_ry - 100.0).abs() < 1e-3);
                let (vx, vy) = loupe_view_radii(src_rx, src_ry, zoom);
                assert!((vx - 600.0).abs() < 1e-3);
                assert!((vy - 400.0).abs() < 1e-3);
            }
            _ => panic!("expected loupe"),
        }

        // Switching back to Ellipse preserves non-square (150, 100) aspect ratio!
        doc.set_item_style(i_loupe, updated_style.with_loupe_shape(LoupeShape::Ellipse));
        match doc.get(i_loupe).unwrap().kind {
            AnnotationKind::Loupe {
                shape,
                src_rx,
                src_ry,
                ..
            } => {
                assert_eq!(shape, LoupeShape::Ellipse);
                assert!((src_rx - 150.0).abs() < 1e-3);
                assert!((src_ry - 100.0).abs() < 1e-3);
            }
            _ => panic!("expected loupe"),
        }

        // Resizing Ellipse with Shift constrained locks src_rx == src_ry.
        doc.resize_loupe(i_loupe, 450.0, 250.0, true);
        match doc.get(i_loupe).unwrap().kind {
            AnnotationKind::Loupe { src_rx, src_ry, .. } => {
                assert!((src_rx - src_ry).abs() < 1e-3);
            }
            _ => panic!("expected loupe"),
        }

        let i_text = doc.add(
            s,
            AnnotationKind::Text {
                x: 10.0,
                y: 10.0,
                content: "old".into(),
                font_family: None,
            },
        );
        doc.update_text(i_text, "new".into());
        assert!(matches!(
            &doc.get(i_text).unwrap().kind,
            AnnotationKind::Text { content, .. } if content == "new"
        ));
    }

    #[test]
    fn undo_redo_stack_cap_and_redo_clearing() {
        let mut doc = AnnotationDoc::new();
        let style = AnnotationStyle::default();
        assert!(!doc.can_undo());
        assert!(!doc.can_redo());
        assert!(!doc.undo());
        assert!(!doc.redo());

        // Add more than MAX_UNDO_STEPS items and verify cap at 64.
        for n in 0..(MAX_UNDO_STEPS + 10) {
            doc.add(
                style.clone(),
                AnnotationKind::StepBadge {
                    cx: n as f32 * 5.0,
                    cy: 10.0,
                    number: doc.next_step_number(),
                },
            );
        }
        assert_eq!(doc.len(), MAX_UNDO_STEPS + 10);

        let mut undone = 0;
        while doc.undo() {
            undone += 1;
        }
        assert_eq!(undone, MAX_UNDO_STEPS);
        assert_eq!(doc.len(), 10);
        assert!(!doc.can_undo());
        assert!(doc.can_redo());

        assert!(doc.redo());
        assert_eq!(doc.len(), 11);

        // New edit clears redo stack.
        doc.add(
            style,
            AnnotationKind::Rect {
                x: 0.0,
                y: 0.0,
                w: 20.0,
                h: 20.0,
            },
        );
        assert!(!doc.can_redo());
        assert!(!doc.redo());
    }

    #[test]
    fn hit_test_covers_all_nine_kinds_and_loupe_parts() {
        let mut doc = sample_doc_all_nine();

        // 0: Rect edge hits, deep interior misses.
        assert_eq!(doc.hit_test(10.0, 35.0, 5.0), Some((0, None)));
        assert_eq!(doc.hit_test(50.0, 35.0, 5.0), None);

        // 1: Ellipse perimeter hits, center misses.
        assert_eq!(doc.hit_test(160.0, 10.0, 5.0), Some((1, None)));
        assert_eq!(doc.hit_test(160.0, 40.0, 5.0), None);

        // 2: Arrow shaft hits.
        assert_eq!(doc.hit_test(260.0, 45.0, 5.0), Some((2, None)));

        // 3: Freehand polyline hits.
        assert_eq!(doc.hit_test(40.0, 120.0, 5.0), Some((3, None)));

        // 4: Highlighter wide stroke hits.
        assert_eq!(doc.hit_test(150.0, 116.0, 4.0), Some((4, None)));

        // 5: StepBadge circle hits.
        assert_eq!(doc.hit_test(250.0, 120.0, 4.0), Some((5, None)));

        // 6: Mosaic solid rectangle hits inside.
        assert_eq!(doc.hit_test(40.0, 180.0, 4.0), Some((6, None)));

        // 7: Callout Loupe differentiates Source vs View handles.
        assert_eq!(
            doc.hit_test(130.0, 190.0, 4.0),
            Some((7, Some(LoupePart::Source)))
        );
        assert_eq!(
            doc.hit_test(230.0, 210.0, 4.0),
            Some((7, Some(LoupePart::View)))
        );

        // 8: Text bounding box hits.
        assert_eq!(doc.hit_test(325.0, 195.0, 4.0), Some((8, None)));

        // Independent LoupePart dragging: move View only, then Source only.
        doc.push_snapshot();
        doc.translate(7, 20.0, -10.0, Some(LoupePart::View));
        match doc.get(7).unwrap().kind {
            AnnotationKind::Loupe {
                src_cx,
                src_cy,
                view_cx,
                view_cy,
                ..
            } => {
                assert!((src_cx - 130.0).abs() < 1e-4);
                assert!((src_cy - 190.0).abs() < 1e-4);
                assert!((view_cx - 250.0).abs() < 1e-4);
                assert!((view_cy - 200.0).abs() < 1e-4);
            }
            _ => panic!("expected loupe"),
        }
        doc.translate(7, -15.0, 5.0, Some(LoupePart::Source));
        match doc.get(7).unwrap().kind {
            AnnotationKind::Loupe {
                src_cx,
                src_cy,
                view_cx,
                view_cy,
                ..
            } => {
                assert!((src_cx - 115.0).abs() < 1e-4);
                assert!((src_cy - 195.0).abs() < 1e-4);
                assert!((view_cx - 250.0).abs() < 1e-4);
                assert!((view_cy - 200.0).abs() < 1e-4);
            }
            _ => panic!("expected loupe"),
        }

        // In-place Loupe defaults to dragging View so pulling creates a callout.
        let in_place_idx = doc.add(
            AnnotationStyle::default(),
            AnnotationKind::loupe_in_place(400.0, 400.0, 36.0, 2.5),
        );
        assert_eq!(
            doc.hit_test(400.0, 400.0, 4.0),
            Some((in_place_idx, Some(LoupePart::View)))
        );
        doc.translate(in_place_idx, 60.0, 0.0, Some(LoupePart::View));
        match doc.get(in_place_idx).unwrap().kind {
            AnnotationKind::Loupe {
                src_cx,
                src_cy,
                view_cx,
                view_cy,
                ..
            } => {
                assert!(is_loupe_callout(src_cx, src_cy, view_cx, view_cy));
            }
            _ => panic!("expected loupe"),
        }
    }

    #[test]
    fn json_serialization_roundtrip_and_bounding_boxes() {
        let doc = sample_doc_all_nine();
        for idx in 0..doc.len() {
            let bbox = doc.bounding_box(idx).expect("every sample item has bbox");
            assert!(bbox.2 >= 1.0 && bbox.3 >= 1.0);
        }

        let json = doc.to_json().expect("serialize");
        let restored = AnnotationDoc::from_json(&json).expect("deserialize");
        assert_eq!(restored.items(), doc.items());
        assert_eq!(restored.next_step_number(), doc.next_step_number());
        assert!(!restored.can_undo());
        assert!(!restored.can_redo());
    }

    #[test]
    fn hit_test_prefers_topmost_and_drag_collapses_into_single_undo() {
        let mut doc = AnnotationDoc::new();
        let style = AnnotationStyle::default();
        let bottom = doc.add(
            style.clone(),
            AnnotationKind::Mosaic {
                x: 10.0,
                y: 10.0,
                w: 80.0,
                h: 80.0,
                block_size: 12,
            },
        );
        let top = doc.add(
            style,
            AnnotationKind::StepBadge {
                cx: 50.0,
                cy: 50.0,
                number: 1,
            },
        );
        assert_eq!(bottom, 0);
        assert_eq!(top, 1);

        // Overlapping point hits the topmost item first.
        assert_eq!(doc.hit_test(50.0, 50.0, 4.0), Some((top, None)));

        // Multiple incremental translates after one push_snapshot collapse into a single undo.
        doc.push_snapshot();
        doc.translate(top, 10.0, 5.0, None);
        doc.translate(top, 15.0, -5.0, None);
        assert!(matches!(
            doc.get(top).unwrap().kind,
            AnnotationKind::StepBadge { cx, cy, .. } if (cx - 75.0).abs() < 1e-4 && (cy - 50.0).abs() < 1e-4
        ));
        assert!(doc.undo());
        assert!(matches!(
            doc.get(top).unwrap().kind,
            AnnotationKind::StepBadge { cx, cy, .. } if (cx - 50.0).abs() < 1e-4 && (cy - 50.0).abs() < 1e-4
        ));
    }

    #[test]
    fn filled_shapes_hit_interior_and_loupe_resize_handle_hits() {
        let mut doc = AnnotationDoc::new();
        let solid_rect = doc.add(
            AnnotationStyle::default()
                .with_stroke_width(0.0)
                .with_fill_color([255, 69, 58, 255]),
            AnnotationKind::Rect {
                x: 10.0,
                y: 10.0,
                w: 100.0,
                h: 80.0,
            },
        );
        let trans_ellipse = doc.add(
            AnnotationStyle::default().with_fill_color([56, 189, 248, 80]),
            AnnotationKind::Ellipse {
                x: 150.0,
                y: 10.0,
                w: 100.0,
                h: 80.0,
            },
        );
        assert_eq!(doc.hit_test(60.0, 50.0, 4.0), Some((solid_rect, None)));
        assert_eq!(doc.hit_test(200.0, 50.0, 4.0), Some((trans_ellipse, None)));

        // Source (36, 24) at 2.5x -> view (90, 60) -> ResizeHandle at (390, 360).
        let loupe = doc.add(
            AnnotationStyle::default().with_loupe_shape(LoupeShape::RoundedRect),
            AnnotationKind::loupe_in_place_shaped(
                LoupeShape::RoundedRect,
                300.0,
                300.0,
                36.0,
                24.0,
                2.5,
            ),
        );
        assert_eq!(
            doc.hit_test(390.0, 360.0, 6.0),
            Some((loupe, Some(LoupePart::ResizeHandle)))
        );
        assert_eq!(
            doc.hit_test(300.0, 300.0, 6.0),
            Some((loupe, Some(LoupePart::View)))
        );
    }

    #[test]
    fn default_style_is_scene_lime_with_linked_fill_and_persists_cleanly() {
        let mut s = AnnotationStyle::default();
        assert_eq!(s.color, COLOR_LIME);
        assert_eq!(
            s.fill_color,
            [COLOR_LIME[0], COLOR_LIME[1], COLOR_LIME[2], 0]
        );
        assert!(s.link_fill_color);
        assert_eq!(
            s.effective_fill_color(),
            [COLOR_LIME[0], COLOR_LIME[1], COLOR_LIME[2], 0]
        );

        // While linked, updating stroke RGB synchronizes fill RGB without touching fill alpha.
        s.set_fill_alpha(96);
        s.set_stroke_rgb(56, 189, 248);
        assert_eq!(s.color, [56, 189, 248, 255]);
        assert_eq!(s.effective_fill_color(), [56, 189, 248, 96]);

        // Picking an explicit fill color unlinks and preserves stroke RGB + independent alphas.
        s.set_fill_rgb(255, 69, 58);
        assert!(!s.link_fill_color);
        assert_eq!(s.unlinked_fill_rgb, [255, 69, 58]);
        assert_eq!(s.effective_fill_color(), [255, 69, 58, 96]);
        assert_eq!(s.color, [56, 189, 248, 255]);

        // Re-linking backs up fill RGB and syncs fill RGB to stroke; unlinking restores red losslessly!
        s.toggle_link_fill_color();
        assert!(s.link_fill_color);
        assert_eq!(s.effective_fill_color(), [56, 189, 248, 96]);
        s.toggle_link_fill_color();
        assert!(!s.link_fill_color);
        assert_eq!(s.effective_fill_color(), [255, 69, 58, 96]);

        // Style persistence round-trip via temporary style.json.
        let tmp_dir = std::env::temp_dir().join(format!(
            "scene-style-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = tmp_dir.join("scene").join("style.json");
        assert_eq!(load_persisted_style(&path), PersistedStyle::default());
        let persisted = PersistedStyle {
            style: s.clone().with_font_family(Some("MiSans".to_owned())),
            recent_fonts: vec!["MiSans".to_owned(), "Noto Sans CJK SC".to_owned()],
        };
        save_persisted_style(&path, &persisted).unwrap();
        assert_eq!(load_persisted_style(&path), persisted);
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn font_family_and_recent_fonts_backward_compat_and_undo() {
        // 1. Legacy style.json without `font_family` or `recent_fonts` deserializes cleanly.
        let legacy_style_json = r#"{
            "color": [255, 69, 58, 255],
            "stroke_width": 4.0,
            "font_size": 22.0,
            "mosaic_block": 12,
            "loupe_zoom": 2.5
        }"#;
        let parsed: PersistedStyle = serde_json::from_str(legacy_style_json).unwrap();
        let parsed = parsed.sanitized();
        assert_eq!(parsed.style.color, COLOR_RED);
        assert_eq!(parsed.style.font_family, None);
        assert!(parsed.recent_fonts.is_empty());

        // 2. Legacy AnnotationDoc JSON with Text missing `font_family` deserializes cleanly.
        let legacy_doc_json = r#"{
            "items": [{
                "id": 1,
                "style": {
                    "color": [200, 245, 38, 255],
                    "stroke_width": 3.5,
                    "font_size": 20.0,
                    "mosaic_block": 12,
                    "loupe_zoom": 2.5
                },
                "kind": {
                    "Text": {
                        "x": 12.0,
                        "y": 34.0,
                        "content": "旧版批注"
                    }
                }
            }],
            "next_id": 2,
            "next_step": 1
        }"#;
        let mut doc = AnnotationDoc::from_json(legacy_doc_json).unwrap();
        assert_eq!(doc.len(), 1);
        assert_eq!(doc.get(0).unwrap().style.font_family, None);
        assert!(matches!(
            &doc.get(0).unwrap().kind,
            AnnotationKind::Text {
                font_family: None,
                ..
            }
        ));

        // 3. Updating text font_family syncs both style & Text kind, and Undo/Redo restores cleanly.
        let next_style = doc
            .get(0)
            .unwrap()
            .style
            .clone()
            .with_font_family(Some("Noto Serif".to_owned()));
        doc.set_item_style(0, next_style);
        assert_eq!(
            doc.get(0).unwrap().style.font_family.as_deref(),
            Some("Noto Serif")
        );
        assert!(matches!(
            &doc.get(0).unwrap().kind,
            AnnotationKind::Text {
                font_family: Some(f),
                ..
            } if f == "Noto Serif"
        ));

        assert!(doc.undo());
        assert_eq!(doc.get(0).unwrap().style.font_family, None);
        assert!(matches!(
            &doc.get(0).unwrap().kind,
            AnnotationKind::Text {
                font_family: None,
                ..
            }
        ));

        assert!(doc.redo());
        assert_eq!(
            doc.get(0).unwrap().style.font_family.as_deref(),
            Some("Noto Serif")
        );

        // 4. `record_recent_font` deduplicates case-insensitively and caps at MAX_RECENT_FONTS.
        let mut recents = Vec::new();
        for name in [
            "FontA", "FontB", "FontC", "FontD", "FontE", "FontF", "FontG",
        ] {
            record_recent_font(&mut recents, name);
        }
        assert_eq!(recents.len(), MAX_RECENT_FONTS);
        assert_eq!(recents[0], "FontG");
        assert!(!recents.contains(&"FontA".to_owned()));

        record_recent_font(&mut recents, "fontc");
        assert_eq!(recents.len(), MAX_RECENT_FONTS);
        assert_eq!(recents[0], "fontc");
        assert_eq!(
            recents
                .iter()
                .filter(|r| r.eq_ignore_ascii_case("FontC"))
                .count(),
            1
        );
    }
}
