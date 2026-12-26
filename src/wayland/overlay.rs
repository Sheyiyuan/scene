//! Full-screen frozen region/window capture overlay (`Layer::Overlay` per display).

use std::time::{Duration, Instant};

use skypath_core::{DisplayInfo, ScreenRect};
use smithay_client_toolkit::{
    compositor::CompositorState,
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
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::WpFractionalScaleV1,
    },
    viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter},
};

use crate::{
    action::Action,
    geometry::{
        RectI, SelectionHandle, apply_selection_handle, hit_test_selection, normalize_rect,
        nudge_selection, physical_size, place_floating_bar, place_magnifier, snap_window_at,
    },
    image_io::RgbaImage,
    protocol::CaptureDelivery,
    text::TextEngine,
    theme::{
        self, ACCENT_LIME, DIM_OVERLAY, IconKind, MAGNIFIER_CARD_H, MAGNIFIER_CARD_W, ON_ACCENT,
        STATUS_RED, TEXT_PRIMARY,
    },
};

use super::{DaemonState, ScaleTarget};

const HANDLE_HIT_RADIUS: f64 = 9.0;
const DOUBLE_CLICK_MAX_MS: u64 = 320;
const DOUBLE_CLICK_MAX_DIST: f64 = 8.0;

const BAR_PAD: f32 = 6.0;
const BAR_GAP: f32 = 6.0;
const BAR_BTN_H: f32 = 28.0;
const BAR_H: f32 = BAR_BTN_H + BAR_PAD * 2.0; // 40.0
const BTN_PIN_W: f32 = 66.0;
const BTN_SAVE_W: f32 = 66.0;
const BTN_COPY_W: f32 = 72.0;
const BTN_CANCEL_W: f32 = 32.0;
const BAR_W: f32 =
    BAR_PAD * 2.0 + BTN_PIN_W + BTN_SAVE_W + BTN_COPY_W + BTN_CANCEL_W + BAR_GAP * 3.0; // 266.0

/// Interactive button on the overlay's floating action capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarButton {
    Pin,
    Save,
    Copy,
    Cancel,
}

#[derive(Debug, Clone, Copy)]
struct ToolbarButtonRect {
    kind: ToolbarButton,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

#[derive(Debug, Clone, Copy)]
struct ToolbarLayout {
    x: f32,
    y: f32,
    buttons: [ToolbarButtonRect; 4],
}

impl ToolbarButton {
    pub fn action(self) -> Action {
        match self {
            Self::Pin => Action::OverlayPin,
            Self::Save => Action::OverlaySave,
            Self::Copy => Action::OverlayCopy,
            Self::Cancel => Action::OverlayCancel,
        }
    }
}

/// High-level state of the capture overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayPhase {
    HoverSnap {
        hovered_window: Option<(usize, RectI)>,
    },
    DraggingNew {
        monitor_idx: usize,
        anchor_x: i32,
        anchor_y: i32,
        current_x: i32,
        current_y: i32,
        moved: bool,
    },
    Selected {
        monitor_idx: usize,
        rect: RectI,
    },
    Adjusting {
        monitor_idx: usize,
        handle: SelectionHandle,
        start_rect: RectI,
        start_x: i32,
        start_y: i32,
        current_rect: RectI,
    },
}

/// Cropped selection extracted from the overlay for delivery (copy/pin/save).
pub struct OverlaySelection {
    pub image: RgbaImage,
    pub logical_rect: RectI,
    pub output: Option<wl_output::WlOutput>,
    pub display: DisplayInfo,
}

/// Per-display frozen overlay surface and backing pixel caches.
pub struct OverlayMonitor {
    pub display: DisplayInfo,
    pub output: Option<wl_output::WlOutput>,
    pub image: RgbaImage,
    pub layer: LayerSurface,
    pub viewport: Option<WpViewport>,
    pub fractional_scale_obj: Option<WpFractionalScaleV1>,
    pub pool: SlotPool,
    pub pixmap: Option<Pixmap>,
    base_pixmap: Option<Pixmap>,
    dimmed_pixmap: Option<Pixmap>,
    pub logical_w: u32,
    pub logical_h: u32,
    pub integer_scale: i32,
    pub fractional_scale: Option<f64>,
    pub configured: bool,
    pub needs_redraw: bool,
    pub frame_pending: bool,
}

