//! Annotation visual styles, recent font MRU list, and `style.json` persistence.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use super::model::{
    DEFAULT_COLOR, DEFAULT_FILL_COLOR, DEFAULT_UNLINKED_FILL_RGB, LoupeShape, MAX_RECENT_FONTS,
    StrokePreset, normalize_opt_font, sanitize_loupe_zoom,
};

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

/// Visual style attached to each [`super::Annotation`].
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
    /// Optional explicit font family for [`super::AnnotationKind::Text`] (`None` = "默认字体").
    #[serde(default)]
    pub font_family: Option<String>,
    /// Logical pixel block size for [`super::AnnotationKind::Mosaic`] (`4..=32`).
    pub mosaic_block: u32,
    /// Magnification factor for [`super::AnnotationKind::Loupe`] (`1.2..=6.0`).
    pub loupe_zoom: f32,
    /// Lens shape for [`super::AnnotationKind::Loupe`].
    #[serde(default)]
    pub loupe_shape: LoupeShape,
    /// Whether to display the magnification pill badge at the bottom rim of [`super::AnnotationKind::Loupe`].
    #[serde(default = "default_loupe_show_badge")]
    pub loupe_show_badge: bool,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: DEFAULT_COLOR,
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
