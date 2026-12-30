//! Pure layout calculation, click-through `wl_region`, external preview strip placement,
//! hit testing, and tooltips for [`ScrollHud`].
//!
//! Aligns pixel-for-pixel with `CaptureDeck`'s `384 × 38` (`r = 10`) single-row skeleton so
//! transitioning from Scroll Ready to active scrolling produces `0px` layout shift.

use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    shell::WaylandSurface,
};

use crate::{geometry::RectI, scroll::ScrollHint};

use super::{ScrollHud, ScrollHudHit};
use crate::wayland::record_hud::{RecordHudLayout, compute_outer_border_strips};

/// Outer dark halo thickness strictly outside `scroll_rect`.
pub const BORDER_OUTER_PX: f32 = 2.5;
/// Inner crisp border thickness strictly outside `scroll_rect`.
pub const BORDER_INNER_PX: f32 = 1.25;

/// Exact logical width of the single-row scroll HUD capsule (matches `CAPTURE_DECK_W`).
pub const SCROLL_HUD_W: f32 = 384.0;
/// Exact logical height of the single-row scroll HUD capsule (matches `CAPTURE_DECK_H`).
pub const SCROLL_HUD_H: f32 = 38.0;

/// External live stitched preview strip logical width.
pub const PREVIEW_CARD_W: f32 = 72.0;
/// Horizontal gap between `scroll_rect` and the external preview strip.
pub const PREVIEW_GAP: f32 = 10.0;
/// Minimum horizontal room required on either side of `scroll_rect` to display the preview strip.
pub const PREVIEW_MIN_ROOM: f32 = 88.0;
/// Maximum logical height of the external preview strip.
pub const PREVIEW_MAX_H: f32 = 360.0;
/// Corner radius of the external preview strip card.
pub const PREVIEW_RADIUS: f32 = 8.0;

const ROW_Y: f32 = 6.0;
const CTRL_H: f32 = 26.0;
const GRIP_X: f32 = 6.0;
const GRIP_W: f32 = 12.0;
const STATUS_X: f32 = 24.0;
const STATUS_W: f32 = 192.0;
const DIV_X: f32 = 222.0;
const PIN_X: f32 = 230.0;
const PIN_W: f32 = 30.0;
const SAVE_X: f32 = 264.0;
const SAVE_W: f32 = 30.0;
const COPY_X: f32 = 300.0;
const COPY_W: f32 = 52.0;
const CANCEL_X: f32 = 358.0;
const CANCEL_W: f32 = 20.0;