impl OverlayMonitor {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_id: u64,
        monitor_idx: usize,
        display: DisplayInfo,
        output: Option<wl_output::WlOutput>,
        image: RgbaImage,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<DaemonState>,
    ) -> Result<Self, String> {
        let surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|vp| vp.get_viewport(&surface, qh, ()));
        let fractional_scale_obj = fractional_scale_mgr.map(|mgr| {
            mgr.get_fractional_scale(
                &surface,
                qh,
                ScaleTarget::Overlay {
                    session_id,
                    monitor_idx,
                },
            )
        });

        let layer = layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Overlay,
            Some("scene-overlay"),
            output.as_ref(),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        layer.commit();

        let logical_w = display.rect.width.max(1);
        let logical_h = display.rect.height.max(1);
        let init_bytes = (image.width.max(logical_w) as usize)
            .saturating_mul(image.height.max(logical_h) as usize)
            .saturating_mul(4)
            .saturating_mul(2)
            .max(1024 * 1024);
        let pool =
            SlotPool::new(init_bytes, shm).map_err(|e| format!("overlay SlotPool failed: {e}"))?;

        let initial_frac = if display.scale.is_finite() && display.scale > 0.1 {
            Some(display.scale)
        } else {
            None
        };

        Ok(Self {
            display,
            output,
            image,
            layer,
            viewport,
            fractional_scale_obj,
            pool,
            pixmap: None,
            base_pixmap: None,
            dimmed_pixmap: None,
            logical_w,
            logical_h,
            integer_scale: 1,
            fractional_scale: initial_frac,
            configured: false,
            needs_redraw: true,
            frame_pending: false,
        })
    }

    pub fn effective_scale(&self) -> f64 {
        if let Some(fs) = self.fractional_scale
            && self.viewport.is_some()
        {
            return fs;
        }
        f64::from(self.integer_scale.max(1))
    }

    pub fn wl_surface(&self) -> &wl_surface::WlSurface {
        self.layer.wl_surface()
    }

    pub fn destroy(&mut self) {
        if let Some(fs) = self.fractional_scale_obj.take() {
            fs.destroy();
        }
        if let Some(vp) = self.viewport.take() {
            vp.destroy();
        }
    }

    fn ensure_cached_backgrounds(&mut self, phys_w: u32, phys_h: u32) -> bool {
        let need_rebuild = self
            .base_pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if !need_rebuild {
            return true;
        }

        let Some(mut base) = Pixmap::new(phys_w, phys_h) else {
            return false;
        };
        if self.image.width == phys_w && self.image.height == phys_h {
            // Fast lossless 1:1 physical pixel copy (straight RGBA -> premul RGBA).
            let src = &self.image.pixels;
            let dst = base.data_mut();
            let (src_chunks, _) = src.as_chunks::<4>();
            let (dst_chunks, _) = dst.as_chunks_mut::<4>();
            for (s, d) in src_chunks.iter().zip(dst_chunks.iter_mut()) {
                if s[3] == 255 {
                    *d = *s;
                } else {
                    let a = u32::from(s[3]);
                    d[0] = ((u32::from(s[0]) * a + 127) / 255) as u8;
                    d[1] = ((u32::from(s[1]) * a + 127) / 255) as u8;
                    d[2] = ((u32::from(s[2]) * a + 127) / 255) as u8;
                    d[3] = s[3];
                }
            }
        } else {
            theme::blit_rgba_scaled(
                &mut base,
                &self.image.pixels,
                self.image.width,
                self.image.height,
                0,
                0,
                phys_w,
                phys_h,
                1.0,
                false,
                false,
            );
        }

        let Some(mut dimmed) = Pixmap::new(phys_w, phys_h) else {
            return false;
        };
        dimmed.data_mut().copy_from_slice(base.data());
        let mut dim_paint = Paint::default();
        dim_paint.set_color_rgba8(DIM_OVERLAY.0, DIM_OVERLAY.1, DIM_OVERLAY.2, DIM_OVERLAY.3);
        if let Some(full_rect) = Rect::from_xywh(0.0, 0.0, phys_w as f32, phys_h as f32) {
            dimmed.fill_rect(full_rect, &dim_paint, Transform::identity(), None);
        }

        self.base_pixmap = Some(base);
        self.dimmed_pixmap = Some(dimmed);
        self.pixmap = Pixmap::new(phys_w, phys_h);
        self.pixmap.is_some()
    }
}

/// Active multi-monitor capture overlay controller.
pub struct CaptureOverlay {
    pub session_id: u64,
    pub delivery: CaptureDelivery,
    pub monitors: Vec<OverlayMonitor>,
    pub windows: Vec<ScreenRect>,
    pub phase: OverlayPhase,
    pub cursor_monitor: Option<usize>,
    pub cursor_pos: (f64, f64),
    pub show_rgb: bool,
    pub hovered_button: Option<ToolbarButton>,
    last_click: Option<(Instant, usize, f64, f64)>,
}

/// Event emitted by [`CaptureOverlay`] pointer handling to be dispatched by [`DaemonState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayPointerOutcome {
    None,
    TriggerAction(Action),
    AutoDeliver,
}

