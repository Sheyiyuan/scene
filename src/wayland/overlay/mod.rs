//! Full-screen frozen region/window capture overlay (`Layer::Top` with `exclusive_zone(-1)` per display,
//! keeping Fcitx5 / Wayland IME candidate popups above the canvas)
//! and standalone single-image annotation window (`scene annotate`).

mod deck_control;
mod pointer;
mod render;
mod state;
#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::time::Instant;

use skypath_core::{DisplayInfo, ScreenRect};
use smithay_client_toolkit::{
    compositor::CompositorState,
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface},
    },
    shm::{Shm, slot::SlotPool},
};
use tiny_skia::{Paint, Pixmap, Rect, Transform};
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
    action::Action,
    annotate::{AnnotationDoc, AnnotationStyle, AnnotationTool},
    config::RecordConfig,
    geometry::{RectI, SelectionHandle},
    image_io::RgbaImage,
    protocol::CaptureDelivery,
    record::RecordOptions,
    theme::{self, DIM_OVERLAY},
    vision::QrHit,
};

use super::{
    DaemonState, ScaleTarget,
    editor::CanvasEditor,
    toolbar::{DeckMode, DelayPopoverState, RecordPopoverState, ToolbarAnimState, ToolbarHit},
    vision::{QrPillHit, TransientStatus},
};

pub(crate) use state::ToolbarDragController;
pub use state::handle_cursor_shape;

const HANDLE_HIT_RADIUS: f64 = 9.0;

/// Maximum per-axis physical pixel rounding difference still eligible for crisp 1:1 pixel copy
/// (avoids bilinear blurring of the entire frozen screen at fractional scales like `1.3x`).
const EXACT_COPY_TOLERANCE_PX: u32 = 2;

