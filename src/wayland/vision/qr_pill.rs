//! Flat-minimal dual-theme floating QR action pill for the capture overlay.

use tiny_skia::{FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::{
    geometry::RectI,
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, ThemeMode, rgba_tuple},
    vision::{QrHit, QrKind},
    wayland::toolbar::draw_tooltip,
};

use super::is_safe_http_url;

/// Fixed logical height of the floating QR action pill.
pub const QR_PILL_H: f32 = 30.0;
const QR_PILL_TEXT_W: f32 = 104.0;
const QR_PILL_URL_COPY_W: f32 = 86.0;
const QR_PILL_URL_OPEN_W: f32 = 30.0;
const QR_PILL_URL_W: f32 = QR_PILL_URL_COPY_W + 1.0 + QR_PILL_URL_OPEN_W;
const QR_EDGE_MARGIN: f32 = 10.0;
const QR_GAP: f32 = 8.0;

/// Clickable segments inside the floating QR action pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QrPillHit {
    Copy,
    OpenUrl,
}

/// Pure computed logical geometry for the floating QR action pill.
#[derive(Debug, Clone, PartialEq)]
pub struct QrPillLayout {
    pub rect: (f32, f32, f32, f32),
    pub copy_rect: (f32, f32, f32, f32),
    pub open_rect: Option<(f32, f32, f32, f32)>,
    pub divider_x: Option<f32>,
    pub is_url: bool,
    pub active_index: usize,
    pub total_count: usize,
}

impl QrPillLayout {
    /// Hit-test a surface-local logical coordinate against the pill segments.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<QrPillHit> {
        let px = px as f32;
        let py = py as f32;
        if let Some(open) = self.open_rect
            && rect_contains(open, px, py)
        {
            return Some(QrPillHit::OpenUrl);
        }
        if rect_contains(self.copy_rect, px, py) {
            return Some(QrPillHit::Copy);
        }
        None
    }

    /// Return `true` when `(px, py)` lies anywhere inside the pill bounding rectangle.
    pub fn contains(&self, px: f64, py: f64) -> bool {
        rect_contains(self.rect, px as f32, py as f32)
    }

    /// Render the floating QR pill (and `"打开链接"` tooltip when hovering the link icon)
    /// using the active Dark or Light [`theme::UiPalette`].
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        pixmap: &mut Pixmap,
        hovered: Option<QrPillHit>,
        bounds_w: f32,
        bounds_h: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let pal = theme::palette();
        let (x, y, w, h) = self.rect;
        let xf = Transform::from_scale(scale, scale);
        let px_line = (1.0 / scale.max(0.5)).max(0.8);

        theme::draw_capsule(pixmap, x, y, w, h, PANEL_RADIUS, true, scale);

        if hovered == Some(QrPillHit::Copy) {
            let (cx, cy, cw, ch) = self.copy_rect;
            fill_segment_hover(pixmap, cx + 2.0, cy + 2.0, cw - 4.0, ch - 4.0, scale);
        }
        if hovered == Some(QrPillHit::OpenUrl)
            && let Some((ox, oy, ow, oh)) = self.open_rect
        {
            fill_segment_hover(pixmap, ox + 2.0, oy + 2.0, ow - 4.0, oh - 4.0, scale);
        }

        let copy_fg = rgba_tuple(if hovered == Some(QrPillHit::Copy) {
            pal.text_primary
        } else {
            pal.icon_default
        });
        let (cx, cy, cw, ch) = self.copy_rect;
        theme::draw_icon(
            pixmap,
            IconKind::QrCode,
            cx + 15.0,
            cy + ch * 0.5,
            13.0,
            copy_fg,
            scale,
        );
        let label = if self.is_url {
            "复制链接"
        } else {
            "复制二维码"
        };
        if self.total_count > 1 {
            let badge_text = format!(
                "{}/{}",
                self.active_index.min(self.total_count - 1) + 1,
                self.total_count
            );
            let badge_w = multi_qr_badge_width(self.total_count);
            let badge_h = 18.0_f32;
            let badge_x = cx + cw - badge_w - 6.0;
            let badge_y = cy + (ch - badge_h) * 0.5;
            let label_w = (badge_x - (cx + 22.0) - 4.0).max(20.0);
            text.draw_label_centered(
                pixmap,
                label,
                cx + 22.0,
                cy,
                label_w,
                ch,
                11.5,
                false,
                rgba_tuple(pal.text_primary),
                scale,
            );
            if let Some(path) = theme::rounded_rect_path(badge_x, badge_y, badge_w, badge_h, 4.5) {
                let mut bp = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                bp.set_color_rgba8(
                    pal.surface_inner[0],
                    pal.surface_inner[1],
                    pal.surface_inner[2],
                    pal.surface_inner[3],
                );
                pixmap.fill_path(&path, &bp, FillRule::Winding, xf, None);
            }
            text.draw_label_centered(
                pixmap,
                &badge_text,
                badge_x,
                badge_y,
                badge_w,
                badge_h,
                10.0,
                true,
                rgba_tuple(pal.text_secondary),
                scale,
            );
        } else {
            text.draw_label_centered(
                pixmap,
                label,
                cx + 22.0,
                cy,
                cw - 26.0,
                ch,
                11.5,
                false,
                rgba_tuple(pal.text_primary),
                scale,
            );
        }

        if let (Some(div_x), Some((ox, oy, ow, oh))) = (self.divider_x, self.open_rect) {
            if let Some(div) = Rect::from_xywh(div_x - px_line * 0.5, y + 6.0, px_line, h - 12.0) {
                let mut p = Paint::default();
                p.set_color_rgba8(pal.sep[0], pal.sep[1], pal.sep[2], pal.sep[3]);
                pixmap.fill_rect(div, &p, xf, None);
            }
            let open_fg = rgba_tuple(if hovered == Some(QrPillHit::OpenUrl) {
                pal.text_primary
            } else {
                pal.icon_default
            });
            theme::draw_icon(
                pixmap,
                IconKind::Link,
                ox + ow * 0.5,
                oy + oh * 0.5,
                13.0,
                open_fg,
                scale,
            );
            if hovered == Some(QrPillHit::OpenUrl) {
                draw_tooltip(
                    pixmap,
                    (ox, oy, ow, oh),
                    bounds_w,
                    bounds_h,
                    "打开链接",
                    None,
                    text,
                    scale,
                );
            }
        }
    }
}