impl CaptureOverlay {
    pub fn new(
        session_id: u64,
        delivery: CaptureDelivery,
        monitors: Vec<OverlayMonitor>,
        windows: Vec<ScreenRect>,
        initial_selection: Option<(usize, RectI)>,
    ) -> Self {
        let phase = match initial_selection {
            Some((monitor_idx, rect)) if !rect.is_empty() => {
                OverlayPhase::Selected { monitor_idx, rect }
            }
            _ => OverlayPhase::HoverSnap {
                hovered_window: None,
            },
        };
        Self {
            session_id,
            delivery,
            monitors,
            windows,
            phase,
            cursor_monitor: None,
            cursor_pos: (0.0, 0.0),
            show_rgb: false,
            hovered_button: None,
            last_click: None,
        }
    }

    pub fn destroy(&mut self) {
        for mon in &mut self.monitors {
            mon.destroy();
        }
    }

    pub fn monitor_index_for_surface(&self, surface: &wl_surface::WlSurface) -> Option<usize> {
        self.monitors.iter().position(|m| m.wl_surface() == surface)
    }

    pub fn mark_all_dirty(&mut self) {
        for mon in &mut self.monitors {
            mon.needs_redraw = true;
        }
    }

    pub fn mark_dirty(&mut self, monitor_idx: usize) {
        if let Some(mon) = self.monitors.get_mut(monitor_idx) {
            mon.needs_redraw = true;
        }
    }

    /// Return the currently active selection `(monitor_idx, RectI)` if any.
    pub fn active_selection(&self) -> Option<(usize, RectI)> {
        match self.phase {
            OverlayPhase::Selected { monitor_idx, rect } => Some((monitor_idx, rect)),
            OverlayPhase::DraggingNew {
                monitor_idx,
                anchor_x,
                anchor_y,
                current_x,
                current_y,
                moved,
            } if moved => {
                let r = normalize_rect(anchor_x, anchor_y, current_x, current_y);
                (!r.is_empty()).then_some((monitor_idx, r))
            }
            OverlayPhase::Adjusting {
                monitor_idx,
                current_rect,
                ..
            } => Some((monitor_idx, current_rect)),
            OverlayPhase::HoverSnap { hovered_window } => hovered_window,
            _ => None,
        }
    }

    /// Return a confirmed or hover-snapped selection cropped losslessly from the physical frame.
    pub fn extract_selection(&self) -> Option<OverlaySelection> {
        let (monitor_idx, rect) = self.active_selection()?;
        let mon = self.monitors.get(monitor_idx)?;
        if rect.is_empty() {
            return None;
        }
        let image = mon.image.crop_logical(mon.logical_w, mon.logical_h, rect)?;
        Some(OverlaySelection {
            image,
            logical_rect: rect,
            output: mon.output.clone(),
            display: mon.display.clone(),
        })
    }

    /// Sample the physical pixel color under the current cursor formatted as HEX or RGB.
    pub fn current_color_string(&self) -> Option<String> {
        let mon_idx = self.cursor_monitor?;
        let mon = self.monitors.get(mon_idx)?;
        let (px, py) = sample_physical_coords(
            mon.image.width,
            mon.image.height,
            mon.logical_w,
            mon.logical_h,
            self.cursor_pos.0,
            self.cursor_pos.1,
        );
        let [r, g, b, _] = mon.image.pixel_at(px as u32, py as u32)?;
        if self.show_rgb {
            Some(format!("rgb({r}, {g}, {b})"))
        } else {
            Some(format!("#{r:02X}{g:02X}{b:02X}"))
        }
    }

    pub fn toggle_color_format(&mut self) {
        self.show_rgb = !self.show_rgb;
        if let Some(idx) = self.cursor_monitor {
            self.mark_dirty(idx);
        } else {
            self.mark_all_dirty();
        }
    }

    /// Nudge or resize the current selection by `(dx, dy)` logical pixels.
    pub fn nudge(&mut self, dx: i32, dy: i32, resize: bool) {
        if let OverlayPhase::Selected { monitor_idx, rect } = self.phase
            && let Some(mon) = self.monitors.get(monitor_idx)
        {
            let bounds = RectI::new(0, 0, mon.logical_w, mon.logical_h);
            let next = nudge_selection(rect, dx, dy, resize, bounds);
            self.phase = OverlayPhase::Selected {
                monitor_idx,
                rect: next,
            };
            self.mark_dirty(monitor_idx);
        }
    }

    pub fn on_pointer_enter(&mut self, monitor_idx: usize, pos: (f64, f64)) {
        let prev = self.cursor_monitor;
        self.cursor_monitor = Some(monitor_idx);
        self.cursor_pos = pos;
        if let Some(p) = prev
            && p != monitor_idx
        {
            self.mark_dirty(p);
        }
        self.update_hover_state(monitor_idx, pos);
        self.mark_dirty(monitor_idx);
    }

