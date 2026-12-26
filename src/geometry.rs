//! Pure-Rust geometry primitives, selection state machine, UI placement, and multi-monitor drag math.

use serde::{Deserialize, Serialize};
use skypath_core::ScreenRect;

/// Floating-point rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
}

/// Integer rectangle in logical or pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RectI {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl RectI {
    pub const fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        Self { x, y, w, h }
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.w as i32)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.h as i32)
    }

    pub const fn is_empty(self) -> bool {
        self.w == 0 || self.h == 0
    }

    pub const fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px.abs_diff(self.x) < self.w && py.abs_diff(self.y) < self.h
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let x0 = (self.x as i64).max(other.x as i64);
        let y0 = (self.y as i64).max(other.y as i64);
        let x1 = (self.x as i64 + self.w as i64).min(other.x as i64 + other.w as i64);
        let y1 = (self.y as i64 + self.h as i64).min(other.y as i64 + other.h as i64);
        let w = x1 - x0;
        let h = y1 - y0;
        (w > 0 && h > 0).then_some(Self {
            x: x0 as i32,
            y: y0 as i32,
            w: w as u32,
            h: h as u32,
        })
    }

    pub const fn to_rect_f(self) -> RectF {
        RectF {
            x: self.x as f32,
            y: self.y as f32,
            w: self.w as f32,
            h: self.h as f32,
        }
    }
}

/// Global logical bounds of a monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl MonitorRect {
    pub const fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub const fn contains(self, px: i32, py: i32) -> bool {
        px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }
}

/// Interactive handle on a selection rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SelectionHandle {
    TopLeft,
    Top,
    TopRight,
    Right,
    BottomRight,
    Bottom,
    BottomLeft,
    Left,
    Move,
}

/// Build a normalized non-negative [`RectI`] from any two opposite corner points.
pub fn normalize_rect(x0: i32, y0: i32, x1: i32, y1: i32) -> RectI {
    RectI {
        x: x0.min(x1),
        y: y0.min(y1),
        w: x0.abs_diff(x1),
        h: y0.abs_diff(y1),
    }
}

/// Hit-test a pointer position against the 8 resize handles and interior move area of `rect`.
///
/// Corners take precedence over edges, and edges take precedence over interior `Move`.
pub fn hit_test_selection(
    rect: RectI,
    px: f64,
    py: f64,
    handle_radius: f64,
) -> Option<SelectionHandle> {
    if rect.is_empty() {
        return None;
    }

    let r = handle_radius.max(0.0);
    let left = rect.x as f64;
    let right = (rect.x as i64 + rect.w as i64) as f64;
    let top = rect.y as f64;
    let bottom = (rect.y as i64 + rect.h as i64) as f64;

    let near = |cx: f64, cy: f64| (px - cx).abs() <= r && (py - cy).abs() <= r;

    // 1. Corners first so small selections remain resizable.
    if near(left, top) {
        return Some(SelectionHandle::TopLeft);
    }
    if near(right, top) {
        return Some(SelectionHandle::TopRight);
    }
    if near(right, bottom) {
        return Some(SelectionHandle::BottomRight);
    }
    if near(left, bottom) {
        return Some(SelectionHandle::BottomLeft);
    }

    // 2. Edges along their full span.
    let within_x = px >= left - r && px <= right + r;
    let within_y = py >= top - r && py <= bottom + r;
    if within_x && (py - top).abs() <= r {
        return Some(SelectionHandle::Top);
    }
    if within_x && (py - bottom).abs() <= r {
        return Some(SelectionHandle::Bottom);
    }
    if within_y && (px - left).abs() <= r {
        return Some(SelectionHandle::Left);
    }
    if within_y && (px - right).abs() <= r {
        return Some(SelectionHandle::Right);
    }

    // 3. Interior move region.
    if px >= left && px <= right && py >= top && py <= bottom {
        return Some(SelectionHandle::Move);
    }

    None
}

