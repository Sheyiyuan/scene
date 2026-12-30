//! Software rendering and Wayland buffer commit for [`PinWindow`].

use std::time::Instant;

use smithay_client_toolkit::shell::WaylandSurface;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
use wayland_client::{QueueHandle, protocol::wl_shm};

use crate::{
    action::{Action, Keymap},
    annotate::PreviewViewport,
    geometry::{PinTransform, physical_size},
    image_io::RgbaImage,
    text::TextEngine,
    theme::{self, PANEL_RADIUS, rgba_tuple, rgba_with_alpha},
    wayland::{
        DaemonState,
        editor::CanvasEditor,
        toolbar::draw_tooltip,
        vision::{PinOcrOverlay, TransientStatus, draw_status_pill},
    },
};

use super::window::{CLOSE_BADGE_OFFSET, PinWindow};

impl PinWindow {
    pub fn draw(&mut self, keymap: &Keymap, text: &mut TextEngine, qh: &QueueHandle<DaemonState>) {
        let Some(surf) = self.surface.as_mut() else {
            return;
        };
        if !surf.configured || surf.frame_pending {
            return;
        }

        let (sw, sh) = self.transform.surface_size();
        let scale = surf.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(sw, sh, scale);
        if phys_w == 0 || phys_h == 0 {
            return;
        }

        let need_new_pixmap = surf
            .pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if need_new_pixmap {
            surf.pixmap = Pixmap::new(phys_w, phys_h);
        }
        let Some(pixmap) = surf.pixmap.as_mut() else {
            return;
        };

        render_pin_to_pixmap(
            &self.transform,
            &self.image,
            &mut self.editor,
            self.annotating,
            self.hovered,
            self.close_hovered,
            self.ocr_overlay.as_ref(),
            self.vision_status.as_ref(),
            pixmap,
            scale_f,
            keymap,
            text,
        );

        // 5. Commit ARGB8888 buffer to Wayland surface.
        let stride = (phys_w * 4) as i32;
        let Ok((buffer, canvas)) = surf.pool.create_buffer(
            phys_w as i32,
            phys_h as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };

        theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);

        let wl_surface = surf.layer.wl_surface();
        if let Some(vp) = &surf.viewport {
            wl_surface.set_buffer_scale(1);
            vp.set_destination(sw as i32, sh as i32);
        } else {
            wl_surface.set_buffer_scale(surf.integer_scale.max(1));
        }

        wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
        wl_surface.frame(qh, wl_surface.clone());
        if buffer.attach_to(wl_surface).is_ok() {
            surf.layer.commit();
            surf.needs_redraw = false;
            surf.frame_pending = true;
        }
    }

    #[cfg(test)]
    pub(super) fn render_to_pixmap(
        &mut self,
        pixmap: &mut Pixmap,
        scale_f: f32,
        keymap: &Keymap,
        text: &mut TextEngine,
    ) {
        render_pin_to_pixmap(
            &self.transform,
            &self.image,
            &mut self.editor,
            self.annotating,
            self.hovered,
            self.close_hovered,
            self.ocr_overlay.as_ref(),
            self.vision_status.as_ref(),
            pixmap,
            scale_f,
            keymap,
            text,
        );
    }
}

pub(super) fn effective_pin_alpha(transform: &PinTransform) -> f32 {
    if transform.ghost {
        (transform.alpha * 0.80).clamp(0.12, 0.80)
    } else {
        transform.alpha
    }
}

