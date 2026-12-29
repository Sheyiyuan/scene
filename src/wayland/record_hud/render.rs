//! Rendering for the outer-only `2px` recording viewfinder border and floating control capsule.

use std::time::Duration;

use smithay_client_toolkit::shell::WaylandSurface;
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
use wayland_client::{QueueHandle, protocol::wl_shm};

use crate::{
    geometry::physical_size,
    record::RecordFormat,
    text::TextEngine,
    theme::{self, ACCENT_LIME, IconKind, STATUS_RED, TEXT_PRIMARY, TEXT_SECONDARY},
    tray::format_elapsed_mm_ss,
    wayland::{DaemonState, toolbar::draw_tooltip},
};

use super::{RecordHud, RecordHudHit, RecordHudLayout, format_badge_label, tooltip_for_hud_hit};

/// Recording coral red accent (`#f43f5e`).
pub const RECORD_CORAL: (u8, u8, u8, u8) = (244, 63, 94, 255);
/// Hovered recording coral pill (`#fb5a76`).
const RECORD_CORAL_HOVER: (u8, u8, u8, u8) = (251, 90, 118, 255);
/// Paused amber accent (`#f59e0b`).
pub const RECORD_AMBER: (u8, u8, u8, u8) = (245, 158, 11, 255);
/// Finalizing accent (Scene lime `#c8f526`).
pub const RECORD_FINALIZING: (u8, u8, u8, u8) = ACCENT_LIME;

impl RecordHudLayout {
    /// Render the outer-only border, floating control capsule, and optional hover tooltip onto `pixmap`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        pixmap: &mut Pixmap,
        format: RecordFormat,
        elapsed: Duration,
        paused: bool,
        pulse_phase: u8,
        hovered: Option<RecordHudHit>,
        dragging: bool,
        bounds_w: f32,
        bounds_h: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        pixmap.fill(Color::TRANSPARENT);
        let xf = Transform::from_scale(scale, scale);

        // 1. Outer-only 2px border strictly outside `record_rect` (non-AA to prevent any edge bleed).
        let border_color = if self.finalizing {
            RECORD_FINALIZING
        } else if paused {
            RECORD_AMBER
        } else {
            RECORD_CORAL
        };
        let mut border_paint = Paint {
            anti_alias: false,
            ..Paint::default()
        };
        border_paint.set_color_rgba8(
            border_color.0,
            border_color.1,
            border_color.2,
            border_color.3,
        );
        for strip in self.border_strips.into_iter().flatten() {
            if let Some(r) = Rect::from_xywh(strip.0, strip.1, strip.2, strip.3) {
                pixmap.fill_rect(r, &border_paint, xf, None);
            }
        }

        // 2. SkyPath Apple Modern Dark floating control capsule.
        let (cx, cy, cw, ch) = self.capsule_rect;
        theme::draw_capsule(pixmap, cx, cy, cw, ch, ch * 0.5, true, scale);

        // 3. Left drag grip handle.
        if let Some((gx, gy, gw, gh)) = self.item_rect(RecordHudHit::DragHandle) {
            let is_hov = hovered == Some(RecordHudHit::DragHandle) || dragging;
            if is_hov
                && let Some(bg) =
                    theme::rounded_rect_path(gx + 1.0, gy + 2.0, gw - 2.0, gh - 4.0, 5.0)
            {
                let mut p = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                p.set_color_rgba8(255, 255, 255, 24);
                pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
            }
            let fg = if is_hov {
                TEXT_PRIMARY
            } else {
                (TEXT_SECONDARY.0, TEXT_SECONDARY.1, TEXT_SECONDARY.2, 175)
            };
            theme::draw_icon(
                pixmap,
                IconKind::GripVertical,
                gx + gw * 0.5,
                gy + gh * 0.5,
                13.5,
                fg,
                scale,
            );
        }

        // 4. Pulsing coral status dot (or steady amber when paused / steady lime when finalizing).
        let (dx, dy) = self.dot_center;
        let dot_rgba = if self.finalizing {
            RECORD_FINALIZING
        } else if paused {
            RECORD_AMBER
        } else {
            // Smooth triangle pulse across 8 ticks (150ms * 8 = 1.2s cycle).
            let step = pulse_phase % 8;
            let level = if step <= 4 { step } else { 8 - step }; // 0..=4
            let alpha = 120u8.saturating_add(level.saturating_mul(33));
            (RECORD_CORAL.0, RECORD_CORAL.1, RECORD_CORAL.2, alpha)
        };
        if !self.finalizing
            && !paused
            && let Some(halo) = PathBuilder::from_circle(dx, dy, 7.0)
        {
            let mut hp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            hp.set_color_rgba8(
                RECORD_CORAL.0,
                RECORD_CORAL.1,
                RECORD_CORAL.2,
                dot_rgba.3 / 4,
            );
            pixmap.fill_path(&halo, &hp, FillRule::Winding, xf, None);
        }
        if let Some(dot) = PathBuilder::from_circle(dx, dy, 4.3) {
            let mut dp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            dp.set_color_rgba8(dot_rgba.0, dot_rgba.1, dot_rgba.2, dot_rgba.3);
            pixmap.fill_path(&dot, &dp, FillRule::Winding, xf, None);
        }