    pub fn on_pointer_leave(&mut self, monitor_idx: usize) {
        if self.cursor_monitor == Some(monitor_idx) {
            self.cursor_monitor = None;
            self.hovered_button = None;
            if let OverlayPhase::HoverSnap { hovered_window } = &mut self.phase
                && hovered_window.is_some_and(|(idx, _)| idx == monitor_idx)
            {
                *hovered_window = None;
            }
            self.mark_dirty(monitor_idx);
        }
    }

    pub fn on_pointer_motion(&mut self, monitor_idx: usize, pos: (f64, f64)) {
        self.cursor_monitor = Some(monitor_idx);
        self.cursor_pos = pos;

        let ix = pos.0.round() as i32;
        let iy = pos.1.round() as i32;

        match self.phase {
            OverlayPhase::HoverSnap { .. } => {
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
            }
            OverlayPhase::DraggingNew {
                monitor_idx: drag_mon,
                anchor_x,
                anchor_y,
                ref mut current_x,
                ref mut current_y,
                ref mut moved,
            } => {
                if drag_mon == monitor_idx {
                    let mon = &self.monitors[monitor_idx];
                    *current_x = ix.clamp(0, mon.logical_w as i32);
                    *current_y = iy.clamp(0, mon.logical_h as i32);
                    if (*current_x - anchor_x).abs() >= 3 || (*current_y - anchor_y).abs() >= 3 {
                        *moved = true;
                    }
                    self.mark_dirty(monitor_idx);
                }
            }
            OverlayPhase::Adjusting {
                monitor_idx: adj_mon,
                handle,
                start_rect,
                start_x,
                start_y,
                ref mut current_rect,
            } => {
                if adj_mon == monitor_idx {
                    let mon = &self.monitors[monitor_idx];
                    let bounds = RectI::new(0, 0, mon.logical_w, mon.logical_h);
                    *current_rect = apply_selection_handle(
                        start_rect,
                        handle,
                        ix - start_x,
                        iy - start_y,
                        bounds,
                    );
                    self.mark_dirty(monitor_idx);
                }
            }
            OverlayPhase::Selected { .. } => {
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
            }
        }
    }

    pub fn on_left_press(&mut self, monitor_idx: usize, pos: (f64, f64)) -> OverlayPointerOutcome {
        self.cursor_monitor = Some(monitor_idx);
        self.cursor_pos = pos;
        let ix = pos.0.round() as i32;
        let iy = pos.1.round() as i32;

        // 1. Check floating action toolbar buttons first in Selected state.
        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
            && let Some(btn) = self.hit_test_toolbar(monitor_idx, rect, pos.0, pos.1)
        {
            return OverlayPointerOutcome::TriggerAction(btn.action());
        }

        // 2. Double-click inside selection -> quick copy (or auto-deliver).
        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
            && rect.contains(ix, iy)
        {
            let now = Instant::now();
            if let Some((prev_t, prev_mon, px, py)) = self.last_click
                && prev_mon == monitor_idx
                && now.duration_since(prev_t) <= Duration::from_millis(DOUBLE_CLICK_MAX_MS)
                && (pos.0 - px).hypot(pos.1 - py) <= DOUBLE_CLICK_MAX_DIST
            {
                self.last_click = None;
                return OverlayPointerOutcome::TriggerAction(Action::OverlayCopy);
            }
            self.last_click = Some((now, monitor_idx, pos.0, pos.1));
        } else {
            self.last_click = None;
        }

        // 3. Resize handles or move interior in Selected state.
        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
            && let Some(handle) = hit_test_selection(rect, pos.0, pos.1, HANDLE_HIT_RADIUS)
        {
            self.hovered_button = None;
            self.phase = OverlayPhase::Adjusting {
                monitor_idx,
                handle,
                start_rect: rect,
                start_x: ix,
                start_y: iy,
                current_rect: rect,
            };
            self.mark_dirty(monitor_idx);
            return OverlayPointerOutcome::None;
        }

        // 4. Start new freehand drag (or click-to-snap window if released without dragging).
        let mon = &self.monitors[monitor_idx];
        let clamped_x = ix.clamp(0, mon.logical_w as i32);
        let clamped_y = iy.clamp(0, mon.logical_h as i32);
        self.hovered_button = None;
        self.phase = OverlayPhase::DraggingNew {
            monitor_idx,
            anchor_x: clamped_x,
            anchor_y: clamped_y,
            current_x: clamped_x,
            current_y: clamped_y,
            moved: false,
        };
        self.mark_all_dirty();
        OverlayPointerOutcome::None
    }

