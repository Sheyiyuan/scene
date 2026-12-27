//! Full-screen frozen region/window capture overlay (`Layer::Top` with `exclusive_zone(-1)` per display,
//! keeping Fcitx5 / Wayland IME candidate popups above the canvas)
//! and standalone single-image annotation window (`scene annotate`).

use std::path::PathBuf;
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
use tiny_skia::{BlendMode, Color, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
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
    action::{Action, Keymap},
    annotate::{AnnotationDoc, AnnotationStyle, AnnotationTool, LoupePart, PreviewViewport},
    config::RecordConfig,
    geometry::{
        RectI, SelectionHandle, apply_selection_handle, hit_test_selection, normalize_rect,
        nudge_selection, physical_size, place_magnifier, snap_window_at,
    },
    image_io::RgbaImage,
    protocol::CaptureDelivery,
    record::RecordOptions,
    text::TextEngine,
    theme::{self, ACCENT_LIME, DIM_OVERLAY, MAGNIFIER_CARD_H, MAGNIFIER_CARD_W, TEXT_PRIMARY},
};

use super::{
    DaemonState, ScaleTarget,
    editor::{CanvasEditor, EditorPointerEvent},
    toolbar::{
        RecordPopoverState, ToolbarAction, ToolbarHit, ToolbarLayout, ToolbarMode, ToolbarState,
        cursor_shape_for_toolbar_drag, cursor_shape_for_toolbar_hit,
    },
};

const HANDLE_HIT_RADIUS: f64 = 9.0;
const DOUBLE_CLICK_MAX_MS: u64 = 320;
const DOUBLE_CLICK_MAX_DIST: f64 = 8.0;
const GRIP_DOUBLE_CLICK_MAX_MS: u64 = 400;
const GRIP_DOUBLE_CLICK_MAX_DIST: f64 = 8.0;

#[derive(Debug, Clone, Copy)]
struct OverlayToolbarDrag {
    start_pos: (f64, f64),
    start_offset: (f32, f32),
    moved: bool,
}

/// Reusable state machine for dragging an overlay toolbar and double-click resetting its offset.
#[derive(Debug, Clone, Default)]
pub(crate) struct ToolbarDragController {
    pub offset: (f32, f32),
    drag: Option<OverlayToolbarDrag>,
    last_grip_click: Option<(Instant, f64, f64)>,
}

impl ToolbarDragController {
    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn reset(&mut self) {
        self.offset = (0.0, 0.0);
        self.drag = None;
        self.last_grip_click = None;
    }

    pub fn clear_double_click_history(&mut self) {
        self.last_grip_click = None;
    }

    /// Handle a left press on the drag handle or blank primary capsule area.
    ///
    /// Returns `true` if a double-click reset `offset` to `(0.0, 0.0)`, or `false` if a drag started.
    pub fn on_grip_press_at(&mut self, pos: (f64, f64), now: Instant) -> bool {
        if let Some((prev_t, px, py)) = self.last_grip_click
            && now.duration_since(prev_t) <= Duration::from_millis(GRIP_DOUBLE_CLICK_MAX_MS)
            && (pos.0 - px).hypot(pos.1 - py) <= GRIP_DOUBLE_CLICK_MAX_DIST
        {
            self.offset = (0.0, 0.0);
            self.drag = None;
            self.last_grip_click = None;
            return true;
        }
        self.last_grip_click = Some((now, pos.0, pos.1));
        self.drag = Some(OverlayToolbarDrag {
            start_pos: pos,
            start_offset: self.offset,
            moved: false,
        });
        false
    }

    /// Update the active drag using `clamp_fn` to prevent dead-zone overrun past monitor bounds.
    ///
    /// Returns `true` if `self.offset` changed.
    pub fn on_motion(
        &mut self,
        pos: (f64, f64),
        clamp_fn: impl FnOnce((f32, f32)) -> (f32, f32),
    ) -> bool {
        let Some(mut drag) = self.drag else {
            return false;
        };
        let dx = (pos.0 - drag.start_pos.0) as f32;
        let dy = (pos.1 - drag.start_pos.1) as f32;
        if dx.hypot(dy) >= 2.0 {
            drag.moved = true;
            self.last_grip_click = None;
        }
        self.drag = Some(drag);
        let next = clamp_fn((drag.start_offset.0 + dx, drag.start_offset.1 + dy));
        if (next.0 - self.offset.0).abs() > 0.01 || (next.1 - self.offset.1).abs() > 0.01 {
            self.offset = next;
            true
        } else {
            false
        }
    }

    /// End an active toolbar drag. Returns `true` if a drag was active.
    pub fn on_release(&mut self) -> bool {
        self.drag.take().is_some()
    }
}

/// Pure backing pixel-cache container for [`OverlayMonitor`] (unit-testable offline).
#[derive(Debug)]
struct MonitorImageCache {
    base_pixmap: Option<Pixmap>,
    dimmed_pixmap: Option<Pixmap>,
}

impl MonitorImageCache {
    fn new() -> Self {
        Self {
            base_pixmap: None,
            dimmed_pixmap: None,
        }
    }