/// Apply a drag delta `(dx, dy)` to `rect` via `handle`, clamped within `bounds`.
///
/// Resizing keeps at least a 1x1 selection when `bounds` is non-empty, and moving preserves
/// selection dimensions inside `bounds`.
pub fn apply_selection_handle(
    rect: RectI,
    handle: SelectionHandle,
    dx: i32,
    dy: i32,
    bounds: RectI,
) -> RectI {
    if bounds.is_empty() {
        return rect;
    }

    let bx0 = bounds.x as i64;
    let by0 = bounds.y as i64;
    let bx1 = bounds.x as i64 + bounds.w as i64;
    let by1 = bounds.y as i64 + bounds.h as i64;

    if handle == SelectionHandle::Move {
        let w = (rect.w as i64).min(bounds.w as i64);
        let h = (rect.h as i64).min(bounds.h as i64);
        let max_x = (bx1 - w).max(bx0);
        let max_y = (by1 - h).max(by0);
        let nx = (rect.x as i64 + dx as i64).clamp(bx0, max_x);
        let ny = (rect.y as i64 + dy as i64).clamp(by0, max_y);
        return RectI {
            x: nx as i32,
            y: ny as i32,
            w: w as u32,
            h: h as u32,
        };
    }

    let mut x0 = (rect.x as i64).clamp(bx0, bx1 - 1);
    let mut y0 = (rect.y as i64).clamp(by0, by1 - 1);
    let mut x1 = (rect.x as i64 + rect.w as i64).clamp(x0 + 1, bx1);
    let mut y1 = (rect.y as i64 + rect.h as i64).clamp(y0 + 1, by1);

    let dx = dx as i64;
    let dy = dy as i64;

    match handle {
        SelectionHandle::TopLeft => {
            x0 = (x0 + dx).clamp(bx0, x1 - 1);
            y0 = (y0 + dy).clamp(by0, y1 - 1);
        }
        SelectionHandle::Top => {
            y0 = (y0 + dy).clamp(by0, y1 - 1);
        }
        SelectionHandle::TopRight => {
            x1 = (x1 + dx).clamp(x0 + 1, bx1);
            y0 = (y0 + dy).clamp(by0, y1 - 1);
        }
        SelectionHandle::Right => {
            x1 = (x1 + dx).clamp(x0 + 1, bx1);
        }
        SelectionHandle::BottomRight => {
            x1 = (x1 + dx).clamp(x0 + 1, bx1);
            y1 = (y1 + dy).clamp(y0 + 1, by1);
        }
        SelectionHandle::Bottom => {
            y1 = (y1 + dy).clamp(y0 + 1, by1);
        }
        SelectionHandle::BottomLeft => {
            x0 = (x0 + dx).clamp(bx0, x1 - 1);
            y1 = (y1 + dy).clamp(y0 + 1, by1);
        }
        SelectionHandle::Left => {
            x0 = (x0 + dx).clamp(bx0, x1 - 1);
        }
        SelectionHandle::Move => unreachable!(),
    }

    RectI {
        x: x0 as i32,
        y: y0 as i32,
        w: (x1 - x0) as u32,
        h: (y1 - y0) as u32,
    }
}

/// Nudge a selection by `(dx, dy)` pixels; when `resize` is true, adjusts the bottom-right edges.
pub fn nudge_selection(rect: RectI, dx: i32, dy: i32, resize: bool, bounds: RectI) -> RectI {
    if resize {
        apply_selection_handle(rect, SelectionHandle::BottomRight, dx, dy, bounds)
    } else {
        apply_selection_handle(rect, SelectionHandle::Move, dx, dy, bounds)
    }
}

/// Clip global window bounds to `monitor`, convert to monitor-local coordinates, and return the
/// first window in Z-order containing the monitor-local cursor `(px, py)`.
pub fn snap_window_at(
    windows: &[ScreenRect],
    monitor: ScreenRect,
    px: i32,
    py: i32,
) -> Option<RectI> {
    if monitor.width == 0 || monitor.height == 0 {
        return None;
    }

    for &win in windows {
        let Some(clipped) = win.intersection(monitor) else {
            continue;
        };
        let local = RectI {
            x: clipped.x - monitor.x,
            y: clipped.y - monitor.y,
            w: clipped.width,
            h: clipped.height,
        };
        if local.contains(px, py) {
            return Some(local);
        }
    }
    None
}