    pub fn on_left_release(
        &mut self,
        monitor_idx: usize,
        pos: (f64, f64),
    ) -> OverlayPointerOutcome {
        self.cursor_monitor = Some(monitor_idx);
        self.cursor_pos = pos;

        match self.phase {
            OverlayPhase::DraggingNew {
                monitor_idx: drag_mon,
                anchor_x,
                anchor_y,
                current_x,
                current_y,
                moved,
            } => {
                let Some(mon) = self.monitors.get(drag_mon) else {
                    return OverlayPointerOutcome::None;
                };
                let chosen_rect = if moved {
                    let r = normalize_rect(anchor_x, anchor_y, current_x, current_y);
                    (r.w >= 2 && r.h >= 2).then_some(r)
                } else {
                    // Single click without drag -> snap window under cursor (or full monitor if none).
                    snap_window_at(&self.windows, mon.display.rect, anchor_x, anchor_y)
                };

                if let Some(rect) = chosen_rect {
                    self.phase = OverlayPhase::Selected {
                        monitor_idx: drag_mon,
                        rect,
                    };
                    self.update_hover_state(monitor_idx, pos);
                    self.mark_all_dirty();
                    if self.delivery != CaptureDelivery::Interactive {
                        return OverlayPointerOutcome::AutoDeliver;
                    }
                } else {
                    self.phase = OverlayPhase::HoverSnap {
                        hovered_window: None,
                    };
                    self.update_hover_state(monitor_idx, pos);
                    self.mark_all_dirty();
                }
            }
            OverlayPhase::Adjusting {
                monitor_idx: adj_mon,
                current_rect,
                ..
            } => {
                self.phase = OverlayPhase::Selected {
                    monitor_idx: adj_mon,
                    rect: current_rect,
                };
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(adj_mon);
            }
            _ => {}
        }

        OverlayPointerOutcome::None
    }

    pub fn on_right_press(&mut self) -> OverlayPointerOutcome {
        match self.phase {
            OverlayPhase::HoverSnap { .. } => {
                OverlayPointerOutcome::TriggerAction(Action::OverlayCancel)
            }
            OverlayPhase::Selected { .. }
            | OverlayPhase::DraggingNew { .. }
            | OverlayPhase::Adjusting { .. } => {
                // Right-click with an active selection clears selection back to HoverSnap.
                self.phase = OverlayPhase::HoverSnap {
                    hovered_window: None,
                };
                self.hovered_button = None;
                if let Some(idx) = self.cursor_monitor {
                    let pos = self.cursor_pos;
                    self.update_hover_state(idx, pos);
                }
                self.mark_all_dirty();
                OverlayPointerOutcome::None
            }
        }
    }

    fn update_hover_state(&mut self, monitor_idx: usize, pos: (f64, f64)) {
        match self.phase {
            OverlayPhase::HoverSnap {
                ref mut hovered_window,
            } => {
                self.hovered_button = None;
                if let Some(mon) = self.monitors.get(monitor_idx) {
                    let snapped = snap_window_at(
                        &self.windows,
                        mon.display.rect,
                        pos.0.round() as i32,
                        pos.1.round() as i32,
                    );
                    *hovered_window = snapped.map(|r| (monitor_idx, r));
                }
            }
            OverlayPhase::Selected {
                monitor_idx: sel_mon,
                rect,
            } if sel_mon == monitor_idx => {
                self.hovered_button = self.hit_test_toolbar(monitor_idx, rect, pos.0, pos.1);
            }
            _ => {
                self.hovered_button = None;
            }
        }
    }

    fn toolbar_layout(&self, monitor_idx: usize, rect: RectI) -> ToolbarLayout {
        let mon = &self.monitors[monitor_idx];
        let (bx, by) = place_floating_bar(
            rect,
            BAR_W.ceil() as u32,
            BAR_H.ceil() as u32,
            mon.logical_w,
            mon.logical_h,
            10,
        );
        let bx = bx as f32;
        let by = by as f32;
        let mut cx = bx + BAR_PAD;
        let cy = by + BAR_PAD;

        let pin = ToolbarButtonRect {
            kind: ToolbarButton::Pin,
            x: cx,
            y: cy,
            w: BTN_PIN_W,
            h: BAR_BTN_H,
        };
        cx += BTN_PIN_W + BAR_GAP;
        let save = ToolbarButtonRect {
            kind: ToolbarButton::Save,
            x: cx,
            y: cy,
            w: BTN_SAVE_W,
            h: BAR_BTN_H,
        };
        cx += BTN_SAVE_W + BAR_GAP;
        let copy = ToolbarButtonRect {
            kind: ToolbarButton::Copy,
            x: cx,
            y: cy,
            w: BTN_COPY_W,
            h: BAR_BTN_H,
        };
        cx += BTN_COPY_W + BAR_GAP;
        let cancel = ToolbarButtonRect {
            kind: ToolbarButton::Cancel,
            x: cx,
            y: cy,
            w: BTN_CANCEL_W,
            h: BAR_BTN_H,
        };

        ToolbarLayout {
            x: bx,
            y: by,
            buttons: [pin, save, copy, cancel],
        }
    }

