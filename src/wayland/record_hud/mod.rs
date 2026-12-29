//! Pure-Wayland recording viewfinder HUD (`Layer::Overlay`, zero keyboard steal, strict pass-through).
//!
//! Renders an outer-only `2px` recording border strictly outside the capture crop rectangle
//! (guaranteeing zero HUD pixels ever enter the recorded video) together with a compact,
//! draggable SkyPath Apple Modern Dark control capsule.

mod layout;
mod render;
#[cfg(test)]
mod tests;

use std::time::{Duration, Instant};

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
    record::RecordFormat,
};

use super::{DaemonState, ScaleTarget, overlay::ToolbarDragController};

pub use layout::{
    BORDER_THICKNESS, RecordHudLayout, compute_outer_border_strips, format_badge_label,
    tooltip_for_hud_hit,
};
pub use render::{RECORD_AMBER, RECORD_CORAL, RECORD_FINALIZING};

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
}
