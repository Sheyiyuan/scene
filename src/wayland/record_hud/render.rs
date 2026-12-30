//! Rendering for the clipped live annotations, outer-only `2px` recording viewfinder border,
//! floating control capsule, and interactive annotation toolbar.

use std::time::Duration;

use smithay_client_toolkit::shell::WaylandSurface;
use tiny_skia::{
    Color, FillRule, Paint, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform,
};
use wayland_client::{QueueHandle, protocol::wl_shm};

use crate::{
    action::Keymap,
    annotate::PreviewViewport,
    geometry::{RectI, physical_size},
    record::RecordFormat,
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, rgba_tuple, rgba_with_alpha},
    tray::format_elapsed_mm_ss,
    wayland::{
        DaemonState,
        editor::CanvasEditor,
        toolbar::{ToolbarMode, draw_tooltip},
    },
};

use super::{RecordHud, RecordHudHit, RecordHudLayout, format_badge_label, tooltip_for_hud_hit};

/// Visual state passed into [`RecordHudLayout::draw`] / [`RecordHudLayout::draw_chrome`].
#[derive(Debug, Clone, Copy)]
pub struct RecordHudChromeState {
    pub format: RecordFormat,
    pub elapsed: Duration,
    pub paused: bool,
    pub pulse_phase: u8,
    pub annotating: bool,
    pub has_annotations: bool,
    pub snapshot_flash: bool,
    pub hovered: Option<RecordHudHit>,
    pub dragging: bool,
}

/// Render `editor` annotations strictly clipped to the interior physical pixels of `record_rect`
/// onto `target`, reusing `annot_cache` across frames to avoid per-frame allocations.
pub fn draw_clipped_annotations(
    target: &mut Pixmap,
    annot_cache: &mut Option<Pixmap>,
    record_rect: RectI,
    editor: &mut CanvasEditor,
    show_selection: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    if record_rect.is_empty() || !scale.is_finite() || scale <= 0.01 {
        return;
    }
    let tw = target.width() as f32;
    let th = target.height() as f32;
    let clip_x0 = (record_rect.x as f32 * scale).ceil().clamp(0.0, tw) as u32;
    let clip_y0 = (record_rect.y as f32 * scale).ceil().clamp(0.0, th) as u32;
    let clip_x1 = (record_rect.right() as f32 * scale)
        .floor()
        .clamp(clip_x0 as f32, tw) as u32;
    let clip_y1 = (record_rect.bottom() as f32 * scale)
        .floor()
        .clamp(clip_y0 as f32, th) as u32;
    let clip_w = clip_x1.saturating_sub(clip_x0);
    let clip_h = clip_y1.saturating_sub(clip_y0);
    if clip_w == 0 || clip_h == 0 {
        return;
    }

    let need_alloc = annot_cache
        .as_ref()
        .is_none_or(|p| p.width() != clip_w || p.height() != clip_h);
    if need_alloc {
        *annot_cache = Pixmap::new(clip_w, clip_h);
    }
    let Some(annot_pix) = annot_cache.as_mut() else {
        return;
    };
    annot_pix.fill(Color::TRANSPARENT);

    let clip_origin_log_x = clip_x0 as f32 / scale;
    let clip_origin_log_y = clip_y0 as f32 / scale;
    let vp = PreviewViewport {
        dst_x: record_rect.x as f32 - clip_origin_log_x,
        dst_y: record_rect.y as f32 - clip_origin_log_y,
        base_logical_w: record_rect.w as f32,
        base_logical_h: record_rect.h as f32,
        zoom: 1.0,
        scale,
        flip_h: false,
    };

    let local_caret = editor.render_on_pixmap_opt_base(annot_pix, None, &vp, show_selection, text);
    if let Some(mut caret) = local_caret
        && let Some(ts) = &mut editor.text_session
    {
        caret.x += clip_origin_log_x.round() as i32;
        caret.y += clip_origin_log_y.round() as i32;
        ts.last_caret_rect = Some(caret);
    }

    target.draw_pixmap(
        clip_x0 as i32,
        clip_y0 as i32,
        annot_pix.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        None,
    );
}

