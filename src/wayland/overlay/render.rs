//! Physical-pixel rendering for [`CaptureOverlay`] monitors: dimmed backdrop,
//! transparent live-mode cutout, selection chrome & dimension pill, toolbar overlay,
//! and 8x pixel magnifier card.

use std::time::Instant;

use smithay_client_toolkit::shell::WaylandSurface;
use tiny_skia::{BlendMode, Color, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
use wayland_client::{QueueHandle, protocol::wl_shm};

use crate::{
    action::Keymap,
    annotate::PreviewViewport,
    geometry::{RectI, normalize_rect, physical_size, place_magnifier},
    text::TextEngine,
    theme::{self, MAGNIFIER_CARD_H, MAGNIFIER_CARD_W, PANEL_RADIUS, rgba_tuple},
};

use super::super::{
    DaemonState,
    vision::{draw_qr_focus_bracket, draw_status_pill},
};
use super::{CaptureOverlay, OverlayPhase, state::sample_physical_coords};

impl CaptureOverlay {
    /// Immediately commit 100% transparent buffers to every configured monitor, bypassing
    /// `frame_pending` so the overlay disappears cleanly before PipeWire captures a live frame.
    pub fn force_draw_transparent_all(&mut self, qh: &QueueHandle<DaemonState>) {
        for mon in &mut self.monitors {
            if !mon.configured {
                continue;
            }
            let scale = mon.effective_scale();
            let (phys_w, phys_h) = physical_size(mon.logical_w, mon.logical_h, scale);
            if phys_w == 0 || phys_h == 0 || !mon.ensure_pixmap(phys_w, phys_h) {
                continue;
            }
            let Some(pixmap) = mon.pixmap.as_mut() else {
                continue;
            };
            pixmap.fill(Color::TRANSPARENT);

            let stride = (phys_w * 4) as i32;
            let Ok((buffer, canvas)) = mon.pool.create_buffer(
                phys_w as i32,
                phys_h as i32,
                stride,
                wl_shm::Format::Argb8888,
            ) else {
                continue;
            };
            theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);

            let wl_surface = mon.layer.wl_surface();
            if let Some(vp) = &mon.viewport {
                wl_surface.set_buffer_scale(1);
                vp.set_destination(mon.logical_w as i32, mon.logical_h as i32);
            } else {
                wl_surface.set_buffer_scale(mon.integer_scale.max(1));
            }
            wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
            if !mon.frame_pending {
                wl_surface.frame(qh, wl_surface.clone());
                mon.frame_pending = true;
            }
            if buffer.attach_to(wl_surface).is_ok() {
                mon.layer.commit();
                mon.needs_redraw = false;
            }
        }
    }

    pub fn draw_monitor(
        &mut self,
        monitor_idx: usize,
        keymap: &Keymap,
        text: &mut TextEngine,
        qh: &QueueHandle<DaemonState>,
    ) {
        let Some(mon) = self.monitors.get(monitor_idx) else {
            return;
        };
        if !mon.configured || mon.frame_pending {
            return;
        }

        let now = Instant::now();
        let phase = self.phase;
        let standalone = self.standalone;
        let live_mode = self.live_mode && !standalone;
        let capturing_live = self.capturing_live_frame;
        let cursor_here = self.cursor_monitor == Some(monitor_idx);
        let cursor_pos = self.cursor_pos;
        let show_rgb = self.show_rgb;
        let hovered_toolbar = self.hovered_toolbar;
        let toolbar_mode = self.toolbar_mode();
        let toolbar_state = self.toolbar_state();
        let selected_rect = match phase {
            OverlayPhase::Selected {
                monitor_idx: sel_mon,
                rect,
            } if sel_mon == monitor_idx => Some(rect),
            _ => None,
        };
        let toolbar_layout = selected_rect.map(|rect| self.toolbar_layout(monitor_idx, rect));
        let qr_pill_layout = selected_rect.and_then(|rect| self.qr_pill_layout(monitor_idx, rect));
        let focused_qr_hit = if qr_pill_layout.is_some() {
            self.focused_qr_hit().cloned()
        } else {
            None
        };
        let qr_crop_size = selected_rect.and_then(|rect| {
            self.cached_crop
                .as_ref()
                .filter(|(m, r, _)| *m == monitor_idx && *r == rect)
                .map(|(_, _, img)| (img.width, img.height))
        });
        let hovered_qr_pill = self.hovered_qr_pill;
        let ocr_status_msg = self.ocr_status.as_ref().map(|st| st.message.clone());

        // Fast transparent path while capturing a live frame or on sibling monitors in Live Mode.
        let is_sibling_in_live = live_mode
            && !matches!(
                phase,
                OverlayPhase::Selected {
                    monitor_idx: sel_mon,
                    ..
                } if sel_mon == monitor_idx
            );
        if capturing_live || is_sibling_in_live {
            let mon = &mut self.monitors[monitor_idx];
            let scale = mon.effective_scale();
            let (phys_w, phys_h) = physical_size(mon.logical_w, mon.logical_h, scale);
            if phys_w == 0 || phys_h == 0 || !mon.ensure_pixmap(phys_w, phys_h) {
                return;
            }
            let Some(pixmap) = mon.pixmap.as_mut() else {
                return;
            };
            pixmap.fill(Color::TRANSPARENT);
            let stride = (phys_w * 4) as i32;
            let Ok((buffer, canvas)) = mon.pool.create_buffer(
                phys_w as i32,
                phys_h as i32,
                stride,
                wl_shm::Format::Argb8888,
            ) else {
                return;
            };
            theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);
            let wl_surface = mon.layer.wl_surface();
            if let Some(vp) = &mon.viewport {
                wl_surface.set_buffer_scale(1);
                vp.set_destination(mon.logical_w as i32, mon.logical_h as i32);
            } else {
                wl_surface.set_buffer_scale(mon.integer_scale.max(1));
            }
            wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
            wl_surface.frame(qh, wl_surface.clone());
            if buffer.attach_to(wl_surface).is_ok() {
                mon.layer.commit();
                mon.needs_redraw = false;
                mon.frame_pending = true;
            }
            return;
        }

        // Pre-prepare cropped base image when annotations need Mosaic/Loupe sampling (frozen mode only).
        let annotation_crop = if live_mode {
            None
        } else {
            match phase {
                OverlayPhase::Selected {
                    monitor_idx: idx,
                    rect,
                }
                | OverlayPhase::Adjusting {
                    monitor_idx: idx,
                    current_rect: rect,
                    ..
                } if idx == monitor_idx
                    && (!self.editor.doc.is_empty()
                        || self.editor.draft.is_some()
                        || self.editor.text_session.is_some()) =>
                {
                    self.ensure_crop_image(idx, rect)
                }
                _ => None,
            }
        };

        let mon = &mut self.monitors[monitor_idx];
        let scale = mon.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(mon.logical_w, mon.logical_h, scale);
        if phys_w == 0 || phys_h == 0 {
            return;
        }

        if live_mode {
            if !mon.ensure_pixmap(phys_w, phys_h) {
                return;
            }
        } else if !mon.ensure_cached_backgrounds(phys_w, phys_h) {
            return;
        }

        let Some(pixmap) = mon.pixmap.as_mut() else {
            return;
        };

        // 1. Background layer.
        if live_mode {
            pixmap.fill(Color::from_rgba8(10, 12, 16, 118));
        } else if standalone {
            pixmap.fill(Color::from_rgba8(12, 14, 18, 192));
        } else if let Some(dimmed) = mon.cache.dimmed_pixmap.as_ref() {
            pixmap.data_mut().copy_from_slice(dimmed.data());
        }

        // 2. Active selection / standalone image card.
        let clear_rect = match phase {
            OverlayPhase::HoverSnap {
                hovered_window: Some((idx, rect)),
            } if idx == monitor_idx => Some((rect, true)),
            OverlayPhase::DraggingNew {
                monitor_idx: idx,
                anchor_x,
                anchor_y,
                current_x,
                current_y,
                moved,
            } if idx == monitor_idx && moved => {
                let r = normalize_rect(anchor_x, anchor_y, current_x, current_y);
                (!r.is_empty()).then_some((r, false))
            }
            OverlayPhase::Selected {
                monitor_idx: idx,
                rect,
            } if idx == monitor_idx => Some((rect, false)),
            OverlayPhase::Adjusting {
                monitor_idx: idx,
                current_rect,
                ..
            } if idx == monitor_idx => Some((current_rect, false)),
            _ => None,
        };

        if let Some((rect, is_hover_snap)) = clear_rect {
            let rx = rect.x as f32;
            let ry = rect.y as f32;
            let rw = rect.w as f32;
            let rh = rect.h as f32;

            if live_mode {
                // Punch a 100% transparent live hole so underlying video/apps run unobstructed.
                if let Some(hole) = Rect::from_xywh(rx, ry, rw, rh) {
                    let mut clear_paint = Paint {
                        blend_mode: BlendMode::Source,
                        anti_alias: false,
                        ..Paint::default()
                    };
                    clear_paint.set_color(Color::TRANSPARENT);
                    pixmap.fill_rect(
                        hole,
                        &clear_paint,
                        Transform::from_scale(scale_f, scale_f),
                        None,
                    );
                }
            } else if standalone {
                theme::draw_soft_shadow(pixmap, rx, ry, rw, rh, 8.0, scale_f);
                theme::blit_rgba_scaled_rounded(
                    pixmap,
                    &mon.image.pixels,
                    mon.image.width,
                    mon.image.height,
                    (rx * scale_f).round() as i32,
                    (ry * scale_f).round() as i32,
                    (rw * scale_f).round().max(1.0) as u32,
                    (rh * scale_f).round().max(1.0) as u32,
                    8.0 * scale_f,
                    1.0,
                    false,
                    false,
                );
            } else if let Some(base) = mon.cache.base_pixmap.as_ref() {
                copy_rect_from_base(pixmap, base, rect, mon.logical_w, mon.logical_h);
            }

            // 2b. Render non-destructive vector annotations + live draft + Fcitx5 text box.
            if !is_hover_snap {
                if live_mode && !self.editor.doc.is_empty() {
                    let vp = PreviewViewport {
                        dst_x: rx,
                        dst_y: ry,
                        base_logical_w: rw,
                        base_logical_h: rh,
                        zoom: 1.0,
                        scale: scale_f,
                        flip_h: false,
                        dst_phys_rect: Some((
                            rx * scale_f,
                            ry * scale_f,
                            rw * scale_f,
                            rh * scale_f,
                        )),
                        clip_corner_radius: 0.0,
                    };
                    let _ = self
                        .editor
                        .render_on_pixmap_opt_base(pixmap, None, &vp, false, text);
                } else if let Some(crop_img) = annotation_crop.as_ref() {
                    let (dst_phys_rect, clip_corner_radius) = if standalone {
                        (
                            Some((
                                (rx * scale_f).round(),
                                (ry * scale_f).round(),
                                (rw * scale_f).round().max(1.0),
                                (rh * scale_f).round().max(1.0),
                            )),
                            8.0,
                        )
                    } else {
                        let sx = phys_w as f32 / mon.logical_w.max(1) as f32;
                        let sy = phys_h as f32 / mon.logical_h.max(1) as f32;
                        (Some((rx * sx, ry * sy, rw * sx, rh * sy)), 0.0)
                    };
                    let vp = PreviewViewport {
                        dst_x: rx,
                        dst_y: ry,
                        base_logical_w: rw,
                        base_logical_h: rh,
                        zoom: 1.0,
                        scale: scale_f,
                        flip_h: false,
                        dst_phys_rect,
                        clip_corner_radius,
                    };
                    let _ = self
                        .editor
                        .render_on_pixmap(pixmap, crop_img, &vp, true, text);
                }
            }

            let pal = theme::palette();
            if is_hover_snap {
                if let Some(r) = Rect::from_xywh(rx, ry, rw, rh) {
                    let xf = Transform::from_scale(scale_f, scale_f);
                    let mut tint = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    tint.set_color_rgba8(
                        pal.selection_stroke[0],
                        pal.selection_stroke[1],
                        pal.selection_stroke[2],
                        18,
                    );
                    pixmap.fill_rect(r, &tint, xf, None);

                    let path = PathBuilder::from_rect(r);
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
                        width: 3.5,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&path, &outer, &outer_st, xf, None);
                }
                theme::draw_dashed_rounded_rect(
                    pixmap,
                    rx,
                    ry,
                    rw,
                    rh,
                    4.0,
                    rgba_tuple(pal.selection_stroke),
                    1.75,
                    7.0,
                    4.5,
                    scale_f,
                );
            } else if live_mode {
                theme::draw_selection_border_only(pixmap, rx, ry, rw, rh, scale_f);
            } else if standalone {
                if let Some(outer) =
                    theme::rounded_rect_path(rx - 0.75, ry - 0.75, rw + 1.5, rh + 1.5, 8.75)
                {
                    let mut op = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    op.set_color_rgba8(
                        pal.selection_outer[0],
                        pal.selection_outer[1],
                        pal.selection_outer[2],
                        pal.selection_outer[3],
                    );
                    let ost = Stroke {
                        width: 1.5,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &outer,
                        &op,
                        &ost,
                        Transform::from_scale(scale_f, scale_f),
                        None,
                    );
                }
                if let Some(border) = theme::rounded_rect_path(rx, ry, rw, rh, 8.0) {
                    let mut bp = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    bp.set_color_rgba8(
                        pal.selection_stroke[0],
                        pal.selection_stroke[1],
                        pal.selection_stroke[2],
                        230,
                    );
                    let st = Stroke {
                        width: 1.5,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &border,
                        &bp,
                        &st,
                        Transform::from_scale(scale_f, scale_f),
                        None,
                    );
                }
            } else {
                theme::draw_selection_chrome(pixmap, rx, ry, rw, rh, scale_f);
            }

            // Dimension pill above top-left corner of the selection (clean centered label).
            let (phys_sel_w, phys_sel_h) = if standalone {
                (mon.image.width, mon.image.height)
            } else {
                let w = ((rect.w as f64) * (mon.image.width as f64) / (mon.logical_w as f64))
                    .round()
                    .max(1.0) as u32;
                let h = ((rect.h as f64) * (mon.image.height as f64) / (mon.logical_h as f64))
                    .round()
                    .max(1.0) as u32;
                (w, h)
            };
            let dim_label = format!("{phys_sel_w} × {phys_sel_h} px");
            let (tw, _) = text.measure_label(&dim_label, 11.5, true);
            let pad_x = 10.0_f32;
            let pill_w = (tw + pad_x * 2.0).max(84.0);
            let pill_h = 24.0;
            let pill_x = rx.clamp(6.0, (mon.logical_w as f32 - pill_w - 6.0).max(6.0));
            let pill_y = if ry >= pill_h + 10.0 {
                ry - pill_h - 8.0
            } else {
                (ry + 8.0).min((mon.logical_h as f32 - pill_h - 6.0).max(6.0))
            };
            theme::draw_capsule(
                pixmap,
                pill_x,
                pill_y,
                pill_w,
                pill_h,
                PANEL_RADIUS,
                true,
                scale_f,
            );
            text.draw_label_centered(
                pixmap,
                &dim_label,
                pill_x + pad_x,
                pill_y,
                pill_w - pad_x * 2.0,
                pill_h,
                11.5,
                true,
                rgba_tuple(pal.text_primary),
                scale_f,
            );
        }

        // 3. Shared CaptureDeck + animated AnnotationPalette & popovers in Selected state.
        let cursor_on_toolbar = toolbar_layout
            .as_ref()
            .is_some_and(|l| l.contains_any_capsule(cursor_pos.0, cursor_pos.1));
        if let (Some(toolbar), Some(sel_rect)) = (toolbar_layout.as_ref(), selected_rect) {
            if let (Some(hit), Some(crop_size)) = (focused_qr_hit.as_ref(), qr_crop_size) {
                draw_qr_focus_bracket(pixmap, hit, sel_rect, crop_size, scale_f);
            }
            if let Some(search_caret) = self.toolbar_anim.draw_overlay_layers(
                pixmap,
                toolbar,
                &toolbar_state,
                toolbar_mode,
                sel_rect,
                hovered_toolbar,
                text,
                scale_f,
                now,
            ) {
                self.editor.font_picker.last_caret_rect = Some(search_caret);
            }
            toolbar.draw_hover_tooltip(
                pixmap,
                hovered_toolbar,
                toolbar_mode,
                keymap,
                mon.logical_w as f32,
                mon.logical_h as f32,
                text,
                scale_f,
            );
            if let Some(qr_pill) = qr_pill_layout.as_ref() {
                qr_pill.draw(
                    pixmap,
                    hovered_qr_pill,
                    mon.logical_w as f32,
                    mon.logical_h as f32,
                    text,
                    scale_f,
                );
            }
            if let Some(msg) = ocr_status_msg.as_deref() {
                let anchor = (
                    sel_rect.x as f32,
                    sel_rect.y as f32,
                    sel_rect.w as f32,
                    sel_rect.h as f32,
                );
                draw_status_pill(
                    pixmap,
                    msg,
                    anchor,
                    mon.logical_w as f32,
                    mon.logical_h as f32,
                    text,
                    scale_f,
                );
            }
        }

        // 4. 8x physical-pixel magnifier card near cursor (ONLY when annotation Eyedropper is active).
        let show_magnifier = should_show_magnifier_card(
            live_mode,
            cursor_here,
            cursor_on_toolbar,
            hovered_toolbar.is_none(),
            self.editor.is_text_editing(),
            self.editor.eyedropper_active(),
        );
        if show_magnifier {
            let cx = cursor_pos.0.round() as i32;
            let cy = cursor_pos.1.round() as i32;
            let (card_x, card_y) = place_magnifier(
                cx,
                cy,
                MAGNIFIER_CARD_W.ceil() as u32,
                MAGNIFIER_CARD_H.ceil() as u32,
                mon.logical_w,
                mon.logical_h,
            );
            let (sample_px, sample_py) = if standalone {
                if let OverlayPhase::Selected { rect, .. } = phase {
                    sample_physical_coords(
                        mon.image.width,
                        mon.image.height,
                        rect.w.max(1),
                        rect.h.max(1),
                        cursor_pos.0 - rect.x as f64,
                        cursor_pos.1 - rect.y as f64,
                    )
                } else {
                    (0, 0)
                }
            } else {
                sample_physical_coords(
                    mon.image.width,
                    mon.image.height,
                    mon.logical_w,
                    mon.logical_h,
                    cursor_pos.0,
                    cursor_pos.1,
                )
            };
            theme::draw_magnifier_card(
                pixmap,
                text,
                card_x as f32,
                card_y as f32,
                &mon.image.pixels,
                mon.image.width,
                mon.image.height,
                sample_px,
                sample_py,
                cx + mon.display.rect.x,
                cy + mon.display.rect.y,
                show_rgb,
                scale_f,
            );
        }

        if matches!(phase, OverlayPhase::HoverSnap { .. }) && cursor_here && !live_mode {
            draw_cursor_crosshair(pixmap, cursor_pos.0 as f32, cursor_pos.1 as f32, scale_f);
        }

        // 5. Commit ARGB8888 buffer to Wayland surface.
        let stride = (phys_w * 4) as i32;
        let Ok((buffer, canvas)) = mon.pool.create_buffer(
            phys_w as i32,
            phys_h as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };

        theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);

        let wl_surface = mon.layer.wl_surface();
        if let Some(vp) = &mon.viewport {
            wl_surface.set_buffer_scale(1);
            vp.set_destination(mon.logical_w as i32, mon.logical_h as i32);
        } else {
            wl_surface.set_buffer_scale(mon.integer_scale.max(1));
        }

        wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
        wl_surface.frame(qh, wl_surface.clone());
        if buffer.attach_to(wl_surface).is_ok() {
            mon.layer.commit();
            mon.needs_redraw =
                selected_rect.is_some() && self.toolbar_anim.has_active_animations(now);
            mon.frame_pending = true;
        }
    }
}

