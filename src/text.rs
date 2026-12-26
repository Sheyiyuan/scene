//! `cosmic-text` physical-pixel typography engine and text-pin card renderer.
//!
//! Rasterizes glyphs directly at physical pixel scale for razor-sharp fractional-DPI rendering
//! on Wayland surfaces, embeds a lightweight MiSans UI subset for consistent Chinese/Latin UI
//! typography, exposes filtered system font families for the annotation font picker, and renders
//! plain clipboard/CLI text into a styled SkyPath Apple Modern Dark rounded card as straight RGBA8
//! pixels.

use std::collections::HashSet;

use cosmic_text::{
    Align, Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent,
    Weight, Wrap,
};
use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::config::FontConfig;
use crate::theme::{
    ACCENT_LIME, CAPSULE_BG_ACTIVE, CAPSULE_BORDER, CAPSULE_SPECULAR_TOP, TEXT_PRIMARY,
    rounded_rect_path,
};

const EMBEDDED_UI_FONT_FAMILY: &str = "MiSans";
const MISANS_REGULAR_SUBSET: &[u8] = include_bytes!("../assets/fonts/MiSans-Regular-subset.ttf");
const MISANS_MEDIUM_SUBSET: &[u8] = include_bytes!("../assets/fonts/MiSans-Medium-subset.ttf");

