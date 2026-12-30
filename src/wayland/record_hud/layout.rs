//! Layout calculation, drag clamping, pass-through `wl_region`, hit testing, and tooltips for
//! [`RecordHud`].
//!
//! Aligns pixel-for-pixel with `CaptureDeck`'s `384 × 38` (`r = 10`) single-row skeleton so
//! transitioning from Record Ready (`[● 录制]`) to Recording Active (`[■ 00:42]`) produces `0px`
//! horizontal or vertical layout jump.

use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    shell::WaylandSurface,
};

use crate::{geometry::RectI, image_io::logical_rect_to_physical_bounds, record::RecordFormat};

use super::{RecordHud, RecordHudHit};

/// Logical outer recording border thickness (drawn strictly outside `record_rect`).
pub const BORDER_THICKNESS: f32 = 2.0;

/// Exact logical width of the single-row recording HUD capsule (identical to `CAPTURE_DECK_W`).
pub const HUD_W: f32 = 384.0;
/// Exact logical height of the single-row recording HUD capsule (identical to `CAPTURE_DECK_H`).
pub const HUD_H: f32 = 38.0;

/// Margin from monitor edges (matches `CaptureDeck`'s `EDGE_MARGIN = 10.0`).
pub(super) const CAPSULE_EDGE_MARGIN: f32 = 10.0;
/// Gap between `record_rect` and the HUD capsule (matches `CaptureDeck`'s `EDGE_MARGIN = 10.0`).
pub(super) const CAPSULE_RECT_GAP: f32 = 10.0;

const ROW_Y: f32 = 6.0;
const CTRL_H: f32 = 26.0;
const GRIP_X: f32 = 6.0;
const GRIP_W: f32 = 12.0;
const TOOL_SIZE: f32 = 26.0;
const SNAPSHOT_X: f32 = 33.0;
const ANNOTATE_X: f32 = 80.0;
const PAUSE_X: f32 = 127.0;
const DIV1_X: f32 = 171.0;
const STATUS_X: f32 = 177.0;
const STATUS_W: f32 = 100.0;
const DIV2_X: f32 = 282.0;
const STOP_X: f32 = 288.0;
const STOP_W: f32 = 67.0;
const CANCEL_X: f32 = 358.0;
const CANCEL_W: f32 = 20.0;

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

/// Constant physical-pixel safety moat between the PipeWire crop boundary and the inner edge of
/// the outer capture border. Because the border is computed from the exact same
/// `logical_rect_to_physical_bounds` authority as PipeWire cropping and rasterized on integer
/// physical pixels (`Transform::identity()`), 1 physical pixel cleanly prevents compositor edge
/// bleed across every scale (`1.0x`, `1.25x`, `1.3x`, `1.5x`, `2.0x`, `3.0x`) without widening
/// into a loose gap on HiDPI monitors.
pub const BORDER_PHYSICAL_SAFETY_PX: u32 = 1;

/// Compute the 4 outer-only border strips (`top`, `bottom`, `left`, `right`) directly in integer
/// **physical pixel** space from the exact same `logical_rect_to_physical_bounds` authority used
/// by PipeWire cropping, separated by a constant [`BORDER_PHYSICAL_SAFETY_PX`] (1 physical px)
/// transparent moat.
pub fn compute_physical_outer_border_strips(
    rect: RectI,
    logical_w: u32,
    logical_h: u32,
    phys_w: u32,
    phys_h: u32,
    thickness_logical: f32,
    scale: f32,
) -> [Option<(f32, f32, f32, f32)>; 4] {
    if rect.is_empty()
        || logical_w == 0
        || logical_h == 0
        || phys_w == 0
        || phys_h == 0
        || thickness_logical <= 0.0
    {
        return [None, None, None, None];
    }

    let Some((px0, py0, px1, py1)) =
        logical_rect_to_physical_bounds(phys_w, phys_h, logical_w, logical_h, rect)
    else {
        return [None, None, None, None];
    };

    let gap = BORDER_PHYSICAL_SAFETY_PX;
    let thick_px = (thickness_logical * scale.max(0.5)).round().max(1.0) as u32;

    let inner_x0 = px0.saturating_sub(gap);
    let inner_x1 = px1.saturating_add(gap).min(phys_w);
    let inner_y0 = py0.saturating_sub(gap);
    let inner_y1 = py1.saturating_add(gap).min(phys_h);

    let outer_x0 = inner_x0.saturating_sub(thick_px);
    let outer_x1 = inner_x1.saturating_add(thick_px).min(phys_w);
    let outer_y0 = inner_y0.saturating_sub(thick_px);
    let outer_y1 = inner_y1.saturating_add(thick_px).min(phys_h);

    let make_strip = |x0: u32, y0: u32, x1: u32, y1: u32| {
        (x1 > x0 && y1 > y0).then_some((x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32))
    };

    [
        make_strip(outer_x0, outer_y0, outer_x1, inner_y0),
        make_strip(outer_x0, inner_y1, outer_x1, outer_y1),
        make_strip(outer_x0, inner_y0, inner_x0, inner_y1),
        make_strip(inner_x1, inner_y0, outer_x1, inner_y1),
    ]
}