/// Return `true` only when the 8x pixel magnifier / color-picker card should be rendered.
///
/// Suppressed during normal region selection (`HoverSnap`, `DraggingNew`, `Adjusting`, or
/// `Selected` without eyedropper) and shown strictly when the user explicitly activates the
/// annotation Eyedropper tool.
pub(super) const fn should_show_magnifier_card(
    live_mode: bool,
    cursor_here: bool,
    cursor_on_toolbar: bool,
    hovered_toolbar_none: bool,
    text_editing: bool,
    eyedropper_active: bool,
) -> bool {
    !live_mode
        && cursor_here
        && !cursor_on_toolbar
        && hovered_toolbar_none
        && !text_editing
        && eyedropper_active
}

fn copy_rect_from_base(
    dst: &mut Pixmap,
    base: &Pixmap,
    rect: RectI,
    logical_w: u32,
    logical_h: u32,
) {
    let pw = dst.width();
    let ph = dst.height();
    if pw == 0 || ph == 0 || logical_w == 0 || logical_h == 0 || rect.is_empty() {
        return;
    }

    let x0 = ((rect.x.max(0) as u64 * pw as u64) / logical_w as u64).min(pw as u64) as usize;
    let y0 = ((rect.y.max(0) as u64 * ph as u64) / logical_h as u64).min(ph as u64) as usize;
    let x1 = ((rect.right().max(0) as u64 * pw as u64).div_ceil(logical_w as u64)).min(pw as u64)
        as usize;
    let y1 = ((rect.bottom().max(0) as u64 * ph as u64).div_ceil(logical_h as u64)).min(ph as u64)
        as usize;

    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let stride = pw as usize * 4;
    let row_bytes = (x1 - x0) * 4;
    let x_off = x0 * 4;
    let src_data = base.data();
    let dst_data = dst.data_mut();
    for y in y0..y1 {
        let start = y * stride + x_off;
        dst_data[start..start + row_bytes].copy_from_slice(&src_data[start..start + row_bytes]);
    }
}

fn draw_cursor_crosshair(pixmap: &mut Pixmap, cx: f32, cy: f32, scale: f32) {
    let xf = Transform::from_scale(scale, scale);
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 8.0, cy);
    pb.line_to(cx - 2.5, cy);
    pb.move_to(cx + 2.5, cy);
    pb.line_to(cx + 8.0, cy);
    pb.move_to(cx, cy - 8.0);
    pb.line_to(cx, cy - 2.5);
    pb.move_to(cx, cy + 2.5);
    pb.line_to(cx, cy + 8.0);
    if let Some(path) = pb.finish() {
        let mut dark = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        dark.set_color(Color::from_rgba8(0, 0, 0, 180));
        let st_dark = Stroke {
            width: 2.5,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &dark, &st_dark, xf, None);

        let mut light = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        light.set_color(Color::from_rgba8(255, 255, 255, 240));
        let st_light = Stroke {
            width: 1.2,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &light, &st_light, xf, None);
    }
}