    fn hit_test_toolbar(
        &self,
        monitor_idx: usize,
        rect: RectI,
        px: f64,
        py: f64,
    ) -> Option<ToolbarButton> {
        let px = px as f32;
        let py = py as f32;
        let layout = self.toolbar_layout(monitor_idx, rect);
        for btn in layout.buttons {
            if px >= btn.x && px <= btn.x + btn.w && py >= btn.y && py <= btn.y + btn.h {
                return Some(btn.kind);
            }
        }
        None
    }

    pub fn draw_monitor(
        &mut self,
        monitor_idx: usize,
        text: &mut TextEngine,
        qh: &QueueHandle<DaemonState>,
    ) {
        let Some(mon) = self.monitors.get(monitor_idx) else {
            return;
        };
        if !mon.configured || mon.frame_pending {
            return;
        }

        let phase = self.phase;
        let cursor_here = self.cursor_monitor == Some(monitor_idx);
        let cursor_pos = self.cursor_pos;
        let show_rgb = self.show_rgb;
        let hovered_button = self.hovered_button;
        let toolbar_info = match phase {
            OverlayPhase::Selected {
                monitor_idx: sel_mon,
                rect,
            } if sel_mon == monitor_idx => Some(self.toolbar_layout(monitor_idx, rect)),
            _ => None,
        };

        let mon = &mut self.monitors[monitor_idx];
        let scale = mon.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(mon.logical_w, mon.logical_h, scale);
        if phys_w == 0 || phys_h == 0 {
            return;
        }

        if !mon.ensure_cached_backgrounds(phys_w, phys_h) {
            return;
        }

        let Some(pixmap) = mon.pixmap.as_mut() else {
            return;
        };
        let Some(dimmed) = mon.dimmed_pixmap.as_ref() else {
            return;
        };
        let Some(base) = mon.base_pixmap.as_ref() else {
            return;
        };

        // 1. Start from pre-dimmed desktop snapshot.
        pixmap.data_mut().copy_from_slice(dimmed.data());

        // 2. Reveal clear un-dimmed region for active selection or hovered window.
        let clear_rect = match phase {
            OverlayPhase::HoverSnap {
                hovered_window: Some((idx, rect)),
            } if idx == monitor_idx => Some((rect, true)),
            OverlayPhase::DraggingNew {
                monitor_idx: idx,
                anchor_x,
                anchor_y,
                current_x,
                current_y,
                moved,
            } if idx == monitor_idx && moved => {
                let r = normalize_rect(anchor_x, anchor_y, current_x, current_y);
                (!r.is_empty()).then_some((r, false))
            }
            OverlayPhase::Selected {
                monitor_idx: idx,
                rect,
            } if idx == monitor_idx => Some((rect, false)),
            OverlayPhase::Adjusting {
                monitor_idx: idx,
                current_rect,
                ..
            } if idx == monitor_idx => Some((current_rect, false)),
            _ => None,
        };

        if let Some((rect, is_hover_snap)) = clear_rect {
            copy_rect_from_base(pixmap, base, rect, mon.logical_w, mon.logical_h);

            let rx = rect.x as f32;
            let ry = rect.y as f32;
            let rw = rect.w as f32;
            let rh = rect.h as f32;

            if is_hover_snap {
                // Subtle lime fill tint (rgba(200, 245, 38, 0.10)) + soft lime glow + crisp dashed #c8f526 outline.
                if let Some(r) = Rect::from_xywh(rx, ry, rw, rh) {
                    let xf = Transform::from_scale(scale_f, scale_f);
                    let mut tint = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    tint.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 26);
                    pixmap.fill_rect(r, &tint, xf, None);

                    let path = PathBuilder::from_rect(r);
                    let mut glow = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    glow.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 56);
                    let glow_st = Stroke {
                        width: 4.5,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&path, &glow, &glow_st, xf, None);
                }
                theme::draw_dashed_rounded_rect(
                    pixmap,
                    rx,
                    ry,
                    rw,
                    rh,
                    4.0,
                    ACCENT_LIME,
                    2.0,
                    7.0,
                    4.5,
                    scale_f,
                );
            } else {
                theme::draw_selection_chrome(pixmap, rx, ry, rw, rh, scale_f);
            }