        // 5. Monospace elapsed timer (`MM:SS`).
        let timer_label = format_elapsed_mm_ss(elapsed.as_secs());
        let (tx, ty, tw, th) = self.timer_rect;
        text.draw_label_centered(
            pixmap,
            &timer_label,
            tx,
            ty,
            tw,
            th,
            12.0,
            true,
            TEXT_PRIMARY,
            scale,
        );

        // 6. Compact format pill (`MP4` / `GIF` / `WebP` / `WebM`).
        let (fx, fy, fw, fh) = self.format_rect;
        if let Some(pill) = theme::rounded_rect_path(fx, fy, fw, fh, fh * 0.5) {
            let mut fill = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            fill.set_color_rgba8(255, 255, 255, 20);
            pixmap.fill_path(&pill, &fill, FillRule::Winding, xf, None);

            let mut border = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            border.set_color_rgba8(255, 255, 255, 36);
            let st = Stroke {
                width: (1.0 / scale.max(0.5)).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&pill, &border, &st, xf, None);
        }
        text.draw_label_centered(
            pixmap,
            format_badge_label(format),
            fx,
            fy,
            fw,
            fh,
            9.5,
            true,
            TEXT_SECONDARY,
            scale,
        );

        // 7. Subtle vertical divider.
        let sep_w = (1.0 / scale.max(0.5)).max(0.8);
        if let Some(r) = Rect::from_xywh(self.sep_x - sep_w * 0.5, cy + 9.0, sep_w, ch - 18.0) {
            let mut sep_paint = Paint::default();
            sep_paint.set_color_rgba8(255, 255, 255, 34);
            pixmap.fill_rect(r, &sep_paint, xf, None);
        }

        // 8. Right-hand controls (or `"保存中…"` feedback while finalizing).
        if self.finalizing {
            let (ax, ay, aw, ah) = self.actions_rect;
            text.draw_label_centered(
                pixmap,
                "保存中…",
                ax,
                ay,
                aw,
                ah,
                11.5,
                false,
                RECORD_FINALIZING,
                scale,
            );
        } else {
            // Pause / Play toggle button.
            if let Some((px, py, pw, ph)) = self.item_rect(RecordHudHit::PauseToggle) {
                let is_hov = hovered == Some(RecordHudHit::PauseToggle);
                theme::draw_pill_button(pixmap, px, py, pw, ph, is_hov, false, false, scale);
                let (icon, fg) = if paused {
                    (IconKind::Play, RECORD_AMBER)
                } else {
                    (IconKind::Pause, TEXT_PRIMARY)
                };
                theme::draw_icon(pixmap, icon, px + pw * 0.5, py + ph * 0.5, 13.0, fg, scale);
            }

            // Solid coral Stop button (`IconKind::StopRecord` + `"停止"`).
            if let Some((sx, sy, sw, sh)) = self.item_rect(RecordHudHit::Stop) {
                let is_hov = hovered == Some(RecordHudHit::Stop);
                let fill_rgba = if is_hov {
                    RECORD_CORAL_HOVER
                } else {
                    RECORD_CORAL
                };
                if let Some(path) = theme::rounded_rect_path(sx, sy, sw, sh, sh * 0.5) {
                    let mut p = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    p.set_color_rgba8(fill_rgba.0, fill_rgba.1, fill_rgba.2, fill_rgba.3);
                    pixmap.fill_path(&path, &p, FillRule::Winding, xf, None);

                    let mut b = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    b.set_color_rgba8(255, 255, 255, if is_hov { 64 } else { 42 });
                    let st = Stroke {
                        width: (1.0 / scale.max(0.5)).max(0.75),
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&path, &b, &st, xf, None);
                }
                let white = (255, 255, 255, 255);
                theme::draw_icon(
                    pixmap,
                    IconKind::StopRecord,
                    sx + 15.0,
                    sy + sh * 0.5,
                    13.0,
                    white,
                    scale,
                );
                text.draw_label_centered(
                    pixmap,
                    "停止",
                    sx + 23.0,
                    sy,
                    sw - 27.0,
                    sh,
                    11.5,
                    false,
                    white,
                    scale,
                );
            }

            // Cancel (`×`) button.
            if let Some((kx, ky, kw, kh)) = self.item_rect(RecordHudHit::Cancel) {
                let is_hov = hovered == Some(RecordHudHit::Cancel);
                theme::draw_pill_button(pixmap, kx, ky, kw, kh, is_hov, false, true, scale);
                let fg = if is_hov {
                    (255, 255, 255, 255)
                } else {
                    STATUS_RED
                };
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

        // 9. Concise hover tooltip (suppressed while dragging).
        if !dragging
            && let Some(hit) = hovered
            && let Some(anchor) = self.item_rect(hit)
        {
            let label = tooltip_for_hud_hit(hit, paused);
            draw_tooltip(pixmap, anchor, bounds_w, bounds_h, label, None, text, scale);
        }
    }
}

impl RecordHud {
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
        let format = self.format;
        let elapsed = self.elapsed;
        let paused = self.paused;
        let pulse_phase = self.pulse_phase;
        let hovered = self.hovered;
        let dragging = self.drag_ctrl.is_dragging();
        let bounds_w = self.logical_w as f32;
        let bounds_h = self.logical_h as f32;

        let Some(pixmap) = self.pixmap.as_mut() else {
            return;
        };
        layout.draw(
            pixmap,
            format,
            elapsed,
            paused,
            pulse_phase,
            hovered,
            dragging,
            bounds_w,
            bounds_h,
            text,
            scale_f,
        );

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
