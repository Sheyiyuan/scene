//! Flat-minimal dual-theme floating QR action pill for the capture overlay.

use tiny_skia::{FillRule, Paint, Pixmap, Rect, Transform};

use crate::{
    geometry::RectI,
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, rgba_tuple},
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
    let is_url = hit.kind == QrKind::Url && is_safe_http_url(&hit.content);
    let pill_w = if is_url {
        QR_PILL_URL_W
    } else {
        QR_PILL_TEXT_W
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

    // Candidate anchors ordered to stay cleanly opposite CaptureDeck / AnnotationPalette and
    // avoid the top-left dimension pill.
    let candidates = [
        (sr - pill_w, sy - pill_h - QR_GAP),
        (sx + 116.0, sy - pill_h - QR_GAP),
        (sx, sb + QR_GAP),
        (sr - pill_w, sb + QR_GAP),
        (sr - pill_w - QR_GAP, sy + QR_GAP),
        (sx + QR_GAP, sy + QR_GAP),
        (sx + QR_GAP, sb - pill_h - QR_GAP),
        (sr - pill_w - QR_GAP, sb - pill_h - QR_GAP),
    ];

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
        let copy_rect = (x, y, QR_PILL_URL_COPY_W, pill_h);
        let divider_x = x + QR_PILL_URL_COPY_W + 0.5;
        let open_rect = (x + QR_PILL_URL_COPY_W + 1.0, y, QR_PILL_URL_OPEN_W, pill_h);
        QrPillLayout {
            rect: (x, y, pill_w, pill_h),
            copy_rect,
            open_rect: Some(open_rect),
            divider_x: Some(divider_x),
            is_url: true,
        }
    } else {
        let copy_rect = (x, y, pill_w, pill_h);
        QrPillLayout {
            rect: (x, y, pill_w, pill_h),
            copy_rect,
            open_rect: None,
            divider_x: None,
            is_url: false,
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
    /// Clear cached QR hits, hover state, in-flight OCR job token, and status pill.
    pub(crate) fn clear_vision_state(&mut self) {
        self.qr_hits.clear();
        self.hovered_qr_pill = None;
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
        self.hovered_qr_pill = None;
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

    /// Compute the floating QR action pill layout for the active Photo selection, if any.
    pub(crate) fn qr_pill_layout(&self, monitor_idx: usize, rect: RectI) -> Option<QrPillLayout> {
        if self.standalone
            || self.live_mode
            || self.deck_mode != crate::wayland::toolbar::DeckMode::Photo
        {
            return None;
        }
        let primary = self.qr_hits.first()?;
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
        Some(compute_qr_pill_layout(
            primary,
            rect,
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