pub(super) fn collapsed_thumbnail_rect(
    pad: f32,
    cw: u32,
    ch: u32,
    img_w: u32,
    img_h: u32,
) -> (f32, f32, f32, f32) {
    let inner_pad = 4.0_f32;
    let avail_w = (cw as f32 - inner_pad * 2.0).max(1.0);
    let avail_h = (ch as f32 - inner_pad * 2.0).max(1.0);
    let src_ratio = img_w as f32 / img_h.max(1) as f32;
    let (fit_w, fit_h) = if src_ratio >= 1.0 {
        (avail_w, (avail_w / src_ratio).max(1.0))
    } else {
        ((avail_h * src_ratio).max(1.0), avail_h)
    };
    let fx = pad + (cw as f32 - fit_w) * 0.5;
    let fy = pad + (ch as f32 - fit_h) * 0.5;
    (fx, fy, fit_w, fit_h)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_pin_to_pixmap(
    transform: &PinTransform,
    image: &RgbaImage,
    editor: &mut CanvasEditor,
    annotating: bool,
    hovered: bool,
    close_hovered: bool,
    ocr_overlay: Option<&PinOcrOverlay>,
    vision_status: Option<&TransientStatus>,
    pixmap: &mut Pixmap,
    scale_f: f32,
    keymap: &Keymap,
    text: &mut TextEngine,
) {
    let (sw, sh) = transform.surface_size();
    let (cw, ch) = transform.content_size();
    let pad = transform.shadow_pad as f32;

    pixmap.fill(Color::TRANSPARENT);

    let pal = theme::palette();
    let eff_alpha = effective_pin_alpha(transform);
    let corner_r = if transform.collapsed {
        PANEL_RADIUS
    } else {
        6.0
    };

    // 1. Soft elevation shadow behind the card (skipped if nearly invisible).
    if eff_alpha > 0.25 {
        theme::draw_soft_shadow(pixmap, pad, pad, cw as f32, ch as f32, corner_r, scale_f);
    }

    let dst_x = (pad * scale_f).round() as i32;
    let dst_y = (pad * scale_f).round() as i32;
    let dst_w = ((cw as f32) * scale_f).round().max(1.0) as u32;
    let dst_h = ((ch as f32) * scale_f).round().max(1.0) as u32;
    let nearest = !transform.collapsed && transform.zoom >= 1.5;

    // 2. Image content.
    if transform.collapsed {
        let xf = Transform::from_scale(scale_f, scale_f);
        if let Some(bg_path) = theme::rounded_rect_path(pad, pad, cw as f32, ch as f32, corner_r) {
            let mut bg = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            bg.set_color_rgba8(
                pal.surface_bg[0],
                pal.surface_bg[1],
                pal.surface_bg[2],
                (f32::from(pal.surface_bg[3]) * eff_alpha).round() as u8,
            );
            pixmap.fill_path(&bg_path, &bg, FillRule::Winding, xf, None);
        }

        let (fx, fy, fit_w, fit_h) =
            collapsed_thumbnail_rect(pad, cw, ch, image.width, image.height);
        theme::blit_rgba_scaled_rounded(
            pixmap,
            &image.pixels,
            image.width,
            image.height,
            (fx * scale_f).round() as i32,
            (fy * scale_f).round() as i32,
            (fit_w * scale_f).round().max(1.0) as u32,
            (fit_h * scale_f).round().max(1.0) as u32,
            8.0 * scale_f,
            eff_alpha,
            false,
            transform.flipped_h,
        );

        if !transform.ghost && cw >= 24 && ch >= 24 {
            let dot_cx = pad + cw as f32 - 8.5;
            let dot_cy = pad + ch as f32 - 8.5;
            let dot_alpha = (255.0 * eff_alpha).round() as u8;
            if let Some(ring) = PathBuilder::from_circle(dot_cx, dot_cy, 4.4) {
                let mut ring_paint = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                ring_paint.set_color_rgba8(
                    pal.surface_bg[0],
                    pal.surface_bg[1],
                    pal.surface_bg[2],
                    dot_alpha,
                );
                pixmap.fill_path(&ring, &ring_paint, FillRule::Winding, xf, None);
            }
            if let Some(dot) = PathBuilder::from_circle(dot_cx, dot_cy, 2.8) {
                let mut dot_paint = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                dot_paint.set_color_rgba8(pal.accent[0], pal.accent[1], pal.accent[2], dot_alpha);
                pixmap.fill_path(&dot, &dot_paint, FillRule::Winding, xf, None);
            }
        }
    } else {
        theme::blit_rgba_scaled_rounded(
            pixmap,
            &image.pixels,
            image.width,
            image.height,
            dst_x,
            dst_y,
            dst_w,
            dst_h,
            corner_r * scale_f,
            eff_alpha,
            nearest,
            transform.flipped_h,
        );

        // 2b. Non-destructive vector annotations overlay (plus active draft & Fcitx5 text box).
        if !editor.doc.is_empty() || editor.draft.is_some() || editor.text_session.is_some() {
            let vp = PreviewViewport {
                dst_x: pad,
                dst_y: pad,
                base_logical_w: transform.base_w as f32,
                base_logical_h: transform.base_h as f32,
                zoom: transform.zoom,
                scale: scale_f,
                flip_h: transform.flipped_h,
                dst_phys_rect: Some((dst_x as f32, dst_y as f32, dst_w as f32, dst_h as f32)),
                clip_corner_radius: corner_r,
            };
            let _ = editor.render_on_pixmap(pixmap, image, &vp, annotating, text);
        }

        // 2c. Interactive clickable OCR text-box highlights (when active and not annotating).
        if !annotating
            && !transform.ghost
            && let Some(ocr) = ocr_overlay
        {
            ocr.render(pixmap, transform, scale_f, Instant::now());
        }
    }

    // 3. Border: crisp double-stroke in annotating mode, amber dashed in Ghost mode, else hairline.
    if transform.ghost {
        theme::draw_dashed_rounded_rect(
            pixmap,
            pad + 0.75,
            pad + 0.75,
            (cw as f32 - 1.5).max(1.0),
            (ch as f32 - 1.5).max(1.0),
            corner_r,
            rgba_with_alpha(pal.record_amber, 224),
            1.75,
            6.0,
            4.0,
            scale_f,
        );
    } else if annotating {
        if let Some(outer_path) = theme::rounded_rect_path(
            pad - 0.25,
            pad - 0.25,
            (cw as f32 + 0.5).max(1.0),
            (ch as f32 + 0.5).max(1.0),
            corner_r + 0.75,
        ) {
            let mut outer = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            outer.set_color_rgba8(
                pal.selection_outer[0],
                pal.selection_outer[1],
                pal.selection_outer[2],
                pal.selection_outer[3],
            );
            let outer_st = Stroke {
                width: 1.5,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &outer_path,
                &outer,
                &outer_st,
                Transform::from_scale(scale_f, scale_f),
                None,
            );
        }
        if let Some(border_path) = theme::rounded_rect_path(
            pad + 0.75,
            pad + 0.75,
            (cw as f32 - 1.5).max(1.0),
            (ch as f32 - 1.5).max(1.0),
            corner_r,
        ) {
            let mut paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            paint.set_color_rgba8(
                pal.selection_stroke[0],
                pal.selection_stroke[1],
                pal.selection_stroke[2],
                pal.selection_stroke[3],
            );
            let stroke = Stroke {
                width: 1.5,
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &border_path,
                &paint,
                &stroke,
                Transform::from_scale(scale_f, scale_f),
                None,
            );
        }
    } else if let Some(border_path) = theme::rounded_rect_path(
        pad + 0.5,
        pad + 0.5,
        cw as f32 - 1.0,
        ch as f32 - 1.0,
        corner_r,
    ) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        let bc = if hovered {
            pal.border_strong
        } else {
            pal.border_subtle
        };
        paint.set_color_rgba8(
            bc[0],
            bc[1],
            bc[2],
            ((f32::from(bc[3]) * eff_alpha).round() as u8).max(24),
        );
        let stroke = Stroke {
            width: (1.0 / scale_f).max(0.75),
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &border_path,
            &paint,
            &stroke,
            Transform::from_scale(scale_f, scale_f),
            None,
        );
    }

    // 4. Hover controls: top-left close badge + top-right zoom badge pill (hidden while annotating).
    if hovered && !transform.ghost && !annotating {
        let badge_cx = pad + CLOSE_BADGE_OFFSET as f32;
        let badge_cy = pad + CLOSE_BADGE_OFFSET as f32;
        theme::draw_close_badge(pixmap, badge_cx, badge_cy, 9.5, close_hovered, scale_f);

        if close_hovered && cw >= 110 && ch >= 44 {
            let sc = keymap.display_shortcut(Action::PinClose);
            // Place cleanly beside the close badge inside the pin card.
            let tip_anchor = (badge_cx + 16.0, badge_cy + 21.0, 56.0, 1.0);
            draw_tooltip(
                pixmap,
                tip_anchor,
                sw as f32,
                sh as f32,
                "关闭",
                sc.as_deref(),
                text,
                scale_f,
            );
        }

        if cw >= 92 && ch >= 40 {
            let badge = if transform.collapsed {
                "缩略".to_owned()
            } else {
                format!("{}%", (transform.zoom * 100.0).round() as u32)
            };
            let (tw, _) = text.measure_label(&badge, 10.5, true);
            let bw = (tw + 14.0).max(40.0);
            let bh = 20.0;
            let bx = pad + cw as f32 - bw - 6.0;
            let by = pad + 5.0;
            if bx > pad + 28.0 {
                theme::draw_capsule(pixmap, bx, by, bw, bh, PANEL_RADIUS, false, scale_f);
                text.draw_label_centered(
                    pixmap,
                    &badge,
                    bx,
                    by,
                    bw,
                    bh,
                    10.5,
                    true,
                    rgba_tuple(pal.text_primary),
                    scale_f,
                );
            }
        }
    }

    // 5. Transient OCR/QR loading or feedback pill.
    if let Some(status) = vision_status {
        draw_status_pill(
            pixmap,
            &status.message,
            (pad, pad, cw as f32, ch as f32),
            sw as f32,
            sh as f32,
            text,
            scale_f,
        );
    }
}