/// Compute screen-clamped position for the floating action toolbar relative to `selection`.
///
/// Prefers placing below the selection; flips above if space below is insufficient; falls back
/// inside the bottom of the selection when both outside slots are blocked.
pub fn place_floating_bar(
    selection: RectI,
    bar_w: u32,
    bar_h: u32,
    screen_w: u32,
    screen_h: u32,
    gap: i32,
) -> (i32, i32) {
    let sw = screen_w as i32;
    let sh = screen_h as i32;
    let bw = bar_w as i32;
    let bh = bar_h as i32;
    let gap = gap.max(0);

    let max_x = (sw - bw).max(0);
    let max_y = (sh - bh).max(0);

    // Prefer right-aligned with the selection right edge, clamped horizontally inside screen.
    let preferred_x = selection.right() - bw;
    let x = preferred_x.clamp(0, max_x);

    let below_y = selection.bottom() + gap;
    let above_y = selection.y - gap - bh;
    let y = if below_y + bh <= sh {
        below_y.clamp(0, max_y)
    } else if above_y >= 0 {
        above_y.clamp(0, max_y)
    } else {
        (selection.bottom() - gap - bh).clamp(0, max_y)
    };

    (x, y)
}

/// Compute screen-clamped position for the magnifier / color-picker card near the cursor.
///
/// Prefers bottom-right of cursor, flipping left and/or upward near screen edges.
pub fn place_magnifier(
    cursor_x: i32,
    cursor_y: i32,
    card_w: u32,
    card_h: u32,
    screen_w: u32,
    screen_h: u32,
) -> (i32, i32) {
    const OFFSET: i32 = 16;

    let sw = screen_w as i32;
    let sh = screen_h as i32;
    let cw = card_w as i32;
    let ch = card_h as i32;
    let max_x = (sw - cw).max(0);
    let max_y = (sh - ch).max(0);

    let right_x = cursor_x + OFFSET;
    let left_x = cursor_x - OFFSET - cw;
    let x = if right_x + cw <= sw {
        right_x.clamp(0, max_x)
    } else {
        left_x.clamp(0, max_x)
    };

    let below_y = cursor_y + OFFSET;
    let above_y = cursor_y - OFFSET - ch;
    let y = if below_y + ch <= sh {
        below_y.clamp(0, max_y)
    } else {
        above_y.clamp(0, max_y)
    };

    (x, y)
}

/// Geometric and visual transform state for a pinned floating image window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinTransform {
    pub margin_x: f64,
    pub margin_y: f64,
    pub base_w: u32,
    pub base_h: u32,
    pub zoom: f32,
    pub alpha: f32,
    pub collapsed: bool,
    pub flipped_h: bool,
    pub ghost: bool,
    pub shadow_pad: i32,
}

impl PinTransform {
    pub const MIN_ZOOM: f32 = 0.2;
    pub const MAX_ZOOM: f32 = 4.0;
    pub const MIN_ALPHA: f32 = 0.15;
    pub const MAX_ALPHA: f32 = 1.0;
    pub const COLLAPSED_SIZE: u32 = 96;

    pub fn new(margin_x: f64, margin_y: f64, base_w: u32, base_h: u32, shadow_pad: i32) -> Self {
        Self {
            margin_x,
            margin_y,
            base_w: base_w.max(1),
            base_h: base_h.max(1),
            zoom: 1.0,
            alpha: 1.0,
            collapsed: false,
            flipped_h: false,
            ghost: false,
            shadow_pad: shadow_pad.max(0),
        }
    }

    /// Logical content dimensions (excluding shadow padding).
    pub fn content_size(&self) -> (u32, u32) {
        if self.collapsed {
            return (Self::COLLAPSED_SIZE, Self::COLLAPSED_SIZE);
        }
        let z = self.zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
        let w = ((self.base_w as f32) * z).round().max(1.0) as u32;
        let h = ((self.base_h as f32) * z).round().max(1.0) as u32;
        (w, h)
    }

    /// Total Wayland surface dimensions including shadow padding on all four sides.
    pub fn surface_size(&self) -> (u32, u32) {
        let (cw, ch) = self.content_size();
        let pad = self.shadow_pad.max(0) as u32 * 2;
        (cw.saturating_add(pad), ch.saturating_add(pad))
    }

    pub fn set_zoom(&mut self, zoom: f32) {
        self.zoom = zoom.clamp(Self::MIN_ZOOM, Self::MAX_ZOOM);
    }

    pub fn adjust_zoom(&mut self, factor: f32) {
        self.set_zoom(self.zoom * factor);
    }