impl RecordHudLayout {
    /// Clear `pixmap` and render the outer border, floating control capsule, and capsule tooltip.
    pub fn draw(
        &self,
        pixmap: &mut Pixmap,
        chrome: RecordHudChromeState,
        bounds_w: f32,
        bounds_h: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        pixmap.fill(Color::TRANSPARENT);
        self.draw_chrome(pixmap, chrome, text, scale);
        self.draw_capsule_tooltip(pixmap, chrome, bounds_w, bounds_h, text, scale);
    }

    /// Render the outer-only `2px` border and floating control capsule onto an already-cleared
    /// `pixmap` (allowing clipped annotations to be rendered underneath first).
    pub fn draw_chrome(
        &self,
        pixmap: &mut Pixmap,
        chrome: RecordHudChromeState,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let pal = theme::palette();
        let xf = Transform::from_scale(scale, scale);

        // 1. Outer-only 2px border strictly outside `record_rect` (non-AA to prevent edge bleed).
        let border_color = if chrome.snapshot_flash {
            pal.selection_stroke
        } else if self.finalizing {
            pal.accent
        } else if chrome.paused {
            pal.record_amber
        } else {
            pal.record_coral
        };
        let mut border_paint = Paint {
            anti_alias: false,
            ..Paint::default()
        };
        border_paint.set_color_rgba8(
            border_color[0],
            border_color[1],
            border_color[2],
            border_color[3],
        );
        for strip in self.border_strips.into_iter().flatten() {
            if let Some(r) = Rect::from_xywh(strip.0, strip.1, strip.2, strip.3) {
                pixmap.fill_rect(r, &border_paint, xf, None);
            }
        }

        // 2. Flat-minimal floating control capsule.
        let (cx, cy, cw, ch) = self.capsule_rect;
        theme::draw_capsule(pixmap, cx, cy, cw, ch, PANEL_RADIUS, true, scale);

        // 3. Left drag grip handle.
        if let Some((gx, gy, gw, gh)) = self.item_rect(RecordHudHit::DragHandle) {
            let is_hov = chrome.hovered == Some(RecordHudHit::DragHandle) || chrome.dragging;
            if is_hov
                && let Some(bg) =
                    theme::rounded_rect_path(gx + 1.0, gy + 2.0, gw - 2.0, gh - 4.0, 5.0)
            {
                let mut p = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                p.set_color_rgba8(
                    pal.surface_hover[0],
                    pal.surface_hover[1],
                    pal.surface_hover[2],
                    pal.surface_hover[3],
                );
                pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
            }
            let fg = if is_hov {
                rgba_tuple(pal.text_primary)
            } else {
                rgba_tuple(pal.text_muted)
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

        // 4. Pulsing coral status dot (or steady amber when paused / crisp accent when finalizing).
        let (dx, dy) = self.dot_center;
        let dot_rgba = if self.finalizing {
            rgba_tuple(pal.accent)
        } else if chrome.paused {
            rgba_tuple(pal.record_amber)
        } else {
            let step = chrome.pulse_phase % 8;
            let level = if step <= 4 { step } else { 8 - step };
            let alpha = 120u8.saturating_add(level.saturating_mul(33));
            rgba_with_alpha(pal.record_coral, alpha)
        };
        if !self.finalizing
            && !chrome.paused
            && let Some(halo) = PathBuilder::from_circle(dx, dy, 7.0)
        {
            let mut hp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            hp.set_color_rgba8(
                pal.record_coral[0],
                pal.record_coral[1],
                pal.record_coral[2],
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
        let timer_label = format_elapsed_mm_ss(chrome.elapsed.as_secs());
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
            rgba_tuple(pal.text_primary),
            scale,
        );

        // 6. Compact format badge (`MP4` / `GIF` / `WebP` / `WebM`).
        let (fx, fy, fw, fh) = self.format_rect;
        if let Some(pill) = theme::rounded_rect_path(fx, fy, fw, fh, CONTROL_RADIUS.min(fh * 0.5)) {
            let mut fill = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            fill.set_color_rgba8(
                pal.badge_bg[0],
                pal.badge_bg[1],
                pal.badge_bg[2],
                pal.badge_bg[3],
            );
            pixmap.fill_path(&pill, &fill, FillRule::Winding, xf, None);

            let mut border = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            border.set_color_rgba8(
                pal.border_subtle[0],
                pal.border_subtle[1],
                pal.border_subtle[2],
                pal.border_subtle[3],
            );
            let st = Stroke {
                width: (1.0 / scale.max(0.5)).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&pill, &border, &st, xf, None);
        }
        text.draw_label_centered(
            pixmap,
            format_badge_label(chrome.format),
            fx,
            fy,
            fw,
            fh,
            9.5,
            true,
            rgba_tuple(pal.badge_text),
            scale,
        );

        // 7. Subtle vertical dividers.
        let sep_w = (1.0 / scale.max(0.5)).max(0.8);
        let mut sep_paint = Paint::default();
        sep_paint.set_color_rgba8(pal.sep[0], pal.sep[1], pal.sep[2], pal.sep[3]);
        let sep_count = if self.finalizing { 1 } else { 2 };
        for &sx in &self.seps[..sep_count] {
            if let Some(r) = Rect::from_xywh(sx - sep_w * 0.5, cy + 8.0, sep_w, ch - 16.0) {
                pixmap.fill_rect(r, &sep_paint, xf, None);
            }
        }

        // 8. Tool & transport controls (or `"保存中…"` while finalizing).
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
                rgba_tuple(pal.text_primary),
                scale,
            );
            return;
        }

        // Instant recording snapshot button (`IconKind::Camera`).
        if let Some((cx, cy, cw, ch)) = self.item_rect(RecordHudHit::Snapshot) {
            let is_hov = chrome.hovered == Some(RecordHudHit::Snapshot);
            theme::draw_pill_button(
                pixmap,
                cx,
                cy,
                cw,
                ch,
                is_hov,
                chrome.snapshot_flash,
                false,
                scale,
            );
            let fg = if chrome.snapshot_flash {
                rgba_tuple(pal.on_accent)
            } else {
                rgba_tuple(pal.text_primary)
            };
            theme::draw_icon(
                pixmap,
                IconKind::Camera,
                cx + cw * 0.5,
                cy + ch * 0.5,
                13.0,
                fg,
                scale,
            );
        }

        // Live screen annotation toggle button (`IconKind::Pen`).
        if let Some((ax, ay, aw, ah)) = self.item_rect(RecordHudHit::AnnotateToggle) {
            let is_hov = chrome.hovered == Some(RecordHudHit::AnnotateToggle);
            theme::draw_pill_button(
                pixmap,
                ax,
                ay,
                aw,
                ah,
                is_hov,
                chrome.annotating,
                false,
                scale,
            );
            let fg = if chrome.annotating {
                rgba_tuple(pal.on_accent)
            } else {
                rgba_tuple(pal.text_primary)
            };
            theme::draw_icon(
                pixmap,
                IconKind::Pen,
                ax + aw * 0.5,
                ay + ah * 0.5,
                13.0,
                fg,
                scale,
            );
            // Subtle accent dot when annotations remain visible on screen in pass-through mode.
            if !chrome.annotating && chrome.has_annotations {
                let bx = ax + aw - 4.5;
                let by = ay + 4.5;
                if let Some(ring) = PathBuilder::from_circle(bx, by, 3.6) {
                    let mut rp = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    rp.set_color_rgba8(
                        pal.surface_bg[0],
                        pal.surface_bg[1],
                        pal.surface_bg[2],
                        240,
                    );
                    pixmap.fill_path(&ring, &rp, FillRule::Winding, xf, None);
                }
                if let Some(dot) = PathBuilder::from_circle(bx, by, 2.4) {
                    let mut dp = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    dp.set_color_rgba8(pal.accent[0], pal.accent[1], pal.accent[2], pal.accent[3]);
                    pixmap.fill_path(&dot, &dp, FillRule::Winding, xf, None);
                }
            }
        }

        // Pause / Play toggle button.
        if let Some((px, py, pw, ph)) = self.item_rect(RecordHudHit::PauseToggle) {
            let is_hov = chrome.hovered == Some(RecordHudHit::PauseToggle);
            theme::draw_pill_button(pixmap, px, py, pw, ph, is_hov, false, false, scale);
            let (icon, fg) = if chrome.paused {
                (IconKind::Play, rgba_tuple(pal.record_amber))
            } else {
                (IconKind::Pause, rgba_tuple(pal.text_primary))
            };
            theme::draw_icon(pixmap, icon, px + pw * 0.5, py + ph * 0.5, 13.0, fg, scale);
        }

        // Solid coral Stop button (`IconKind::StopRecord` + `"停止"`).
        if let Some((sx, sy, sw, sh)) = self.item_rect(RecordHudHit::Stop) {
            let is_hov = chrome.hovered == Some(RecordHudHit::Stop);
            let fill_rgba = if is_hov {
                pal.record_coral_hover
            } else {
                pal.record_coral
            };
            if let Some(path) =
                theme::rounded_rect_path(sx, sy, sw, sh, CONTROL_RADIUS.min(sh * 0.5))
            {
                let mut p = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                p.set_color_rgba8(fill_rgba[0], fill_rgba[1], fill_rgba[2], fill_rgba[3]);
                pixmap.fill_path(&path, &p, FillRule::Winding, xf, None);

                let mut b = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                b.set_color_rgba8(
                    pal.border_subtle[0],
                    pal.border_subtle[1],
                    pal.border_subtle[2],
                    pal.border_subtle[3],
                );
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

        // Cancel (`×`) button (neutral until hovered).
        if let Some((kx, ky, kw, kh)) = self.item_rect(RecordHudHit::Cancel) {
            let is_hov = chrome.hovered == Some(RecordHudHit::Cancel);
            theme::draw_pill_button(pixmap, kx, ky, kw, kh, is_hov, false, true, scale);
            let fg = if is_hov {
                rgba_tuple(pal.danger_hover_fg)
            } else {
                rgba_tuple(pal.text_secondary)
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

    /// Draw concise hover tooltip for a hovered control capsule button.
    pub fn draw_capsule_tooltip(
        &self,
        pixmap: &mut Pixmap,
        chrome: RecordHudChromeState,
        bounds_w: f32,
        bounds_h: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        if !chrome.dragging
            && let Some(hit) = chrome.hovered
            && let Some(anchor) = self.item_rect(hit)
        {
            let label = tooltip_for_hud_hit(hit, chrome.paused, chrome.annotating);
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

    pub fn draw(&mut self, keymap: &Keymap, text: &mut TextEngine, qh: &QueueHandle<DaemonState>) {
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
        let tb_state = self.toolbar_state();
        let tb_layout = (self.annotating && !self.finalizing).then(|| self.toolbar_layout());
        let dragging = self.is_dragging();
        let chrome = RecordHudChromeState {
            format: self.format,
            elapsed: self.elapsed,
            paused: self.paused,
            pulse_phase: self.pulse_phase,
            annotating: self.annotating,
            has_annotations: !self.editor.doc.is_empty(),
            snapshot_flash: self.is_snapshot_flashing(),
            hovered: self.hovered,
            dragging,
        };
        let bounds_w = self.logical_w as f32;
        let bounds_h = self.logical_h as f32;
        let record_rect = self.record_rect;
        let hovered_toolbar = self.hovered_toolbar;
        let should_render_annotations = !self.editor.doc.is_empty() || self.annotating;

        let Some(pixmap) = self.pixmap.as_mut() else {
            return;
        };
        pixmap.fill(Color::TRANSPARENT);

        // 1. Live vector annotations strictly clipped inside `record_rect`.
        if should_render_annotations {
            draw_clipped_annotations(
                pixmap,
                &mut self.annot_pixmap,
                record_rect,
                &mut self.editor,
                chrome.annotating,
                text,
                scale_f,
            );
        }

        // 2. Outer 2px border and main control capsule.
        layout.draw_chrome(pixmap, chrome, text, scale_f);

        // 3. Annotation toolbar + popovers when annotating.
        if let Some(tb_layout) = &tb_layout {
            let font_caret = tb_layout.draw(pixmap, &tb_state, hovered_toolbar, text, scale_f);
            if let Some(rect) = font_caret {
                self.editor.font_picker.last_caret_rect = Some(rect);
            }
        }

        // 4. Hover tooltips on top (suppressed during any drag).
        if !dragging {
            if chrome.hovered.is_some() {
                layout.draw_capsule_tooltip(pixmap, chrome, bounds_w, bounds_h, text, scale_f);
            } else if let Some(tb_layout) = &tb_layout {
                tb_layout.draw_hover_tooltip(
                    pixmap,
                    hovered_toolbar,
                    ToolbarMode::Record,
                    keymap,
                    bounds_w,
                    bounds_h,
                    text,
                    scale_f,
                );
            }
        }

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
