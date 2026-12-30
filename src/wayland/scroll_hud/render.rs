//! Rendering for [`ScrollHud`]: strictly outer double-stroke border, optional external live
//! stitched thumbnail strip, constant `358 × 38` delivery capsule, and clamped hover tooltips.

use smithay_client_toolkit::shell::WaylandSurface;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
use wayland_client::{QueueHandle, protocol::wl_shm};

use crate::{
    geometry::physical_size,
    image_io::RgbaImage,
    scroll::ScrollHint,
    text::TextEngine,
    theme::{self, IconKind, PANEL_RADIUS, rgba_tuple, rgba_with_alpha},
    wayland::{DaemonState, toolbar::draw_tooltip},
};

use super::{
    PREVIEW_RADIUS, ScrollHud, ScrollHudHit, ScrollHudLayout, format_scroll_status_label,
    tooltip_for_scroll_hit,
};

/// Visual state passed into [`ScrollHudLayout::draw`] for offline rendering and unit testing.
#[derive(Debug, Clone, Copy)]
pub struct ScrollHudChromeState<'a> {
    pub width: u32,
    pub height: u32,
    pub hint: ScrollHint,
    pub pulse_phase: u8,
    pub hovered: Option<ScrollHudHit>,
    pub dragging: bool,
    pub preview: Option<&'a RgbaImage>,
}

#[inline]
fn aa_paint(rgba: [u8; 4]) -> Paint<'static> {
    let mut p = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    p.set_color_rgba8(rgba[0], rgba[1], rgba[2], rgba[3]);
    p
}

#[inline]
fn solid_non_aa_paint(rgba: (u8, u8, u8, u8)) -> Paint<'static> {
    let mut p = Paint {
        anti_alias: false,
        ..Paint::default()
    };
    p.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
    p
}

impl ScrollHudLayout {
    /// Clear `pixmap` and render the outer border, optional external preview card, `358 × 38`
    /// control capsule, and hover tooltip.
    pub fn draw(
        &self,
        pixmap: &mut Pixmap,
        chrome: ScrollHudChromeState<'_>,
        bounds_w: f32,
        bounds_h: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        pixmap.fill(Color::TRANSPARENT);
        self.draw_border(pixmap, chrome, scale);
        self.draw_preview_strip(pixmap, chrome.preview, scale);
        self.draw_capsule(pixmap, chrome, text, scale);
        self.draw_tooltip(pixmap, chrome, bounds_w, bounds_h, text, scale);
    }

    fn draw_border(&self, pixmap: &mut Pixmap, chrome: ScrollHudChromeState<'_>, scale: f32) {
        let pal = theme::palette();
        let warning = matches!(
            chrome.hint,
            ScrollHint::TooFast | ScrollHint::MaxHeightReached
        );

        let (outer_rgba, inner_rgba) = if warning {
            let step = chrome.pulse_phase % 8;
            let level = if step <= 4 { step } else { 8 - step };
            let alpha = 140u8.saturating_add(level.saturating_mul(28));
            (
                rgba_with_alpha(pal.record_amber, alpha),
                rgba_tuple(pal.record_amber),
            )
        } else {
            (
                rgba_tuple(pal.selection_outer),
                rgba_tuple(pal.selection_stroke),
            )
        };

        let outer_strips = crate::wayland::record_hud::compute_physical_outer_border_strips(
            self.rect,
            self.logical_bounds.0,
            self.logical_bounds.1,
            pixmap.width(),
            pixmap.height(),
            super::layout::BORDER_OUTER_PX,
            scale,
        );
        let inner_strips = crate::wayland::record_hud::compute_physical_outer_border_strips(
            self.rect,
            self.logical_bounds.0,
            self.logical_bounds.1,
            pixmap.width(),
            pixmap.height(),
            super::layout::BORDER_INNER_PX,
            scale,
        );

        let outer_paint = solid_non_aa_paint(outer_rgba);
        for strip in outer_strips.into_iter().flatten() {
            if let Some(r) = Rect::from_xywh(strip.0, strip.1, strip.2, strip.3) {
                pixmap.fill_rect(r, &outer_paint, Transform::identity(), None);
            }
        }
        let inner_paint = solid_non_aa_paint(inner_rgba);
        for strip in inner_strips.into_iter().flatten() {
            if let Some(r) = Rect::from_xywh(strip.0, strip.1, strip.2, strip.3) {
                pixmap.fill_rect(r, &inner_paint, Transform::identity(), None);
            }
        }
    }

