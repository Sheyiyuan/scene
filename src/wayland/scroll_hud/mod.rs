//! Pure-Wayland click-through scrolling capture HUD (`Layer::Overlay`, `exclusive_zone(-1)`,
//! `KeyboardInteractivity::OnDemand`).
//!
//! Renders an outer-only double-stroke border strictly outside `scroll_rect`, an optional external
//! live stitched preview card outside `scroll_rect`, and a constant `358 × 38` draggable capsule
//! with live stitched dimensions and direct Pin / Save / Copy / Cancel actions.

mod layout;
mod render;
#[cfg(test)]
mod tests;

use std::time::Instant;

use smithay_client_toolkit::{
    compositor::CompositorState,
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface},
    },
    shm::{Shm, slot::SlotPool},
};
use tiny_skia::Pixmap;
use wayland_client::{
    QueueHandle,
    protocol::{wl_output, wl_surface},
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
    scroll::{ScrollHint, ScrollStatus},
};

use super::{DaemonState, ScaleTarget, overlay::ToolbarDragController};

pub use layout::{
    PREVIEW_CARD_W, PREVIEW_GAP, PREVIEW_MAX_H, PREVIEW_MIN_ROOM, PREVIEW_RADIUS, SCROLL_HUD_H,
    SCROLL_HUD_W, ScrollHudLayout, compute_preview_card_rect, format_scroll_status_label,
    tooltip_for_scroll_hit,
};
pub use render::ScrollHudChromeState;

/// Interactive control hit target on the [`ScrollHud`] control capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollHudHit {
    DragHandle,
    Pin,
    Save,
    Copy,
    Cancel,
}

/// High-level action emitted by [`ScrollHud`] pointer handling to [`DaemonState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollHudAction {
    None,
    Pin,
    Save,
    Copy,
    Cancel,
    SyncInputRegion,
}

/// Wayland click-through scrolling capture HUD bound to the target monitor.
pub struct ScrollHud {
    pub session_id: u64,
    pub scroll_rect: RectI,
    pub output: Option<wl_output::WlOutput>,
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
    pub status: ScrollStatus,
    pub pulse_phase: u8,
    pub hovered: Option<ScrollHudHit>,
    pub(super) drag_ctrl: ToolbarDragController,
}

impl ScrollHud {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_id: u64,
        scroll_rect: RectI,
        monitor_rect: MonitorRect,
        output: Option<wl_output::WlOutput>,
        initial_scale: Option<f64>,
        initial_offset: (f32, f32),
        initial_status: ScrollStatus,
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
            .map(|mgr| mgr.get_fractional_scale(&surface, qh, ScaleTarget::ScrollHud(session_id)));

        let layer = layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some("scene-scroll-hud"),
            output.as_ref(),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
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
            .map_err(|e| format!("scroll HUD SlotPool failed: {e}"))?;

        let mut drag_ctrl = ToolbarDragController::default();
        drag_ctrl.offset =
            ScrollHudLayout::clamp_offset(scroll_rect, logical_w, logical_h, initial_offset);