/// Compute the 4 outer-only border strips (`top`, `bottom`, `left`, `right`) strictly outside
/// `rect` in logical coordinates, clamped to `(bounds_w, bounds_h)`.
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
        make_strip(outer_x0, outer_y0, outer_x1, ry),
        make_strip(outer_x0, ry2, outer_x1, outer_y1),
        make_strip(outer_x0, ry, rx, ry2),
        make_strip(rx2, ry, outer_x1, ry2),
    ]
}

/// Pure computed logical layout for the recording HUD border and `384 × 38` control capsule.
#[derive(Debug, Clone)]
pub struct RecordHudLayout {
    pub rect: RectI,
    pub logical_bounds: (u32, u32),
    pub border_strips: [Option<(f32, f32, f32, f32)>; 4],
    pub capsule_rect: (f32, f32, f32, f32),
    pub dot_center: (f32, f32),
    pub status_rect: (f32, f32, f32, f32),
    pub stop_rect: (f32, f32, f32, f32),
    pub seps: [f32; 2],
    pub finalizing: bool,
    items: Vec<HudHitItem>,
}

impl RecordHudLayout {
    /// Fixed logical dimensions `(width, height)` of the control capsule (`384 × 38`),
    /// matching [`crate::wayland::toolbar::CAPTURE_DECK_W`] × `CAPTURE_DECK_H`.
    pub const fn capsule_size() -> (f32, f32) {
        (HUD_W, HUD_H)
    }

    /// Default capsule anchor `(x, y)` placed outside `rect` whenever space permits,
    /// matching `CaptureDeck`'s below/above coordinates for a `0px` in-place morph, and falling
    /// back right/left/inside bottom-center for tall or fullscreen recordings.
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

        // 1. Below `rect` (identical to `CaptureDeck`).
        let below_y = rect.bottom() as f32 + CAPSULE_RECT_GAP;
        if below_y + ch + CAPSULE_EDGE_MARGIN <= bh {
            return (centered_x, below_y);
        }

        // 2. Above `rect` (identical to `CaptureDeck`).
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
        let inside_y =
            (rect.bottom() as f32 - CAPSULE_EDGE_MARGIN - ch).clamp(CAPSULE_EDGE_MARGIN, max_y);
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
        let y = cy + ROW_Y;

        let mut items = Vec::with_capacity(6);
        items.push(HudHitItem {
            hit: RecordHudHit::DragHandle,
            x: cx + GRIP_X,
            y,
            w: GRIP_W,
            h: CTRL_H,
        });

        let status_rect = (cx + STATUS_X, y, STATUS_W, CTRL_H);
        let dot_center = (status_rect.0 + 11.0, cy + ch * 0.5);
        let stop_rect = (cx + STOP_X, y, STOP_W, CTRL_H);
        let seps = [cx + DIV1_X, cx + DIV2_X];

