//! Pure-Wayland recording viewfinder HUD (`Layer::Overlay`, zero keyboard steal, strict pass-through).
//!
//! Renders an outer-only `2px` recording border strictly outside the capture crop rectangle
//! (guaranteeing zero HUD pixels ever enter the recorded video) together with a compact,
//! draggable SkyPath Apple Modern Dark control capsule.

use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface},
    },
    shm::{Shm, slot::SlotPool},
};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
use wayland_client::{
    QueueHandle,
    protocol::{wl_output, wl_shm, wl_surface},
};
use wayland_protocols::wp::{
    cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape,
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::WpFractionalScaleV1,
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

use crate::{
    geometry::{MonitorRect, RectI, physical_size},
    record::RecordFormat,
    text::TextEngine,
    theme::{self, ACCENT_LIME, IconKind, STATUS_RED, TEXT_PRIMARY, TEXT_SECONDARY},
    tray::format_elapsed_mm_ss,
};

use super::{DaemonState, ScaleTarget, overlay::ToolbarDragController, toolbar::draw_tooltip};

/// Recording coral red accent (`#f43f5e`).
pub const RECORD_CORAL: (u8, u8, u8, u8) = (244, 63, 94, 255);
/// Hovered recording coral pill (`#fb5a76`).
const RECORD_CORAL_HOVER: (u8, u8, u8, u8) = (251, 90, 118, 255);
/// Paused amber accent (`#f59e0b`).
pub const RECORD_AMBER: (u8, u8, u8, u8) = (245, 158, 11, 255);
/// Finalizing accent (Scene lime `#c8f526`).
pub const RECORD_FINALIZING: (u8, u8, u8, u8) = ACCENT_LIME;

/// Logical outer recording border thickness (drawn strictly outside `record_rect`).
pub const BORDER_THICKNESS: f32 = 2.0;

const CAPSULE_H: f32 = 38.0;
const CAPSULE_PAD_X: f32 = 8.0;
const CAPSULE_EDGE_MARGIN: f32 = 12.0;
const CAPSULE_RECT_GAP: f32 = 14.0;
const GRIP_W: f32 = 18.0;
const DOT_SLOT_W: f32 = 14.0;
const TIMER_W: f32 = 44.0;
const FORMAT_PILL_W: f32 = 40.0;
const FORMAT_PILL_H: f32 = 20.0;
const SEP_W: f32 = 11.0;
const BTN_H: f32 = 26.0;
const BTN_PAUSE_W: f32 = 28.0;
const BTN_STOP_W: f32 = 62.0;
const BTN_CANCEL_W: f32 = 26.0;
const ACT_GAP: f32 = 5.0;

/// Interactive control hit target on the [`RecordHud`] control capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordHudHit {
    DragHandle,
    PauseToggle,
    Stop,
    Cancel,
}

/// High-level action emitted by [`RecordHud`] pointer handling to [`DaemonState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordHudAction {
    None,
    TogglePause,
    Stop,
    Cancel,
    SyncInputRegion,
}