    pub fn reset_zoom(&mut self) {
        self.zoom = 1.0;
    }

    pub fn set_alpha(&mut self, alpha: f32) {
        self.alpha = alpha.clamp(Self::MIN_ALPHA, Self::MAX_ALPHA);
    }

    pub fn adjust_alpha(&mut self, delta: f32) {
        self.set_alpha(self.alpha + delta);
    }

    pub fn toggle_collapse(&mut self) {
        self.collapsed = !self.collapsed;
    }

    pub fn toggle_flip_h(&mut self) {
        self.flipped_h = !self.flipped_h;
    }

    pub fn toggle_ghost(&mut self) {
        self.ghost = !self.ghost;
    }
}

/// Result of dragging a layer-shell pin window across monitor boundaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerDragTarget {
    SameMonitor(i32, i32),
    SwitchMonitor { index: usize, x: i32, y: i32 },
}

/// Resolve a drag step on a layer-shell surface, switching outputs when the window crosses past
/// `threshold` pixels outside `monitors[cur_idx]` onto another monitor.
///
/// Supports arbitrary horizontal/vertical arrangements, mixed resolutions, and negative origins.
pub fn resolve_layer_drag(
    monitors: &[MonitorRect],
    cur_idx: usize,
    cur_pos: (i32, i32),
    delta: (i32, i32),
    win_size: (i32, i32),
    threshold: i32,
) -> LayerDragTarget {
    let next_x = cur_pos.0.saturating_add(delta.0);
    let next_y = cur_pos.1.saturating_add(delta.1);

    let Some(&cur) = monitors.get(cur_idx) else {
        return LayerDragTarget::SameMonitor(next_x, next_y);
    };

    let gw = win_size.0.max(1) as i64;
    let gh = win_size.1.max(1) as i64;
    let thresh = threshold.max(0) as i64;

    let left_over = -(next_x as i64);
    let right_over = (next_x as i64 + gw) - cur.width as i64;
    let top_over = -(next_y as i64);
    let bottom_over = (next_y as i64 + gh) - cur.height as i64;

    let crossed =
        left_over > thresh || right_over > thresh || top_over > thresh || bottom_over > thresh;

    if !crossed {
        return LayerDragTarget::SameMonitor(next_x, next_y);
    }

    let gx0 = cur.x as i64 + next_x as i64;
    let gy0 = cur.y as i64 + next_y as i64;
    let gx1 = gx0 + gw;
    let gy1 = gy0 + gh;

    let mut best: Option<(usize, i64)> = None;
    for (idx, m) in monitors.iter().enumerate() {
        if idx == cur_idx {
            continue;
        }
        let mx0 = m.x as i64;
        let my0 = m.y as i64;
        let mx1 = mx0 + m.width as i64;
        let my1 = my0 + m.height as i64;

        let ox = (gx1.min(mx1) - gx0.max(mx0)).max(0);
        let oy = (gy1.min(my1) - gy0.max(my0)).max(0);
        let area = ox * oy;
        if area > 0 && best.is_none_or(|(_, best_area)| area > best_area) {
            best = Some((idx, area));
        }
    }

    if let Some((target_idx, _)) = best {
        let target = monitors[target_idx];
        LayerDragTarget::SwitchMonitor {
            index: target_idx,
            x: (gx0 - target.x as i64) as i32,
            y: (gy0 - target.y as i64) as i32,
        }
    } else {
        LayerDragTarget::SameMonitor(next_x, next_y)
    }
}

