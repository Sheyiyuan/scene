//! Rendering for clipped live annotations, outer-only `2px` recording viewfinder border,
//! unified `332 × 38` control capsule with embedded coral Stop+Timer CTA, and animated
//! opposite-side annotation palette.

use std::time::{Duration, Instant};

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
    wayland::{
        DaemonState,
        editor::CanvasEditor,
        toolbar::{ToolbarMode, draw_tooltip},
    },
};

use super::{
    RecordHud, RecordHudHit, RecordHudLayout, format_hud_timer, format_status_badge,
    tooltip_for_hud_hit,
};

/// Visual state passed into [`RecordHudLayout::draw`] / [`RecordHudLayout::draw_chrome`].
#[derive(Debug, Clone, Copy)]
pub struct RecordHudChromeState {
    pub format: RecordFormat,
    pub fps: u32,
    pub elapsed: Duration,
    pub paused: bool,
    pub pulse_phase: u8,
    pub annotating: bool,
    pub has_annotations: bool,
    pub snapshot_flash: bool,
    pub hovered: Option<RecordHudHit>,
    pub dragging: bool,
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
        dst_phys_rect: None,
        clip_corner_radius: 0.0,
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
    /// Clear `pixmap` and render the outer border, `332 × 38` control capsule, and capsule tooltip.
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

    /// Render the outer-only `2px` border and `332 × 38` control capsule onto an already-cleared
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
        let phys_strips = super::compute_physical_outer_border_strips(
            self.rect,
            self.logical_bounds.0,
            self.logical_bounds.1,
            pixmap.width(),
            pixmap.height(),
            super::BORDER_THICKNESS,
            scale,
        );
        for strip in phys_strips.into_iter().flatten() {
            if let Some(r) = Rect::from_xywh(strip.0, strip.1, strip.2, strip.3) {
                pixmap.fill_rect(r, &border_paint, Transform::identity(), None);
            }
        }

        // 2. Flat-minimal `332 × 38` floating control capsule (`r = PANEL_RADIUS = 10`).
        let (cx, cy, cw, ch) = self.capsule_rect;
        theme::draw_capsule(pixmap, cx, cy, cw, ch, PANEL_RADIUS, true, scale);

        // 3. Left drag grip (`x = 6..18`, identical to `CaptureDeck`).
        if let Some((gx, gy, gw, gh)) = self.item_rect(RecordHudHit::DragHandle) {
            let is_hov = chrome.hovered == Some(RecordHudHit::DragHandle) || chrome.dragging;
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

        // 4. Vertical dividers at `x = 145` and `x = 230` (identical to `CaptureDeck`).
        let sep_w = (1.0 / scale.max(0.5)).max(0.8);
        let sep_paint = aa_paint(pal.sep);
        for sx in self.seps {
            if let Some(r) = Rect::from_xywh(sx - sep_w * 0.5, cy + 9.0, sep_w, ch - 18.0) {
                pixmap.fill_rect(r, &sep_paint, xf, None);
            }
        }

        // 5. Status summary badge (`x = 151..225`, `74 × 26`, `r = 6`).
        self.draw_status_badge(pixmap, chrome, text, scale);

        // 6. Finalizing state renders non-interactive `"保存中…"` inside the Stop CTA slot.
        if self.finalizing {
            let (sx, sy, sw, sh) = self.stop_rect;
            if let Some(path) = theme::rounded_rect_path(sx, sy, sw, sh, CONTROL_RADIUS) {
                pixmap.fill_path(
                    &path,
                    &aa_paint(pal.surface_inner),
                    FillRule::Winding,
                    xf,
                    None,
                );
            }
            text.draw_label_centered(
                pixmap,
                "保存中…",
                sx,
                sy,
                sw,
                sh,
                10.5,
                false,
                rgba_tuple(pal.text_secondary),
                scale,
            );
            return;
        }

        // 7. Live tools evenly spaced in `x = 21..139`: Snapshot, AnnotateToggle, PauseToggle.
        if let Some((bx, by, bw, bh)) = self.item_rect(RecordHudHit::Snapshot) {
            let is_hov = chrome.hovered == Some(RecordHudHit::Snapshot);
            theme::draw_pill_button(
                pixmap,
                bx,
                by,
                bw,
                bh,
                is_hov,
                chrome.snapshot_flash,
                false,
                scale,
            );
            let fg = rgba_tuple(if chrome.snapshot_flash {
                pal.on_accent
            } else if is_hov {
                pal.text_primary
            } else {
                pal.icon_default
            });
            theme::draw_icon(
                pixmap,
                IconKind::Camera,
                bx + bw * 0.5,
                by + bh * 0.5,
                13.5,
                fg,
                scale,
            );
        }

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
            let fg = rgba_tuple(if chrome.annotating {
                pal.on_accent
            } else if is_hov {
                pal.text_primary
            } else {
                pal.icon_default
            });
            theme::draw_icon(
                pixmap,
                IconKind::Pen,
                ax + aw * 0.5,
                ay + ah * 0.5,
                13.5,
                fg,
                scale,
            );
            if !chrome.annotating && chrome.has_annotations {
                let bx = ax + aw - 4.0;
                let by = ay + 4.0;
                if let Some(ring) = PathBuilder::from_circle(bx, by, 3.4) {
                    let mut c = pal.surface_bg;
                    c[3] = 240;
                    pixmap.fill_path(&ring, &aa_paint(c), FillRule::Winding, xf, None);
                }
                if let Some(dot) = PathBuilder::from_circle(bx, by, 2.2) {
                    pixmap.fill_path(&dot, &aa_paint(pal.accent), FillRule::Winding, xf, None);
                }
            }
        }