/// Map a [`QrHit::px_rect`] from cropped physical pixels `(crop_w, crop_h)` into monitor logical coordinates.
pub fn qr_hit_logical_rect(
    hit: &QrHit,
    sel_rect: RectI,
    crop_size: (u32, u32),
) -> Option<(f32, f32, f32, f32)> {
    let (cw, ch) = crop_size;
    if cw == 0 || ch == 0 || sel_rect.w == 0 || sel_rect.h == 0 {
        return None;
    }
    let [x0, y0, x1, y1] = hit.px_rect;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let sx = sel_rect.w as f32 / cw as f32;
    let sy = sel_rect.h as f32 / ch as f32;
    Some((
        sel_rect.x as f32 + x0 as f32 * sx,
        sel_rect.y as f32 + y0 as f32 * sy,
        (x1 - x0) as f32 * sx,
        (y1 - y0) as f32 * sy,
    ))
}

/// Draw icon-matched 4-corner lock brackets (`#C8F526` lime with `#1A1D24` dark charcoal halo)
/// around a single focused QR code inside `sel_rect`.
///
/// Preview-only overlay chrome; never baked into copied or saved images.
pub fn draw_qr_focus_bracket(
    pixmap: &mut Pixmap,
    hit: &QrHit,
    sel_rect: RectI,
    crop_size: (u32, u32),
    scale: f32,
) {
    let Some((qx, qy, qw, qh)) = qr_hit_logical_rect(hit, sel_rect, crop_size) else {
        return;
    };
    let min_x = sel_rect.x as f32 + 2.0;
    let min_y = sel_rect.y as f32 + 2.0;
    let max_x = sel_rect.right() as f32 - 2.0;
    let max_y = sel_rect.bottom() as f32 - 2.0;
    let pad = 5.0_f32;
    let x0 = (qx - pad).clamp(min_x, max_x);
    let y0 = (qy - pad).clamp(min_y, max_y);
    let x1 = (qx + qw + pad).clamp(min_x, max_x);
    let y1 = (qy + qh + pad).clamp(min_y, max_y);
    let bw = x1 - x0;
    let bh = y1 - y0;
    if bw < 10.0 || bh < 10.0 {
        return;
    }
    let arm = (bw.min(bh) * 0.19).clamp(10.0, 18.0);

    let mut pb = PathBuilder::new();
    // Top-left
    pb.move_to(x0, y0 + arm);
    pb.line_to(x0, y0);
    pb.line_to(x0 + arm, y0);
    // Top-right
    pb.move_to(x1 - arm, y0);
    pb.line_to(x1, y0);
    pb.line_to(x1, y0 + arm);
    // Bottom-right
    pb.move_to(x1, y1 - arm);
    pb.line_to(x1, y1);
    pb.line_to(x1 - arm, y1);
    // Bottom-left
    pb.move_to(x0 + arm, y1);
    pb.line_to(x0, y1);
    pb.line_to(x0, y1 - arm);

    let Some(path) = pb.finish() else {
        return;
    };
    let xf = Transform::from_scale(scale, scale);
    let halo_alpha = match theme::theme_mode() {
        ThemeMode::Dark => 220,
        ThemeMode::Light => 235,
    };
    let halo_stroke = Stroke {
        width: 4.6,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let fg_stroke = Stroke {
        width: 2.4,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    let mut halo_paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    // Brand dark charcoal outer halo (#1A1D24) keeps lime crisp on white quiet zones and dark cards.
    halo_paint.set_color_rgba8(26, 29, 36, halo_alpha);
    let mut fg_paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    // Brand lime viewfinder corner accent (#C8F526) matched to assets/scene.svg.
    fg_paint.set_color_rgba8(200, 245, 38, 245);

    pixmap.stroke_path(&path, &halo_paint, &halo_stroke, xf, None);
    pixmap.stroke_path(&path, &fg_paint, &fg_stroke, xf, None);
}

fn multi_qr_badge_width(total_count: usize) -> f32 {
    if total_count >= 10 { 36.0 } else { 28.0 }
}

/// Compute a non-overlapping position for the QR pill near `sel_rect` within `(bounds_w, bounds_h)`.
///
/// `avoid_rects` typically contains `CaptureDeck`, `AnnotationPalette`, open popovers, and the
/// selection dimension pill so the QR pill never collides with existing overlay chrome.
pub fn compute_qr_pill_layout(
    hit: &QrHit,
    sel_rect: RectI,
    bounds_w: u32,
    bounds_h: u32,
    avoid_rects: &[(f32, f32, f32, f32)],
) -> QrPillLayout {
    compute_qr_pill_layout_for_crop(hit, sel_rect, None, bounds_w, bounds_h, avoid_rects)
}

/// Compute a non-overlapping QR pill position anchored closest to the detected QR code when
/// `crop_size` is known, falling back cleanly to selection edges.
pub fn compute_qr_pill_layout_for_crop(
    hit: &QrHit,
    sel_rect: RectI,
    crop_size: Option<(u32, u32)>,
    bounds_w: u32,
    bounds_h: u32,
    avoid_rects: &[(f32, f32, f32, f32)],
) -> QrPillLayout {
    compute_qr_pill_layout_multi(
        hit,
        hit,
        0,
        1,
        sel_rect,
        crop_size,
        bounds_w,
        bounds_h,
        avoid_rects,
    )
}

/// Compute a non-overlapping QR pill layout supporting multi-QR focus with zero layout shift.
///
/// `anchor_hit` stabilizes pill placement (typically `qr_hits[0]`) so scrolling through multiple
/// QR codes never moves the pill away from the pointer, while `active_hit` drives URL vs text
/// actions and `active_index`/`total_count` drive the compact index badge.
#[allow(clippy::too_many_arguments)]
pub fn compute_qr_pill_layout_multi(
    active_hit: &QrHit,
    anchor_hit: &QrHit,
    active_index: usize,
    total_count: usize,
    sel_rect: RectI,
    crop_size: Option<(u32, u32)>,
    bounds_w: u32,
    bounds_h: u32,
    avoid_rects: &[(f32, f32, f32, f32)],
) -> QrPillLayout {
    let total_count = total_count.max(1);
    let active_index = active_index.min(total_count - 1);
    let is_url = active_hit.kind == QrKind::Url && is_safe_http_url(&active_hit.content);
    let (pill_w, url_copy_w) = if total_count > 1 {
        let extra = multi_qr_badge_width(total_count) + 6.0;
        // Keep identical total pill width for URL and non-URL hits so wheel switching
        // between mixed QR types never shifts the pill under the pointer.
        (QR_PILL_URL_W + extra, QR_PILL_URL_COPY_W + extra)
    } else if is_url {
        (QR_PILL_URL_W, QR_PILL_URL_COPY_W)
    } else {
        (QR_PILL_TEXT_W, QR_PILL_TEXT_W)
    };
    let pill_h = QR_PILL_H;
    let bw = bounds_w as f32;
    let bh = bounds_h as f32;
    let max_x = (bw - pill_w - QR_EDGE_MARGIN).max(QR_EDGE_MARGIN);
    let max_y = (bh - pill_h - QR_EDGE_MARGIN).max(QR_EDGE_MARGIN);

    let sx = sel_rect.x as f32;
    let sy = sel_rect.y as f32;
    let sr = sel_rect.right() as f32;
    let sb = sel_rect.bottom() as f32;

    let qr_on_right = crop_size
        .and_then(|cs| qr_hit_logical_rect(anchor_hit, sel_rect, cs))
        .is_some_and(|(qx, _, qw, _)| qx + qw * 0.5 >= sx + sel_rect.w as f32 * 0.5);

    // Candidate anchors ordered to stay closest to the QR side while remaining cleanly outside
    // CaptureDeck, AnnotationPalette, and the top-left dimension pill.
    let candidates = if qr_on_right {
        [
            (sr - pill_w, sb + QR_GAP),
            (sr - pill_w, sy - pill_h - QR_GAP),
            (sx, sb + QR_GAP),
            (sx + 116.0, sy - pill_h - QR_GAP),
            (sr - pill_w - QR_GAP, sb - pill_h - QR_GAP),
            (sr - pill_w - QR_GAP, sy + QR_GAP),
            (sx + QR_GAP, sb - pill_h - QR_GAP),
            (sx + QR_GAP, sy + QR_GAP),
        ]
    } else {
        [
            (sr - pill_w, sy - pill_h - QR_GAP),
            (sx + 116.0, sy - pill_h - QR_GAP),
            (sx, sb + QR_GAP),
            (sr - pill_w, sb + QR_GAP),
            (sr - pill_w - QR_GAP, sy + QR_GAP),
            (sx + QR_GAP, sy + QR_GAP),
            (sx + QR_GAP, sb - pill_h - QR_GAP),
            (sr - pill_w - QR_GAP, sb - pill_h - QR_GAP),
        ]
    };

    let mut chosen = (
        candidates[0].0.clamp(QR_EDGE_MARGIN, max_x),
        candidates[0].1.clamp(QR_EDGE_MARGIN, max_y),
    );
    for (cx, cy) in candidates {
        let clamped = (
            cx.clamp(QR_EDGE_MARGIN, max_x),
            cy.clamp(QR_EDGE_MARGIN, max_y),
        );
        let cand_rect = (clamped.0, clamped.1, pill_w, pill_h);
        if !avoid_rects
            .iter()
            .any(|&avoid| rects_overlap_padded(cand_rect, avoid, 4.0))
        {
            chosen = clamped;
            break;
        }
    }

    let (x, y) = chosen;
    if is_url {
        let copy_rect = (x, y, url_copy_w, pill_h);
        let divider_x = x + url_copy_w + 0.5;
        let open_rect = (x + url_copy_w + 1.0, y, QR_PILL_URL_OPEN_W, pill_h);
        QrPillLayout {
            rect: (x, y, pill_w, pill_h),
            copy_rect,
            open_rect: Some(open_rect),
            divider_x: Some(divider_x),
            is_url: true,
            active_index,
            total_count,
        }
    } else {
        let copy_rect = (x, y, pill_w, pill_h);
        QrPillLayout {
            rect: (x, y, pill_w, pill_h),
            copy_rect,
            open_rect: None,
            divider_x: None,
            is_url: false,
            active_index,
            total_count,
        }
    }
}

fn fill_segment_hover(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, scale: f32) {
    let pal = theme::palette();
    if let Some(path) = theme::rounded_rect_path(x, y, w, h, CONTROL_RADIUS) {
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
        pixmap.fill_path(
            &path,
            &p,
            FillRule::Winding,
            Transform::from_scale(scale, scale),
            None,
        );
    }
}

fn rect_contains(r: (f32, f32, f32, f32), px: f32, py: f32) -> bool {
    px >= r.0 && px <= r.0 + r.2 && py >= r.1 && py <= r.1 + r.3
}

fn rects_overlap_padded(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32), pad: f32) -> bool {
    a.0 < b.0 + b.2 + pad && a.0 + a.2 + pad > b.0 && a.1 < b.1 + b.3 + pad && a.1 + a.3 + pad > b.1
}

impl crate::wayland::overlay::CaptureOverlay {
    /// Clear cached QR hits, hover/focus state, in-flight OCR job token, and status pill.
    pub(crate) fn clear_vision_state(&mut self) {
        self.qr_hits.clear();
        self.active_qr_idx = 0;
        self.hovered_qr_idx = None;
        self.hovered_qr_pill = None;
        self.qr_scroll_accum = 0.0;
        self.active_ocr_job = None;
        self.ocr_trigger_serial = None;
        self.ocr_status = None;
    }

    /// Clear any non-loading transient OCR/QR status pill on new user interaction.
    pub(crate) fn clear_transient_vision_status(&mut self) {
        if self.ocr_status.as_ref().is_some_and(|st| !st.is_loading) {
            self.ocr_status = None;
        }
    }

    /// Scan the finalized Photo-mode selection for QR codes when `auto_detect_qr` is enabled.
    pub(crate) fn refresh_auto_qr(&mut self) {
        self.qr_hits.clear();
        self.active_qr_idx = 0;
        self.hovered_qr_idx = None;
        self.hovered_qr_pill = None;
        self.qr_scroll_accum = 0.0;
        if !self.auto_detect_qr
            || self.standalone
            || self.live_mode
            || self.deck_mode != crate::wayland::toolbar::DeckMode::Photo
        {
            return;
        }
        let crate::wayland::overlay::OverlayPhase::Selected { monitor_idx, rect } = self.phase
        else {
            return;
        };
        if let Some(crop) = self.ensure_crop_image(monitor_idx, rect) {
            self.qr_hits = crate::vision::qr::decode_qr_rgba(&crop);
        }
    }

    /// Return the currently selected QR hit (`active_qr_idx`, clamped cleanly to `qr_hits`).
    pub(crate) fn active_qr_hit(&self) -> Option<&QrHit> {
        if self.qr_hits.is_empty() {
            return None;
        }
        let idx = self.active_qr_idx.min(self.qr_hits.len() - 1);
        self.qr_hits.get(idx)
    }

    /// Return the single QR hit that should display the 4-corner lock bracket right now, or `None`
    /// when neither a QR region nor the floating QR pill is hovered.
    pub(crate) fn focused_qr_hit(&self) -> Option<&QrHit> {
        if self.qr_hits.is_empty()
            || self.standalone
            || self.live_mode
            || self.deck_mode != crate::wayland::toolbar::DeckMode::Photo
            || self.is_toolbar_dragging()
            || self.editor.is_toolbar_dragging()
            || self.editor.is_dragging()
            || !matches!(
                self.phase,
                crate::wayland::overlay::OverlayPhase::Selected { .. }
            )
        {
            return None;
        }
        if let Some(idx) = self.hovered_qr_idx {
            return self.qr_hits.get(idx);
        }
        if self.hovered_qr_pill.is_some() {
            return self.active_qr_hit();
        }
        None
    }

    /// Hit-test a surface-local logical pointer coordinate against detected QR code regions.
    pub(crate) fn hit_test_qr_region(
        &self,
        monitor_idx: usize,
        rect: RectI,
        pos: (f64, f64),
    ) -> Option<usize> {
        if self.standalone
            || self.live_mode
            || self.deck_mode != crate::wayland::toolbar::DeckMode::Photo
            || self.qr_hits.is_empty()
        {
            return None;
        }
        let crop_size = self
            .cached_crop
            .as_ref()
            .filter(|(m, r, _)| *m == monitor_idx && *r == rect)
            .map(|(_, _, img)| (img.width, img.height))?;
        let px = pos.0 as f32;
        let py = pos.1 as f32;
        self.qr_hits.iter().enumerate().find_map(|(idx, hit)| {
            let qr_rect = qr_hit_logical_rect(hit, rect, crop_size)?;
            rect_contains(qr_rect, px, py).then_some(idx)
        })
    }

    /// Cycle `active_qr_idx` when scrolling the mouse wheel over the multi-QR pill.
    ///
    /// Returns `true` when the wheel event was consumed (`qr_hits.len() > 1`).
    pub(crate) fn cycle_active_qr(&mut self, steps: f32) -> bool {
        if self.standalone
            || self.live_mode
            || self.deck_mode != crate::wayland::toolbar::DeckMode::Photo
            || self.qr_hits.len() <= 1
            || !steps.is_finite()
            || steps.abs() < 1e-4
        {
            return false;
        }
        // Standard wheel detent: scroll down (`steps < 0`) advances to next QR,
        // scroll up (`steps > 0`) moves to previous QR.
        self.qr_scroll_accum -= steps;
        if self.qr_scroll_accum.abs() < 1.0 {
            return true;
        }
        let forward = self.qr_scroll_accum > 0.0;
        self.qr_scroll_accum = 0.0;
        let len = self.qr_hits.len();
        let cur = self.active_qr_idx.min(len - 1);
        self.active_qr_idx = if forward {
            (cur + 1) % len
        } else {
            (cur + len - 1) % len
        };
        if let Some(idx) = self.selected_monitor_idx() {
            self.mark_dirty(idx);
        }
        true
    }

    /// Compute the floating QR action pill layout for the active Photo selection, if any.
    pub(crate) fn qr_pill_layout(&self, monitor_idx: usize, rect: RectI) -> Option<QrPillLayout> {
        if self.standalone
            || self.live_mode
            || self.deck_mode != crate::wayland::toolbar::DeckMode::Photo
        {
            return None;
        }
        let anchor = self.qr_hits.first()?;
        let active_idx = self.active_qr_idx.min(self.qr_hits.len() - 1);
        let active = self.qr_hits.get(active_idx)?;
        let mon = self.monitors.get(monitor_idx)?;
        let tb = self.toolbar_layout(monitor_idx, rect);
        let mut avoid = Vec::with_capacity(7);
        for r in [
            tb.deck_rect,
            tb.palette_rect,
            tb.delay_popover_rect,
            tb.record_popover_rect,
            tb.picker_rect,
            tb.font_picker_rect,
        ]
        .into_iter()
        .flatten()
        {
            avoid.push(r);
        }
        let dim_y = if rect.y as f32 >= 34.0 {
            rect.y as f32 - 32.0
        } else {
            (rect.y as f32 + 8.0).min((mon.logical_h as f32 - 30.0).max(6.0))
        };
        avoid.push((rect.x as f32, dim_y, 112.0, 24.0));
        let crop_size = self
            .cached_crop
            .as_ref()
            .filter(|(m, r, _)| *m == monitor_idx && *r == rect)
            .map(|(_, _, img)| (img.width, img.height));
        Some(compute_qr_pill_layout_multi(
            active,
            anchor,
            active_idx,
            self.qr_hits.len(),
            rect,
            crop_size,
            mon.logical_w,
            mon.logical_h,
            &avoid,
        ))
    }

    /// Hit-test a surface-local logical coordinate against the overlay's floating QR pill.
    pub(crate) fn hit_test_qr_pill(
        &self,
        monitor_idx: usize,
        rect: RectI,
        pos: (f64, f64),
    ) -> Option<QrPillHit> {
        self.qr_pill_layout(monitor_idx, rect)?
            .hit_test(pos.0, pos.1)
    }
}