#[derive(Clone, Copy)]
enum FamilySpec<'a> {
    Ui,
    Mono,
    UiOrName(Option<&'a str>),
    Annotation(Option<&'a str>),
}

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

        font_system
            .db_mut()
            .load_font_data(MISANS_REGULAR_SUBSET.to_vec());
        font_system
            .db_mut()
            .load_font_data(MISANS_MEDIUM_SUBSET.to_vec());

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

    /// Measure the logical `(width, height)` of UI `text` without rasterizing.
    pub fn measure_label(&mut self, text: &str, font_size: f32, mono: bool) -> (f32, f32) {
        let spec = if mono {
            FamilySpec::Mono
        } else {
            FamilySpec::Ui
        };
        self.measure_with_spec(text, font_size, spec)
    }

    /// Measure the logical `(width, height)` of annotation `text`, using `font_family` if provided,
    /// otherwise falling back to `font_config.annotation_family()` and then `Family::SansSerif`.
    pub fn measure_annotation_text(
        &mut self,
        text: &str,
        font_size: f32,
        font_family: Option<&str>,
    ) -> (f32, f32) {
        self.measure_with_spec(text, font_size, FamilySpec::Annotation(font_family))
    }

    fn measure_with_spec(
        &mut self,
        text: &str,
        font_size: f32,
        family_spec: FamilySpec<'_>,
    ) -> (f32, f32) {
        let size = font_size.max(6.0);
        let line_height = (size * 1.35).max(size + 2.0);
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(size, line_height));
        buffer.set_wrap(&mut self.font_system, Wrap::None);
        buffer.set_size(&mut self.font_system, None, None);

        let family = resolve_family_spec(&self.font_config, family_spec);
        let attrs = Attrs::new().weight(Weight::NORMAL).family(family);
        buffer.set_text(&mut self.font_system, text, &attrs, Shaping::Advanced, None);
        measure_buffer(&buffer, line_height)
    }

    /// Render UI `text` at logical position `(x, y)` clipped horizontally to `max_w` (when `max_w > 0`),
    /// returning the laid-out logical `(width, height)` for dynamic capsule sizing.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_label(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x: f32,
        y: f32,
        max_w: f32,
        font_size: f32,
        mono: bool,
        color: (u8, u8, u8, u8),
        scale: f32,
    ) -> (f32, f32) {
        let spec = if mono {
            FamilySpec::Mono
        } else {
            FamilySpec::Ui
        };
        self.draw_with_spec(pixmap, text, x, y, max_w, font_size, spec, color, scale)
    }

    /// Render `text` using `Family::Name(f)` when `family` is `Some(f)` (non-empty), or the default
    /// UI font family when `None`, allowing font-picker rows to preview each typeface in itself.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_label_with_family(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x: f32,
        y: f32,
        max_w: f32,
        font_size: f32,
        family: Option<&str>,
        color: (u8, u8, u8, u8),
        scale: f32,
    ) -> (f32, f32) {
        self.draw_with_spec(
            pixmap,
            text,
            x,
            y,
            max_w,
            font_size,
            FamilySpec::UiOrName(family),
            color,
            scale,
        )
    }

    /// Render annotation `text` at logical `(x, y)`, using `font_family` if provided, otherwise
    /// falling back to `font_config.annotation_family()` and then `Family::SansSerif`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_annotation_text(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x: f32,
        y: f32,
        max_w: f32,
        font_size: f32,
        font_family: Option<&str>,
        color: (u8, u8, u8, u8),
        scale: f32,
    ) -> (f32, f32) {
        self.draw_with_spec(
            pixmap,
            text,
            x,
            y,
            max_w,
            font_size,
            FamilySpec::Annotation(font_family),
            color,
            scale,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_with_spec(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        x: f32,
        y: f32,
        max_w: f32,
        font_size: f32,
        family_spec: FamilySpec<'_>,
        color: (u8, u8, u8, u8),
        scale: f32,
    ) -> (f32, f32) {
        let s = safe_scale(scale);
        let size = font_size.max(6.0);
        let line_height = (size * 1.35).max(size + 2.0);

        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(size, line_height));
        buffer.set_wrap(&mut self.font_system, Wrap::None);
        let width_opt = if max_w.is_finite() && max_w > 0.0 {
            Some(max_w)
        } else {
            None
        };
        buffer.set_size(&mut self.font_system, width_opt, None);

        let text_color = Color::rgba(color.0, color.1, color.2, color.3);
        let family = resolve_family_spec(&self.font_config, family_spec);
        let attrs = Attrs::new()
            .color(text_color)
            .weight(Weight::NORMAL)
            .family(family);
        buffer.set_text(&mut self.font_system, text, &attrs, Shaping::Advanced, None);

        let (measured_w, measured_h) = measure_buffer(&buffer, line_height);

        let clip_x0 = (x * s).floor().max(0.0) as i32;
        let clip_y0 = (y * s).floor().max(0.0) as i32;
        let clip_x1 = match width_opt {
            Some(mw) => ((x + mw) * s).ceil().min(pixmap.width() as f32) as i32,
            None => pixmap.width() as i32,
        };
        let clip_y1 = pixmap.height() as i32;

        self.render_buffer_glyphs(
            pixmap,
            &buffer,
            (x * s, y * s),
            s,
            text_color,
            (clip_x0, clip_y0, clip_x1, clip_y1),
        );

        (measured_w, measured_h)
    }

    /// Render `text` horizontally and vertically centered inside `(rect_x, rect_y, rect_w, rect_h)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_label_centered(
        &mut self,
        pixmap: &mut Pixmap,
        text: &str,
        rect_x: f32,
        rect_y: f32,
        rect_w: f32,
        rect_h: f32,
        font_size: f32,
        mono: bool,
        color: (u8, u8, u8, u8),
        scale: f32,
    ) {
        if rect_w <= 0.0 || rect_h <= 0.0 {
            return;
        }
        let s = safe_scale(scale);
        let size = font_size.max(6.0);
        let line_height = (size * 1.35).max(size + 2.0);

        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(size, line_height));
        buffer.set_wrap(&mut self.font_system, Wrap::None);
        buffer.set_size(
            &mut self.font_system,
            Some(rect_w),
            Some(rect_h.max(line_height)),
        );

        let text_color = Color::rgba(color.0, color.1, color.2, color.3);
        let spec = if mono {
            FamilySpec::Mono
        } else {
            FamilySpec::Ui
        };
        let family = resolve_family_spec(&self.font_config, spec);
        let attrs = Attrs::new()
            .color(text_color)
            .weight(Weight::MEDIUM)
            .family(family);
        buffer.set_text(
            &mut self.font_system,
            text,
            &attrs,
            Shaping::Advanced,
            Some(Align::Center),
        );

        let (_, measured_h) = measure_buffer(&buffer, line_height);
        let y_offset = ((rect_h - measured_h) * 0.5).max(0.0);

        let clip_x0 = (rect_x * s).floor().max(0.0) as i32;
        let clip_y0 = (rect_y * s).floor().max(0.0) as i32;
        let clip_x1 = ((rect_x + rect_w) * s).ceil().min(pixmap.width() as f32) as i32;
        let clip_y1 = ((rect_y + rect_h) * s).ceil().min(pixmap.height() as f32) as i32;

        self.render_buffer_glyphs(
            pixmap,
            &buffer,
            (rect_x * s, (rect_y + y_offset) * s),
            s,
            text_color,
            (clip_x0, clip_y0, clip_x1, clip_y1),
        );
    }

    /// Render plain text into a SkyPath Apple Modern Dark rounded card as straight RGBA8 pixels,
    /// suitable for direct pinning (`scene pin --text` / `scene pin --clipboard`).
    pub fn render_text_pin_card(&mut self, text: &str, max_width: u32) -> (u32, u32, Vec<u8>) {
        const MIN_CARD_W: f32 = 160.0;
        const MAX_CARD_W: f32 = 1600.0;
        const MAX_CARD_H: f32 = 1200.0;
        const PAD_LEFT: f32 = 22.0;
        const PAD_RIGHT: f32 = 18.0;
        const PAD_TOP: f32 = 16.0;
        const PAD_BOTTOM: f32 = 16.0;
        const FONT_SIZE: f32 = 15.0;
        const LINE_HEIGHT: f32 = 22.0;
        const RADIUS: f32 = 14.0;

        let display_text = if text.trim().is_empty() {
            "(empty text)"
        } else {
            text
        };

        let clamped_max_w = (max_width as f32).clamp(MIN_CARD_W, MAX_CARD_W);
        let inner_max_w = (clamped_max_w - PAD_LEFT - PAD_RIGHT).max(80.0);

        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(FONT_SIZE, LINE_HEIGHT));
        buffer.set_wrap(&mut self.font_system, Wrap::WordOrGlyph);
        buffer.set_size(&mut self.font_system, Some(inner_max_w), None);

        let text_color = Color::rgba(
            TEXT_PRIMARY.0,
            TEXT_PRIMARY.1,
            TEXT_PRIMARY.2,
            TEXT_PRIMARY.3,
        );
        let family = resolve_family_spec(&self.font_config, FamilySpec::Ui);
        let attrs = Attrs::new()
            .color(text_color)
            .weight(Weight::NORMAL)
            .family(family);
        buffer.set_text(
            &mut self.font_system,
            display_text,
            &attrs,
            Shaping::Advanced,
            None,
        );

        let (content_w, content_h) = measure_buffer(&buffer, LINE_HEIGHT);
        let card_w = (content_w.ceil() + PAD_LEFT + PAD_RIGHT)
            .clamp(MIN_CARD_W, clamped_max_w)
            .ceil() as u32;
        let card_h = (content_h.ceil() + PAD_TOP + PAD_BOTTOM)
            .clamp(56.0, MAX_CARD_H)
            .ceil() as u32;

        let mut pixmap = Pixmap::new(card_w, card_h).expect("clamped card dimensions are non-zero");
        let w_f = card_w as f32;
        let h_f = card_h as f32;

        // 1. Dark Apple Modern card fill.
        if let Some(bg_path) = rounded_rect_path(0.0, 0.0, w_f, h_f, RADIUS) {
            let mut fill = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            fill.set_color_rgba8(
                CAPSULE_BG_ACTIVE.0,
                CAPSULE_BG_ACTIVE.1,
                CAPSULE_BG_ACTIVE.2,
                248,
            );
            pixmap.fill_path(
                &bg_path,
                &fill,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }

        // 2. Left fluorescent-lime accent indicator bar.
        let bar_h = (h_f - 24.0).max(16.0);
        if let Some(bar_path) = rounded_rect_path(8.0, (h_f - bar_h) * 0.5, 3.0, bar_h, 1.5) {
            let mut accent = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            accent.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 235);
            pixmap.fill_path(
                &bar_path,
                &accent,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }

        // 3. Top 1px specular rim highlight.
        if w_f > RADIUS * 2.0 + 4.0 {
            let mut pb = PathBuilder::new();
            pb.move_to(RADIUS, 1.25);
            pb.line_to(w_f - RADIUS, 1.25);
            if let Some(spec_path) = pb.finish() {
                let mut spec_paint = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                spec_paint.set_color_rgba8(
                    CAPSULE_SPECULAR_TOP.0,
                    CAPSULE_SPECULAR_TOP.1,
                    CAPSULE_SPECULAR_TOP.2,
                    CAPSULE_SPECULAR_TOP.3,
                );
                let st = Stroke {
                    width: 1.0,
                    line_cap: LineCap::Round,
                    ..Stroke::default()
                };
                pixmap.stroke_path(&spec_path, &spec_paint, &st, Transform::identity(), None);
            }
        }

        // 4. Subtle 1px hairline border.
        if let Some(border_path) = rounded_rect_path(0.5, 0.5, w_f - 1.0, h_f - 1.0, RADIUS - 0.5) {
            let mut border_paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            border_paint.set_color_rgba8(
                CAPSULE_BORDER.0,
                CAPSULE_BORDER.1,
                CAPSULE_BORDER.2,
                CAPSULE_BORDER.3,
            );
            let st = Stroke {
                width: 1.0,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &border_path,
                &border_paint,
                &st,
                Transform::identity(),
                None,
            );
        }

        // 5. Rasterize glyphs clipped cleanly inside the card padding.
        let clip = (
            PAD_LEFT as i32,
            PAD_TOP as i32,
            (w_f - PAD_RIGHT).ceil() as i32,
            (h_f - PAD_BOTTOM).ceil() as i32,
        );
        self.render_buffer_glyphs(
            &mut pixmap,
            &buffer,
            (PAD_LEFT, PAD_TOP),
            1.0,
            text_color,
            clip,
        );

        // Convert premultiplied Pixmap bytes back into straight RGBA8.
        let straight_rgba = premul_pixmap_to_straight_rgba(&pixmap);
        (card_w, card_h, straight_rgba)
    }

    fn render_buffer_glyphs(
        &mut self,
        pixmap: &mut Pixmap,
        buffer: &Buffer,
        origin_phys: (f32, f32),
        scale: f32,
        default_color: Color,
        clip_phys: (i32, i32, i32, i32),
    ) {
        let (clip_x0, clip_y0, clip_x1, clip_y1) = clip_phys;
        if clip_x1 <= clip_x0 || clip_y1 <= clip_y0 {
            return;
        }

        let pix_w = pixmap.width() as i32;
        let pix_h = pixmap.height() as i32;
        let data = pixmap.data_mut();

        for run in buffer.layout_runs() {
            let line_y_phys = origin_phys.1 + run.line_y * scale;
            for glyph in run.glyphs {
                let physical = glyph.physical((origin_phys.0, line_y_phys), scale);
                let Some(image) = self
                    .swash_cache
                    .get_image(&mut self.font_system, physical.cache_key)
                else {
                    continue;
                };

                let gw = image.placement.width as i32;
                let gh = image.placement.height as i32;
                if gw <= 0 || gh <= 0 {
                    continue;
                }

                let gx = physical.x + image.placement.left;
                let gy = physical.y - image.placement.top;
                let color = glyph.color_opt.unwrap_or(default_color);
                let (cr, cg, cb, ca) = (color.r(), color.g(), color.b(), color.a());

                match image.content {
                    SwashContent::Mask => {
                        for row in 0..gh {
                            let dy = gy + row;
                            if dy < clip_y0 || dy >= clip_y1 || dy < 0 || dy >= pix_h {
                                continue;
                            }
                            let src_row = (row * gw) as usize;
                            let dst_row = (dy * pix_w) as usize;
                            for col in 0..gw {
                                let dx = gx + col;
                                if dx < clip_x0 || dx >= clip_x1 || dx < 0 || dx >= pix_w {
                                    continue;
                                }
                                let cov = image.data[src_row + col as usize];
                                if cov == 0 {
                                    continue;
                                }
                                let alpha = ((u16::from(cov) * u16::from(ca) + 127) / 255) as u8;
                                if alpha == 0 {
                                    continue;
                                }
                                let idx = (dst_row + dx as usize) * 4;
                                blend_src_over_premul(&mut data[idx..idx + 4], cr, cg, cb, alpha);
                            }
                        }
                    }
                    SwashContent::Color => {
                        for row in 0..gh {
                            let dy = gy + row;
                            if dy < clip_y0 || dy >= clip_y1 || dy < 0 || dy >= pix_h {
                                continue;
                            }
                            let src_row = (row * gw) as usize;
                            let dst_row = (dy * pix_w) as usize;
                            for col in 0..gw {
                                let dx = gx + col;
                                if dx < clip_x0 || dx >= clip_x1 || dx < 0 || dx >= pix_w {
                                    continue;
                                }
                                let sidx = (src_row + col as usize) * 4;
                                let sa = image.data[sidx + 3];
                                if sa == 0 {
                                    continue;
                                }
                                let idx = (dst_row + dx as usize) * 4;
                                blend_src_over_premul(
                                    &mut data[idx..idx + 4],
                                    image.data[sidx],
                                    image.data[sidx + 1],
                                    image.data[sidx + 2],
                                    sa,
                                );
                            }
                        }
                    }
                    SwashContent::SubpixelMask => {
                        for row in 0..gh {
                            let dy = gy + row;
                            if dy < clip_y0 || dy >= clip_y1 || dy < 0 || dy >= pix_h {
                                continue;
                            }
                            let src_row = (row * gw) as usize;
                            let dst_row = (dy * pix_w) as usize;
                            for col in 0..gw {
                                let dx = gx + col;
                                if dx < clip_x0 || dx >= clip_x1 || dx < 0 || dx >= pix_w {
                                    continue;
                                }
                                let sidx = (src_row + col as usize) * 4;
                                let cov = ((u16::from(image.data[sidx])
                                    + u16::from(image.data[sidx + 1])
                                    + u16::from(image.data[sidx + 2]))
                                    / 3) as u8;
                                if cov == 0 {
                                    continue;
                                }
                                let alpha = ((u16::from(cov) * u16::from(ca) + 127) / 255) as u8;
                                if alpha == 0 {
                                    continue;
                                }
                                let idx = (dst_row + dx as usize) * 4;
                                blend_src_over_premul(&mut data[idx..idx + 4], cr, cg, cb, alpha);
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Convenience one-shot wrapper around [`TextEngine::render_text_pin_card`].
pub fn render_text_pin_card(text: &str, max_width: u32) -> (u32, u32, Vec<u8>) {
    let mut engine = TextEngine::new();
    engine.render_text_pin_card(text, max_width)
}

fn resolve_family_spec<'a>(cfg: &'a FontConfig, spec: FamilySpec<'a>) -> Family<'a> {
    match spec {
        FamilySpec::Ui => Family::Name(cfg.ui_family().unwrap_or(EMBEDDED_UI_FONT_FAMILY)),
        FamilySpec::Mono => match cfg.mono_family() {
            Some(name) => Family::Name(name),
            None => Family::Monospace,
        },
        FamilySpec::UiOrName(name_opt) => {
            if let Some(name) = name_opt.map(str::trim).filter(|s| !s.is_empty()) {
                Family::Name(name)
            } else {
                Family::Name(cfg.ui_family().unwrap_or(EMBEDDED_UI_FONT_FAMILY))
            }
        }
        FamilySpec::Annotation(name_opt) => {
            if let Some(name) = name_opt.map(str::trim).filter(|s| !s.is_empty()) {
                Family::Name(name)
            } else if let Some(name) = cfg.annotation_family() {
                Family::Name(name)
            } else {
                Family::SansSerif
            }
        }
    }
}

fn collect_system_families(font_system: &FontSystem) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut families = Vec::new();
    for face in font_system.db().faces() {
        for (raw_name, _) in &face.families {
            let trimmed = raw_name.trim();
            if trimmed.is_empty() {
                continue;
            }
            if seen.insert(trimmed.to_owned()) {
                families.push(trimmed.to_owned());
            }
        }
    }
    sort_font_families(&mut families);
    families
}

fn sort_font_families(families: &mut [String]) {
    families.sort_by(|a, b| font_sort_key(a).cmp(&font_sort_key(b)));
}

fn font_sort_key(name: &str) -> (u8, String, &str) {
    let group = match name.chars().next() {
        Some(c) if c.is_ascii_alphanumeric() => 0,
        Some(c) if c.is_ascii() => 1,
        _ => 2,
    };
    (group, name.to_ascii_lowercase(), name)
}

fn filter_font_family_list(families: &[String], query: &str, recent: &[String]) -> Vec<String> {
    let trimmed = query.trim();

    // Resolve valid recent entries against known system families (deduplicated, preserving order).
    let mut valid_recent = Vec::new();
    let mut recent_seen = HashSet::new();
    for rec in recent {
        let rec_trimmed = rec.trim();
        if rec_trimmed.is_empty() {
            continue;
        }
        if let Some(canonical) = families
            .iter()
            .find(|f| f.eq_ignore_ascii_case(rec_trimmed))
            && recent_seen.insert(canonical.as_str())
        {
            valid_recent.push(canonical.clone());
        }
    }

    if trimmed.is_empty() {
        let mut out = Vec::with_capacity(families.len());
        out.extend(valid_recent);
        for fam in families {
            if !recent_seen.contains(fam.as_str()) {
                out.push(fam.clone());
            }
        }
        return out;
    }

    let query_lower = trimmed.to_lowercase();
    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(|tok| tok.to_lowercase())
        .collect();
    let matches_tokens =
        |fam_lower: &str| tokens.iter().all(|tok| fam_lower.contains(tok.as_str()));

    let mut out = Vec::new();
    let mut emitted = HashSet::new();

    // 1. Matching recent entries first (preserving recency order).
    for rec in &valid_recent {
        if matches_tokens(&rec.to_lowercase()) && emitted.insert(rec.as_str()) {
            out.push(rec.clone());
        }
    }

    // 2. Prefix matches (full query prefix first, then first-token prefix), then substring matches.
    let mut full_prefix = Vec::new();
    let mut token_prefix = Vec::new();
    let mut substring = Vec::new();
    let first_tok = tokens.first().map(String::as_str).unwrap_or("");

    for fam in families {
        if emitted.contains(fam.as_str()) {
            continue;
        }
        let fam_lower = fam.to_lowercase();
        if !matches_tokens(&fam_lower) {
            continue;
        }
        if fam_lower.starts_with(&query_lower) {
            full_prefix.push(fam.clone());
        } else if !first_tok.is_empty() && fam_lower.starts_with(first_tok) {
            token_prefix.push(fam.clone());
        } else {
            substring.push(fam.clone());
        }
    }

    out.extend(full_prefix);
    out.extend(token_prefix);
    out.extend(substring);
    out
}

#[inline]
fn safe_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.01 {
        scale
    } else {
        1.0
    }
}

fn measure_buffer(buffer: &Buffer, default_line_h: f32) -> (f32, f32) {
    let mut max_w = 0.0_f32;
    let mut max_bottom = 0.0_f32;
    let mut count = 0_usize;

    for run in buffer.layout_runs() {
        count += 1;
        max_w = max_w.max(run.line_w);
        max_bottom = max_bottom.max(run.line_top + run.line_height);
    }

    if count == 0 {
        (0.0, default_line_h)
    } else {
        (max_w, max_bottom.max(default_line_h))
    }
}

/// Alpha-blend a straight-alpha source pixel onto a premultiplied RGBA8 destination pixel (`SrcOver`).
#[inline]
fn blend_src_over_premul(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: u8) {
    let a = u32::from(sa);
    let inv_a = 255 - a;

    let sr_p = (u32::from(sr) * a + 127) / 255;
    let sg_p = (u32::from(sg) * a + 127) / 255;
    let sb_p = (u32::from(sb) * a + 127) / 255;

    dst[0] = (sr_p + (u32::from(dst[0]) * inv_a + 127) / 255).min(255) as u8;
    dst[1] = (sg_p + (u32::from(dst[1]) * inv_a + 127) / 255).min(255) as u8;
    dst[2] = (sb_p + (u32::from(dst[2]) * inv_a + 127) / 255).min(255) as u8;
    dst[3] = (a + (u32::from(dst[3]) * inv_a + 127) / 255).min(255) as u8;
}

/// Unpremultiply a `tiny-skia` [`Pixmap`] into straight-alpha RGBA8 bytes.
fn premul_pixmap_to_straight_rgba(pixmap: &Pixmap) -> Vec<u8> {
    let src = pixmap.data();
    let mut out = vec![0u8; src.len()];
    let (src_chunks, _) = src.as_chunks::<4>();
    let (dst_chunks, _) = out.as_chunks_mut::<4>();
    for (s, d) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
        let a = s[3];
        if a == 0 {
            *d = [0, 0, 0, 0];
        } else if a == 255 {
            *d = *s;
        } else {
            let a_u32 = u32::from(a);
            let half = a_u32 / 2;
            d[0] = ((u32::from(s[0]) * 255 + half) / a_u32).min(255) as u8;
            d[1] = ((u32::from(s[1]) * 255 + half) / a_u32).min(255) as u8;
            d[2] = ((u32::from(s[2]) * 255 + half) / a_u32).min(255) as u8;
            d[3] = a;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measure_and_draw_labels_work_at_fractional_scale() {
        let mut engine = TextEngine::new();
        let (w, h) = engine.measure_label("Scene 1920x1080", 13.0, true);
        assert!(w > 10.0);
        assert!(h >= 13.0);

        let mut pixmap = Pixmap::new(320, 100).unwrap();
        let (dw, dh) = engine.draw_label(
            &mut pixmap,
            "Scene 截图贴图",
            10.0,
            12.0,
            240.0,
            13.0,
            false,
            TEXT_PRIMARY,
            1.25,
        );
        assert!(dw > 0.0 && dh > 0.0);

        engine.draw_label_centered(
            &mut pixmap,
            "100%",
            10.0,
            40.0,
            100.0,
            28.0,
            12.0,
            true,
            TEXT_PRIMARY,
            1.5,
        );
        assert!(pixmap.data().iter().any(|&b| b != 0));
    }

    #[test]
    fn render_text_pin_card_produces_valid_non_empty_straight_rgba() {
        let mut engine = TextEngine::new();
        let (w, h, rgba) = engine.render_text_pin_card(
            "Hello SkyPath Scene!\n支持中文多行自动换行卡片渲染测试。",
            420,
        );
        assert!((160..=420).contains(&w));
        assert!(h >= 56);
        assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
        assert!(rgba.iter().any(|&b| b != 0));

        // Corner (0,0) should be transparent due to rounded card corners.
        assert_eq!(rgba[3], 0);
        // Center pixel should be opaque/translucent dark card or text.
        let center = ((h as usize / 2) * (w as usize) + (w as usize / 2)) * 4;
        assert!(rgba[center + 3] > 200);
    }

    #[test]
    fn render_text_pin_card_handles_empty_text_gracefully() {
        let (w, h, rgba) = render_text_pin_card("   ", 320);
        assert!(w >= 160 && h >= 56);
        assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
    }

    #[test]
    fn embedded_misans_subsets_load_and_system_families_are_deduplicated_and_sorted() {
        let cfg = FontConfig {
            ui: Some("MiSans".to_owned()),
            mono: None,
            annotation: Some("Noto Sans".to_owned()),
        };
        let mut engine = TextEngine::with_config(cfg.clone());
        assert_eq!(engine.font_config(), &cfg);

        // Both embedded MiSans faces (Regular & Medium) must be loaded in fontdb.
        let misans_faces = engine
            .font_system
            .db()
            .faces()
            .filter(|f| f.families.iter().any(|(name, _)| name == "MiSans"))
            .count();
        assert!(
            misans_faces >= 2,
            "expected embedded MiSans Regular & Medium faces, found {misans_faces}"
        );

        // system_font_families must contain no empty or duplicate names and follow sort order.
        let fams = engine.system_font_families();
        let unique: HashSet<&str> = fams.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), fams.len());
        assert!(fams.iter().all(|f| !f.trim().is_empty()));
        let mut resorted = fams.to_vec();
        sort_font_families(&mut resorted);
        assert_eq!(fams, resorted.as_slice());

        // draw_label_with_family and annotation text helpers render cleanly.
        let mut pixmap = Pixmap::new(300, 120).unwrap();
        let (w1, h1) = engine.draw_label_with_family(
            &mut pixmap,
            "矩形 椭圆 放大镜",
            8.0,
            8.0,
            260.0,
            14.0,
            Some("MiSans"),
            TEXT_PRIMARY,
            1.0,
        );
        assert!(w1 > 0.0 && h1 > 0.0);

        let (aw, ah) = engine.measure_annotation_text("Hello 标注文字", 18.0, None);
        assert!(aw > 0.0 && ah >= 18.0);
        let (dw, dh) = engine.draw_annotation_text(
            &mut pixmap,
            "Hello 标注文字",
            8.0,
            40.0,
            0.0,
            18.0,
            None,
            TEXT_PRIMARY,
            1.25,
        );
        assert!(dw > 0.0 && dh > 0.0);
        assert!(pixmap.data().iter().any(|&b| b != 0));
    }

    #[test]
    fn filter_font_families_ranks_recent_prefix_and_multi_token_matches() {
        let mut families = vec![
            "Source Han Sans SC".to_owned(),
            "Noto Serif CJK SC".to_owned(),
            "Noto Sans CJK SC".to_owned(),
            "iA Writer Mono".to_owned(),
            "DejaVu Sans".to_owned(),
            "思源黑体".to_owned(),
            "霞鹜文楷".to_owned(),
            "Fira Code".to_owned(),
        ];
        sort_font_families(&mut families);

        // ASCII/Latin sorted case-insensitively before CJK.
        assert_eq!(
            families,
            vec![
                "DejaVu Sans",
                "Fira Code",
                "iA Writer Mono",
                "Noto Sans CJK SC",
                "Noto Serif CJK SC",
                "Source Han Sans SC",
                "思源黑体",
                "霞鹜文楷",
            ]
        );

        let recent = vec![
            "Noto Serif CJK SC".to_owned(),
            "NonExistentFont".to_owned(),
            "Fira Code".to_owned(),
            "fira code".to_owned(),
        ];

        // Empty / whitespace query: valid recent first (deduped), then remaining system fonts.
        let empty_res = filter_font_family_list(&families, "   ", &recent);
        assert_eq!(
            empty_res,
            vec![
                "Noto Serif CJK SC",
                "Fira Code",
                "DejaVu Sans",
                "iA Writer Mono",
                "Noto Sans CJK SC",
                "Source Han Sans SC",
                "思源黑体",
                "霞鹜文楷",
            ]
        );

        // Query "noto": matching recent first ("Noto Serif CJK SC"), then prefix ("Noto Sans CJK SC").
        let noto_res = filter_font_family_list(&families, "NOTO", &recent);
        assert_eq!(noto_res, vec!["Noto Serif CJK SC", "Noto Sans CJK SC"]);

        // Query "sans": no recent match, no prefix match -> sorted substring matches.
        let sans_res = filter_font_family_list(&families, "sans", &recent);
        assert_eq!(
            sans_res,
            vec!["DejaVu Sans", "Noto Sans CJK SC", "Source Han Sans SC"]
        );

        // Multi-token query "noto cjk" matches both Noto CJK fonts with recent first.
        let multi_res = filter_font_family_list(&families, "noto cjk", &recent);
        assert_eq!(multi_res, vec!["Noto Serif CJK SC", "Noto Sans CJK SC"]);

        // Prefix beats non-prefix substring when neither is recent.
        let prefix_vs_sub = filter_font_family_list(&families, "deja", &[]);
        assert_eq!(prefix_vs_sub, vec!["DejaVu Sans"]);

        let f_prefix_vs_sub = filter_font_family_list(
            &[
                "Alpha Noto".to_owned(),
                "Noto Mono".to_owned(),
                "Noto Sans".to_owned(),
            ],
            "noto",
            &[],
        );
        assert_eq!(
            f_prefix_vs_sub,
            vec!["Noto Mono", "Noto Sans", "Alpha Noto"]
        );

        // CJK substring query.
        let cjk_res = filter_font_family_list(&families, "文楷", &recent);
        assert_eq!(cjk_res, vec!["霞鹜文楷"]);
    }
}