        if let Some((px, py, pw, ph)) = self.item_rect(RecordHudHit::PauseToggle) {
            let is_hov = chrome.hovered == Some(RecordHudHit::PauseToggle);
            theme::draw_pill_button(pixmap, px, py, pw, ph, is_hov, false, false, scale);
            let (icon, fg) = if chrome.paused {
                (IconKind::Play, rgba_tuple(pal.record_amber))
            } else {
                let c = if is_hov {
                    pal.text_primary
                } else {
                    pal.icon_default
                };
                (IconKind::Pause, rgba_tuple(c))
            };
            theme::draw_icon(pixmap, icon, px + pw * 0.5, py + ph * 0.5, 13.0, fg, scale);
        }

        // 8. Coral Stop + Embedded Timer CTA (`x = 236..303`, `67 × 26`, `r = 6`).
        if let Some((sx, sy, sw, sh)) = self.item_rect(RecordHudHit::Stop) {
            let is_hov = chrome.hovered == Some(RecordHudHit::Stop);
            let fill_rgba = if is_hov {
                pal.record_coral_hover
            } else {
                pal.record_coral
            };
            if let Some(path) = theme::rounded_rect_path(sx, sy, sw, sh, CONTROL_RADIUS) {
                pixmap.fill_path(&path, &aa_paint(fill_rgba), FillRule::Winding, xf, None);
            }
            let white = (255, 255, 255, 255);
            // Crisp white rounded stop square (`8 × 8`, `r = 1.6`) on left.
            if let Some(sq) =
                theme::rounded_rect_path(sx + 8.0, sy + (sh - 8.0) * 0.5, 8.0, 8.0, 1.6)
            {
                pixmap.fill_path(
                    &sq,
                    &aa_paint([255, 255, 255, 255]),
                    FillRule::Winding,
                    xf,
                    None,
                );
            }
            let secs = chrome.elapsed.as_secs();
            let timer_label = format_hud_timer(secs);
            let (font_size, text_x, text_w) = if secs >= 36_000 {
                (8.5, sx + 17.0, sw - 19.0)
            } else if secs >= 3600 {
                (9.2, sx + 17.0, sw - 19.0)
            } else {
                (11.0, sx + 18.0, sw - 21.0)
            };
            text.draw_label_centered(
                pixmap,
                &timer_label,
                text_x,
                sy,
                text_w,
                sh,
                font_size,
                true,
                white,
                scale,
            );
        }