    fn invalidate(&mut self) {
        self.base_pixmap = None;
        self.dimmed_pixmap = None;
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

/// Cropped selection extracted from the overlay for delivery (copy/pin/save) and history.
pub struct OverlaySelection {
    /// Lossless un-flattened physical base image.
    pub image: RgbaImage,
    /// Non-destructive vector annotations authored in `logical_rect` coordinates.
    pub doc: AnnotationDoc,
    pub logical_rect: RectI,
    pub output: Option<wl_output::WlOutput>,
    pub display: DisplayInfo,
    pub label: String,
}

/// Per-display frozen overlay surface and backing pixel caches.
pub struct OverlayMonitor {
    pub display: DisplayInfo,
    pub output: Option<wl_output::WlOutput>,
    pub image: RgbaImage,
    pub standalone_backdrop: bool,
    pub layer: LayerSurface,
    pub viewport: Option<WpViewport>,
    pub fractional_scale_obj: Option<WpFractionalScaleV1>,
    pub pool: SlotPool,
    pub pixmap: Option<Pixmap>,
    cache: MonitorImageCache,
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
        standalone_backdrop: bool,
        keyboard_interactivity: KeyboardInteractivity,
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

        // Use Layer::Top (with exclusive_zone(-1) covering panels) rather than Layer::Overlay so
        // KWin keeps Fcitx5 / Wayland zwp_input_popup_surface_v2 candidate popups above the canvas.
        let layer = layer_shell.create_layer_surface(
            qh,
            surface,
            Layer::Top,
            Some(if standalone_backdrop {
                "scene-annotate"
            } else {
                "scene-overlay"
            }),
            output.as_ref(),
        );
        layer.set_anchor(Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(keyboard_interactivity);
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
            standalone_backdrop,
            layer,
            viewport,
            fractional_scale_obj,
            pool,
            pixmap: None,
            cache: MonitorImageCache::new(),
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

    /// Replace this monitor's captured frame image (e.g. after Live Playback Mode freeze)
    /// and invalidate cached base/dimmed pixmaps.
    pub fn replace_image(&mut self, image: RgbaImage) {
        self.image = image;
        self.cache.invalidate();
        self.needs_redraw = true;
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

    fn ensure_cached_backgrounds(&mut self, phys_w: u32, phys_h: u32) -> bool {
        if self.standalone_backdrop {
            return self.ensure_pixmap(phys_w, phys_h);
        }

        let need_rebuild = self
            .cache
            .base_pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if !need_rebuild {
            return self.ensure_pixmap(phys_w, phys_h);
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

        self.cache.base_pixmap = Some(base);
        self.cache.dimmed_pixmap = Some(dimmed);
        self.ensure_pixmap(phys_w, phys_h)
    }
}

/// Active multi-monitor capture overlay / standalone annotation controller.
pub struct CaptureOverlay {
    pub session_id: u64,
    pub delivery: CaptureDelivery,
    pub standalone: bool,
    pub label: String,
    pub monitors: Vec<OverlayMonitor>,
    pub windows: Vec<ScreenRect>,
    pub phase: OverlayPhase,
    pub focused_monitor: Option<usize>,
    pub cursor_monitor: Option<usize>,
    pub cursor_pos: (f64, f64),
    pub show_rgb: bool,
    pub hovered_toolbar: Option<ToolbarHit>,
    pub editor: CanvasEditor,
    pub live_mode: bool,
    pub capturing_live_frame: bool,
    pub record_popover: RecordPopoverState,
    record_out_path: Option<PathBuf>,
    record_encoder: Option<String>,
    pub capture_show_cursor: bool,
    toolbar_drag_ctrl: ToolbarDragController,
    cached_crop: Option<(usize, RectI, RgbaImage)>,
    last_click: Option<(Instant, usize, f64, f64)>,
}

/// Event emitted by [`CaptureOverlay`] pointer handling to be dispatched by [`DaemonState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayPointerOutcome {
    None,
    TriggerAction(Action),
    AutoDeliver,
    ImeEnable(usize),
    ImeDisable,
    /// Font picker opened or closed; host should retarget `zwp_text_input_v3`.
    ImeRetarget,
    /// Font search query was cleared; host should sync surrounding text & cursor rect.
    ImeSyncSearch,
    /// User clicked the `Play`/`Pause` button on the overlay toolbar.
    ToggleLiveMode,
    /// Live Mode input region should be refreshed (toolbar drag start/end or double-click reset).
    SyncLiveInputRegion,
    /// User clicked `开始录制` in the Pre-Record Setup Popover.
    StartRecording(RecordOptions),
}

impl CaptureOverlay {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        session_id: u64,
        delivery: CaptureDelivery,
        monitors: Vec<OverlayMonitor>,
        windows: Vec<ScreenRect>,
        initial_selection: Option<(usize, RectI)>,
        initial_style: AnnotationStyle,
        initial_recent_fonts: Vec<String>,
        record_config: &RecordConfig,
        capture_show_cursor: bool,
    ) -> Self {
        let phase = match initial_selection {
            Some((monitor_idx, rect)) if !rect.is_empty() => {
                OverlayPhase::Selected { monitor_idx, rect }
            }
            _ => OverlayPhase::HoverSnap {
                hovered_window: None,
            },
        };
        let focused_monitor = if monitors.is_empty() {
            None
        } else {
            Some(
                initial_selection
                    .map(|(idx, _)| idx)
                    .unwrap_or(0)
                    .min(monitors.len() - 1),
            )
        };
        let (record_popover, record_out_path, record_encoder) = match &delivery {
            CaptureDelivery::Record(opts) => (
                RecordPopoverState::from_options(
                    opts,
                    matches!(phase, OverlayPhase::Selected { .. }),
                ),
                opts.out_path.clone(),
                opts.encoder
                    .clone()
                    .or_else(|| record_config.encoder_str().map(str::to_owned)),
            ),
            _ => (
                RecordPopoverState::from_config(record_config),
                None,
                record_config.encoder_str().map(str::to_owned),
            ),
        };
        Self {
            session_id,
            delivery,
            standalone: false,
            label: "Capture".to_owned(),
            monitors,
            windows,
            phase,
            focused_monitor,
            cursor_monitor: None,
            cursor_pos: (0.0, 0.0),
            show_rgb: false,
            hovered_toolbar: None,
            editor: CanvasEditor::new_with_style_and_recent(
                true,
                None,
                initial_style,
                initial_recent_fonts,
            ),
            live_mode: false,
            capturing_live_frame: false,
            record_popover,
            record_out_path,
            record_encoder,
            capture_show_cursor,
            toolbar_drag_ctrl: ToolbarDragController::default(),
            cached_crop: None,
            last_click: None,
        }
    }

    /// Construct a standalone centered image annotation window (`scene annotate <FILE|->`).
    #[allow(clippy::too_many_arguments)]
    pub fn new_standalone(
        session_id: u64,
        delivery: CaptureDelivery,
        monitor: OverlayMonitor,
        canvas_rect: RectI,
        initial_doc: AnnotationDoc,
        initial_style: AnnotationStyle,
        initial_recent_fonts: Vec<String>,
        label: String,
    ) -> Self {
        let initial_tool = if initial_doc.is_empty() {
            Some(AnnotationTool::Arrow)
        } else {
            Some(AnnotationTool::Select)
        };
        Self {
            session_id,
            delivery,
            standalone: true,
            label,
            monitors: vec![monitor],
            windows: Vec::new(),
            phase: OverlayPhase::Selected {
                monitor_idx: 0,
                rect: canvas_rect,
            },
            focused_monitor: Some(0),
            cursor_monitor: Some(0),
            cursor_pos: (0.0, 0.0),
            show_rgb: false,
            hovered_toolbar: None,
            editor: CanvasEditor::with_doc_style_and_recent(
                initial_doc,
                false,
                initial_tool,
                initial_style,
                initial_recent_fonts,
            ),
            live_mode: false,
            capturing_live_frame: false,
            record_popover: RecordPopoverState::default(),
            record_out_path: None,
            record_encoder: None,
            capture_show_cursor: false,
            toolbar_drag_ctrl: ToolbarDragController::default(),
            cached_crop: None,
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

    /// Return the current user drag offset `(dx, dy)` applied to the toolbar.
    pub fn toolbar_offset(&self) -> (f32, f32) {
        self.toolbar_drag_ctrl.offset
    }

    /// Return `true` when the user is currently dragging the toolbar capsule.
    pub fn is_toolbar_dragging(&self) -> bool {
        self.toolbar_drag_ctrl.is_dragging()
    }

    /// Replace a monitor's captured image and invalidate all backing & cropped caches.
    pub fn replace_monitor_image(&mut self, monitor_idx: usize, image: RgbaImage) {
        if let Some(mon) = self.monitors.get_mut(monitor_idx) {
            mon.replace_image(image);
        }
        self.cached_crop = None;
    }

    /// Route exclusive keyboard and Wayland `zwp_text_input_v3` IME focus to `monitor_idx`,
    /// switching all other overlay monitors to `KeyboardInteractivity::OnDemand`.
    ///
    /// Returns `true` when focus actually moved and the Wayland connection should be flushed.
    pub fn focus_monitor(&mut self, monitor_idx: usize) -> bool {
        if self.live_mode
            || monitor_idx >= self.monitors.len()
            || self.focused_monitor == Some(monitor_idx)
        {
            return false;
        }
        for (idx, mon) in self.monitors.iter().enumerate() {
            if idx != monitor_idx {
                mon.layer
                    .set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
                mon.layer.commit();
            }
        }
        let target = &self.monitors[monitor_idx];
        target
            .layer
            .set_keyboard_interactivity(KeyboardInteractivity::Exclusive);
        target.layer.commit();
        self.focused_monitor = Some(monitor_idx);
        true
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

    /// Return the monitor index where an active selection lives (for IME surface routing).
    pub fn selected_monitor_idx(&self) -> Option<usize> {
        match self.phase {
            OverlayPhase::Selected { monitor_idx, .. } => Some(monitor_idx),
            _ => None,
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

    /// Return a confirmed or hover-snapped selection cropped losslessly from the physical frame,
    /// together with the non-destructive [`AnnotationDoc`].
    pub fn extract_selection(&mut self) -> Option<OverlaySelection> {
        let _ = self.editor.commit_text_session();
        let (monitor_idx, rect) = self.active_selection()?;
        let mon = self.monitors.get(monitor_idx)?;
        if rect.is_empty() {
            return None;
        }
        let image = if self.standalone {
            mon.image.clone()
        } else {
            mon.image.crop_logical(mon.logical_w, mon.logical_h, rect)?
        };
        let label = if self.standalone {
            self.label.clone()
        } else {
            format!("Capture {}×{}", image.width, image.height)
        };
        Some(OverlaySelection {
            image,
            doc: self.editor.doc.clone(),
            logical_rect: rect,
            output: mon.output.clone(),
            display: mon.display.clone(),
            label,
        })
    }

    /// Sample the physical pixel color under the current cursor formatted as HEX or RGB.
    pub fn current_color_string(&self) -> Option<String> {
        if self.standalone {
            return None;
        }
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
        if self.standalone {
            return;
        }
        self.show_rgb = !self.show_rgb;
        if let Some(idx) = self.cursor_monitor {
            self.mark_dirty(idx);
        } else {
            self.mark_all_dirty();
        }
    }

    /// Nudge or resize the current selection by `(dx, dy)` logical pixels.
    pub fn nudge(&mut self, dx: i32, dy: i32, resize: bool) {
        if self.standalone {
            return;
        }
        if let OverlayPhase::Selected { monitor_idx, rect } = self.phase
            && let Some(mon) = self.monitors.get(monitor_idx)
        {
            let bounds = RectI::new(0, 0, mon.logical_w, mon.logical_h);
            let next = nudge_selection(rect, dx, dy, resize, bounds);
            self.phase = OverlayPhase::Selected {
                monitor_idx,
                rect: next,
            };
            self.cached_crop = None;
            self.mark_dirty(monitor_idx);
        }
    }

    /// Return `true` when the Pre-Record Setup Popover is currently open.
    pub fn is_record_popover_open(&self) -> bool {
        !self.standalone && !self.live_mode && self.record_popover.open
    }

    /// Close the Pre-Record Setup Popover if open. Returns `true` if it was open.
    pub fn close_record_popover(&mut self) -> bool {
        if self.record_popover.open {
            self.record_popover.open = false;
            true
        } else {
            false
        }
    }

    /// Build [`RecordOptions`] reflecting the current Pre-Record Setup Popover settings.
    pub fn current_record_options(&self) -> RecordOptions {
        self.record_popover
            .to_options(self.record_out_path.clone(), self.record_encoder.clone())
    }

    /// Select an annotation tool via keyboard shortcut; returns `true` if IME should be disabled.
    pub fn select_tool(&mut self, tool: AnnotationTool) -> bool {
        if !matches!(self.phase, OverlayPhase::Selected { .. }) {
            return false;
        }
        self.record_popover.open = false;
        let was_font_open = self.editor.is_font_picker_open();
        let ended = self.editor.select_tool(tool, false);
        if let Some(idx) = self.selected_monitor_idx() {
            self.mark_dirty(idx);
        }
        ended || was_font_open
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
            self.hovered_toolbar = None;
            if let OverlayPhase::HoverSnap { hovered_window } = &mut self.phase
                && hovered_window.is_some_and(|(idx, _)| idx == monitor_idx)
            {
                *hovered_window = None;
            }
            self.mark_dirty(monitor_idx);
        }
    }

    pub fn on_shift_changed(&mut self, shift: bool) {
        if let OverlayPhase::Selected { monitor_idx, .. } = self.phase
            && self.editor.update_shift_modifier(shift)
        {
            self.mark_dirty(monitor_idx);
        }
    }

    pub fn on_pointer_motion(&mut self, monitor_idx: usize, pos: (f64, f64), shift: bool) {
        self.cursor_monitor = Some(monitor_idx);
        self.cursor_pos = pos;

        let ix = pos.0.round() as i32;
        let iy = pos.1.round() as i32;

        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
            && self.toolbar_drag_ctrl.is_dragging()
        {
            let mon_w = self.monitors[monitor_idx].logical_w;
            let mon_h = self.monitors[monitor_idx].logical_h;
            let mode = self.toolbar_mode();
            let state = self.toolbar_state();
            if self.toolbar_drag_ctrl.on_motion(pos, |off| {
                ToolbarLayout::clamp_overlay_offset(rect, mon_w, mon_h, mode, &state, off)
            }) {
                self.mark_dirty(monitor_idx);
            }
            return;
        }

        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
            && self.editor.is_toolbar_dragging()
        {
            let layout = self.toolbar_layout(monitor_idx, rect);
            if self.editor.update_toolbar_drag(&layout, pos) {
                self.mark_dirty(monitor_idx);
            }
            return;
        }

        if self.live_mode {
            let prev_hover = self.hovered_toolbar;
            self.update_hover_state(monitor_idx, pos);
            if prev_hover != self.hovered_toolbar {
                self.mark_dirty(monitor_idx);
            }
            return;
        }

        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
            && self.editor.is_dragging()
        {
            let cx = pos.0 as f32 - rect.x as f32;
            let cy = pos.1 as f32 - rect.y as f32;
            if self.editor.on_motion(cx, cy, shift) {
                self.mark_dirty(monitor_idx);
            }
            return;
        }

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
                    self.cached_crop = None;
                    self.mark_dirty(monitor_idx);
                }
            }
            OverlayPhase::Selected { .. } => {
                let prev_hover = self.hovered_toolbar;
                self.update_hover_state(monitor_idx, pos);
                if prev_hover != self.hovered_toolbar
                    || self.editor.eyedropper_active
                    || (!self.standalone && self.editor.active_tool.is_none())
                {
                    self.mark_dirty(monitor_idx);
                }
            }
        }
    }

    /// Scroll the open font picker popover when the pointer hovers over it.
    pub fn on_pointer_axis(&mut self, monitor_idx: usize, pos: (f64, f64), steps: f32) -> bool {
        let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
        else {
            return false;
        };
        if sel_mon != monitor_idx || !self.editor.is_font_picker_open() {
            return false;
        }
        let layout = self.toolbar_layout(monitor_idx, rect);
        let over_panel = layout.font_picker_rect.is_some_and(|(x, y, w, h)| {
            let px = pos.0 as f32;
            let py = pos.1 as f32;
            px >= x && px <= x + w && py >= y && py <= y + h
        });
        if !over_panel {
            return false;
        }
        if self.editor.scroll_font_picker(steps) {
            self.update_hover_state(monitor_idx, pos);
            self.mark_dirty(monitor_idx);
        }
        true
    }

    pub fn on_left_press(
        &mut self,
        monitor_idx: usize,
        pos: (f64, f64),
        text: &TextEngine,
    ) -> OverlayPointerOutcome {
        self.cursor_monitor = Some(monitor_idx);
        self.cursor_pos = pos;
        let ix = pos.0.round() as i32;
        let iy = pos.1.round() as i32;

        // 1. Dual-capsule toolbar hit-test in Selected state.
        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
        {
            let layout = self.toolbar_layout(monitor_idx, rect);
            let hit = layout.hit_test(pos.0, pos.1);
            let is_drag_zone = hit == Some(ToolbarHit::DragHandle)
                || (hit.is_none() && layout.contains_primary_capsule(pos.0, pos.1));
            if is_drag_zone {
                let reset = self.toolbar_drag_ctrl.on_grip_press_at(pos, Instant::now());
                if reset {
                    self.update_hover_state(monitor_idx, pos);
                } else {
                    self.hovered_toolbar = None;
                }
                self.mark_dirty(monitor_idx);
                return if self.live_mode {
                    OverlayPointerOutcome::SyncLiveInputRegion
                } else {
                    OverlayPointerOutcome::None
                };
            }
            if let Some(hit) = hit {
                self.toolbar_drag_ctrl.clear_double_click_history();
                match hit {
                    ToolbarHit::Action(ToolbarAction::LiveToggle) => {
                        self.record_popover.open = false;
                        return OverlayPointerOutcome::ToggleLiveMode;
                    }
                    ToolbarHit::Action(ToolbarAction::Record) => {
                        if self.standalone || self.live_mode {
                            return OverlayPointerOutcome::None;
                        }
                        let opening = !self.record_popover.open;
                        self.record_popover.open = opening;
                        let mut was_font_open = false;
                        let mut ended_text = false;
                        if opening {
                            self.editor.color_picker_open = false;
                            let _ = self.editor.cancel_eyedropper();
                            was_font_open = self.editor.close_font_picker();
                            ended_text = self.editor.commit_text_session();
                        }
                        self.update_hover_state(monitor_idx, pos);
                        self.mark_dirty(monitor_idx);
                        return if was_font_open {
                            OverlayPointerOutcome::ImeRetarget
                        } else if ended_text {
                            OverlayPointerOutcome::ImeDisable
                        } else {
                            OverlayPointerOutcome::None
                        };
                    }
                    ToolbarHit::RecordPopoverPanel => {
                        return OverlayPointerOutcome::None;
                    }
                    ToolbarHit::RecordFormat(fmt) => {
                        self.record_popover.select_format(fmt);
                        self.update_hover_state(monitor_idx, pos);
                        self.mark_dirty(monitor_idx);
                        return OverlayPointerOutcome::None;
                    }
                    ToolbarHit::RecordFps(fps) => {
                        self.record_popover.fps = fps;
                        self.mark_dirty(monitor_idx);
                        return OverlayPointerOutcome::None;
                    }
                    ToolbarHit::RecordSystemAudio => {
                        if self.record_popover.format.supports_audio() {
                            self.record_popover.system_audio = !self.record_popover.system_audio;
                            self.mark_dirty(monitor_idx);
                        }
                        return OverlayPointerOutcome::None;
                    }
                    ToolbarHit::RecordMicAudio => {
                        if self.record_popover.format.supports_audio() {
                            self.record_popover.mic_audio = !self.record_popover.mic_audio;
                            self.mark_dirty(monitor_idx);
                        }
                        return OverlayPointerOutcome::None;
                    }
                    ToolbarHit::RecordCursor => {
                        self.record_popover.show_cursor = !self.record_popover.show_cursor;
                        self.mark_dirty(monitor_idx);
                        return OverlayPointerOutcome::None;
                    }
                    ToolbarHit::RecordStart => {
                        self.record_popover.open = false;
                        let _ = self.editor.close_font_picker();
                        let _ = self.editor.commit_text_session();
                        return OverlayPointerOutcome::StartRecording(
                            self.current_record_options(),
                        );
                    }
                    ToolbarHit::Action(act) => {
                        self.record_popover.open = false;
                        let _ = self.editor.close_font_picker();
                        let _ = self.editor.commit_text_session();
                        let action = match act {
                            ToolbarAction::LiveToggle | ToolbarAction::Record => unreachable!(),
                            ToolbarAction::Pin => Action::OverlayPin,
                            ToolbarAction::Save => Action::OverlaySave,
                            ToolbarAction::Copy => Action::OverlayCopy,
                            ToolbarAction::Cancel | ToolbarAction::Done => Action::OverlayCancel,
                        };
                        return OverlayPointerOutcome::TriggerAction(action);
                    }
                    ToolbarHit::Slider(_) | ToolbarHit::PickerSv | ToolbarHit::PickerHue => {
                        self.record_popover.open = false;
                        if self.editor.begin_toolbar_drag(&layout, hit, pos) {
                            self.update_hover_state(monitor_idx, pos);
                            self.mark_dirty(monitor_idx);
                        }
                        return OverlayPointerOutcome::None;
                    }
                    other => {
                        self.record_popover.open = false;
                        let out = self.editor.apply_toolbar_hit(other, text);
                        self.update_hover_state(monitor_idx, pos);
                        self.mark_dirty(monitor_idx);
                        return if out.ime_retarget {
                            OverlayPointerOutcome::ImeRetarget
                        } else if out.font_search_cleared {
                            OverlayPointerOutcome::ImeSyncSearch
                        } else if out.ended_text_session {
                            OverlayPointerOutcome::ImeDisable
                        } else {
                            OverlayPointerOutcome::None
                        };
                    }
                }
            }
            if layout.contains_any_capsule(pos.0, pos.1) {
                return OverlayPointerOutcome::None;
            }
            if self.live_mode {
                return OverlayPointerOutcome::None;
            }
            if self.editor.eyedropper_active {
                if let Some(mon) = self.monitors.get(monitor_idx) {
                    let (px, py) = if self.standalone {
                        sample_physical_coords(
                            mon.image.width,
                            mon.image.height,
                            rect.w.max(1),
                            rect.h.max(1),
                            pos.0 - rect.x as f64,
                            pos.1 - rect.y as f64,
                        )
                    } else {
                        sample_physical_coords(
                            mon.image.width,
                            mon.image.height,
                            mon.logical_w,
                            mon.logical_h,
                            pos.0,
                            pos.1,
                        )
                    };
                    if let Some([r, g, b, _]) = mon.image.pixel_at(px as u32, py as u32) {
                        self.editor.apply_eyedropper_rgb(r, g, b);
                    } else {
                        let _ = self.editor.cancel_eyedropper();
                    }
                } else {
                    let _ = self.editor.cancel_eyedropper();
                }
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
                return OverlayPointerOutcome::None;
            }
            if self.close_record_popover() {
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
                return OverlayPointerOutcome::None;
            }
            if self.editor.close_font_picker() {
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
                return OverlayPointerOutcome::ImeRetarget;
            }
            if self.editor.color_picker_open {
                self.editor.color_picker_open = false;
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(monitor_idx);
                return OverlayPointerOutcome::None;
            }

            // 2. Active annotation tool or active text session inside Selected state.
            if self.editor.active_tool.is_some() || self.editor.is_text_editing() {
                let cx = pos.0 as f32 - rect.x as f32;
                let cy = pos.1 as f32 - rect.y as f32;
                let inside = rect.contains(ix, iy);

                if self.editor.is_text_editing() {
                    let evt = self.editor.on_press(cx, cy, rect.w as f32, rect.h as f32);
                    self.mark_dirty(monitor_idx);
                    return match evt {
                        EditorPointerEvent::StartedTextEdit => {
                            OverlayPointerOutcome::ImeEnable(monitor_idx)
                        }
                        EditorPointerEvent::EndedTextEdit => OverlayPointerOutcome::ImeDisable,
                        _ => OverlayPointerOutcome::None,
                    };
                }

                // In Select mode of regular screenshot capture, hitting a selection edge/corner
                // handle without hitting an annotation still allows adjusting the crop rectangle.
                if !self.standalone
                    && self.editor.active_tool == Some(AnnotationTool::Select)
                    && self.editor.doc.hit_test(cx, cy, 8.0).is_none()
                    && let Some(handle) = hit_test_selection(rect, pos.0, pos.1, HANDLE_HIT_RADIUS)
                    && handle != SelectionHandle::Move
                {
                    self.hovered_toolbar = None;
                    self.toolbar_drag_ctrl.reset();
                    self.editor.selected_item = None;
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

                if inside || self.standalone {
                    let evt = self.editor.on_press(cx, cy, rect.w as f32, rect.h as f32);
                    self.mark_dirty(monitor_idx);
                    return match evt {
                        EditorPointerEvent::StartedTextEdit => {
                            OverlayPointerOutcome::ImeEnable(monitor_idx)
                        }
                        EditorPointerEvent::EndedTextEdit => OverlayPointerOutcome::ImeDisable,
                        _ => OverlayPointerOutcome::None,
                    };
                }
                return OverlayPointerOutcome::None;
            }
        }

        if self.standalone || self.live_mode {
            return OverlayPointerOutcome::None;
        }

        // 3. Double-click inside selection (when no annotation tool is active) -> quick copy.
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
                if matches!(self.delivery, CaptureDelivery::Record(_)) {
                    return OverlayPointerOutcome::StartRecording(self.current_record_options());
                }
                return OverlayPointerOutcome::TriggerAction(Action::OverlayCopy);
            }
            self.last_click = Some((now, monitor_idx, pos.0, pos.1));
        } else {
            self.last_click = None;
        }

        // 4. Resize handles or move interior in Selected state.
        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
            && let Some(handle) = hit_test_selection(rect, pos.0, pos.1, HANDLE_HIT_RADIUS)
        {
            self.hovered_toolbar = None;
            self.toolbar_drag_ctrl.reset();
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

        // 5. Start new freehand drag (or click-to-snap window if released without dragging).
        let had_active_ime = self.editor.is_text_editing() || self.editor.is_font_picker_open();
        let mon = &self.monitors[monitor_idx];
        let clamped_x = ix.clamp(0, mon.logical_w as i32);
        let clamped_y = iy.clamp(0, mon.logical_h as i32);
        self.hovered_toolbar = None;
        self.toolbar_drag_ctrl.reset();
        let prev_style = self.editor.style.clone();
        let prev_recent = self.editor.recent_fonts.clone();
        self.editor = CanvasEditor::new_with_style_and_recent(true, None, prev_style, prev_recent);
        self.cached_crop = None;
        self.phase = OverlayPhase::DraggingNew {
            monitor_idx,
            anchor_x: clamped_x,
            anchor_y: clamped_y,
            current_x: clamped_x,
            current_y: clamped_y,
            moved: false,
        };
        self.mark_all_dirty();
        if had_active_ime {
            OverlayPointerOutcome::ImeDisable
        } else {
            OverlayPointerOutcome::None
        }
    }

    pub fn on_left_release(
        &mut self,
        monitor_idx: usize,
        pos: (f64, f64),
    ) -> OverlayPointerOutcome {
        self.cursor_monitor = Some(monitor_idx);
        self.cursor_pos = pos;

        if self.toolbar_drag_ctrl.on_release() {
            self.update_hover_state(monitor_idx, pos);
            self.mark_dirty(monitor_idx);
            return if self.live_mode {
                OverlayPointerOutcome::SyncLiveInputRegion
            } else {
                OverlayPointerOutcome::None
            };
        }

        if self.editor.end_toolbar_drag() {
            self.update_hover_state(monitor_idx, pos);
            self.mark_dirty(monitor_idx);
            return OverlayPointerOutcome::None;
        }

        if self.live_mode {
            return OverlayPointerOutcome::None;
        }

        if self.editor.is_dragging() {
            if self.editor.on_release() {
                self.mark_dirty(monitor_idx);
            }
            return OverlayPointerOutcome::None;
        }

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
                    snap_window_at(&self.windows, mon.display.rect, anchor_x, anchor_y)
                };

                if let Some(rect) = chosen_rect {
                    self.phase = OverlayPhase::Selected {
                        monitor_idx: drag_mon,
                        rect,
                    };
                    self.cached_crop = None;
                    if matches!(self.delivery, CaptureDelivery::Record(_)) {
                        self.record_popover.open = true;
                        self.editor.color_picker_open = false;
                        let _ = self.editor.close_font_picker();
                        self.update_hover_state(monitor_idx, pos);
                        self.mark_all_dirty();
                        return OverlayPointerOutcome::None;
                    }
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
                self.cached_crop = None;
                self.update_hover_state(monitor_idx, pos);
                self.mark_dirty(adj_mon);
            }
            _ => {}
        }

        OverlayPointerOutcome::None
    }

    pub fn on_right_press(&mut self) -> OverlayPointerOutcome {
        if self.live_mode {
            return OverlayPointerOutcome::None;
        }
        if self.close_record_popover() {
            self.mark_all_dirty();
            return OverlayPointerOutcome::None;
        }
        if self.editor.cancel_eyedropper() {
            self.mark_all_dirty();
            return OverlayPointerOutcome::None;
        }
        if self.editor.close_font_picker() {
            self.mark_all_dirty();
            return OverlayPointerOutcome::ImeRetarget;
        }
        if self.editor.color_picker_open {
            self.editor.color_picker_open = false;
            self.mark_all_dirty();
            return OverlayPointerOutcome::None;
        }
        if self.editor.cancel_text_session() {
            self.mark_all_dirty();
            return OverlayPointerOutcome::ImeDisable;
        }
        if self.standalone {
            if self.editor.active_tool != Some(AnnotationTool::Select) {
                self.editor.active_tool = Some(AnnotationTool::Select);
                self.editor.draft = None;
                self.mark_all_dirty();
                return OverlayPointerOutcome::None;
            }
            return OverlayPointerOutcome::TriggerAction(Action::OverlayCancel);
        }

        match self.phase {
            OverlayPhase::HoverSnap { .. } => {
                OverlayPointerOutcome::TriggerAction(Action::OverlayCancel)
            }
            OverlayPhase::Selected { .. } if self.editor.active_tool.is_some() => {
                // First right-click while an annotation tool is active returns to selection mode
                // without discarding the user's crop or annotations.
                self.editor.active_tool = None;
                self.editor.selected_item = None;
                self.editor.draft = None;
                self.mark_all_dirty();
                OverlayPointerOutcome::None
            }
            OverlayPhase::Selected { .. }
            | OverlayPhase::DraggingNew { .. }
            | OverlayPhase::Adjusting { .. } => {
                self.phase = OverlayPhase::HoverSnap {
                    hovered_window: None,
                };
                self.hovered_toolbar = None;
                self.toolbar_drag_ctrl.reset();
                let prev_style = self.editor.style.clone();
                let prev_recent = self.editor.recent_fonts.clone();
                self.editor =
                    CanvasEditor::new_with_style_and_recent(true, None, prev_style, prev_recent);
                self.cached_crop = None;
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
                self.hovered_toolbar = None;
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
                let layout = self.toolbar_layout(monitor_idx, rect);
                self.hovered_toolbar = layout.hit_test(pos.0, pos.1);
            }
            _ => {
                self.hovered_toolbar = None;
            }
        }
    }

    pub(crate) fn toolbar_mode(&self) -> ToolbarMode {
        if self.standalone {
            ToolbarMode::Standalone
        } else {
            ToolbarMode::Overlay
        }
    }

    pub(crate) fn toolbar_state(&self) -> ToolbarState {
        let mut state = self.editor.toolbar_state();
        state.live_mode = self.live_mode && !self.standalone;
        state.record = if self.standalone {
            RecordPopoverState::default()
        } else {
            self.record_popover
        };
        state
    }

    pub(crate) fn toolbar_layout(&self, monitor_idx: usize, rect: RectI) -> ToolbarLayout {
        let mon = &self.monitors[monitor_idx];
        let state = self.toolbar_state();
        ToolbarLayout::compute_for_overlay_with_offset(
            rect,
            mon.logical_w,
            mon.logical_h,
            self.toolbar_mode(),
            &state,
            self.toolbar_drag_ctrl.offset,
        )
    }

    fn ensure_crop_image(&mut self, monitor_idx: usize, rect: RectI) -> Option<RgbaImage> {
        if self.standalone {
            return self.monitors.get(monitor_idx).map(|m| m.image.clone());
        }
        let valid = self
            .cached_crop
            .as_ref()
            .is_some_and(|(m, r, _)| *m == monitor_idx && *r == rect);
        if !valid {
            let mon = self.monitors.get(monitor_idx)?;
            let crop = mon.image.crop_logical(mon.logical_w, mon.logical_h, rect)?;
            self.cached_crop = Some((monitor_idx, rect, crop));
        }
        self.cached_crop.as_ref().map(|(_, _, img)| img.clone())
    }

    /// Determine the exact Wayland cursor [`Shape`] for `(monitor_idx, pos)`.
    pub fn cursor_shape_at(&self, monitor_idx: usize, pos: (f64, f64)) -> Shape {
        match self.phase {
            OverlayPhase::HoverSnap { .. } | OverlayPhase::DraggingNew { .. } => Shape::Crosshair,
            OverlayPhase::Adjusting { handle, .. } => handle_cursor_shape(handle, true),
            OverlayPhase::Selected {
                monitor_idx: sel_mon,
                rect,
            } => {
                if sel_mon != monitor_idx {
                    return Shape::Default;
                }
                if self.toolbar_drag_ctrl.is_dragging() {
                    return Shape::Grabbing;
                }
                if let Some(td) = self.editor.toolbar_drag {
                    return cursor_shape_for_toolbar_drag(td);
                }
                if self.live_mode {
                    let layout = self.toolbar_layout(monitor_idx, rect);
                    if let Some(hit) = layout.hit_test(pos.0, pos.1) {
                        return cursor_shape_for_toolbar_hit(
                            hit,
                            self.editor.doc.can_undo(),
                            self.editor.doc.can_redo(),
                        );
                    }
                    return Shape::Default;
                }
                if self.editor.is_dragging() {
                    return if self.editor.is_resizing_loupe() {
                        Shape::NwseResize
                    } else if self.editor.is_moving_item() {
                        Shape::Grabbing
                    } else {
                        Shape::Crosshair
                    };
                }

                let layout = self.toolbar_layout(monitor_idx, rect);
                if let Some(hit) = layout.hit_test(pos.0, pos.1) {
                    return cursor_shape_for_toolbar_hit(
                        hit,
                        self.editor.doc.can_undo(),
                        self.editor.doc.can_redo(),
                    );
                }
                if layout.contains_any_capsule(pos.0, pos.1) {
                    return Shape::Default;
                }

                if self.editor.eyedropper_active {
                    return Shape::Crosshair;
                }

                if self.editor.is_text_editing() {
                    return Shape::Text;
                }

                let ix = pos.0.round() as i32;
                let iy = pos.1.round() as i32;
                let inside = rect.contains(ix, iy);
                let cx = pos.0 as f32 - rect.x as f32;
                let cy = pos.1 as f32 - rect.y as f32;

                match self.editor.active_tool {
                    None => {
                        if let Some(handle) =
                            hit_test_selection(rect, pos.0, pos.1, HANDLE_HIT_RADIUS)
                        {
                            handle_cursor_shape(handle, false)
                        } else {
                            Shape::Default
                        }
                    }
                    Some(AnnotationTool::Text) => {
                        if inside || self.standalone {
                            Shape::Text
                        } else {
                            Shape::Default
                        }
                    }
                    Some(AnnotationTool::Select) => {
                        if let Some((_, loupe_part)) = self.editor.doc.hit_test(cx, cy, 8.0) {
                            return if loupe_part == Some(LoupePart::ResizeHandle) {
                                Shape::NwseResize
                            } else {
                                Shape::Grab
                            };
                        }
                        if !self.standalone
                            && let Some(handle) =
                                hit_test_selection(rect, pos.0, pos.1, HANDLE_HIT_RADIUS)
                            && handle != SelectionHandle::Move
                        {
                            return handle_cursor_shape(handle, false);
                        }
                        Shape::Default
                    }
                    Some(AnnotationTool::Loupe) => {
                        if let Some((idx, Some(part))) = self.editor.doc.hit_test(cx, cy, 8.0)
                            && matches!(
                                self.editor.doc.get(idx).map(|a| &a.kind),
                                Some(crate::annotate::AnnotationKind::Loupe { .. })
                            )
                        {
                            return if part == LoupePart::ResizeHandle {
                                Shape::NwseResize
                            } else {
                                Shape::Grab
                            };
                        }
                        if inside || self.standalone {
                            Shape::Crosshair
                        } else {
                            Shape::Default
                        }
                    }
                    Some(_) => {
                        if inside || self.standalone {
                            Shape::Crosshair
                        } else {
                            Shape::Default
                        }
                    }
                }
            }
        }
    }

    /// Immediately commit 100% transparent buffers to every configured monitor, bypassing
    /// `frame_pending` so the overlay disappears cleanly before PipeWire captures a live frame.
    pub fn force_draw_transparent_all(&mut self, qh: &QueueHandle<DaemonState>) {
        for mon in &mut self.monitors {
            if !mon.configured {
                continue;
            }
            let scale = mon.effective_scale();
            let (phys_w, phys_h) = physical_size(mon.logical_w, mon.logical_h, scale);
            if phys_w == 0 || phys_h == 0 || !mon.ensure_pixmap(phys_w, phys_h) {
                continue;
            }
            let Some(pixmap) = mon.pixmap.as_mut() else {
                continue;
            };
            pixmap.fill(Color::TRANSPARENT);

            let stride = (phys_w * 4) as i32;
            let Ok((buffer, canvas)) = mon.pool.create_buffer(
                phys_w as i32,
                phys_h as i32,
                stride,
                wl_shm::Format::Argb8888,
            ) else {
                continue;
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
            if !mon.frame_pending {
                wl_surface.frame(qh, wl_surface.clone());
                mon.frame_pending = true;
            }
            if buffer.attach_to(wl_surface).is_ok() {
                mon.layer.commit();
                mon.needs_redraw = false;
            }
        }
    }

    pub fn draw_monitor(
        &mut self,
        monitor_idx: usize,
        keymap: &Keymap,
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
        let standalone = self.standalone;
        let live_mode = self.live_mode && !standalone;
        let capturing_live = self.capturing_live_frame;
        let cursor_here = self.cursor_monitor == Some(monitor_idx);
        let cursor_pos = self.cursor_pos;
        let show_rgb = self.show_rgb;
        let hovered_toolbar = self.hovered_toolbar;
        let toolbar_mode = self.toolbar_mode();
        let toolbar_state = self.toolbar_state();
        let toolbar_layout = match phase {
            OverlayPhase::Selected {
                monitor_idx: sel_mon,
                rect,
            } if sel_mon == monitor_idx => Some(self.toolbar_layout(monitor_idx, rect)),
            _ => None,
        };

        // Fast transparent path while capturing a live frame or on sibling monitors in Live Mode.
        let is_sibling_in_live = live_mode
            && !matches!(
                phase,
                OverlayPhase::Selected {
                    monitor_idx: sel_mon,
                    ..
                } if sel_mon == monitor_idx
            );
        if capturing_live || is_sibling_in_live {
            let mon = &mut self.monitors[monitor_idx];
            let scale = mon.effective_scale();
            let (phys_w, phys_h) = physical_size(mon.logical_w, mon.logical_h, scale);
            if phys_w == 0 || phys_h == 0 || !mon.ensure_pixmap(phys_w, phys_h) {
                return;
            }
            let Some(pixmap) = mon.pixmap.as_mut() else {
                return;
            };
            pixmap.fill(Color::TRANSPARENT);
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
            return;
        }

        // Pre-prepare cropped base image when annotations need Mosaic/Loupe sampling (frozen mode only).
        let annotation_crop = if live_mode {
            None
        } else {
            match phase {
                OverlayPhase::Selected {
                    monitor_idx: idx,
                    rect,
                }
                | OverlayPhase::Adjusting {
                    monitor_idx: idx,
                    current_rect: rect,
                    ..
                } if idx == monitor_idx
                    && (!self.editor.doc.is_empty()
                        || self.editor.draft.is_some()
                        || self.editor.text_session.is_some()) =>
                {
                    self.ensure_crop_image(idx, rect)
                }
                _ => None,
            }
        };

        let mon = &mut self.monitors[monitor_idx];
        let scale = mon.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(mon.logical_w, mon.logical_h, scale);
        if phys_w == 0 || phys_h == 0 {
            return;
        }

        if live_mode {
            if !mon.ensure_pixmap(phys_w, phys_h) {
                return;
            }
        } else if !mon.ensure_cached_backgrounds(phys_w, phys_h) {
            return;
        }

        let Some(pixmap) = mon.pixmap.as_mut() else {
            return;
        };

        // 1. Background layer.
        if live_mode {
            pixmap.fill(Color::from_rgba8(10, 12, 16, 118));
        } else if standalone {
            pixmap.fill(Color::from_rgba8(12, 14, 18, 192));
        } else if let Some(dimmed) = mon.cache.dimmed_pixmap.as_ref() {
            pixmap.data_mut().copy_from_slice(dimmed.data());
        }

        // 2. Active selection / standalone image card.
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
            let rx = rect.x as f32;
            let ry = rect.y as f32;
            let rw = rect.w as f32;
            let rh = rect.h as f32;

            if live_mode {
                // Punch a 100% transparent live hole so underlying video/apps run unobstructed.
                if let Some(hole) = Rect::from_xywh(rx, ry, rw, rh) {
                    let mut clear_paint = Paint {
                        blend_mode: BlendMode::Source,
                        anti_alias: false,
                        ..Paint::default()
                    };
                    clear_paint.set_color(Color::TRANSPARENT);
                    pixmap.fill_rect(
                        hole,
                        &clear_paint,
                        Transform::from_scale(scale_f, scale_f),
                        None,
                    );
                }
            } else if standalone {
                theme::draw_soft_shadow(pixmap, rx, ry, rw, rh, 8.0, scale_f);
                theme::blit_rgba_scaled_rounded(
                    pixmap,
                    &mon.image.pixels,
                    mon.image.width,
                    mon.image.height,
                    (rx * scale_f).round() as i32,
                    (ry * scale_f).round() as i32,
                    (rw * scale_f).round().max(1.0) as u32,
                    (rh * scale_f).round().max(1.0) as u32,
                    8.0 * scale_f,
                    1.0,
                    false,
                    false,
                );
            } else if let Some(base) = mon.cache.base_pixmap.as_ref() {
                copy_rect_from_base(pixmap, base, rect, mon.logical_w, mon.logical_h);
            }

            // 2b. Render non-destructive vector annotations + live draft + Fcitx5 text box.
            if !is_hover_snap {
                if live_mode && !self.editor.doc.is_empty() {
                    let vp = PreviewViewport {
                        dst_x: rx,
                        dst_y: ry,
                        base_logical_w: rw,
                        base_logical_h: rh,
                        zoom: 1.0,
                        scale: scale_f,
                        flip_h: false,
                    };
                    let _ = self
                        .editor
                        .render_on_pixmap_opt_base(pixmap, None, &vp, false, text);
                } else if let Some(crop_img) = annotation_crop.as_ref() {
                    let vp = PreviewViewport {
                        dst_x: rx,
                        dst_y: ry,
                        base_logical_w: rw,
                        base_logical_h: rh,
                        zoom: 1.0,
                        scale: scale_f,
                        flip_h: false,
                    };
                    let _ = self
                        .editor
                        .render_on_pixmap(pixmap, crop_img, &vp, true, text);
                }
            }

            if is_hover_snap {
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
            } else if live_mode {
                theme::draw_selection_border_only(pixmap, rx, ry, rw, rh, scale_f);
            } else if standalone {
                if let Some(border) = theme::rounded_rect_path(rx, ry, rw, rh, 8.0) {
                    let mut bp = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    bp.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 210);
                    let st = Stroke {
                        width: 1.5,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &border,
                        &bp,
                        &st,
                        Transform::from_scale(scale_f, scale_f),
                        None,
                    );
                }
            } else {
                theme::draw_selection_chrome(pixmap, rx, ry, rw, rh, scale_f);
            }

            // Dimension pill above top-left corner of the selection (clean centered label).
            let (phys_sel_w, phys_sel_h) = if standalone {
                (mon.image.width, mon.image.height)
            } else {
                let w = ((rect.w as f64) * (mon.image.width as f64) / (mon.logical_w as f64))
                    .round()
                    .max(1.0) as u32;
                let h = ((rect.h as f64) * (mon.image.height as f64) / (mon.logical_h as f64))
                    .round()
                    .max(1.0) as u32;
                (w, h)
            };
            let dim_label = format!("{phys_sel_w} × {phys_sel_h} px");
            let (tw, _) = text.measure_label(&dim_label, 11.5, true);
            let pad_x = 10.0_f32;
            let pill_w = (tw + pad_x * 2.0).max(84.0);
            let pill_h = 24.0;
            let pill_x = rx.clamp(6.0, (mon.logical_w as f32 - pill_w - 6.0).max(6.0));
            let pill_y = if ry >= pill_h + 10.0 {
                ry - pill_h - 8.0
            } else {
                (ry + 8.0).min((mon.logical_h as f32 - pill_h - 6.0).max(6.0))
            };
            theme::draw_capsule(pixmap, pill_x, pill_y, pill_w, pill_h, 12.0, true, scale_f);
            text.draw_label_centered(
                pixmap,
                &dim_label,
                pill_x + pad_x,
                pill_y,
                pill_w - pad_x * 2.0,
                pill_h,
                11.5,
                true,
                TEXT_PRIMARY,
                scale_f,
            );
        }

        // 3. Shared dual-capsule annotation & action toolbar in Selected state + hover tooltip.
        let cursor_on_toolbar = toolbar_layout
            .as_ref()
            .is_some_and(|l| l.contains_any_capsule(cursor_pos.0, cursor_pos.1));
        if let Some(toolbar) = toolbar_layout.as_ref() {
            if let Some(search_caret) =
                toolbar.draw(pixmap, &toolbar_state, hovered_toolbar, text, scale_f)
            {
                self.editor.font_picker.last_caret_rect = Some(search_caret);
            }
            toolbar.draw_hover_tooltip(
                pixmap,
                hovered_toolbar,
                toolbar_mode,
                keymap,
                mon.logical_w as f32,
                mon.logical_h as f32,
                text,
                scale_f,
            );
        }

        // 4. 8x physical-pixel magnifier card near cursor (shown during pre-selection or Eyedropper mode).
        let eyedropper_active = self.editor.eyedropper_active;
        let show_magnifier = !live_mode
            && cursor_here
            && !cursor_on_toolbar
            && hovered_toolbar.is_none()
            && !self.editor.is_text_editing()
            && (eyedropper_active || (!standalone && self.editor.active_tool.is_none()));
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
            let (sample_px, sample_py) = if standalone {
                if let OverlayPhase::Selected { rect, .. } = phase {
                    sample_physical_coords(
                        mon.image.width,
                        mon.image.height,
                        rect.w.max(1),
                        rect.h.max(1),
                        cursor_pos.0 - rect.x as f64,
                        cursor_pos.1 - rect.y as f64,
                    )
                } else {
                    (0, 0)
                }
            } else {
                sample_physical_coords(
                    mon.image.width,
                    mon.image.height,
                    mon.logical_w,
                    mon.logical_h,
                    cursor_pos.0,
                    cursor_pos.1,
                )
            };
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

/// Map a selection resize/move handle to its exact Wayland [`Shape`].
pub fn handle_cursor_shape(handle: SelectionHandle, dragging: bool) -> Shape {
    match handle {
        SelectionHandle::TopLeft | SelectionHandle::BottomRight => Shape::NwseResize,
        SelectionHandle::TopRight | SelectionHandle::BottomLeft => Shape::NeswResize,
        SelectionHandle::Top | SelectionHandle::Bottom => Shape::NsResize,
        SelectionHandle::Left | SelectionHandle::Right => Shape::EwResize,
        SelectionHandle::Move => {
            if dragging {
                Shape::Grabbing
            } else {
                Shape::Move
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_handle_cursor_shapes_map_all_directions() {
        assert_eq!(
            handle_cursor_shape(SelectionHandle::TopLeft, false),
            Shape::NwseResize
        );
        assert_eq!(
            handle_cursor_shape(SelectionHandle::BottomRight, true),
            Shape::NwseResize
        );
        assert_eq!(
            handle_cursor_shape(SelectionHandle::TopRight, false),
            Shape::NeswResize
        );
        assert_eq!(
            handle_cursor_shape(SelectionHandle::BottomLeft, true),
            Shape::NeswResize
        );
        assert_eq!(
            handle_cursor_shape(SelectionHandle::Top, false),
            Shape::NsResize
        );
        assert_eq!(
            handle_cursor_shape(SelectionHandle::Bottom, true),
            Shape::NsResize
        );
        assert_eq!(
            handle_cursor_shape(SelectionHandle::Left, false),
            Shape::EwResize
        );
        assert_eq!(
            handle_cursor_shape(SelectionHandle::Right, true),
            Shape::EwResize
        );
        assert_eq!(
            handle_cursor_shape(SelectionHandle::Move, false),
            Shape::Move
        );
        assert_eq!(
            handle_cursor_shape(SelectionHandle::Move, true),
            Shape::Grabbing
        );
    }

    #[test]
    fn toolbar_drag_controller_drags_clamps_double_click_resets_and_auto_resets() {
        let mut ctrl = ToolbarDragController::default();
        let t0 = Instant::now();

        // First press starts a drag without resetting.
        assert!(!ctrl.on_grip_press_at((100.0, 200.0), t0));
        assert!(ctrl.is_dragging());

        // Dragging updates offset and applies clamping.
        assert!(ctrl.on_motion((140.0, 170.0), |(x, y)| (
            x.clamp(-50.0, 50.0),
            y.clamp(-50.0, 50.0)
        )));
        assert_eq!(ctrl.offset, (40.0, -30.0));
        assert!(ctrl.on_release());
        assert!(!ctrl.is_dragging());

        // Double-click within 400ms and 8px resets offset cleanly to (0.0, 0.0).
        let t1 = t0 + Duration::from_millis(500);
        assert!(!ctrl.on_grip_press_at((140.0, 170.0), t1));
        assert!(ctrl.on_release());
        let t2 = t1 + Duration::from_millis(180);
        assert!(ctrl.on_grip_press_at((143.0, 172.0), t2));
        assert_eq!(ctrl.offset, (0.0, 0.0));
        assert!(!ctrl.is_dragging());

        // Dragging again then explicit reset (selection adjust) clears offset.
        assert!(!ctrl.on_grip_press_at((50.0, 50.0), t2 + Duration::from_millis(600)));
        assert!(ctrl.on_motion((75.0, 90.0), |o| o));
        assert_eq!(ctrl.offset, (25.0, 40.0));
        ctrl.reset();
        assert_eq!(ctrl.offset, (0.0, 0.0));
        assert!(!ctrl.is_dragging());
    }

    #[test]
    fn monitor_image_cache_invalidate_clears_base_and_dimmed_pixmaps() {
        let mut cache = MonitorImageCache::new();
        cache.base_pixmap = Pixmap::new(16, 16);
        cache.dimmed_pixmap = Pixmap::new(16, 16);
        assert!(cache.base_pixmap.is_some());
        assert!(cache.dimmed_pixmap.is_some());

        cache.invalidate();
        assert!(cache.base_pixmap.is_none());
        assert!(cache.dimmed_pixmap.is_none());
    }

    #[test]
    fn live_mode_scrim_clears_selection_hole_to_exact_zero_alpha() {
        let mut pixmap = Pixmap::new(100, 80).unwrap();
        pixmap.fill(Color::from_rgba8(10, 12, 16, 118));
        let hole = Rect::from_xywh(20.0, 15.0, 40.0, 30.0).unwrap();
        let mut clear_paint = Paint {
            blend_mode: BlendMode::Source,
            anti_alias: false,
            ..Paint::default()
        };
        clear_paint.set_color(Color::TRANSPARENT);
        pixmap.fill_rect(hole, &clear_paint, Transform::identity(), None);

        let outside = pixmap.pixel(5, 5).unwrap();
        assert_eq!(outside.alpha(), 118);
        let inside = pixmap.pixel(35, 25).unwrap();
        assert_eq!(inside.alpha(), 0);
        assert_eq!(inside.red(), 0);
        assert_eq!(inside.green(), 0);
        assert_eq!(inside.blue(), 0);
    }
}