    fn draw_preview_strip(&self, pixmap: &mut Pixmap, preview: Option<&RgbaImage>, scale: f32) {
        let (Some((px, py, pw, ph)), Some(img)) = (self.preview_rect, preview) else {
            return;
        };
        if img.width == 0 || img.height == 0 {
            return;
        }
        let pal = theme::palette();
        let xf = Transform::from_scale(scale, scale);

        // Subtle tight shadow (max 4px spread, staying well inside the 10px gap so zero
        // shadow pixels ever enter `scroll_rect`).
        let sh_scale = f32::from(pal.shadow_color[3]) / 128.0;
        for (spread, dy, base_alpha) in [(4.0_f32, 2.0_f32, 22u8), (2.0_f32, 1.0_f32, 40u8)] {
            if let Some(sh) = theme::rounded_rect_path(
                px - spread,
                py - spread + dy,
                pw + spread * 2.0,
                ph + spread * 2.0,
                PREVIEW_RADIUS + spread * 0.4,
            ) {
                let a = (f32::from(base_alpha) * sh_scale).round().clamp(1.0, 255.0) as u8;
                let mut sp = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                sp.set_color_rgba8(
                    pal.shadow_color[0],
                    pal.shadow_color[1],
                    pal.shadow_color[2],
                    a,
                );
                pixmap.fill_path(&sh, &sp, FillRule::Winding, xf, None);
            }
        }
        if let Some(card) = theme::rounded_rect_path(px, py, pw, ph, PREVIEW_RADIUS) {
            pixmap.fill_path(
                &card,
                &aa_paint(pal.surface_bg),
                FillRule::Winding,
                xf,
                None,
            );
            let st = Stroke {
                width: (1.0 / scale.max(0.5)).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&card, &aa_paint(pal.border_subtle), &st, xf, None);
        }

        let pad = 4.0_f32;
        let inner_w = (pw - pad * 2.0).max(1.0);
        let inner_h = (ph - pad * 2.0).max(1.0);
        let aspect = img.width as f32 / img.height as f32;
        let (draw_w, draw_h) = if inner_w / inner_h > aspect {
            (inner_h * aspect, inner_h)
        } else {
            (inner_w, inner_w / aspect)
        };
        let dst_x = ((px + pad + (inner_w - draw_w) * 0.5) * scale).round() as i32;
        let dst_y = ((py + pad + (inner_h - draw_h) * 0.5) * scale).round() as i32;
        let dst_w = (draw_w * scale).round().max(1.0) as u32;
        let dst_h = (draw_h * scale).round().max(1.0) as u32;

        theme::blit_rgba_scaled(
            pixmap,
            &img.pixels,
            img.width,
            img.height,
            dst_x,
            dst_y,
            dst_w,
            dst_h,
            1.0,
            false,
            false,
        );
    }

    fn draw_capsule(
        &self,
        pixmap: &mut Pixmap,
        chrome: ScrollHudChromeState<'_>,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let pal = theme::palette();
        let xf = Transform::from_scale(scale, scale);
        let (cx, cy, cw, ch) = self.capsule_rect;

        theme::draw_capsule(pixmap, cx, cy, cw, ch, PANEL_RADIUS, true, scale);

        // 1. Left drag grip (`x = 6..18`).
        if let Some((gx, gy, gw, gh)) = self.item_rect(ScrollHudHit::DragHandle) {
            let is_hov = chrome.hovered == Some(ScrollHudHit::DragHandle) || chrome.dragging;
            if is_hov && let Some(bg) = theme::rounded_rect_path(gx, gy + 1.0, gw, gh - 2.0, 4.0) {
                pixmap.fill_path(
                    &bg,
                    &aa_paint(pal.surface_hover),
                    FillRule::Winding,
                    xf,
                    None,
                );
            }
            let fg = rgba_tuple(if is_hov {
                pal.text_primary
            } else {
                pal.text_muted
            });
            theme::draw_icon(
                pixmap,
                IconKind::GripVertical,
                gx + gw * 0.5,
                gy + gh * 0.5,
                12.5,
                fg,
                scale,
            );
        }

        // 2. Live status dot + monospace dimensions or warning copy (`x = 24..190`).
        let warning = matches!(
            chrome.hint,
            ScrollHint::TooFast | ScrollHint::MaxHeightReached
        );
        let (dx, dy) = self.dot_center;
        let dot_color = if warning {
            pal.record_amber
        } else {
            pal.accent
        };
        if warning && let Some(halo) = PathBuilder::from_circle(dx, dy, 6.2) {
            let mut hp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            hp.set_color_rgba8(dot_color[0], dot_color[1], dot_color[2], 64);
            pixmap.fill_path(&halo, &hp, FillRule::Winding, xf, None);
        }
        if let Some(dot) = PathBuilder::from_circle(dx, dy, 3.6) {
            pixmap.fill_path(&dot, &aa_paint(dot_color), FillRule::Winding, xf, None);
        }

        let (status_label, monospace) =
            format_scroll_status_label(chrome.width, chrome.height, chrome.hint);
        let status_fg = rgba_tuple(if warning {
            pal.record_amber
        } else {
            pal.text_primary
        });
        let (tx, ty, tw, th) = self.status_text_rect;
        text.draw_label(
            pixmap,
            &status_label,
            tx,
            ty + (th - 11.5 * 1.35) * 0.5,
            tw,
            11.5,
            monospace,
            status_fg,
            scale,
        );

        // 3. Vertical 1px divider (`x = 196`).
        let sep_w = (1.0 / scale.max(0.5)).max(0.8);
        if let Some(r) = Rect::from_xywh(self.sep_x - sep_w * 0.5, cy + 9.0, sep_w, ch - 18.0) {
            pixmap.fill_rect(r, &aa_paint(pal.sep), xf, None);
        }

        // 4. Direct delivery buttons: Pin, Save, Copy (primary accent), Cancel.
        for (hit, icon) in [
            (ScrollHudHit::Pin, IconKind::Pin),
            (ScrollHudHit::Save, IconKind::Save),
        ] {
            if let Some((bx, by, bw, bh)) = self.item_rect(hit) {
                let is_hov = chrome.hovered == Some(hit);
                if is_hov {
                    theme::draw_pill_button(pixmap, bx, by, bw, bh, true, false, false, scale);
                }
                let fg = rgba_tuple(if is_hov {
                    pal.text_primary
                } else {
                    pal.icon_default
                });
                theme::draw_icon(pixmap, icon, bx + bw * 0.5, by + bh * 0.5, 13.5, fg, scale);
            }
        }

        if let Some((bx, by, bw, bh)) = self.item_rect(ScrollHudHit::Copy) {
            let is_hov = chrome.hovered == Some(ScrollHudHit::Copy);
            theme::draw_pill_button(pixmap, bx, by, bw, bh, is_hov, true, false, scale);
            theme::draw_icon(
                pixmap,
                IconKind::CopyCheck,
                bx + bw * 0.5,
                by + bh * 0.5,
                14.5,
                rgba_tuple(pal.on_accent),
                scale,
            );
        }

        if let Some((kx, ky, kw, kh)) = self.item_rect(ScrollHudHit::Cancel) {
            let is_hov = chrome.hovered == Some(ScrollHudHit::Cancel);
            if is_hov {
                theme::draw_pill_button(pixmap, kx, ky, kw, kh, true, false, true, scale);
            }
            let fg = rgba_tuple(if is_hov {
                pal.danger_hover_fg
            } else {
                pal.text_secondary
            });
            theme::draw_icon(
                pixmap,
                IconKind::Cancel,
                kx + kw * 0.5,
                ky + kh * 0.5,
                12.0,
                fg,
                scale,
            );
        }
    }

