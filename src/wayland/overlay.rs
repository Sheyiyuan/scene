//! Full-screen frozen region/window capture overlay (`Layer::Top` with `exclusive_zone(-1)` per display,
//! keeping Fcitx5 / Wayland IME candidate popups above the canvas)
//! and standalone single-image annotation window (`scene annotate`).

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
    geometry::{
        RectI, SelectionHandle, apply_selection_handle, hit_test_selection, normalize_rect,
        nudge_selection, physical_size, place_magnifier, snap_window_at,
    },
    image_io::{RgbaImage, logical_rect_to_physical_bounds, splice_logical_rect_into_image},
    protocol::CaptureDelivery,
    text::TextEngine,
    theme::{self, ACCENT_LIME, DIM_OVERLAY, MAGNIFIER_CARD_H, MAGNIFIER_CARD_W, TEXT_PRIMARY},
};

use super::{
    DaemonState, ScaleTarget,
    editor::{CanvasEditor, EditorPointerEvent},
    toolbar::{
        ToolbarAction, ToolbarHit, ToolbarLayout, ToolbarMode, ToolbarState,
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

/// Overlay chrome elements that overlap the Live Mode selection interior and must be
/// temporarily omitted before PipeWire captures a clean frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LiveCleanMask {
    pub hide_border: bool,
    pub hide_dim_pill: bool,
    pub hide_toolbar: bool,
    pub hide_annotations: bool,
}

impl LiveCleanMask {
    /// Returns `true` when at least one element overlaps the live selection interior and
    /// requires a scrim-steady clean compositor pass before capturing.
    pub fn needs_hide(&self) -> bool {
        self.hide_border || self.hide_dim_pill || self.hide_toolbar || self.hide_annotations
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

    /// Update only the physical pixels covered by logical `rect` in `base_pixmap` and
    /// `dimmed_pixmap` in-place when both cached pixmaps match `image`'s dimensions,
    /// avoiding a full-screen reallocation/re-dim pass on high-DPI displays.
    ///
    /// Falls back to [`Self::invalidate`] if either pixmap is missing or has different size.
    fn update_subrect_from_rgba(
        &mut self,
        image: &RgbaImage,
        logical_w: u32,
        logical_h: u32,
        rect: RectI,
    ) {
        let (Some(base), Some(dimmed)) = (self.base_pixmap.as_mut(), self.dimmed_pixmap.as_mut())
        else {
            self.invalidate();
            return;
        };
        if base.width() != image.width
            || base.height() != image.height
            || dimmed.width() != image.width
            || dimmed.height() != image.height
        {
            self.invalidate();
            return;
        }
        let Some((x0, y0, x1, y1)) =
            logical_rect_to_physical_bounds(image.width, image.height, logical_w, logical_h, rect)
        else {
            return;
        };

        let stride = image.width as usize * 4;
        let x_off = x0 as usize * 4;
        let row_bytes = (x1 - x0) as usize * 4;
        let src = &image.pixels;
        let base_data = base.data_mut();
        let dimmed_data = dimmed.data_mut();

        for y in y0 as usize..y1 as usize {
            let start = y * stride + x_off;
            let src_row = &src[start..start + row_bytes];
            let base_row = &mut base_data[start..start + row_bytes];
            let (src_chunks, _) = src_row.as_chunks::<4>();
            let (dst_chunks, _) = base_row.as_chunks_mut::<4>();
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
            dimmed_data[start..start + row_bytes].copy_from_slice(base_row);
        }

        let mut dim_paint = Paint::default();
        dim_paint.set_color_rgba8(DIM_OVERLAY.0, DIM_OVERLAY.1, DIM_OVERLAY.2, DIM_OVERLAY.3);
        if let Some(sub_rect) =
            Rect::from_xywh(x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32)
        {
            dimmed.fill_rect(sub_rect, &dim_paint, Transform::identity(), None);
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
    in_flight_frames: u32,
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
            in_flight_frames: 0,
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

    /// Splice fresh physical pixels for logical `rect` into this monitor's backing image
    /// (leaving exterior pixels untouched so the Live Mode scrim is never baked into the
    /// frozen backdrop) and update or invalidate cached base/dimmed pixmaps.
    pub fn splice_rect_image(&mut self, rect: RectI, fresh: &RgbaImage) {
        let same_dims = self.image.width == fresh.width && self.image.height == fresh.height;
        splice_logical_rect_into_image(
            &mut self.image,
            fresh,
            self.logical_w,
            self.logical_h,
            rect,
        );
        if same_dims {
            self.cache
                .update_subrect_from_rgba(&self.image, self.logical_w, self.logical_h, rect);
        } else {
            self.cache.invalidate();
        }
        self.needs_redraw = true;
    }

    /// Record completion of one `wl_surface.frame` callback for this monitor.
    pub fn on_frame_callback(&mut self) {
        self.in_flight_frames = self.in_flight_frames.saturating_sub(1);
        self.frame_pending = self.in_flight_frames > 0;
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
    toolbar_drag_ctrl: ToolbarDragController,
    cached_crop: Option<(usize, RectI, RgbaImage)>,
    last_click: Option<(Instant, usize, f64, f64)>,
}

/// Event emitted by [`CaptureOverlay`] pointer handling to be dispatched by [`DaemonState`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
}

impl CaptureOverlay {
    pub fn new(
        session_id: u64,
        delivery: CaptureDelivery,
        monitors: Vec<OverlayMonitor>,
        windows: Vec<ScreenRect>,
        initial_selection: Option<(usize, RectI)>,
        initial_style: AnnotationStyle,
        initial_recent_fonts: Vec<String>,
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

    /// Splice fresh physical pixels for logical `rect` into `monitor_idx`'s backing image
    /// and invalidate the cropped cache.
    pub fn splice_monitor_rect_image(
        &mut self,
        monitor_idx: usize,
        rect: RectI,
        fresh: &RgbaImage,
    ) {
        if let Some(mon) = self.monitors.get_mut(monitor_idx) {
            mon.splice_rect_image(rect, fresh);
        }
        self.cached_crop = None;
    }

    /// Determine which Live Mode overlay chrome elements overlap `rect` on `sel_mon` and must
    /// be temporarily hidden before PipeWire captures a clean frame.
    ///
    /// When the returned [`LiveCleanMask::needs_hide`] is `false`, `rect`'s interior is already
    /// 100% pure transparent live pixels and can be frozen in 0ms without hiding or waiting.
    pub fn live_rect_needs_clean_pass(
        &self,
        sel_mon: usize,
        rect: RectI,
        keymap: &Keymap,
        text: &mut TextEngine,
    ) -> LiveCleanMask {
        let Some(mon) = self.monitors.get(sel_mon) else {
            return LiveCleanMask::default();
        };
        let dim_label = dim_pill_label(
            self.standalone,
            mon.image.width,
            mon.image.height,
            mon.logical_w,
            mon.logical_h,
            rect,
        );
        let pill_w = measure_dim_pill_width(&dim_label, text);
        let layout = self.toolbar_layout(sel_mon, rect);
        let tooltip_rect = layout.hover_tooltip_rect(
            self.hovered_toolbar,
            self.toolbar_mode(),
            keymap,
            mon.logical_w as f32,
            mon.logical_h as f32,
            Some(rect),
            text,
        );
        compute_live_clean_mask(
            rect,
            mon.logical_w,
            mon.logical_h,
            pill_w,
            layout.primary_rect(),
            tooltip_rect,
            !self.editor.doc.is_empty(),
        )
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

    /// Select an annotation tool via keyboard shortcut; returns `true` if IME should be disabled.
    pub fn select_tool(&mut self, tool: AnnotationTool) -> bool {
        if !matches!(self.phase, OverlayPhase::Selected { .. }) {
            return false;
        }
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
        if self.capturing_live_frame {
            return;
        }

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
        if self.capturing_live_frame {
            return OverlayPointerOutcome::None;
        }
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
                        return OverlayPointerOutcome::ToggleLiveMode;
                    }
                    ToolbarHit::Action(act) => {
                        let _ = self.editor.close_font_picker();
                        let _ = self.editor.commit_text_session();
                        let action = match act {
                            ToolbarAction::LiveToggle => unreachable!(),
                            ToolbarAction::Pin => Action::OverlayPin,
                            ToolbarAction::Save => Action::OverlaySave,
                            ToolbarAction::Copy => Action::OverlayCopy,
                            ToolbarAction::Cancel | ToolbarAction::Done => Action::OverlayCancel,
                        };
                        return OverlayPointerOutcome::TriggerAction(action);
                    }
                    ToolbarHit::Slider(_) | ToolbarHit::PickerSv | ToolbarHit::PickerHue => {
                        if self.editor.begin_toolbar_drag(&layout, hit, pos) {
                            self.update_hover_state(monitor_idx, pos);
                            self.mark_dirty(monitor_idx);
                        }
                        return OverlayPointerOutcome::None;
                    }
                    other => {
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
        if self.capturing_live_frame {
            return OverlayPointerOutcome::None;
        }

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
        if self.live_mode || self.capturing_live_frame {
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

    /// Immediately commit a scrim-steady clean Live Mode buffer for `monitor_idx`, omitting
    /// only the elements flagged in `mask` so `rect`'s interior is 100% transparent while the
    /// outside dark scrim (and non-overlapping toolbar/border/dim-pill) remain rock-steady.
    ///
    /// Bypasses `frame_pending` and always requests a fresh `wl_surface.frame` callback so the
    /// host knows exactly when the compositor has presented this clean buffer.
    pub fn force_draw_live_clean(
        &mut self,
        monitor_idx: usize,
        mask: LiveCleanMask,
        keymap: &Keymap,
        text: &mut TextEngine,
        qh: &QueueHandle<DaemonState>,
    ) -> bool {
        self.draw_monitor_inner(monitor_idx, keymap, text, qh, true, Some(mask), true)
    }

    /// Synchronously draw and commit `monitor_idx`, bypassing `frame_pending` (without requesting
    /// a duplicate `wl_surface.frame` callback if one is already in flight).
    ///
    /// Used immediately after freezing Live Mode so the newly frozen frame appears on the same
    /// turn without waiting for another event-loop tick.
    pub fn draw_monitor_now(
        &mut self,
        monitor_idx: usize,
        keymap: &Keymap,
        text: &mut TextEngine,
        qh: &QueueHandle<DaemonState>,
    ) -> bool {
        self.draw_monitor_inner(monitor_idx, keymap, text, qh, true, None, false)
    }

    pub fn draw_monitor(
        &mut self,
        monitor_idx: usize,
        keymap: &Keymap,
        text: &mut TextEngine,
        qh: &QueueHandle<DaemonState>,
    ) {
        let _ = self.draw_monitor_inner(monitor_idx, keymap, text, qh, false, None, false);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_monitor_inner(
        &mut self,
        monitor_idx: usize,
        keymap: &Keymap,
        text: &mut TextEngine,
        qh: &QueueHandle<DaemonState>,
        bypass_frame_pending: bool,
        clean_mask: Option<LiveCleanMask>,
        force_frame_cb: bool,
    ) -> bool {
        let Some(mon) = self.monitors.get(monitor_idx) else {
            return false;
        };
        if !mon.configured || (!bypass_frame_pending && mon.frame_pending) {
            return false;
        }
        if clean_mask.is_none() && self.capturing_live_frame {
            return false;
        }

        let phase = self.phase;
        let standalone = self.standalone;
        let live_mode = (self.live_mode || clean_mask.is_some()) && !standalone;
        let cursor_here = self.cursor_monitor == Some(monitor_idx);
        let cursor_pos = self.cursor_pos;
        let show_rgb = self.show_rgb;
        let hovered_toolbar = if clean_mask.is_some() {
            None
        } else {
            self.hovered_toolbar
        };
        let toolbar_mode = self.toolbar_mode();
        let toolbar_state = self.toolbar_state();
        let toolbar_layout = match phase {
            OverlayPhase::Selected {
                monitor_idx: sel_mon,
                rect,
            } if sel_mon == monitor_idx => Some(self.toolbar_layout(monitor_idx, rect)),
            _ => None,
        };

        // Fast transparent path on sibling monitors in Live Mode.
        let is_sibling_in_live = live_mode
            && !matches!(
                phase,
                OverlayPhase::Selected {
                    monitor_idx: sel_mon,
                    ..
                } if sel_mon == monitor_idx
            );
        if is_sibling_in_live {
            let mon = &mut self.monitors[monitor_idx];
            let scale = mon.effective_scale();
            let (phys_w, phys_h) = physical_size(mon.logical_w, mon.logical_h, scale);
            if phys_w == 0 || phys_h == 0 || !mon.ensure_pixmap(phys_w, phys_h) {
                return false;
            }
            let Some(pixmap) = mon.pixmap.as_mut() else {
                return false;
            };
            pixmap.fill(Color::TRANSPARENT);
            let stride = (phys_w * 4) as i32;
            let Ok((buffer, canvas)) = mon.pool.create_buffer(
                phys_w as i32,
                phys_h as i32,
                stride,
                wl_shm::Format::Argb8888,
            ) else {
                return false;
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
            if force_frame_cb || !mon.frame_pending {
                wl_surface.frame(qh, wl_surface.clone());
                mon.in_flight_frames = mon.in_flight_frames.saturating_add(1);
                mon.frame_pending = true;
            }
            if buffer.attach_to(wl_surface).is_ok() {
                mon.layer.commit();
                mon.needs_redraw = false;
                return true;
            }
            return false;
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
            return false;
        }

        if live_mode {
            if !mon.ensure_pixmap(phys_w, phys_h) {
                return false;
            }
        } else if !mon.ensure_cached_backgrounds(phys_w, phys_h) {
            return false;
        }

        let Some(pixmap) = mon.pixmap.as_mut() else {
            return false;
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

        if live_mode {
            if let Some((rect, _)) = clear_rect {
                let mask = clean_mask.unwrap_or_default();
                let rx = rect.x as f32;
                let ry = rect.y as f32;
                let rw = rect.w as f32;
                let rh = rect.h as f32;

                let border_outside = live_border_fits_outside(rect, mon.logical_w, mon.logical_h);
                let dim_label = dim_pill_label(
                    false,
                    mon.image.width,
                    mon.image.height,
                    mon.logical_w,
                    mon.logical_h,
                    rect,
                );
                let pill_w = measure_dim_pill_width(&dim_label, text);
                let pill = dim_pill_rect(rect, mon.logical_w, mon.logical_h, pill_w);
                let dim_pill_overlaps = frect_intersects_recti(pill, LIVE_CHROME_OVERLAP_PAD, rect);
                let toolbar_overlaps = toolbar_layout.as_ref().is_some_and(|l| {
                    frect_intersects_recti(l.primary_rect(), LIVE_CHROME_OVERLAP_PAD, rect)
                });
                let tooltip_rect = toolbar_layout.as_ref().and_then(|l| {
                    l.hover_tooltip_rect(
                        hovered_toolbar,
                        toolbar_mode,
                        keymap,
                        mon.logical_w as f32,
                        mon.logical_h as f32,
                        Some(rect),
                        text,
                    )
                });
                let tooltip_overlaps = tooltip_rect
                    .is_some_and(|tr| frect_intersects_recti(tr, LIVE_CHROME_OVERLAP_PAD, rect));

                // Pass A: draw chrome sitting outside `rect` BEFORE punching the transparent hole
                // so capsule drop shadows are crisply clipped at `rect`'s boundary and zero alpha
                // pixels ever leak into the live capture interior.
                if !mask.hide_border && border_outside {
                    theme::draw_selection_border_only(
                        pixmap,
                        rx - 1.5,
                        ry - 1.5,
                        rw + 3.0,
                        rh + 3.0,
                        scale_f,
                    );
                }
                if !mask.hide_dim_pill && !dim_pill_overlaps {
                    draw_dim_pill(pixmap, &dim_label, pill, text, scale_f);
                }
                if !mask.hide_toolbar
                    && !toolbar_overlaps
                    && let Some(toolbar) = toolbar_layout.as_ref()
                {
                    let _ = toolbar.draw(pixmap, &toolbar_state, hovered_toolbar, text, scale_f);
                }
                if !mask.hide_toolbar
                    && hovered_toolbar.is_some()
                    && !tooltip_overlaps
                    && let Some(toolbar) = toolbar_layout.as_ref()
                {
                    toolbar.draw_hover_tooltip_avoiding(
                        pixmap,
                        hovered_toolbar,
                        toolbar_mode,
                        keymap,
                        mon.logical_w as f32,
                        mon.logical_h as f32,
                        Some(rect),
                        text,
                        scale_f,
                    );
                }

                // Pass B: punch exact physical pixels of `rect` to 100% transparent.
                clear_live_hole_physical(pixmap, rect, mon.logical_w, mon.logical_h);

                // Pass C: draw elements overlapping `rect` AFTER punching the hole (omitted when
                // flagged in `clean_mask` during Fast Path B).
                if !mask.hide_annotations && !self.editor.doc.is_empty() {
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
                }
                if !mask.hide_border && !border_outside {
                    theme::draw_selection_border_only(pixmap, rx, ry, rw, rh, scale_f);
                }
                if !mask.hide_dim_pill && dim_pill_overlaps {
                    draw_dim_pill(pixmap, &dim_label, pill, text, scale_f);
                }
                if !mask.hide_toolbar
                    && toolbar_overlaps
                    && let Some(toolbar) = toolbar_layout.as_ref()
                {
                    let _ = toolbar.draw(pixmap, &toolbar_state, hovered_toolbar, text, scale_f);
                }
                if !mask.hide_toolbar
                    && hovered_toolbar.is_some()
                    && tooltip_overlaps
                    && let Some(toolbar) = toolbar_layout.as_ref()
                {
                    toolbar.draw_hover_tooltip_avoiding(
                        pixmap,
                        hovered_toolbar,
                        toolbar_mode,
                        keymap,
                        mon.logical_w as f32,
                        mon.logical_h as f32,
                        Some(rect),
                        text,
                        scale_f,
                    );
                }
            }
        } else {
            if let Some((rect, is_hover_snap)) = clear_rect {
                let rx = rect.x as f32;
                let ry = rect.y as f32;
                let rw = rect.w as f32;
                let rh = rect.h as f32;

                if standalone {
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
                if !is_hover_snap && let Some(crop_img) = annotation_crop.as_ref() {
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
                let dim_label = dim_pill_label(
                    standalone,
                    mon.image.width,
                    mon.image.height,
                    mon.logical_w,
                    mon.logical_h,
                    rect,
                );
                let pill_w = measure_dim_pill_width(&dim_label, text);
                let pill = dim_pill_rect(rect, mon.logical_w, mon.logical_h, pill_w);
                draw_dim_pill(pixmap, &dim_label, pill, text, scale_f);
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
            let show_magnifier = cursor_here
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
                    draw_cursor_crosshair(
                        pixmap,
                        cursor_pos.0 as f32,
                        cursor_pos.1 as f32,
                        scale_f,
                    );
                }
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
            return false;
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
        if force_frame_cb || !mon.frame_pending {
            wl_surface.frame(qh, wl_surface.clone());
            mon.in_flight_frames = mon.in_flight_frames.saturating_add(1);
            mon.frame_pending = true;
        }
        if buffer.attach_to(wl_surface).is_ok() {
            mon.layer.commit();
            mon.needs_redraw = false;
            return true;
        }
        false
    }
}

/// Logical padding around capsule/tooltip bodies when testing overlap with the live selection.
///
/// Capsule drop shadows extending outside their body are cleanly clipped at `rect`'s boundary
/// when non-overlapping chrome is drawn before [`clear_live_hole_physical`], so only a tight
/// 2px anti-aliasing / hairline border margin is needed here.
const LIVE_CHROME_OVERLAP_PAD: f32 = 2.0;

pub(crate) fn live_border_fits_outside(rect: RectI, logical_w: u32, logical_h: u32) -> bool {
    let rx = rect.x as f32;
    let ry = rect.y as f32;
    let rw = rect.w as f32;
    let rh = rect.h as f32;
    rx >= 2.0 && ry >= 2.0 && rx + rw <= logical_w as f32 - 2.0 && ry + rh <= logical_h as f32 - 2.0
}

fn dim_pill_label(
    standalone: bool,
    img_w: u32,
    img_h: u32,
    logical_w: u32,
    logical_h: u32,
    rect: RectI,
) -> String {
    let (phys_sel_w, phys_sel_h) = if standalone {
        (img_w, img_h)
    } else {
        let w = ((rect.w as f64) * (img_w as f64) / (logical_w.max(1) as f64))
            .round()
            .max(1.0) as u32;
        let h = ((rect.h as f64) * (img_h as f64) / (logical_h.max(1) as f64))
            .round()
            .max(1.0) as u32;
        (w, h)
    };
    format!("{phys_sel_w} × {phys_sel_h} px")
}

fn measure_dim_pill_width(dim_label: &str, text: &mut TextEngine) -> f32 {
    let (tw, _) = text.measure_label(dim_label, 11.5, true);
    let pad_x = 10.0_f32;
    (tw + pad_x * 2.0).max(84.0)
}

pub(crate) fn dim_pill_rect(
    rect: RectI,
    logical_w: u32,
    logical_h: u32,
    pill_w: f32,
) -> (f32, f32, f32, f32) {
    let rx = rect.x as f32;
    let ry = rect.y as f32;
    let pill_h = 24.0_f32;
    let pill_x = rx.clamp(6.0, (logical_w as f32 - pill_w - 6.0).max(6.0));
    let pill_y = if ry >= pill_h + 10.0 {
        ry - pill_h - 8.0
    } else {
        (ry + 8.0).min((logical_h as f32 - pill_h - 6.0).max(6.0))
    };
    (pill_x, pill_y, pill_w, pill_h)
}

fn draw_dim_pill(
    pixmap: &mut Pixmap,
    dim_label: &str,
    pill: (f32, f32, f32, f32),
    text: &mut TextEngine,
    scale_f: f32,
) {
    let (pill_x, pill_y, pill_w, pill_h) = pill;
    let pad_x = 10.0_f32;
    theme::draw_capsule(pixmap, pill_x, pill_y, pill_w, pill_h, 12.0, true, scale_f);
    text.draw_label_centered(
        pixmap,
        dim_label,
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

fn frect_intersects_recti(r: (f32, f32, f32, f32), pad: f32, target: RectI) -> bool {
    let (x, y, w, h) = r;
    if w <= 0.0 || h <= 0.0 || target.is_empty() {
        return false;
    }
    let ax0 = x - pad;
    let ay0 = y - pad;
    let ax1 = x + w + pad;
    let ay1 = y + h + pad;
    let bx0 = target.x as f32;
    let by0 = target.y as f32;
    let bx1 = target.right() as f32;
    let by1 = target.bottom() as f32;
    ax0 < bx1 && ax1 > bx0 && ay0 < by1 && ay1 > by0
}

/// Pure, unit-testable computation of [`LiveCleanMask`] for a Live Mode selection.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_live_clean_mask(
    rect: RectI,
    logical_w: u32,
    logical_h: u32,
    dim_pill_w: f32,
    toolbar_primary_rect: (f32, f32, f32, f32),
    tooltip_rect: Option<(f32, f32, f32, f32)>,
    has_annotations: bool,
) -> LiveCleanMask {
    let hide_border = !live_border_fits_outside(rect, logical_w, logical_h);
    let pill = dim_pill_rect(rect, logical_w, logical_h, dim_pill_w);
    let hide_dim_pill = frect_intersects_recti(pill, LIVE_CHROME_OVERLAP_PAD, rect);
    let toolbar_overlaps =
        frect_intersects_recti(toolbar_primary_rect, LIVE_CHROME_OVERLAP_PAD, rect);
    let tooltip_overlaps =
        tooltip_rect.is_some_and(|tr| frect_intersects_recti(tr, LIVE_CHROME_OVERLAP_PAD, rect));
    let hide_toolbar = toolbar_overlaps || tooltip_overlaps;
    LiveCleanMask {
        hide_border,
        hide_dim_pill,
        hide_toolbar,
        hide_annotations: has_annotations,
    }
}

/// Punch the exact physical pixels corresponding to logical `rect` to 100% transparent
/// (`rgba(0, 0, 0, 0)`), matching [`RgbaImage::crop_logical`] and
/// [`splice_logical_rect_into_image`] rounding.
fn clear_live_hole_physical(pixmap: &mut Pixmap, rect: RectI, logical_w: u32, logical_h: u32) {
    let Some((x0, y0, x1, y1)) = logical_rect_to_physical_bounds(
        pixmap.width(),
        pixmap.height(),
        logical_w,
        logical_h,
        rect,
    ) else {
        return;
    };
    if let Some(hole) = Rect::from_xywh(x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32) {
        let mut clear_paint = Paint {
            blend_mode: BlendMode::Source,
            anti_alias: false,
            ..Paint::default()
        };
        clear_paint.set_color(Color::TRANSPARENT);
        pixmap.fill_rect(hole, &clear_paint, Transform::identity(), None);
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

    fn live_toolbar_state() -> ToolbarState {
        let mut st = CanvasEditor::new(true, None).toolbar_state();
        st.live_mode = true;
        st
    }

    #[test]
    fn live_clean_mask_detects_zero_flash_clean_interior_and_overlapping_chrome() {
        let mon_w = 1920;
        let mon_h = 1080;
        let state = live_toolbar_state();
        let keymap = Keymap::default();
        let mut text = TextEngine::new();

        // 1. Clean mid-screen selection: toolbar below, dim pill above, inset >= 2px, no annotations.
        //    Even while hovering the Pause button, tooltip flips below toolbar -> 0ms zero-flash!
        let clean_rect = RectI::new(200, 150, 600, 400);
        let clean_layout = ToolbarLayout::compute_for_overlay_with_offset(
            clean_rect,
            mon_w,
            mon_h,
            ToolbarMode::Overlay,
            &state,
            (0.0, 0.0),
        );
        let pause_tip = clean_layout.hover_tooltip_rect(
            Some(ToolbarHit::Action(ToolbarAction::LiveToggle)),
            ToolbarMode::Overlay,
            &keymap,
            mon_w as f32,
            mon_h as f32,
            Some(clean_rect),
            &mut text,
        );
        let clean_mask = compute_live_clean_mask(
            clean_rect,
            mon_w,
            mon_h,
            104.0,
            clean_layout.primary_rect(),
            pause_tip,
            false,
        );
        assert_eq!(
            clean_mask,
            LiveCleanMask {
                hide_border: false,
                hide_dim_pill: false,
                hide_toolbar: false,
                hide_annotations: false,
            }
        );
        assert!(!clean_mask.needs_hide());

        // 2. Overlapping annotations with toolbar outside -> hide_annotations only, toolbar stays steady!
        let ann_mask = compute_live_clean_mask(
            clean_rect,
            mon_w,
            mon_h,
            104.0,
            clean_layout.primary_rect(),
            pause_tip,
            true,
        );
        assert!(ann_mask.hide_annotations);
        assert!(!ann_mask.hide_toolbar);
        assert!(!ann_mask.hide_dim_pill);
        assert!(!ann_mask.hide_border);
        assert!(ann_mask.needs_hide());

        // 3. Fullscreen selection: border clips edges, dim pill & toolbar sit inside rect.
        let full_rect = RectI::new(0, 0, mon_w, mon_h);
        let full_layout = ToolbarLayout::compute_for_overlay_with_offset(
            full_rect,
            mon_w,
            mon_h,
            ToolbarMode::Overlay,
            &state,
            (0.0, 0.0),
        );
        let full_mask = compute_live_clean_mask(
            full_rect,
            mon_w,
            mon_h,
            116.0,
            full_layout.primary_rect(),
            None,
            false,
        );
        assert!(full_mask.hide_border);
        assert!(full_mask.hide_dim_pill);
        assert!(full_mask.hide_toolbar);
        assert!(!full_mask.hide_annotations);
        assert!(full_mask.needs_hide());

        // 4. Top-edge selection (ry = 10 < 34): dim pill flips inside rect, border still outset,
        //    toolbar stays outside below.
        let top_rect = RectI::new(200, 10, 600, 400);
        let top_layout = ToolbarLayout::compute_for_overlay_with_offset(
            top_rect,
            mon_w,
            mon_h,
            ToolbarMode::Overlay,
            &state,
            (0.0, 0.0),
        );
        let top_mask = compute_live_clean_mask(
            top_rect,
            mon_w,
            mon_h,
            104.0,
            top_layout.primary_rect(),
            None,
            false,
        );
        assert!(!top_mask.hide_border);
        assert!(top_mask.hide_dim_pill);
        assert!(!top_mask.hide_toolbar);
        assert!(top_mask.needs_hide());

        // 5. User-dragged toolbar moved inside rect -> hide_toolbar becomes true.
        let dragged_layout = ToolbarLayout::compute_for_overlay_with_offset(
            clean_rect,
            mon_w,
            mon_h,
            ToolbarMode::Overlay,
            &state,
            (0.0, -120.0),
        );
        let dragged_mask = compute_live_clean_mask(
            clean_rect,
            mon_w,
            mon_h,
            104.0,
            dragged_layout.primary_rect(),
            None,
            false,
        );
        assert!(dragged_mask.hide_toolbar);
        assert!(dragged_mask.needs_hide());
    }

    #[test]
    fn live_mode_outset_border_and_hole_punch_keep_selection_pixels_100_percent_transparent() {
        let mon_w = 800u32;
        let mon_h = 600u32;
        let rect = RectI::new(150, 120, 400, 260);
        let mut pixmap = Pixmap::new(mon_w, mon_h).unwrap();
        let mut text = TextEngine::new();
        let keymap = Keymap::default();
        let state = live_toolbar_state();
        let layout = ToolbarLayout::compute_for_overlay_with_offset(
            rect,
            mon_w,
            mon_h,
            ToolbarMode::Overlay,
            &state,
            (0.0, 0.0),
        );

        pixmap.fill(Color::from_rgba8(10, 12, 16, 118));
        assert!(live_border_fits_outside(rect, mon_w, mon_h));
        theme::draw_selection_border_only(
            &mut pixmap,
            rect.x as f32 - 1.5,
            rect.y as f32 - 1.5,
            rect.w as f32 + 3.0,
            rect.h as f32 + 3.0,
            1.0,
        );
        let pill = dim_pill_rect(rect, mon_w, mon_h, 100.0);
        draw_dim_pill(&mut pixmap, "400 × 260 px", pill, &mut text, 1.0);
        let _ = layout.draw(
            &mut pixmap,
            &state,
            Some(ToolbarHit::Action(ToolbarAction::LiveToggle)),
            &mut text,
            1.0,
        );
        layout.draw_hover_tooltip_avoiding(
            &mut pixmap,
            Some(ToolbarHit::Action(ToolbarAction::LiveToggle)),
            ToolbarMode::Overlay,
            &keymap,
            mon_w as f32,
            mon_h as f32,
            Some(rect),
            &mut text,
            1.0,
        );
        clear_live_hole_physical(&mut pixmap, rect, mon_w, mon_h);

        // Every single pixel inside `rect` must be 100% transparent (zero shadow/border/tooltip bleed).
        for y in rect.y as u32..rect.bottom() as u32 {
            for x in rect.x as u32..rect.right() as u32 {
                let px = pixmap.pixel(x, y).unwrap();
                assert_eq!(px.alpha(), 0, "leaked alpha {} at ({x}, {y})", px.alpha());
            }
        }
        // Outside scrim and outset border remain visible.
        assert_eq!(pixmap.pixel(10, 10).unwrap().alpha(), 118);
        let border_px = pixmap.pixel(rect.x as u32 - 2, rect.y as u32 + 20).unwrap();
        assert!(
            border_px.green() > 150,
            "outset lime border should sit outside rect"
        );
    }

    #[test]
    fn monitor_image_cache_subrect_update_matches_fresh_pixels_without_touching_exterior() {
        let mut cache = MonitorImageCache::new();
        let w = 8u32;
        let h = 6u32;
        let mut base = Pixmap::new(w, h).unwrap();
        let mut dimmed = Pixmap::new(w, h).unwrap();
        base.fill(Color::from_rgba8(20, 40, 60, 255));
        dimmed.fill(Color::from_rgba8(20, 40, 60, 255));
        let mut dim_paint = Paint::default();
        dim_paint.set_color_rgba8(DIM_OVERLAY.0, DIM_OVERLAY.1, DIM_OVERLAY.2, DIM_OVERLAY.3);
        dimmed.fill_rect(
            Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap(),
            &dim_paint,
            Transform::identity(),
            None,
        );
        cache.base_pixmap = Some(base);
        cache.dimmed_pixmap = Some(dimmed);

        let mut img_pixels = vec![0u8; (w * h * 4) as usize];
        for px in img_pixels.as_chunks_mut::<4>().0 {
            *px = [200, 100, 50, 255];
        }
        let img = RgbaImage::new(w, h, img_pixels).unwrap();

        // Update only logical (1, 1, 2, 1) -> physical x in [2, 6), y in [2, 4) over logical 4x3.
        cache.update_subrect_from_rgba(&img, 4, 3, RectI::new(1, 1, 2, 1));
        let base_ref = cache.base_pixmap.as_ref().unwrap();
        let dimmed_ref = cache.dimmed_pixmap.as_ref().unwrap();

        // Inside subrect updated to [200, 100, 50, 255] in base and dimmed version in dimmed.
        let inside_base = base_ref.pixel(3, 2).unwrap();
        assert_eq!(
            (inside_base.red(), inside_base.green(), inside_base.blue()),
            (200, 100, 50)
        );
        let inside_dim = dimmed_ref.pixel(3, 2).unwrap();
        assert!(inside_dim.red() < 200 && inside_dim.red() > 80);

        // Exterior pixel stays at original [20, 40, 60, 255].
        let outside_base = base_ref.pixel(0, 0).unwrap();
        assert_eq!(
            (
                outside_base.red(),
                outside_base.green(),
                outside_base.blue()
            ),
            (20, 40, 60)
        );
    }
}
