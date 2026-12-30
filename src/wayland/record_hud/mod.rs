//! Pure-Wayland recording viewfinder HUD (`Layer::Overlay` / `Layer::Top` during IME,
//! pass-through by default, and interactive live screen annotation on demand).
//!
//! Renders an outer-only `2px` recording border strictly outside the capture crop rectangle,
//! optional live vector annotations strictly clipped inside `record_rect`, and a compact,
//! draggable flat-minimal dual-theme control capsule.

mod annotate;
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
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::WpFractionalScaleV1,
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

use crate::{
    annotate::{AnnotationTool, PersistedStyle},
    geometry::{MonitorRect, RectI, physical_size},
    record::RecordFormat,
};

use super::{
    DaemonState, ScaleTarget,
    editor::CanvasEditor,
    overlay::ToolbarDragController,
    toolbar::{ToolbarAnimState, ToolbarHit, ToolbarLayout, ToolbarState},
};

pub use annotate::is_record_tool_supported;
pub use layout::{
    BORDER_PHYSICAL_SAFETY_PX, BORDER_THICKNESS, HUD_H, HUD_W, RecordHudLayout,
    compute_outer_border_strips, compute_physical_outer_border_strips, format_badge_label,
    format_hud_timer, format_status_badge, tooltip_for_hud_hit,
};
pub use render::{RecordHudChromeState, draw_clipped_annotations};

/// Duration of the subtle border and button highlight feedback after taking a recording snapshot.
pub const SNAPSHOT_FLASH_DURATION: Duration = Duration::from_millis(320);

/// Interactive control hit target on the [`RecordHud`] control capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordHudHit {
    DragHandle,
    AnnotateToggle,
    Snapshot,
    PauseToggle,
    Stop,
    Cancel,
}

/// High-level action emitted by [`RecordHud`] pointer handling to [`DaemonState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordHudAction {
    None,
    ToggleAnnotate,
    Snapshot,
    TogglePause,
    Stop,
    Cancel,
    SyncInputRegion,
    ImeEnable,
    ImeDisable,
    ImeRetarget,
    ImeSyncSearch,
}

/// Wayland recording viewfinder HUD bound to the target monitor.
pub struct RecordHud {
    pub session_id: u64,
    pub record_rect: RectI,
    pub output: Option<wl_output::WlOutput>,
    pub format: RecordFormat,
    pub fps: u32,
    pub layer: LayerSurface,
    pub current_layer: Layer,
    pub viewport: Option<WpViewport>,
    pub fractional_scale_obj: Option<WpFractionalScaleV1>,
    pub pool: SlotPool,
    pub pixmap: Option<Pixmap>,
    pub(super) annot_pixmap: Option<Pixmap>,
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
    pub annotating: bool,
    pub editor: CanvasEditor,
    pulse_phase: u8,
    pub hovered: Option<RecordHudHit>,
    pub hovered_toolbar: Option<ToolbarHit>,
    pub(super) drag_ctrl: ToolbarDragController,
    pub(super) toolbar_anim: ToolbarAnimState,
    pub(super) snapshot_flash_until: Option<Instant>,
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
        fps: u32,
        initial_offset: (f32, f32),
        persisted_style: &PersistedStyle,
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

        let editor = CanvasEditor::new_with_style_and_recent(
            false,
            Some(AnnotationTool::Arrow),
            persisted_style.style.clone(),
            persisted_style.recent_fonts.clone(),
        );

        let mut drag_ctrl = ToolbarDragController::default();
        drag_ctrl.offset =
            RecordHudLayout::clamp_offset(record_rect, logical_w, logical_h, initial_offset);

        Ok(Self {
            session_id,
            record_rect,
            output,
            format,
            fps,
            layer,
            current_layer: Layer::Overlay,
            viewport,
            fractional_scale_obj,
            pool,
            pixmap: None,
            annot_pixmap: None,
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
            annotating: false,
            editor,
            pulse_phase: 0,
            hovered: None,
            hovered_toolbar: None,
            drag_ctrl,
            toolbar_anim: ToolbarAnimState::new(false, Instant::now()),
            snapshot_flash_until: None,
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

    /// Return `true` when any pointer drag (capsule, slider/picker, or canvas shape) is active.
    pub fn is_dragging(&self) -> bool {
        self.drag_ctrl.is_dragging()
            || self.editor.is_dragging()
            || self.editor.is_toolbar_dragging()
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

    pub fn toolbar_state(&self) -> ToolbarState {
        self.editor.toolbar_state()
    }

    pub fn toolbar_layout(&self) -> ToolbarLayout {
        let layout = self.layout();
        let state = self.toolbar_state();
        ToolbarLayout::compute_for_record_hud_with_rect(
            self.record_rect,
            layout.capsule_rect,
            self.logical_w,
            self.logical_h,
            &state,
            (0.0, 0.0),
        )
    }

    /// Return `true` only while the annotation palette or its popovers are mid-animation.
    pub fn has_active_animations(&self, now: Instant) -> bool {
        self.toolbar_anim.has_active_animations(now)
    }

    /// Trigger the 320ms highlight feedback on the snapshot button and border.
    pub fn trigger_snapshot_flash(&mut self) {
        self.snapshot_flash_until = Some(Instant::now() + SNAPSHOT_FLASH_DURATION);
        self.needs_redraw = true;
    }

    /// Return `true` while the snapshot confirmation highlight is active.
    pub fn is_snapshot_flashing(&self) -> bool {
        self.snapshot_flash_until
            .is_some_and(|until| Instant::now() < until)
    }

    /// Advance elapsed time, pause/finalizing flags, snapshot flash expiry, and recording pulse.
    pub fn update_status(&mut self, elapsed: Duration, paused: bool, finalizing: bool) {
        let prev_secs = self.elapsed.as_secs();
        let prev_paused = self.paused;
        let prev_finalizing = self.finalizing;

        self.elapsed = elapsed;
        self.paused = paused;
        self.finalizing = finalizing;

        let mut flash_expired = false;
        if let Some(until) = self.snapshot_flash_until
            && Instant::now() >= until
        {
            self.snapshot_flash_until = None;
            flash_expired = true;
        }

        if !paused && !finalizing {
            self.pulse_phase = self.pulse_phase.wrapping_add(1);
            self.needs_redraw = true;
        } else if prev_secs != elapsed.as_secs()
            || prev_paused != paused
            || prev_finalizing != finalizing
            || flash_expired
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
                self.hovered_toolbar = None;
            }
            self.needs_redraw = true;
        }
    }
}