            // Dimension pill above top-left corner of the selection with lime indicator dot.
            let phys_sel_w = ((rect.w as f64) * (mon.image.width as f64) / (mon.logical_w as f64))
                .round()
                .max(1.0) as u32;
            let phys_sel_h = ((rect.h as f64) * (mon.image.height as f64) / (mon.logical_h as f64))
                .round()
                .max(1.0) as u32;
            let dim_label = format!("{phys_sel_w} × {phys_sel_h} px");
            let (tw, _) = text.measure_label(&dim_label, 11.5, true);
            let pill_w = (tw + 30.0).max(100.0);
            let pill_h = 24.0;
            let pill_x = rx.clamp(6.0, (mon.logical_w as f32 - pill_w - 6.0).max(6.0));
            let pill_y = if ry >= pill_h + 10.0 {
                ry - pill_h - 8.0
            } else {
                (ry + 8.0).min((mon.logical_h as f32 - pill_h - 6.0).max(6.0))
            };
            theme::draw_capsule(pixmap, pill_x, pill_y, pill_w, pill_h, 12.0, true, scale_f);
            if let Some(dot) = PathBuilder::from_circle(pill_x + 11.0, pill_y + pill_h * 0.5, 3.0) {
                let mut dot_paint = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                dot_paint.set_color_rgba8(
                    ACCENT_LIME.0,
                    ACCENT_LIME.1,
                    ACCENT_LIME.2,
                    ACCENT_LIME.3,
                );
                pixmap.fill_path(
                    &dot,
                    &dot_paint,
                    FillRule::Winding,
                    Transform::from_scale(scale_f, scale_f),
                    None,
                );
            }
            text.draw_label_centered(
                pixmap,
                &dim_label,
                pill_x + 18.0,
                pill_y,
                pill_w - 24.0,
                pill_h,
                11.5,
                true,
                TEXT_PRIMARY,
                scale_f,
            );
        }

        // 3. Floating action capsule in Selected state.
        if let Some(toolbar) = toolbar_info {
            theme::draw_capsule(
                pixmap,
                toolbar.x,
                toolbar.y,
                BAR_W,
                BAR_H,
                BAR_H * 0.5,
                true,
                scale_f,
            );

            for btn in toolbar.buttons {
                let ToolbarButtonRect { kind, x, y, w, h } = btn;
                let hovered = hovered_button == Some(kind);
                let primary = kind == ToolbarButton::Copy;
                let danger = kind == ToolbarButton::Cancel;
                theme::draw_pill_button(pixmap, x, y, w, h, hovered, primary, danger, scale_f);

                match kind {
                    ToolbarButton::Pin => {
                        theme::draw_icon(
                            pixmap,
                            IconKind::Pin,
                            x + 16.0,
                            y + h * 0.5,
                            13.0,
                            TEXT_PRIMARY,
                            scale_f,
                        );
                        text.draw_label_centered(
                            pixmap,
                            "贴图",
                            x + 24.0,
                            y,
                            w - 28.0,
                            h,
                            12.0,
                            false,
                            TEXT_PRIMARY,
                            scale_f,
                        );
                    }
                    ToolbarButton::Save => {
                        theme::draw_icon(
                            pixmap,
                            IconKind::Save,
                            x + 16.0,
                            y + h * 0.5,
                            13.0,
                            TEXT_PRIMARY,
                            scale_f,
                        );
                        text.draw_label_centered(
                            pixmap,
                            "保存",
                            x + 24.0,
                            y,
                            w - 28.0,
                            h,
                            12.0,
                            false,
                            TEXT_PRIMARY,
                            scale_f,
                        );
                    }
                    ToolbarButton::Copy => {
                        theme::draw_icon(
                            pixmap,
                            IconKind::CopyCheck,
                            x + 17.0,
                            y + h * 0.5,
                            13.5,
                            ON_ACCENT,
                            scale_f,
                        );
                        text.draw_label_centered(
                            pixmap,
                            "复制",
                            x + 25.0,
                            y,
                            w - 29.0,
                            h,
                            12.0,
                            false,
                            ON_ACCENT,
                            scale_f,
                        );
                    }
                    ToolbarButton::Cancel => {
                        let color = if hovered {
                            (255, 255, 255, 255)
                        } else {
                            STATUS_RED
                        };
                        theme::draw_icon(
                            pixmap,
                            IconKind::Cancel,
                            x + w * 0.5,
                            y + h * 0.5,
                            12.5,
                            color,
                            scale_f,
                        );
                    }
                }
            }
        }

        // 4. 8x physical-pixel magnifier card near cursor (hidden when hovering the toolbar).
        let show_magnifier = cursor_here && hovered_button.is_none();
        if show_magnifier {
            let cx = cursor_pos.0.round() as i32;
            let cy = cursor_pos.1.round() as i32;
            let (card_x, card_y) = place_magnifier(
                cx,
                cy,
                MAGNIFIER_CARD_W.ceil() as u32,
                MAGNIFIER_CARD_H.ceil() as u32,
                mon.logical_w,
                mon.logical_h,
            );
            let (sample_px, sample_py) = sample_physical_coords(
                mon.image.width,
                mon.image.height,
                mon.logical_w,
                mon.logical_h,
                cursor_pos.0,
                cursor_pos.1,
            );
            theme::draw_magnifier_card(
                pixmap,
                text,
                card_x as f32,
                card_y as f32,
                &mon.image.pixels,
                mon.image.width,
                mon.image.height,
                sample_px,
                sample_py,
                cx + mon.display.rect.x,
                cy + mon.display.rect.y,
                show_rgb,
                scale_f,
            );

            // Subtle crisp crosshair at cursor when picking in HoverSnap.
            if matches!(phase, OverlayPhase::HoverSnap { .. }) {
                draw_cursor_crosshair(pixmap, cursor_pos.0 as f32, cursor_pos.1 as f32, scale_f);
            }
        }

        // 5. Commit ARGB8888 buffer to Wayland surface.
        let stride = (phys_w * 4) as i32;
        let Ok((buffer, canvas)) = mon.pool.create_buffer(
            phys_w as i32,
            phys_h as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };

        theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);

        let wl_surface = mon.layer.wl_surface();
        if let Some(vp) = &mon.viewport {
            wl_surface.set_buffer_scale(1);
            vp.set_destination(mon.logical_w as i32, mon.logical_h as i32);
        } else {
            wl_surface.set_buffer_scale(mon.integer_scale.max(1));
        }

        wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
        wl_surface.frame(qh, wl_surface.clone());
        if buffer.attach_to(wl_surface).is_ok() {
            mon.layer.commit();
            mon.needs_redraw = false;
            mon.frame_pending = true;
        }
    }
}