#[derive(Debug, Clone, Copy)]
struct HudHitItem {
    hit: RecordHudHit,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl HudHitItem {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Compute the 4 outer-only border strips (`top`, `bottom`, `left`, `right`) strictly outside
/// `rect`, clamped to `(bounds_w, bounds_h)`.
///
/// Every returned `(x, y, w, h)` lies strictly outside `[rect.x, rect.right()) × [rect.y, rect.bottom())`,
/// guaranteeing zero border pixels ever enter the recorded crop area.
pub fn compute_outer_border_strips(
    rect: RectI,
    bounds_w: u32,
    bounds_h: u32,
    thickness: f32,
) -> [Option<(f32, f32, f32, f32)>; 4] {
    if rect.is_empty() || bounds_w == 0 || bounds_h == 0 || thickness <= 0.0 {
        return [None, None, None, None];
    }

    let bw = bounds_w as f32;
    let bh = bounds_h as f32;
    let rx = (rect.x as f32).clamp(0.0, bw);
    let ry = (rect.y as f32).clamp(0.0, bh);
    let rx2 = (rect.right() as f32).clamp(rx, bw);
    let ry2 = (rect.bottom() as f32).clamp(ry, bh);

    let outer_x0 = (rx - thickness).max(0.0);
    let outer_x1 = (rx2 + thickness).min(bw);
    let outer_y0 = (ry - thickness).max(0.0);
    let outer_y1 = (ry2 + thickness).min(bh);

    let make_strip = |x0: f32, y0: f32, x1: f32, y1: f32| {
        let w = x1 - x0;
        let h = y1 - y0;
        (w > 0.001 && h > 0.001).then_some((x0, y0, w, h))
    };

    [
        // Top strip: strictly y < ry.
        make_strip(outer_x0, outer_y0, outer_x1, ry),
        // Bottom strip: strictly y >= ry2.
        make_strip(outer_x0, ry2, outer_x1, outer_y1),
        // Left strip: strictly x < rx, spanning [ry, ry2].
        make_strip(outer_x0, ry, rx, ry2),
        // Right strip: strictly x >= rx2, spanning [ry, ry2].
        make_strip(rx2, ry, outer_x1, ry2),
    ]
}

/// Pure computed logical layout for the recording HUD border and control capsule.
#[derive(Debug, Clone)]
pub struct RecordHudLayout {
    pub border_strips: [Option<(f32, f32, f32, f32)>; 4],
    pub capsule_rect: (f32, f32, f32, f32),
    pub dot_center: (f32, f32),
    pub timer_rect: (f32, f32, f32, f32),
    pub format_rect: (f32, f32, f32, f32),
    pub sep_x: f32,
    pub actions_rect: (f32, f32, f32, f32),
    pub finalizing: bool,
    items: Vec<HudHitItem>,
}

impl RecordHudLayout {
    /// Fixed logical dimensions `(width, height)` of the compact control capsule.
    pub const fn capsule_size() -> (f32, f32) {
        let actions_w = BTN_PAUSE_W + ACT_GAP + BTN_STOP_W + ACT_GAP + BTN_CANCEL_W;
        let w = CAPSULE_PAD_X * 2.0
            + GRIP_W
            + 4.0
            + DOT_SLOT_W
            + 2.0
            + TIMER_W
            + 6.0
            + FORMAT_PILL_W
            + SEP_W
            + actions_w;
        (w, CAPSULE_H)
    }

    /// Default capsule anchor `(x, y)` placed outside `rect` whenever space permits,
    /// falling back inside bottom-center only for fullscreen recordings.
    pub fn default_capsule_anchor(rect: RectI, bounds_w: u32, bounds_h: u32) -> (f32, f32) {
        let (cw, ch) = Self::capsule_size();
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let max_x = (bw - cw - CAPSULE_EDGE_MARGIN).max(CAPSULE_EDGE_MARGIN);
        let max_y = (bh - ch - CAPSULE_EDGE_MARGIN).max(CAPSULE_EDGE_MARGIN);

        let centered_x =
            (rect.x as f32 + (rect.w as f32 - cw) * 0.5).clamp(CAPSULE_EDGE_MARGIN, max_x);
        let centered_y =
            (rect.y as f32 + (rect.h as f32 - ch) * 0.5).clamp(CAPSULE_EDGE_MARGIN, max_y);

        // 1. Below `rect` (strictly outside border + shadow clearance).
        let below_y = rect.bottom() as f32 + CAPSULE_RECT_GAP;
        if below_y + ch + CAPSULE_EDGE_MARGIN <= bh {
            return (centered_x, below_y);
        }

        // 2. Above `rect`.
        let above_y = rect.y as f32 - CAPSULE_RECT_GAP - ch;
        if above_y >= CAPSULE_EDGE_MARGIN {
            return (centered_x, above_y);
        }

        // 3. To the right of `rect`.
        let right_x = rect.right() as f32 + CAPSULE_RECT_GAP;
        if right_x + cw + CAPSULE_EDGE_MARGIN <= bw {
            return (right_x, centered_y);
        }

        // 4. To the left of `rect`.
        let left_x = rect.x as f32 - CAPSULE_RECT_GAP - cw;
        if left_x >= CAPSULE_EDGE_MARGIN {
            return (left_x, centered_y);
        }

        // 5. Fullscreen fallback: bottom-center inside `rect`.
        let inside_y = (rect.bottom() as f32 - ch - 20.0).clamp(CAPSULE_EDGE_MARGIN, max_y);
        (centered_x, inside_y)
    }

    /// Clamp a user drag `offset` so the capsule never leaves monitor bounds or accumulates overrun.
    pub fn clamp_offset(
        rect: RectI,
        bounds_w: u32,
        bounds_h: u32,
        offset: (f32, f32),
    ) -> (f32, f32) {
        let (cw, ch) = Self::capsule_size();
        let (base_x, base_y) = Self::default_capsule_anchor(rect, bounds_w, bounds_h);
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let clamped_x = (base_x + offset.0).clamp(
            CAPSULE_EDGE_MARGIN,
            (bw - cw - CAPSULE_EDGE_MARGIN).max(CAPSULE_EDGE_MARGIN),
        );
        let clamped_y = (base_y + offset.1).clamp(
            CAPSULE_EDGE_MARGIN,
            (bh - ch - CAPSULE_EDGE_MARGIN).max(CAPSULE_EDGE_MARGIN),
        );
        (clamped_x - base_x, clamped_y - base_y)
    }

    /// Compute full logical layout for `rect`, monitor `(bounds_w, bounds_h)`, drag `offset`, and
    /// `finalizing` state.
    pub fn compute(
        rect: RectI,
        bounds_w: u32,
        bounds_h: u32,
        offset: (f32, f32),
        finalizing: bool,
    ) -> Self {
        let border_strips = compute_outer_border_strips(rect, bounds_w, bounds_h, BORDER_THICKNESS);
        let (cw, ch) = Self::capsule_size();
        let (base_x, base_y) = Self::default_capsule_anchor(rect, bounds_w, bounds_h);
        let clamped = Self::clamp_offset(rect, bounds_w, bounds_h, offset);
        let cx = base_x + clamped.0;
        let cy = base_y + clamped.1;

        let btn_y = cy + (ch - BTN_H) * 0.5;
        let mut x = cx + CAPSULE_PAD_X;
        let mut items = Vec::with_capacity(4);

        items.push(HudHitItem {
            hit: RecordHudHit::DragHandle,
            x,
            y: btn_y,
            w: GRIP_W,
            h: BTN_H,
        });
        x += GRIP_W + 4.0;

        let dot_center = (x + DOT_SLOT_W * 0.5, cy + ch * 0.5);
        x += DOT_SLOT_W + 2.0;

        let timer_rect = (x, cy, TIMER_W, ch);
        x += TIMER_W + 6.0;

        let format_rect = (
            x,
            cy + (ch - FORMAT_PILL_H) * 0.5,
            FORMAT_PILL_W,
            FORMAT_PILL_H,
        );
        x += FORMAT_PILL_W;

        let sep_x = x + SEP_W * 0.5;
        x += SEP_W;

        let actions_x = x;
        let actions_w = BTN_PAUSE_W + ACT_GAP + BTN_STOP_W + ACT_GAP + BTN_CANCEL_W;
        let actions_rect = (actions_x, btn_y, actions_w, BTN_H);

        if !finalizing {
            items.push(HudHitItem {
                hit: RecordHudHit::PauseToggle,
                x,
                y: btn_y,
                w: BTN_PAUSE_W,
                h: BTN_H,
            });
            x += BTN_PAUSE_W + ACT_GAP;

            items.push(HudHitItem {
                hit: RecordHudHit::Stop,
                x,
                y: btn_y,
                w: BTN_STOP_W,
                h: BTN_H,
            });
            x += BTN_STOP_W + ACT_GAP;

            items.push(HudHitItem {
                hit: RecordHudHit::Cancel,
                x,
                y: btn_y,
                w: BTN_CANCEL_W,
                h: BTN_H,
            });
        }

        Self {
            border_strips,
            capsule_rect: (cx, cy, cw, ch),
            dot_center,
            timer_rect,
            format_rect,
            sep_x,
            actions_rect,
            finalizing,
            items,
        }
    }

    /// Return `true` when `(px, py)` lies inside the control capsule.
    pub fn contains_capsule(&self, px: f64, py: f64) -> bool {
        let px = px as f32;
        let py = py as f32;
        let (x, y, w, h) = self.capsule_rect;
        px >= x && px <= x + w && py >= y && py <= y + h
    }

    /// Hit-test a surface-local logical coordinate against interactive HUD controls.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<RecordHudHit> {
        let px = px as f32;
        let py = py as f32;
        for item in &self.items {
            if item.contains(px, py) {
                return Some(item.hit);
            }
        }
        None
    }

    /// Return the logical bounding rect `(x, y, w, h)` of a specific control if currently active.
    pub fn item_rect(&self, hit: RecordHudHit) -> Option<(f32, f32, f32, f32)> {
        self.items
            .iter()
            .find(|i| i.hit == hit)
            .map(|i| (i.x, i.y, i.w, i.h))
    }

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

/// Format short uppercase badge label for [`RecordFormat`].
pub const fn format_badge_label(format: RecordFormat) -> &'static str {
    match format {
        RecordFormat::Mp4 => "MP4",
        RecordFormat::Gif => "GIF",
        RecordFormat::Webp => "WebP",
        RecordFormat::Webm => "WebM",
    }
}

/// Concise hover tooltip string (2–5 chars, zero parentheses) for [`RecordHudHit`].
pub const fn tooltip_for_hud_hit(hit: RecordHudHit, paused: bool) -> &'static str {
    match hit {
        RecordHudHit::DragHandle => "拖动控制条",
        RecordHudHit::PauseToggle => {
            if paused {
                "继续"
            } else {
                "暂停"
            }
        }
        RecordHudHit::Stop => "停止录制",
        RecordHudHit::Cancel => "取消录制",
    }
}

