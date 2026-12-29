//! Layout calculation, drag clamping, pass-through `wl_region`, hit testing, and tooltips for
//! [`RecordHud`].

use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    shell::WaylandSurface,
};

use crate::{geometry::RectI, record::RecordFormat};

use super::{RecordHud, RecordHudHit};

/// Logical outer recording border thickness (drawn strictly outside `record_rect`).
pub const BORDER_THICKNESS: f32 = 2.0;

const CAPSULE_H: f32 = 38.0;
const CAPSULE_PAD_X: f32 = 8.0;
pub(super) const CAPSULE_EDGE_MARGIN: f32 = 12.0;
pub(super) const CAPSULE_RECT_GAP: f32 = 14.0;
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
}

impl RecordHud {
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
