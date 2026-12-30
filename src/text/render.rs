//! `cosmic-text` measurement, label rasterization, and plain-text pin card rendering.

use cosmic_text::{Align, Attrs, Buffer, Color, Metrics, Shaping, SwashContent, Weight, Wrap};
use tiny_skia::{FillRule, LineCap, Mask, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::theme::{self, PANEL_RADIUS, rounded_rect_path};

use super::TextEngine;
use super::fonts::{FamilySpec, resolve_family_spec};

impl TextEngine {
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
        self.draw_with_spec(
            pixmap, text, x, y, max_w, font_size, spec, color, scale, None,
        )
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
            None,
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
        self.draw_annotation_text_masked(
            pixmap,
            text,
            x,
            y,
            max_w,
            font_size,
            font_family,
            color,
            scale,
            None,
        )
    }

    /// Render annotation `text` clipped through an optional physical-pixel [`Mask`].
    #[allow(clippy::too_many_arguments)]
    pub fn draw_annotation_text_masked(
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
        clip_mask: Option<&Mask>,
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
            clip_mask,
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
        clip_mask: Option<&Mask>,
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
            clip_mask,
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
        self.draw_label_centered_masked(
            pixmap, text, rect_x, rect_y, rect_w, rect_h, font_size, mono, color, scale, None,
        );
    }

    /// Render `text` horizontally and vertically centered inside `(rect_x, rect_y, rect_w, rect_h)`,
    /// clipped through an optional physical-pixel [`Mask`].
    #[allow(clippy::too_many_arguments)]
    pub fn draw_label_centered_masked(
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
        clip_mask: Option<&Mask>,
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
            clip_mask,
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
        const RADIUS: f32 = PANEL_RADIUS;

        let pal = theme::palette();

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
            pal.text_primary[0],
            pal.text_primary[1],
            pal.text_primary[2],
            pal.text_primary[3],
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

        // 1. Flat-minimal card fill.
        if let Some(bg_path) = rounded_rect_path(0.0, 0.0, w_f, h_f, RADIUS) {
            let mut fill = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            fill.set_color_rgba8(pal.surface_bg[0], pal.surface_bg[1], pal.surface_bg[2], 248);
            pixmap.fill_path(
                &bg_path,
                &fill,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }

        // 2. Left restrained accent indicator bar.
        let bar_h = (h_f - 24.0).max(16.0);
        if let Some(bar_path) = rounded_rect_path(8.0, (h_f - bar_h) * 0.5, 3.0, bar_h, 1.5) {
            let mut accent = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            accent.set_color_rgba8(pal.accent[0], pal.accent[1], pal.accent[2], 235);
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
                    pal.specular_top[0],
                    pal.specular_top[1],
                    pal.specular_top[2],
                    pal.specular_top[3],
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
                pal.border_subtle[0],
                pal.border_subtle[1],
                pal.border_subtle[2],
                pal.border_subtle[3],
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
            None,
        );

        // Convert premultiplied Pixmap bytes back into straight RGBA8.
        let straight_rgba = premul_pixmap_to_straight_rgba(&pixmap);
        (card_w, card_h, straight_rgba)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_buffer_glyphs(
        &mut self,
        pixmap: &mut Pixmap,
        buffer: &Buffer,
        origin_phys: (f32, f32),
        scale: f32,
        default_color: Color,
        clip_phys: (i32, i32, i32, i32),
        clip_mask: Option<&Mask>,
    ) {
        let (clip_x0, clip_y0, clip_x1, clip_y1) = clip_phys;
        if clip_x1 <= clip_x0 || clip_y1 <= clip_y0 {
            return;
        }

        let pix_w = pixmap.width() as i32;
        let pix_h = pixmap.height() as i32;
        let mask_data = clip_mask.and_then(|m| {
            (m.width() == pixmap.width() && m.height() == pixmap.height()).then(|| m.data())
        });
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
                                let dst_px = dst_row + dx as usize;
                                let mask_a = match mask_data {
                                    Some(m) => {
                                        let ma = m[dst_px];
                                        if ma == 0 {
                                            continue;
                                        }
                                        ma
                                    }
                                    None => 255,
                                };
                                let cov = image.data[src_row + col as usize];
                                if cov == 0 {
                                    continue;
                                }
                                let mut alpha =
                                    ((u16::from(cov) * u16::from(ca) + 127) / 255) as u8;
                                if mask_a < 255 {
                                    alpha =
                                        ((u16::from(alpha) * u16::from(mask_a) + 127) / 255) as u8;
                                }
                                if alpha == 0 {
                                    continue;
                                }
                                let idx = dst_px * 4;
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
                                let dst_px = dst_row + dx as usize;
                                let mask_a = match mask_data {
                                    Some(m) => {
                                        let ma = m[dst_px];
                                        if ma == 0 {
                                            continue;
                                        }
                                        ma
                                    }
                                    None => 255,
                                };
                                let sidx = (src_row + col as usize) * 4;
                                let mut sa = image.data[sidx + 3];
                                if mask_a < 255 {
                                    sa = ((u16::from(sa) * u16::from(mask_a) + 127) / 255) as u8;
                                }
                                if sa == 0 {
                                    continue;
                                }
                                let idx = dst_px * 4;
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
                                let dst_px = dst_row + dx as usize;
                                let mask_a = match mask_data {
                                    Some(m) => {
                                        let ma = m[dst_px];
                                        if ma == 0 {
                                            continue;
                                        }
                                        ma
                                    }
                                    None => 255,
                                };
                                let sidx = (src_row + col as usize) * 4;
                                let cov = ((u16::from(image.data[sidx])
                                    + u16::from(image.data[sidx + 1])
                                    + u16::from(image.data[sidx + 2]))
                                    / 3) as u8;
                                if cov == 0 {
                                    continue;
                                }
                                let mut alpha =
                                    ((u16::from(cov) * u16::from(ca) + 127) / 255) as u8;
                                if mask_a < 255 {
                                    alpha =
                                        ((u16::from(alpha) * u16::from(mask_a) + 127) / 255) as u8;
                                }
                                if alpha == 0 {
                                    continue;
                                }
                                let idx = dst_px * 4;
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