/// Convert a straight-alpha [`RgbaImage`] into a premultiplied `tiny-skia` [`Pixmap`] of size
/// `(target_w, target_h)`.
///
/// - When `|image.width - target_w| <= 2` and `|image.height - target_h| <= 2`, performs an exact
///   1:1 physical pixel copy: excess 1–2px at the right/bottom edge are cropped, and missing 1–2px
///   are clamp-edge-extended from the last valid source column/row (zero bilinear blur, zero black
///   edge fringe).
/// - Otherwise falls back to smooth bilinear scaling via [`theme::blit_rgba_scaled`].
pub fn blit_rgba_to_pixmap_1to1_or_scaled(
    image: &RgbaImage,
    target_w: u32,
    target_h: u32,
) -> Option<Pixmap> {
    if target_w == 0 || target_h == 0 || image.width == 0 || image.height == 0 {
        return None;
    }
    let expected_len = (image.width as usize)
        .checked_mul(image.height as usize)
        .and_then(|n| n.checked_mul(4))?;
    if image.pixels.len() < expected_len {
        return None;
    }

    let mut base = Pixmap::new(target_w, target_h)?;
    if image.width.abs_diff(target_w) <= EXACT_COPY_TOLERANCE_PX
        && image.height.abs_diff(target_h) <= EXACT_COPY_TOLERANCE_PX
    {
        let src_w = image.width as usize;
        let src_h = image.height as usize;
        let dst_w = target_w as usize;
        let dst_h = target_h as usize;
        let copy_w = src_w.min(dst_w);
        let copy_h = src_h.min(dst_h);
        let src = &image.pixels;
        let dst = base.data_mut();

        for y in 0..copy_h {
            let src_row_off = y * src_w * 4;
            let dst_row_off = y * dst_w * 4;
            let (src_chunks, _) = src[src_row_off..src_row_off + copy_w * 4].as_chunks::<4>();
            let (dst_chunks, _) = dst[dst_row_off..dst_row_off + copy_w * 4].as_chunks_mut::<4>();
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

            if dst_w > copy_w {
                let last_off = dst_row_off + (copy_w - 1) * 4;
                let last_px = [
                    dst[last_off],
                    dst[last_off + 1],
                    dst[last_off + 2],
                    dst[last_off + 3],
                ];
                let (pad_chunks, _) =
                    dst[dst_row_off + copy_w * 4..dst_row_off + dst_w * 4].as_chunks_mut::<4>();
                for d in pad_chunks {
                    *d = last_px;
                }
            }
        }

        if dst_h > copy_h {
            let row_bytes = dst_w * 4;
            let last_src_row_off = (copy_h - 1) * row_bytes;
            for y in copy_h..dst_h {
                let (prev, cur) = dst.split_at_mut(y * row_bytes);
                cur[..row_bytes]
                    .copy_from_slice(&prev[last_src_row_off..last_src_row_off + row_bytes]);
            }
        }
    } else {
        theme::blit_rgba_scaled(
            &mut base,
            &image.pixels,
            image.width,
            image.height,
            0,
            0,
            target_w,
            target_h,
            1.0,
            false,
            false,
        );
    }

    Some(base)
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

        let Some(base) = blit_rgba_to_pixmap_1to1_or_scaled(&self.image, phys_w, phys_h) else {
            return false;
        };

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
    pub deck_mode: DeckMode,
    pub annotate_open: bool,
    pub photo_annotate_pref: bool,
    last_annotate_tool: AnnotationTool,
    pub delay_popover: DelayPopoverState,
    delay_caret_epoch: Instant,
    pub(crate) delay_last_caret_visible: bool,
    pub record_popover: RecordPopoverState,
    pub record_countdown_remaining: Option<u8>,
    pub scroll_countdown_remaining: Option<u8>,
    record_out_path: Option<PathBuf>,
    record_encoder: Option<String>,
    pub capture_show_cursor: bool,
    pub(super) deck_scroll_accum: (Option<ToolbarHit>, f32),
    pub(super) deck_drag: ToolbarDragController,
    pub(super) toolbar_drag: ToolbarDragController,
    pub(crate) toolbar_anim: ToolbarAnimState,
    pub auto_detect_qr: bool,
    pub qr_hits: Vec<QrHit>,
    pub active_qr_idx: usize,
    pub hovered_qr_idx: Option<usize>,
    pub hovered_qr_pill: Option<QrPillHit>,
    pub(crate) qr_scroll_accum: f32,
    pub active_ocr_job: Option<u64>,
    pub ocr_trigger_serial: Option<u32>,
    pub ocr_status: Option<TransientStatus>,
    pub(crate) cached_crop: Option<(usize, RectI, RgbaImage)>,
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
    /// User toggled the shared Cursor button while in Photo mode -> live recapture with new cursor flag.
    TogglePhotoCursor,
    /// User triggered Option-A delayed recapture in Photo mode (`N` seconds).
    ScheduleDelayRecapture(u8),
    /// User started a `N`-second pre-record countdown in Record mode.
    StartRecordCountdown(u8),
    /// User cancelled an active pre-record countdown.
    CancelRecordCountdown,
    /// User clicked `开始` in Scroll mode (with 0s delay).
    StartScroll,
    /// User started a `N`-second pre-scroll countdown in Scroll mode.
    StartScrollCountdown(u8),
    /// User cancelled an active pre-scroll countdown.
    CancelScrollCountdown,
    /// User toggled cursor inclusion in Scroll mode; sync daemon & tray without recapturing.
    SyncCaptureCursor(bool),
    /// User clicked a segment on the floating auto-QR action pill.
    QrPillClick(QrPillHit),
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
        auto_detect_qr: bool,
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
        let (deck_mode, record_popover, record_out_path, record_encoder) = match &delivery {
            CaptureDelivery::Record(opts) => (
                DeckMode::Record,
                RecordPopoverState::from_options(opts, false),
                opts.out_path.clone(),
                opts.encoder
                    .clone()
                    .or_else(|| record_config.encoder_str().map(str::to_owned)),
            ),
            CaptureDelivery::Scroll => (
                DeckMode::Scroll,
                RecordPopoverState::from_config(record_config),
                None,
                record_config.encoder_str().map(str::to_owned),
            ),
            _ => (
                DeckMode::Photo,
                RecordPopoverState::from_config(record_config),
                None,
                record_config.encoder_str().map(str::to_owned),
            ),
        };
        let now = Instant::now();
        let annotate_open = deck_mode == DeckMode::Photo;
        let mut ov = Self {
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
            deck_mode,
            annotate_open,
            photo_annotate_pref: true,
            last_annotate_tool: AnnotationTool::Rect,
            delay_popover: DelayPopoverState::default(),
            delay_caret_epoch: now,
            delay_last_caret_visible: true,
            record_popover,
            record_countdown_remaining: None,
            scroll_countdown_remaining: None,
            record_out_path,
            record_encoder,
            capture_show_cursor,
            deck_scroll_accum: (None, 0.0),
            deck_drag: ToolbarDragController::default(),
            toolbar_drag: ToolbarDragController::default(),
            toolbar_anim: ToolbarAnimState::new(annotate_open, now),
            auto_detect_qr,
            qr_hits: Vec::new(),
            active_qr_idx: 0,
            hovered_qr_idx: None,
            hovered_qr_pill: None,
            qr_scroll_accum: 0.0,
            active_ocr_job: None,
            ocr_trigger_serial: None,
            ocr_status: None,
            cached_crop: None,
            last_click: None,
        };
        if ov.delivery == CaptureDelivery::Interactive {
            ov.refresh_auto_qr();
        }
        ov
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
        let now = Instant::now();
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
            deck_mode: DeckMode::Photo,
            annotate_open: true,
            photo_annotate_pref: true,
            last_annotate_tool: AnnotationTool::Arrow,
            delay_popover: DelayPopoverState::default(),
            delay_caret_epoch: now,
            delay_last_caret_visible: true,
            record_popover: RecordPopoverState::default(),
            record_countdown_remaining: None,
            scroll_countdown_remaining: None,
            record_out_path: None,
            record_encoder: None,
            capture_show_cursor: false,
            deck_scroll_accum: (None, 0.0),
            deck_drag: ToolbarDragController::default(),
            toolbar_drag: ToolbarDragController::default(),
            toolbar_anim: ToolbarAnimState::new(true, now),
            auto_detect_qr: false,
            qr_hits: Vec::new(),
            active_qr_idx: 0,
            hovered_qr_idx: None,
            hovered_qr_pill: None,
            qr_scroll_accum: 0.0,
            active_ocr_job: None,
            ocr_trigger_serial: None,
            ocr_status: None,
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

    /// Return `true` strictly while any toolbar palette or popover animation is actively in flight.
    pub fn has_active_animations(&self, now: Instant) -> bool {
        matches!(self.phase, OverlayPhase::Selected { .. })
            && self.toolbar_anim.has_active_animations(now)
    }
}