        Ok(Self {
            session_id,
            scroll_rect,
            output,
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
            status: initial_status,
            pulse_phase: 0,
            hovered: None,
            drag_ctrl,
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

    pub fn layout(&self) -> ScrollHudLayout {
        ScrollHudLayout::compute(
            self.scroll_rect,
            self.logical_w,
            self.logical_h,
            self.drag_ctrl.offset,
        )
    }

    /// Update live stitched status and mark dirty ONLY when dimensions, hint, frame count,
    /// preview availability/size, or warning pulse actually change (`0%` idle CPU).
    pub fn update_status(&mut self, next: ScrollStatus) {
        let prev_preview_dims = self.status.preview.as_ref().map(|p| (p.width, p.height));
        let next_preview_dims = next.preview.as_ref().map(|p| (p.width, p.height));
        let changed = self.status.width != next.width
            || self.status.height != next.height
            || self.status.frames_stitched != next.frames_stitched
            || self.status.hint != next.hint
            || self.status.lost_sync_active != next.lost_sync_active
            || prev_preview_dims != next_preview_dims;

        let is_warning = matches!(
            next.hint,
            ScrollHint::TooFast | ScrollHint::MaxHeightReached
        );
        self.status = next;
        if is_warning {
            self.pulse_phase = self.pulse_phase.wrapping_add(1);
            self.needs_redraw = true;
        } else if changed {
            self.pulse_phase = 0;
            self.needs_redraw = true;
        }
    }

    fn update_hover_state(&mut self, pos: (f64, f64)) -> bool {
        let hit = self.layout().hit_test(pos.0, pos.1);
        if self.hovered != hit {
            self.hovered = hit;
            true
        } else {
            false
        }
    }

    pub fn on_pointer_enter(&mut self, pos: (f64, f64)) {
        if self.update_hover_state(pos) {
            self.needs_redraw = true;
        }
    }

    pub fn on_pointer_leave(&mut self) {
        if !self.is_dragging() && self.hovered.is_some() {
            self.hovered = None;
            self.needs_redraw = true;
        }
    }

    pub fn on_pointer_motion(&mut self, pos: (f64, f64)) {
        if self.drag_ctrl.is_dragging() {
            let rect = self.scroll_rect;
            let bw = self.logical_w;
            let bh = self.logical_h;
            if self
                .drag_ctrl
                .on_motion(pos, |off| ScrollHudLayout::clamp_offset(rect, bw, bh, off))
            {
                self.needs_redraw = true;
            }
            return;
        }
        if self.update_hover_state(pos) {
            self.needs_redraw = true;
        }
    }

    pub fn on_left_press(&mut self, pos: (f64, f64)) -> ScrollHudAction {
        let layout = self.layout();
        let hit = layout.hit_test(pos.0, pos.1);
        let is_drag_zone = hit == Some(ScrollHudHit::DragHandle)
            || (hit.is_none() && layout.contains_capsule(pos.0, pos.1));
        if is_drag_zone {
            let reset = self.drag_ctrl.on_grip_press_at(pos, Instant::now());
            if reset {
                let _ = self.update_hover_state(pos);
            } else {
                self.hovered = None;
            }
            self.needs_redraw = true;
            return ScrollHudAction::SyncInputRegion;
        }
        if let Some(hit) = hit {
            self.drag_ctrl.clear_double_click_history();
            return match hit {
                ScrollHudHit::DragHandle => unreachable!(),
                ScrollHudHit::Pin => ScrollHudAction::Pin,
                ScrollHudHit::Save => ScrollHudAction::Save,
                ScrollHudHit::Copy => ScrollHudAction::Copy,
                ScrollHudHit::Cancel => ScrollHudAction::Cancel,
            };
        }
        ScrollHudAction::None
    }

    pub fn on_left_release(&mut self, pos: (f64, f64)) -> ScrollHudAction {
        if self.drag_ctrl.on_release() {
            let _ = self.update_hover_state(pos);
            self.needs_redraw = true;
            return ScrollHudAction::SyncInputRegion;
        }
        ScrollHudAction::None
    }

    pub fn cursor_shape_at(&self, pos: (f64, f64)) -> Shape {
        if self.drag_ctrl.is_dragging() {
            return Shape::Grabbing;
        }
        let layout = self.layout();
        match layout.hit_test(pos.0, pos.1) {
            Some(ScrollHudHit::DragHandle) => Shape::Grab,
            Some(
                ScrollHudHit::Pin | ScrollHudHit::Save | ScrollHudHit::Copy | ScrollHudHit::Cancel,
            ) => Shape::Pointer,
            None => {
                if layout.contains_capsule(pos.0, pos.1) {
                    Shape::Grab
                } else {
                    Shape::Default
                }
            }
        }
    }
}