#[derive(Debug, Clone, Copy)]
struct ScrollHitItem {
    hit: ScrollHudHit,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl ScrollHitItem {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Compute the external live stitched preview strip card rect `(x, y, w, h)` placed strictly
/// outside `scroll_rect` (`10px` right, flipping to `10px` left if right lacks `>= 88px` room,
/// or `None` if neither side has `>= 88px` room or space is blocked by `capsule_rect`).
pub fn compute_preview_card_rect(
    scroll_rect: RectI,
    bounds_w: u32,
    bounds_h: u32,
    capsule_rect: (f32, f32, f32, f32),
) -> Option<(f32, f32, f32, f32)> {
    if scroll_rect.is_empty() || bounds_w == 0 || bounds_h == 0 {
        return None;
    }
    let bw = bounds_w as f32;
    let bh = bounds_h as f32;
    let margin = 8.0_f32;
    let card_h = (scroll_rect.h as f32)
        .min(PREVIEW_MAX_H)
        .max(64.0_f32.min(bh - margin * 2.0))
        .min((bh - margin * 2.0).max(0.0));
    if card_h < 32.0 {
        return None;
    }
    let card_y = (scroll_rect.y as f32).clamp(margin, (bh - card_h - margin).max(margin));

    let right_room = bw - scroll_rect.right() as f32;
    let left_room = scroll_rect.x as f32;
    let overlaps_capsule = |rx: f32, ry: f32| {
        let (cx, cy, cw, ch) = capsule_rect;
        rx < cx + cw + 4.0
            && rx + PREVIEW_CARD_W + 4.0 > cx
            && ry < cy + ch + 4.0
            && ry + card_h + 4.0 > cy
    };

    let right_cand = (right_room >= PREVIEW_MIN_ROOM).then(|| {
        let x = scroll_rect.right() as f32 + PREVIEW_GAP;
        (x, card_y, PREVIEW_CARD_W, card_h)
    });
    let left_cand = (left_room >= PREVIEW_MIN_ROOM).then(|| {
        let x = scroll_rect.x as f32 - PREVIEW_GAP - PREVIEW_CARD_W;
        (x, card_y, PREVIEW_CARD_W, card_h)
    });

    if let Some(r) = right_cand
        && !overlaps_capsule(r.0, r.1)
    {
        return Some(r);
    }
    if let Some(l) = left_cand
        && !overlaps_capsule(l.0, l.1)
    {
        return Some(l);
    }
    right_cand.or(left_cand)
}

/// Pure computed logical layout for the scroll capture border, `384 × 38` HUD capsule, and
/// optional external live preview strip.
#[derive(Debug, Clone)]
pub struct ScrollHudLayout {
    pub rect: RectI,
    pub logical_bounds: (u32, u32),
    pub outer_border_strips: [Option<(f32, f32, f32, f32)>; 4],
    pub inner_border_strips: [Option<(f32, f32, f32, f32)>; 4],
    pub capsule_rect: (f32, f32, f32, f32),
    pub preview_rect: Option<(f32, f32, f32, f32)>,
    pub dot_center: (f32, f32),
    pub status_text_rect: (f32, f32, f32, f32),
    pub sep_x: f32,
    items: Vec<ScrollHitItem>,
}

impl ScrollHudLayout {
    /// Fixed logical dimensions `(384 × 38)` matching `CaptureDeck` and `RecordHud`.
    pub const fn capsule_size() -> (f32, f32) {
        (SCROLL_HUD_W, SCROLL_HUD_H)
    }

    /// Default capsule anchor matching `CaptureDeck` / `RecordHud` for `0px` in-place morph.
    pub fn default_capsule_anchor(rect: RectI, bounds_w: u32, bounds_h: u32) -> (f32, f32) {
        RecordHudLayout::default_capsule_anchor(rect, bounds_w, bounds_h)
    }

    /// Clamp a user drag offset strictly within monitor margins.
    pub fn clamp_offset(
        rect: RectI,
        bounds_w: u32,
        bounds_h: u32,
        offset: (f32, f32),
    ) -> (f32, f32) {
        RecordHudLayout::clamp_offset(rect, bounds_w, bounds_h, offset)
    }

    /// Compute full logical layout for `scroll_rect`, monitor `(bounds_w, bounds_h)`, and drag `offset`.
    pub fn compute(rect: RectI, bounds_w: u32, bounds_h: u32, offset: (f32, f32)) -> Self {
        let outer_border_strips =
            compute_outer_border_strips(rect, bounds_w, bounds_h, BORDER_OUTER_PX);
        let inner_border_strips =
            compute_outer_border_strips(rect, bounds_w, bounds_h, BORDER_INNER_PX);

        let (cw, ch) = Self::capsule_size();
        let (base_x, base_y) = Self::default_capsule_anchor(rect, bounds_w, bounds_h);
        let clamped = Self::clamp_offset(rect, bounds_w, bounds_h, offset);
        let cx = base_x + clamped.0;
        let cy = base_y + clamped.1;
        let y = cy + ROW_Y;
        let capsule_rect = (cx, cy, cw, ch);

        let preview_rect = compute_preview_card_rect(rect, bounds_w, bounds_h, capsule_rect);
        let dot_center = (cx + STATUS_X + 7.0, cy + ch * 0.5);
        let status_text_rect = (cx + STATUS_X + 16.0, y, STATUS_W - 16.0, CTRL_H);
        let sep_x = cx + DIV_X;

        let items = vec![
            ScrollHitItem {
                hit: ScrollHudHit::DragHandle,
                x: cx + GRIP_X,
                y,
                w: GRIP_W,
                h: CTRL_H,
            },
            ScrollHitItem {
                hit: ScrollHudHit::Pin,
                x: cx + PIN_X,
                y,
                w: PIN_W,
                h: CTRL_H,
            },
            ScrollHitItem {
                hit: ScrollHudHit::Save,
                x: cx + SAVE_X,
                y,
                w: SAVE_W,
                h: CTRL_H,
            },
            ScrollHitItem {
                hit: ScrollHudHit::Copy,
                x: cx + COPY_X,
                y,
                w: COPY_W,
                h: CTRL_H,
            },
            ScrollHitItem {
                hit: ScrollHudHit::Cancel,
                x: cx + CANCEL_X,
                y,
                w: CANCEL_W,
                h: CTRL_H,
            },
        ];

        Self {
            rect,
            logical_bounds: (bounds_w, bounds_h),
            outer_border_strips,
            inner_border_strips,
            capsule_rect,
            preview_rect,
            dot_center,
            status_text_rect,
            sep_x,
            items,
        }
    }

    /// Return `true` when `(px, py)` lies inside the `384 × 38` HUD capsule.
    pub fn contains_capsule(&self, px: f64, py: f64) -> bool {
        let px = px as f32;
        let py = py as f32;
        let (x, y, w, h) = self.capsule_rect;
        px >= x && px <= x + w && py >= y && py <= y + h
    }

    /// Hit-test a surface-local logical coordinate against interactive HUD capsule controls.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<ScrollHudHit> {
        let px = px as f32;
        let py = py as f32;
        for item in &self.items {
            if item.contains(px, py) {
                return Some(item.hit);
            }
        }
        None
    }

    /// Return the logical bounding rect `(x, y, w, h)` of a specific control.
    pub fn item_rect(&self, hit: ScrollHudHit) -> Option<(f32, f32, f32, f32)> {
        self.items
            .iter()
            .find(|i| i.hit == hit)
            .map(|i| (i.x, i.y, i.w, i.h))
    }
}

impl ScrollHud {
    /// Apply strict click-through `wl_region`:
    /// - During active capsule drag: full-surface input (`None`) so fast drags never drop.
    /// - Otherwise: ONLY the `384 × 38` HUD capsule (+4px pad) receives pointer input; both
    ///   `scroll_rect` interior and the external preview strip remain 100% mouse/wheel pass-through.
    pub fn apply_input_region(&self, compositor: &CompositorState) {
        let wl_surf = self.layer.wl_surface();
        if self.is_dragging() {
            wl_surf.set_input_region(None);
        } else if let Ok(region) = Region::new(compositor) {
            let (x, y, w, h) = self.layout().capsule_rect;
            let pad = 4.0_f32;
            let rx = (x - pad).floor().max(0.0) as i32;
            let ry = (y - pad).floor().max(0.0) as i32;
            let rw = (w + pad * 2.0).ceil().max(1.0) as i32;
            let rh = (h + pad * 2.0).ceil().max(1.0) as i32;
            region.add(rx, ry, rw, rh);
            wl_surf.set_input_region(Some(region.wl_region()));
        }
        self.layer.commit();
    }
}

/// Format the live status readout displayed in the `ScrollHud` capsule (`x = 24..190`):
/// - `TooFast` -> `"请放慢"`
/// - `MaxHeightReached` -> `"已达上限"`
/// - Otherwise -> monospace stitched dimensions (e.g. `"1280×3420"`), or `"长截图"` before frame 1.
pub fn format_scroll_status_label(width: u32, height: u32, hint: ScrollHint) -> (String, bool) {
    match hint {
        ScrollHint::TooFast => ("请放慢".to_owned(), false),
        ScrollHint::MaxHeightReached => ("已达上限".to_owned(), false),
        ScrollHint::Ready | ScrollHint::Scrolling | ScrollHint::ScrolledUp => {
            if width > 0 && height > 0 {
                (format!("{width}×{height}"), true)
            } else {
                ("长截图".to_owned(), false)
            }
        }
    }
}

/// Concise hover tooltip string (2–5 chars, zero parenthetical hints) for [`ScrollHudHit`].
pub const fn tooltip_for_scroll_hit(hit: ScrollHudHit) -> &'static str {
    match hit {
        ScrollHudHit::DragHandle => "拖动控制条",
        ScrollHudHit::Pin => "贴图",
        ScrollHudHit::Save => "保存",
        ScrollHudHit::Copy => "复制",
        ScrollHudHit::Cancel => "取消",
    }
}