fn sample_physical_coords(
    img_w: u32,
    img_h: u32,
    logical_w: u32,
    logical_h: u32,
    lx: f64,
    ly: f64,
) -> (i32, i32) {
    let max_x = img_w.saturating_sub(1) as i32;
    let max_y = img_h.saturating_sub(1) as i32;
    let sx = ((lx / logical_w.max(1) as f64) * img_w as f64).floor() as i32;
    let sy = ((ly / logical_h.max(1) as f64) * img_h as f64).floor() as i32;
    (sx.clamp(0, max_x), sy.clamp(0, max_y))
}

fn copy_rect_from_base(
    dst: &mut Pixmap,
    base: &Pixmap,
    rect: RectI,
    logical_w: u32,
    logical_h: u32,
) {
    let pw = dst.width();
    let ph = dst.height();
    if pw == 0 || ph == 0 || logical_w == 0 || logical_h == 0 || rect.is_empty() {
        return;
    }

    let x0 = ((rect.x.max(0) as u64 * pw as u64) / logical_w as u64).min(pw as u64) as usize;
    let y0 = ((rect.y.max(0) as u64 * ph as u64) / logical_h as u64).min(ph as u64) as usize;
    let x1 = ((rect.right().max(0) as u64 * pw as u64).div_ceil(logical_w as u64)).min(pw as u64)
        as usize;
    let y1 = ((rect.bottom().max(0) as u64 * ph as u64).div_ceil(logical_h as u64)).min(ph as u64)
        as usize;

    if x1 <= x0 || y1 <= y0 {
        return;
    }

    let stride = pw as usize * 4;
    let row_bytes = (x1 - x0) * 4;
    let x_off = x0 * 4;
    let src_data = base.data();
    let dst_data = dst.data_mut();
    for y in y0..y1 {
        let start = y * stride + x_off;
        dst_data[start..start + row_bytes].copy_from_slice(&src_data[start..start + row_bytes]);
    }
}

fn draw_cursor_crosshair(pixmap: &mut Pixmap, cx: f32, cy: f32, scale: f32) {
    let xf = Transform::from_scale(scale, scale);
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 8.0, cy);
    pb.line_to(cx - 2.5, cy);
    pb.move_to(cx + 2.5, cy);
    pb.line_to(cx + 8.0, cy);
    pb.move_to(cx, cy - 8.0);
    pb.line_to(cx, cy - 2.5);
    pb.move_to(cx, cy + 2.5);
    pb.line_to(cx, cy + 8.0);
    if let Some(path) = pb.finish() {
        let mut dark = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        dark.set_color(Color::from_rgba8(0, 0, 0, 180));
        let st_dark = Stroke {
            width: 2.5,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &dark, &st_dark, xf, None);

        let mut light = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        light.set_color(Color::from_rgba8(255, 255, 255, 240));
        let st_light = Stroke {
            width: 1.2,
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &light, &st_light, xf, None);
    }
}