        // 9. Cancel (`×`) button (`x = 306..326`, `20 × 26`, neutral until hovered).
        if let Some((kx, ky, kw, kh)) = self.item_rect(RecordHudHit::Cancel) {
            let is_hov = chrome.hovered == Some(RecordHudHit::Cancel);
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

    fn draw_status_badge(
        &self,
        pixmap: &mut Pixmap,
        chrome: RecordHudChromeState,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let pal = theme::palette();
        let xf = Transform::from_scale(scale, scale);
        let (sx, sy, sw, sh) = self.status_rect;

        if let Some(pill) = theme::rounded_rect_path(sx, sy, sw, sh, CONTROL_RADIUS) {
            pixmap.fill_path(
                &pill,
                &aa_paint(pal.surface_inner),
                FillRule::Winding,
                xf,
                None,
            );
            let st = Stroke {
                width: (1.0 / scale.max(0.5)).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&pill, &aa_paint(pal.border_subtle), &st, xf, None);
        }

        // Status dot on left (`record_coral` when recording, `record_amber` when paused, `accent` when finalizing).
        let (dx, dy) = self.dot_center;
        let dot_rgba = if self.finalizing {
            rgba_tuple(pal.accent)
        } else if chrome.paused {
            rgba_tuple(pal.record_amber)
        } else {
            let step = chrome.pulse_phase % 8;
            let level = if step <= 4 { step } else { 8 - step };
            let alpha = 140u8.saturating_add(level.saturating_mul(28));
            rgba_with_alpha(pal.record_coral, alpha)
        };
        if !self.finalizing
            && !chrome.paused
            && let Some(halo) = PathBuilder::from_circle(dx, dy, 6.2)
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
        if let Some(dot) = PathBuilder::from_circle(dx, dy, 3.6) {
            let mut dp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            dp.set_color_rgba8(dot_rgba.0, dot_rgba.1, dot_rgba.2, dot_rgba.3);
            pixmap.fill_path(&dot, &dp, FillRule::Winding, xf, None);
        }

        // Compact readout (`MP4·30` / `GIF·15` or `已暂停` / `保存中`).
        let badge_text =
            format_status_badge(chrome.format, chrome.fps, chrome.paused, self.finalizing);
        let (font_size, monospace, fg) = if self.finalizing {
            (10.0, false, rgba_tuple(pal.text_primary))
        } else if chrome.paused {
            (10.0, false, rgba_tuple(pal.record_amber))
        } else {
            (9.5, true, rgba_tuple(pal.badge_text))
        };
        text.draw_label_centered(
            pixmap,
            &badge_text,
            sx + 17.0,
            sy,
            sw - 20.0,
            sh,
            font_size,
            monospace,
            fg,
            scale,
        );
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
        let now = Instant::now();
        let scale = self.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(self.logical_w, self.logical_h, scale);
        if phys_w == 0 || phys_h == 0 || !self.ensure_pixmap(phys_w, phys_h) {
            return;
        }

        let layout = self.layout();
        let tb_state = self.toolbar_state();
        let palette_open = self.annotating && !self.finalizing;
        let tb_layout = palette_open.then(|| self.toolbar_layout());
        let dragging = self.is_dragging();
        let chrome = RecordHudChromeState {
            format: self.format,
            fps: self.fps,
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

        // 2. Outer 2px border and `332 × 38` main control capsule.
        layout.draw_chrome(pixmap, chrome, text, scale_f);

        // 3. Animated opposite-side annotation palette + popovers (140ms slide+fade).
        if let Some(rect) = self.toolbar_anim.draw_record_hud_layers(
            pixmap,
            tb_layout.as_ref(),
            &tb_state,
            record_rect,
            palette_open,
            hovered_toolbar,
            text,
            scale_f,
            now,
        ) {
            self.editor.font_picker.last_caret_rect = Some(rect);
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
            self.needs_redraw = self.has_active_animations(now);
            self.frame_pending = true;
        }
    }
}