    fn draw_tooltip(
        &self,
        pixmap: &mut Pixmap,
        chrome: ScrollHudChromeState<'_>,
        bounds_w: f32,
        bounds_h: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        if !chrome.dragging
            && let Some(hit) = chrome.hovered
            && let Some(anchor) = self.item_rect(hit)
        {
            let label = tooltip_for_scroll_hit(hit);
            draw_tooltip(pixmap, anchor, bounds_w, bounds_h, label, None, text, scale);
        }
    }
}

impl ScrollHud {
    fn ensure_pixmap(&mut self, phys_w: u32, phys_h: u32) -> bool {
        let need_pix = self
            .pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if need_pix {
            self.pixmap = Pixmap::new(phys_w, phys_h);
        }
        self.pixmap.is_some()
    }

    pub fn draw(&mut self, text: &mut TextEngine, qh: &QueueHandle<DaemonState>) {
        if !self.configured || self.frame_pending {
            return;
        }
        let scale = self.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(self.logical_w, self.logical_h, scale);
        if phys_w == 0 || phys_h == 0 || !self.ensure_pixmap(phys_w, phys_h) {
            return;
        }

        let layout = self.layout();
        let chrome = ScrollHudChromeState {
            width: self.status.width,
            height: self.status.height,
            hint: self.status.hint,
            pulse_phase: self.pulse_phase,
            hovered: self.hovered,
            dragging: self.is_dragging(),
            preview: self.status.preview.as_ref(),
        };
        let bounds_w = self.logical_w as f32;
        let bounds_h = self.logical_h as f32;

        let Some(pixmap) = self.pixmap.as_mut() else {
            return;
        };
        layout.draw(pixmap, chrome, bounds_w, bounds_h, text, scale_f);

        let stride = (phys_w * 4) as i32;
        let Ok((buffer, canvas)) = self.pool.create_buffer(
            phys_w as i32,
            phys_h as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };
        theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);

        let wl_surface = self.layer.wl_surface();
        if let Some(vp) = &self.viewport {
            wl_surface.set_buffer_scale(1);
            vp.set_destination(self.logical_w as i32, self.logical_h as i32);
        } else {
            wl_surface.set_buffer_scale(self.integer_scale.max(1));
        }

        wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
        wl_surface.frame(qh, wl_surface.clone());
        if buffer.attach_to(wl_surface).is_ok() {
            self.layer.commit();
            self.needs_redraw = false;
            self.frame_pending = true;
        }
    }
}