        if !finalizing {
            items.push(HudHitItem {
                hit: RecordHudHit::Snapshot,
                x: cx + SNAPSHOT_X,
                y,
                w: TOOL_SIZE,
                h: TOOL_SIZE,
            });
            items.push(HudHitItem {
                hit: RecordHudHit::AnnotateToggle,
                x: cx + ANNOTATE_X,
                y,
                w: TOOL_SIZE,
                h: TOOL_SIZE,
            });
            items.push(HudHitItem {
                hit: RecordHudHit::PauseToggle,
                x: cx + PAUSE_X,
                y,
                w: TOOL_SIZE,
                h: TOOL_SIZE,
            });
            items.push(HudHitItem {
                hit: RecordHudHit::Stop,
                x: stop_rect.0,
                y: stop_rect.1,
                w: stop_rect.2,
                h: stop_rect.3,
            });
            items.push(HudHitItem {
                hit: RecordHudHit::Cancel,
                x: cx + CANCEL_X,
                y,
                w: CANCEL_W,
                h: CTRL_H,
            });
        }

        Self {
            rect,
            logical_bounds: (bounds_w, bounds_h),
            border_strips,
            capsule_rect: (cx, cy, cw, ch),
            dot_center,
            status_rect,
            stop_rect,
            seps,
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

fn add_padded_rect(region: &Region, rect: (f32, f32, f32, f32), pad: f32) {
    let (x, y, w, h) = rect;
    let rx = (x - pad).floor().max(0.0) as i32;
    let ry = (y - pad).floor().max(0.0) as i32;
    let rw = (w + pad * 2.0).ceil().max(1.0) as i32;
    let rh = (h + pad * 2.0).ceil().max(1.0) as i32;
    region.add(rx, ry, rw, rh);
}

impl RecordHud {
    /// Apply precise `wl_region` input capture:
    /// - During any drag: full-surface capture (`None`) so fast drags never drop.
    /// - Pass-through mode (`!annotating`): ONLY the control capsule (+4px pad).
    /// - Annotation mode (`annotating`): control capsule + `record_rect` + all visible toolbar
    ///   capsules/popovers (+4px pad each), leaving all other desktop space click-through.
    pub fn apply_input_region(&self, compositor: &CompositorState) {
        let wl_surf = self.layer.wl_surface();
        if self.is_dragging() {
            wl_surf.set_input_region(None);
        } else if let Ok(region) = Region::new(compositor) {
            let layout = self.layout();
            add_padded_rect(&region, layout.capsule_rect, 4.0);

            if self.annotating && !self.finalizing {
                let rx = self.record_rect.x.max(0);
                let ry = self.record_rect.y.max(0);
                let rw = self.record_rect.w.max(1) as i32;
                let rh = self.record_rect.h.max(1) as i32;
                region.add(rx, ry, rw, rh);

                let tb = self.toolbar_layout();
                if let Some(pal) = tb.palette_rect {
                    add_padded_rect(&region, pal, 4.0);
                }
                if let Some(picker) = tb.picker_rect {
                    add_padded_rect(&region, picker, 4.0);
                }
                if let Some(font_picker) = tb.font_picker_rect {
                    add_padded_rect(&region, font_picker, 4.0);
                }
            }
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

/// Format the recording elapsed timer embedded inside the `67 × 26` coral Stop CTA:
/// - `< 3600s`: `"MM:SS"` (`00:00`..`59:59`)
/// - `>= 3600s`: `"H:MM:SS"` (`1:02:15`)
pub fn format_hud_timer(total_secs: u64) -> String {
    if total_secs < 3600 {
        format!("{:02}:{:02}", total_secs / 60, total_secs % 60)
    } else {
        let hours = total_secs / 3600;
        let mins = (total_secs % 3600) / 60;
        let secs = total_secs % 60;
        format!("{hours}:{mins:02}:{secs:02}")
    }
}

/// Format the compact status summary text shown inside the `74 × 26` middle badge.
pub fn format_status_badge(
    format: RecordFormat,
    fps: u32,
    paused: bool,
    finalizing: bool,
) -> String {
    if finalizing {
        "保存中".to_owned()
    } else if paused {
        "已暂停".to_owned()
    } else {
        format!("{}·{fps}", format_badge_label(format))
    }
}

/// Concise hover tooltip string (2–5 chars, zero parentheses) for [`RecordHudHit`].
pub const fn tooltip_for_hud_hit(
    hit: RecordHudHit,
    paused: bool,
    annotating: bool,
) -> &'static str {
    match hit {
        RecordHudHit::DragHandle => "拖动控制条",
        RecordHudHit::AnnotateToggle => {
            if annotating {
                "退出批注"
            } else {
                "实时批注"
            }
        }
        RecordHudHit::Snapshot => "录制截图",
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