/// Convert logical surface dimensions to physical buffer pixels using a fractional scale factor.
pub fn physical_size(logical_w: u32, logical_h: u32, scale: f64) -> (u32, u32) {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let map = |v: u32| -> u32 {
        if v == 0 {
            0
        } else {
            ((v as f64) * scale).round().max(1.0) as u32
        }
    };
    (map(logical_w), map(logical_h))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_and_hit_test_all_handles() {
        let r = normalize_rect(300, 250, 100, 50);
        assert_eq!(r, RectI::new(100, 50, 200, 200));

        let rad = 8.0;
        assert_eq!(
            hit_test_selection(r, 100.0, 50.0, rad),
            Some(SelectionHandle::TopLeft)
        );
        assert_eq!(
            hit_test_selection(r, 200.0, 50.0, rad),
            Some(SelectionHandle::Top)
        );
        assert_eq!(
            hit_test_selection(r, 300.0, 50.0, rad),
            Some(SelectionHandle::TopRight)
        );
        assert_eq!(
            hit_test_selection(r, 300.0, 150.0, rad),
            Some(SelectionHandle::Right)
        );
        assert_eq!(
            hit_test_selection(r, 300.0, 250.0, rad),
            Some(SelectionHandle::BottomRight)
        );
        assert_eq!(
            hit_test_selection(r, 200.0, 250.0, rad),
            Some(SelectionHandle::Bottom)
        );
        assert_eq!(
            hit_test_selection(r, 100.0, 250.0, rad),
            Some(SelectionHandle::BottomLeft)
        );
        assert_eq!(
            hit_test_selection(r, 100.0, 150.0, rad),
            Some(SelectionHandle::Left)
        );
        assert_eq!(
            hit_test_selection(r, 200.0, 150.0, rad),
            Some(SelectionHandle::Move)
        );
        assert_eq!(hit_test_selection(r, 20.0, 20.0, rad), None);
    }

    #[test]
    fn apply_all_eight_handles_move_and_nudge() {
        let bounds = RectI::new(0, 0, 1000, 800);
        let r = RectI::new(100, 100, 200, 150);

        assert_eq!(
            apply_selection_handle(r, SelectionHandle::TopLeft, -20, -10, bounds),
            RectI::new(80, 90, 220, 160)
        );
        assert_eq!(
            apply_selection_handle(r, SelectionHandle::Top, 50, 30, bounds),
            RectI::new(100, 130, 200, 120)
        );
        assert_eq!(
            apply_selection_handle(r, SelectionHandle::TopRight, 40, -20, bounds),
            RectI::new(100, 80, 240, 170)
        );
        assert_eq!(
            apply_selection_handle(r, SelectionHandle::Right, -50, 10, bounds),
            RectI::new(100, 100, 150, 150)
        );
        assert_eq!(
            apply_selection_handle(r, SelectionHandle::BottomRight, 50, 50, bounds),
            RectI::new(100, 100, 250, 200)
        );
        assert_eq!(
            apply_selection_handle(r, SelectionHandle::Bottom, 10, -20, bounds),
            RectI::new(100, 100, 200, 130)
        );
        assert_eq!(
            apply_selection_handle(r, SelectionHandle::BottomLeft, 20, 30, bounds),
            RectI::new(120, 100, 180, 180)
        );
        assert_eq!(
            apply_selection_handle(r, SelectionHandle::Left, -200, 0, bounds),
            RectI::new(0, 100, 300, 150)
        );

        // Move clamps inside bounds without shrinking.
        assert_eq!(
            apply_selection_handle(r, SelectionHandle::Move, 900, 900, bounds),
            RectI::new(800, 650, 200, 150)
        );
        assert_eq!(
            nudge_selection(r, -1, 1, false, bounds),
            RectI::new(99, 101, 200, 150)
        );
        assert_eq!(
            nudge_selection(r, 10, -10, true, bounds),
            RectI::new(100, 100, 210, 140)
        );
    }

    #[test]
    fn snap_window_clips_and_respects_z_order() {
        let monitor = ScreenRect {
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let top_win = ScreenRect {
            x: 1800, // partially off left edge of this monitor
            y: 100,
            width: 500,
            height: 400,
        };
        let bottom_win = ScreenRect {
            x: 1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let other_monitor_win = ScreenRect {
            x: 0,
            y: 0,
            width: 1000,
            height: 800,
        };

        let windows = [other_monitor_win, top_win, bottom_win];

        // Cursor at local (100, 200) hits top_win clipped to [0..380, 100..500].
        assert_eq!(
            snap_window_at(&windows, monitor, 100, 200),
            Some(RectI::new(0, 100, 380, 400))
        );
        // Cursor at local (800, 200) misses top_win and hits bottom_win.
        assert_eq!(
            snap_window_at(&windows, monitor, 800, 200),
            Some(RectI::new(0, 0, 1920, 1080))
        );
    }

    #[test]
    fn floating_bar_and_magnifier_avoid_edges() {
        // Normal space below selection.
        let (x, y) = place_floating_bar(RectI::new(200, 200, 400, 300), 260, 40, 1920, 1080, 8);
        assert_eq!((x, y), (340, 508));

        // Near bottom edge -> flips above selection.
        let (x, y) = place_floating_bar(RectI::new(200, 750, 400, 320), 260, 40, 1920, 1080, 8);
        assert_eq!((x, y), (340, 702));

        // Fullscreen selection -> falls back inside selection near bottom.
        let (x, y) = place_floating_bar(RectI::new(0, 0, 1920, 1080), 260, 40, 1920, 1080, 8);
        assert_eq!((x, y), (1660, 1032));

        // Magnifier normal bottom-right.
        assert_eq!(place_magnifier(100, 100, 160, 190, 1920, 1080), (116, 116));
        // Magnifier near bottom-right corner -> flips top-left.
        assert_eq!(
            place_magnifier(1880, 1040, 160, 190, 1920, 1080),
            (1704, 834)
        );
    }

    #[test]
    fn resolve_layer_drag_horizontal_vertical_and_negative_origin() {
        // Dual horizontal with negative-origin left monitor.
        let horiz = [
            MonitorRect::new(-1920, 0, 1920, 1080),
            MonitorRect::new(0, 0, 2560, 1440),
        ];

        // Small overshoot below threshold stays on current monitor.
        assert_eq!(
            resolve_layer_drag(&horiz, 1, (10, 100), (-30, 0), (200, 150), 40),
            LayerDragTarget::SameMonitor(-20, 100)
        );

        // Overshoot past threshold switches to left monitor with seamless global coords.
        assert_eq!(
            resolve_layer_drag(&horiz, 1, (10, 100), (-60, 0), (200, 150), 40),
            LayerDragTarget::SwitchMonitor {
                index: 0,
                x: 1870,
                y: 100,
            }
        );

        // Switch back right from negative-origin monitor to primary monitor.
        assert_eq!(
            resolve_layer_drag(&horiz, 0, (1760, 200), (60, 0), (200, 150), 40),
            LayerDragTarget::SwitchMonitor {
                index: 1,
                x: -100,
                y: 200,
            }
        );

        // Dual vertical layout with different widths.
        let vert = [
            MonitorRect::new(0, -1080, 1920, 1080),
            MonitorRect::new(0, 0, 2560, 1440),
        ];
        assert_eq!(
            resolve_layer_drag(&vert, 1, (500, 10), (0, -60), (200, 150), 40),
            LayerDragTarget::SwitchMonitor {
                index: 0,
                x: 500,
                y: 1030,
            }
        );
        assert_eq!(
            resolve_layer_drag(&vert, 0, (500, 980), (0, 60), (200, 150), 40),
            LayerDragTarget::SwitchMonitor {
                index: 1,
                x: 500,
                y: -40,
            }
        );
    }

    #[test]
    fn pin_transform_clamps_and_physical_size() {
        let mut t = PinTransform::new(10.0, 20.0, 400, 300, 16);
        assert_eq!(t.content_size(), (400, 300));
        assert_eq!(t.surface_size(), (432, 332));

        t.set_zoom(10.0);
        assert_eq!(t.zoom, PinTransform::MAX_ZOOM);
        assert_eq!(t.content_size(), (1600, 1200));

        t.set_zoom(0.01);
        assert_eq!(t.zoom, PinTransform::MIN_ZOOM);
        assert_eq!(t.content_size(), (80, 60));

        t.reset_zoom();
        assert_eq!(t.zoom, 1.0);

        t.set_alpha(0.0);
        assert_eq!(t.alpha, PinTransform::MIN_ALPHA);
        t.adjust_alpha(2.0);
        assert_eq!(t.alpha, PinTransform::MAX_ALPHA);

        t.toggle_collapse();
        assert_eq!(t.content_size(), (96, 96));
        assert_eq!(t.surface_size(), (128, 128));

        t.toggle_flip_h();
        assert!(t.flipped_h);
        t.toggle_ghost();
        assert!(t.ghost);

        assert_eq!(physical_size(1920, 1080, 1.25), (2400, 1350));
        assert_eq!(physical_size(100, 50, 1.5), (150, 75));
        assert_eq!(physical_size(0, 10, 2.0), (0, 20));
    }
}