/// Wayland `Layer::Overlay` recording viewfinder HUD bound to the target monitor.
pub struct RecordHud {
    pub session_id: u64,
    pub record_rect: RectI,
    pub output: Option<wl_output::WlOutput>,
    pub format: RecordFormat,
    pub layer: LayerSurface,
    pub viewport: Option<WpViewport>,
    pub fractional_scale_obj: Option<WpFractionalScaleV1>,
    pub pool: SlotPool,
    pub pixmap: Option<Pixmap>,
    pub logical_w: u32,
    pub logical_h: u32,
    pub integer_scale: i32,
    pub fractional_scale: Option<f64>,
    pub configured: bool,
    pub needs_redraw: bool,
    pub frame_pending: bool,
    pub elapsed: Duration,
    pub paused: bool,
    pub finalizing: bool,
    pulse_phase: u8,
    pub hovered: Option<RecordHudHit>,
    drag_ctrl: ToolbarDragController,
}

impl RecordHud {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_id: u64,
        record_rect: RectI,
        monitor_rect: MonitorRect,
        output: Option<wl_output::WlOutput>,
        initial_scale: Option<f64>,
        format: RecordFormat,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<DaemonState>,
    ) -> Result<Self, String> {
        let surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|vp| vp.get_viewport(&surface, qh, ()));
        let fractional_scale_obj = fractional_scale_mgr
            .map(|mgr| mgr.get_fractional_scale(&surface, qh, ScaleTarget::RecordHud(session_id)));

        let layer = layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some("scene-record-hud"),
            output.as_ref(),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.commit();

        let logical_w = monitor_rect.width.max(1) as u32;
        let logical_h = monitor_rect.height.max(1) as u32;
        let scale_est = initial_scale
            .filter(|s| s.is_finite() && *s > 0.1)
            .unwrap_or(1.0);
        let (pw, ph) = physical_size(logical_w, logical_h, scale_est);
        let init_bytes = (pw as usize)
            .saturating_mul(ph as usize)
            .saturating_mul(4)
            .saturating_mul(2)
            .max(1024 * 1024);
        let pool = SlotPool::new(init_bytes, shm)
            .map_err(|e| format!("record HUD SlotPool failed: {e}"))?;

        Ok(Self {
            session_id,
            record_rect,
            output,
            format,
            layer,
            viewport,
            fractional_scale_obj,
            pool,
            pixmap: None,
            logical_w,
            logical_h,
            integer_scale: 1,
            fractional_scale: initial_scale.filter(|s| s.is_finite() && *s > 0.1),
            configured: false,
            needs_redraw: true,
            frame_pending: false,
            elapsed: Duration::ZERO,
            paused: false,
            finalizing: false,
            pulse_phase: 0,
            hovered: None,
            drag_ctrl: ToolbarDragController::default(),
        })
    }

    pub fn wl_surface(&self) -> &wl_surface::WlSurface {
        self.layer.wl_surface()
    }

    pub fn effective_scale(&self) -> f64 {
        if let Some(fs) = self.fractional_scale
            && self.viewport.is_some()
        {
            return fs;
        }
        f64::from(self.integer_scale.max(1))
    }

    pub fn is_dragging(&self) -> bool {
        self.drag_ctrl.is_dragging()
    }

    pub fn destroy(&mut self) {
        if let Some(fs) = self.fractional_scale_obj.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
    }

    pub fn layout(&self) -> RecordHudLayout {
        RecordHudLayout::compute(
            self.record_rect,
            self.logical_w,
            self.logical_h,
            self.drag_ctrl.offset,
            self.finalizing,
        )
    }

    /// Apply strict pass-through `wl_region` covering ONLY the control capsule (+4px pad),
    /// or full-monitor input temporarily while actively dragging the capsule.
    pub fn apply_input_region(&self, compositor: &CompositorState) {
        let wl_surf = self.layer.wl_surface();
        if self.drag_ctrl.is_dragging() {
            wl_surf.set_input_region(None);
        } else if let Ok(region) = Region::new(compositor) {
            let layout = self.layout();
            let (cx, cy, cw, ch) = layout.capsule_rect;
            let pad = 4.0_f32;
            let rx = (cx - pad).floor().max(0.0) as i32;
            let ry = (cy - pad).floor().max(0.0) as i32;
            let rw = (cw + pad * 2.0).ceil().max(1.0) as i32;
            let rh = (ch + pad * 2.0).ceil().max(1.0) as i32;
            region.add(rx, ry, rw, rh);
            wl_surf.set_input_region(Some(region.wl_region()));
        }
        self.layer.commit();
    }

    /// Advance elapsed time, pause/finalizing flags, and recording pulse animation.
    pub fn update_status(&mut self, elapsed: Duration, paused: bool, finalizing: bool) {
        let prev_secs = self.elapsed.as_secs();
        let prev_paused = self.paused;
        let prev_finalizing = self.finalizing;

        self.elapsed = elapsed;
        self.paused = paused;
        self.finalizing = finalizing;
        if !paused && !finalizing {
            self.pulse_phase = self.pulse_phase.wrapping_add(1);
            self.needs_redraw = true;
        } else if prev_secs != elapsed.as_secs()
            || prev_paused != paused
            || prev_finalizing != finalizing
        {
            self.needs_redraw = true;
        }
    }

    pub fn set_paused(&mut self, paused: bool) {
        if self.paused != paused {
            self.paused = paused;
            self.needs_redraw = true;
        }
    }

    pub fn set_finalizing(&mut self, finalizing: bool) {
        if self.finalizing != finalizing {
            self.finalizing = finalizing;
            if finalizing {
                self.hovered = None;
            }
            self.needs_redraw = true;
        }
    }

    pub fn on_pointer_enter(&mut self, pos: (f64, f64)) {
        let hit = self.layout().hit_test(pos.0, pos.1);
        if self.hovered != hit {
            self.hovered = hit;
            self.needs_redraw = true;
        }
    }

    pub fn on_pointer_leave(&mut self) {
        if !self.drag_ctrl.is_dragging() && self.hovered.is_some() {
            self.hovered = None;
            self.needs_redraw = true;
        }
    }

    pub fn on_pointer_motion(&mut self, pos: (f64, f64)) {
        if self.drag_ctrl.is_dragging() {
            let rect = self.record_rect;
            let bw = self.logical_w;
            let bh = self.logical_h;
            if self
                .drag_ctrl
                .on_motion(pos, |off| RecordHudLayout::clamp_offset(rect, bw, bh, off))
            {
                self.needs_redraw = true;
            }
            return;
        }
        let hit = self.layout().hit_test(pos.0, pos.1);
        if self.hovered != hit {
            self.hovered = hit;
            self.needs_redraw = true;
        }
    }

    pub fn on_left_press(&mut self, pos: (f64, f64)) -> RecordHudAction {
        let layout = self.layout();
        let hit = layout.hit_test(pos.0, pos.1);
        let is_drag_zone = hit == Some(RecordHudHit::DragHandle)
            || (hit.is_none() && layout.contains_capsule(pos.0, pos.1));
        if is_drag_zone {
            let reset = self.drag_ctrl.on_grip_press_at(pos, Instant::now());
            if reset {
                self.hovered = self.layout().hit_test(pos.0, pos.1);
            } else {
                self.hovered = None;
            }
            self.needs_redraw = true;
            return RecordHudAction::SyncInputRegion;
        }

        if let Some(hit) = hit {
            self.drag_ctrl.clear_double_click_history();
            return match hit {
                RecordHudHit::DragHandle => unreachable!(),
                RecordHudHit::PauseToggle => RecordHudAction::TogglePause,
                RecordHudHit::Stop => RecordHudAction::Stop,
                RecordHudHit::Cancel => RecordHudAction::Cancel,
            };
        }
        RecordHudAction::None
    }

    pub fn on_left_release(&mut self, pos: (f64, f64)) -> RecordHudAction {
        if self.drag_ctrl.on_release() {
            self.hovered = self.layout().hit_test(pos.0, pos.1);
            self.needs_redraw = true;
            return RecordHudAction::SyncInputRegion;
        }
        RecordHudAction::None
    }

    pub fn cursor_shape_at(&self, pos: (f64, f64)) -> Shape {
        if self.drag_ctrl.is_dragging() {
            return Shape::Grabbing;
        }
        let layout = self.layout();
        match layout.hit_test(pos.0, pos.1) {
            Some(RecordHudHit::DragHandle) => Shape::Grab,
            Some(RecordHudHit::PauseToggle | RecordHudHit::Stop | RecordHudHit::Cancel) => {
                Shape::Pointer
            }
            None => {
                if layout.contains_capsule(pos.0, pos.1) {
                    Shape::Grab
                } else {
                    Shape::Default
                }
            }
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    fn rects_overlap(a: (f32, f32, f32, f32), b: RectI) -> bool {
        let ax0 = a.0;
        let ay0 = a.1;
        let ax1 = a.0 + a.2;
        let ay1 = a.1 + a.3;

        let bx0 = b.x as f32;
        let by0 = b.y as f32;
        let bx1 = b.right() as f32;
        let by1 = b.bottom() as f32;

        ax0 < bx1 && ax1 > bx0 && ay0 < by1 && ay1 > by0
    }

    #[test]
    fn outer_border_stays_strictly_outside_rect_and_zero_pixels_enter_interior() {
        let rect = RectI::new(100, 80, 200, 120);
        let bw = 500u32;
        let bh = 360u32;

        let strips = compute_outer_border_strips(rect, bw, bh, BORDER_THICKNESS);
        assert!(strips.iter().all(Option::is_some));
        for strip in strips.into_iter().flatten() {
            assert!(
                !rects_overlap(strip, rect),
                "border strip {strip:?} must never overlap recording rect {rect:?}"
            );
            assert!(strip.0 >= 0.0 && strip.1 >= 0.0);
            assert!(strip.0 + strip.2 <= bw as f32 + 1e-4);
            assert!(strip.1 + strip.3 <= bh as f32 + 1e-4);
        }

        // Render at both 1.0x and 1.5x scale and verify EVERY pixel inside `rect` is 100% transparent!
        for scale in [1.0_f32, 1.5_f32] {
            let (pw, ph) = physical_size(bw, bh, f64::from(scale));
            let mut pix = Pixmap::new(pw, ph).unwrap();
            let mut text = TextEngine::new();
            let layout = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), false);
            layout.draw(
                &mut pix,
                RecordFormat::Mp4,
                Duration::from_secs(75),
                false,
                2,
                None,
                false,
                bw as f32,
                bh as f32,
                &mut text,
                scale,
            );

            let ix0 = (rect.x as f32 * scale).ceil() as u32;
            let iy0 = (rect.y as f32 * scale).ceil() as u32;
            let ix1 = (rect.right() as f32 * scale).floor() as u32;
            let iy1 = (rect.bottom() as f32 * scale).floor() as u32;
            for y in iy0..iy1 {
                for x in ix0..ix1 {
                    let px = pix.pixel(x, y).unwrap();
                    assert_eq!(
                        px.alpha(),
                        0,
                        "interior pixel ({x}, {y}) at scale {scale} must have alpha == 0, got {px:?}"
                    );
                }
            }

            // Border pixel 1 logical px above top edge must be opaque coral red!
            let bx = ((rect.x as f32 + 20.0) * scale).round() as u32;
            let by = ((rect.y as f32 - 1.0) * scale).round() as u32;
            let bpx = pix.pixel(bx, by).unwrap();
            assert_eq!(bpx.alpha(), 255);
            assert!(
                bpx.red() > 220 && bpx.green() < 80 && bpx.blue() < 110,
                "expected coral red border pixel, got {bpx:?}"
            );
        }

        // Fullscreen recording clips all 4 outer strips cleanly to None.
        let full = RectI::new(0, 0, 1920, 1080);
        let full_strips = compute_outer_border_strips(full, 1920, 1080, BORDER_THICKNESS);
        assert!(full_strips.iter().all(Option::is_none));
    }

    #[test]
    fn capsule_placement_avoids_rect_when_space_permits_and_falls_back_on_fullscreen() {
        // 1. Centered region -> placed strictly below `rect`.
        let mid = RectI::new(300, 200, 600, 400);
        let layout_mid = RecordHudLayout::compute(mid, 1920, 1080, (0.0, 0.0), false);
        assert!(!rects_overlap(layout_mid.capsule_rect, mid));
        assert!(layout_mid.capsule_rect.1 >= mid.bottom() as f32 + CAPSULE_RECT_GAP - 0.1);

        // 2. Region touching bottom -> flips strictly above `rect`.
        let near_bottom = RectI::new(300, 650, 600, 420);
        let layout_above = RecordHudLayout::compute(near_bottom, 1920, 1080, (0.0, 0.0), false);
        assert!(!rects_overlap(layout_above.capsule_rect, near_bottom));
        assert!(
            layout_above.capsule_rect.1 + layout_above.capsule_rect.3
                <= near_bottom.y as f32 - CAPSULE_RECT_GAP + 0.1
        );

        // 3. Tall region touching top and bottom on left half -> places to the right.
        let tall_left = RectI::new(0, 0, 900, 1080);
        let layout_right = RecordHudLayout::compute(tall_left, 1920, 1080, (0.0, 0.0), false);
        assert!(!rects_overlap(layout_right.capsule_rect, tall_left));
        assert!(layout_right.capsule_rect.0 >= tall_left.right() as f32 + CAPSULE_RECT_GAP - 0.1);

        // 4. Tall region on right half -> places to the left.
        let tall_right = RectI::new(1000, 0, 920, 1080);
        let layout_left = RecordHudLayout::compute(tall_right, 1920, 1080, (0.0, 0.0), false);
        assert!(!rects_overlap(layout_left.capsule_rect, tall_right));
        assert!(
            layout_left.capsule_rect.0 + layout_left.capsule_rect.2
                <= tall_right.x as f32 - CAPSULE_RECT_GAP + 0.1
        );

        // 5. Fullscreen recording -> falls back cleanly inside bottom-center within monitor bounds.
        let full = RectI::new(0, 0, 1920, 1080);
        let layout_full = RecordHudLayout::compute(full, 1920, 1080, (0.0, 0.0), false);
        let (cx, cy, cw, ch) = layout_full.capsule_rect;
        assert!(cx >= CAPSULE_EDGE_MARGIN && cx + cw <= 1920.0 - CAPSULE_EDGE_MARGIN);
        assert!(cy >= 900.0 && cy + ch <= 1080.0 - CAPSULE_EDGE_MARGIN);
    }

    #[test]
    fn capsule_drag_clamping_double_click_reset_hit_test_and_tooltips() {
        let rect = RectI::new(400, 200, 500, 350);
        let bw = 1280u32;
        let bh = 720u32;

        // Huge offsets clamp strictly within monitor margins.
        let tl = RecordHudLayout::clamp_offset(rect, bw, bh, (-9000.0, -9000.0));
        let layout_tl = RecordHudLayout::compute(rect, bw, bh, tl, false);
        assert!((layout_tl.capsule_rect.0 - CAPSULE_EDGE_MARGIN).abs() < 0.01);
        assert!((layout_tl.capsule_rect.1 - CAPSULE_EDGE_MARGIN).abs() < 0.01);

        let br = RecordHudLayout::clamp_offset(rect, bw, bh, (9000.0, 9000.0));
        let layout_br = RecordHudLayout::compute(rect, bw, bh, br, false);
        assert!(
            (layout_br.capsule_rect.0 + layout_br.capsule_rect.2
                - (bw as f32 - CAPSULE_EDGE_MARGIN))
                .abs()
                < 0.01
        );
        assert!(
            (layout_br.capsule_rect.1 + layout_br.capsule_rect.3
                - (bh as f32 - CAPSULE_EDGE_MARGIN))
                .abs()
                < 0.01
        );

        // ToolbarDragController drag + double-click reset integration.
        let mut drag = ToolbarDragController::default();
        let t0 = Instant::now();
        assert!(!drag.on_grip_press_at((500.0, 600.0), t0));
        assert!(drag.on_motion((580.0, 540.0), |off| {
            RecordHudLayout::clamp_offset(rect, bw, bh, off)
        }));
        assert_eq!(drag.offset, (80.0, -60.0));
        assert!(drag.on_release());

        let t1 = t0 + Duration::from_millis(500);
        assert!(!drag.on_grip_press_at((580.0, 540.0), t1));
        assert!(drag.on_release());
        assert!(drag.on_grip_press_at((582.0, 541.0), t1 + Duration::from_millis(150)));
        assert_eq!(drag.offset, (0.0, 0.0));

        // Normal mode hit-tests all 4 controls; finalizing disables Pause/Stop/Cancel while keeping DragHandle.
        let normal = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), false);
        for hit in [
            RecordHudHit::DragHandle,
            RecordHudHit::PauseToggle,
            RecordHudHit::Stop,
            RecordHudHit::Cancel,
        ] {
            let r = normal.item_rect(hit).unwrap();
            assert_eq!(
                normal.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
                Some(hit)
            );
            for paused in [false, true] {
                let tip = tooltip_for_hud_hit(hit, paused);
                assert!(!tip.is_empty());
                assert!(!tip.contains('(') && !tip.contains(')') && !tip.contains('（'));
            }
        }

        let finalizing = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), true);
        assert!(finalizing.item_rect(RecordHudHit::DragHandle).is_some());
        assert!(finalizing.item_rect(RecordHudHit::PauseToggle).is_none());
        assert!(finalizing.item_rect(RecordHudHit::Stop).is_none());
        assert!(finalizing.item_rect(RecordHudHit::Cancel).is_none());
    }
}
