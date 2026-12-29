//! `cosmic-text` physical-pixel typography engine and text-pin card renderer.
//!
//! Rasterizes glyphs directly at physical pixel scale for razor-sharp fractional-DPI rendering
//! on Wayland surfaces, embeds a lightweight MiSans UI subset for consistent Chinese/Latin UI
//! typography, exposes filtered system font families for the annotation font picker, and renders
//! plain clipboard/CLI text into a styled SkyPath Apple Modern Dark rounded card as straight RGBA8
//! pixels.

mod fonts;
mod render;

#[cfg(test)]
mod tests;

use cosmic_text::{FontSystem, SwashCache};

use crate::config::FontConfig;

use self::fonts::{collect_system_families, filter_font_family_list, load_embedded_ui_fonts};

pub use self::render::render_text_pin_card;

/// Crisp physical-pixel text layout and rasterization engine backed by `cosmic-text`.
pub struct TextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
    font_config: FontConfig,
    system_families: Vec<String>,
}

impl Default for TextEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl TextEngine {
    /// Create a new text engine loading system fonts with default [`FontConfig`].
    pub fn new() -> Self {
        Self::with_config(FontConfig::default())
    }

    /// Create a new text engine loading system fonts and applying `font_config`.
    ///
    /// System font families are captured *before* registering the embedded MiSans UI subsets so
    /// machines without a full system MiSans installation do not expose the UI subset in the
    /// text-annotation font list, while machines with full MiSans installed retain it and match
    /// full MiSans faces first.
    pub fn with_config(font_config: FontConfig) -> Self {
        let mut font_system = FontSystem::new();
        let system_families = collect_system_families(&font_system);

        load_embedded_ui_fonts(&mut font_system);

        Self {
            font_system,
            swash_cache: SwashCache::new(),
            font_config,
            system_families,
        }
    }

    /// Active font family configuration.
    pub fn font_config(&self) -> &FontConfig {
        &self.font_config
    }

    /// Deduplicated, sorted list of system font family names captured prior to loading embedded UI subsets.
    pub fn system_font_families(&self) -> &[String] {
        &self.system_families
    }

    /// Filter and rank system font families for an interactive font picker.
    ///
    /// - When `query.trim().is_empty()`, valid `recent` fonts come first (preserving `recent` order),
    ///   followed by all remaining system fonts.
    /// - Otherwise performs case-insensitive multi-token substring matching, ranking matching
    ///   `recent` fonts first, then full-query prefix matches, then first-token prefix matches,
    ///   then remaining substring matches.
    pub fn filter_font_families(&self, query: &str, recent: &[String]) -> Vec<String> {
        filter_font_family_list(&self.system_families, query, recent)
    }
}
