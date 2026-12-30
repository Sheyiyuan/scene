//! [`PinWindow`] lifecycle, transform controls, coordinate mapping, and pointer interaction.

use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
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
    annotate::{self, AnnotationDoc, AnnotationStyle, AnnotationTool, LoupePart},
    geometry::PinTransform,
    image_io::RgbaImage,
    protocol::PinSummary,
    text::TextEngine,
    wayland::{
        DaemonState, ScaleTarget,
        editor::CanvasEditor,
        vision::{PinOcrOverlay, TransientStatus},
    },
};

use super::PIN_SHADOW_PAD;

pub(super) const CLOSE_BADGE_OFFSET: f64 = 14.0;
const CLOSE_BADGE_RADIUS: f64 = 10.5;
const DOUBLE_CLICK_MAX_MS: u64 = 300;
const DOUBLE_CLICK_MAX_DIST: f64 = 6.0;

/// Live Wayland surface state attached to a visible [`PinWindow`].
pub struct PinSurface {
    pub layer: LayerSurface,
    pub viewport: Option<WpViewport>,
    pub fractional_scale_obj: Option<WpFractionalScaleV1>,
    pub pool: SlotPool,
    pub pixmap: Option<Pixmap>,
    pub integer_scale: i32,
    pub fractional_scale: Option<f64>,
    pub configured: bool,
    pub needs_redraw: bool,
    pub frame_pending: bool,
}

impl PinSurface {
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
}

/// Independent always-on-top pinned image window with non-destructive vector annotations.
pub struct PinWindow {
    pub id: u64,
    pub label: String,
    pub image: RgbaImage,
    pub transform: PinTransform,
    pub output: Option<wl_output::WlOutput>,
    pub visible: bool,
    pub surface: Option<PinSurface>,

    pub editor: CanvasEditor,
    pub annotating: bool,

    pub ocr_overlay: Option<PinOcrOverlay>,
    pub active_ocr_job: Option<u64>,
    pub ocr_trigger_serial: Option<u32>,
    pub ocr_job_flipped_h: bool,
    pub vision_status: Option<TransientStatus>,

    pub hovered: bool,
    pub close_hovered: bool,
    pub dragging: bool,
    pub pending_drag_dx: f64,
    pub pending_drag_dy: f64,
    pub drag_moved_since_draw: bool,
    pub fallback_grab_local: Option<(f64, f64)>,
    pub fallback_sync_pending: bool,
    pub latest_pointer_pos: (f64, f64),
    last_left_click: Option<(Instant, (f64, f64))>,
}

impl PinWindow {
    #[allow(clippy::too_many_arguments)]
    fn from_parts(
        id: u64,
        label: String,
        image: RgbaImage,
        initial_doc: AnnotationDoc,
        initial_style: AnnotationStyle,
        initial_recent_fonts: Vec<String>,
        margin_x: f64,
        margin_y: f64,
        base_w: u32,
        base_h: u32,
        initial_zoom: f32,
        output: Option<wl_output::WlOutput>,
    ) -> Self {
        let mut transform = PinTransform::new(margin_x, margin_y, base_w, base_h, PIN_SHADOW_PAD);
        transform.set_zoom(initial_zoom);

        Self {
            id,
            label,
            image,
            transform,
            output,
            visible: true,
            surface: None,
            editor: CanvasEditor::with_doc_style_and_recent(
                initial_doc,
                false,
                Some(AnnotationTool::Arrow),
                initial_style,
                initial_recent_fonts,
            ),
            annotating: false,
            ocr_overlay: None,
            active_ocr_job: None,
            ocr_trigger_serial: None,
            ocr_job_flipped_h: false,
            vision_status: None,
            hovered: false,
            close_hovered: false,
            dragging: false,
            pending_drag_dx: 0.0,
            pending_drag_dy: 0.0,
            drag_moved_since_draw: false,
            fallback_grab_local: None,
            fallback_sync_pending: false,
            latest_pointer_pos: (0.0, 0.0),
            last_left_click: None,
        }
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new_headless(
        id: u64,
        label: String,
        image: RgbaImage,
        initial_doc: AnnotationDoc,
        margin_x: f64,
        margin_y: f64,
        base_w: u32,
        base_h: u32,
        initial_zoom: f32,
    ) -> Self {
        Self::from_parts(
            id,
            label,
            image,
            initial_doc,
            AnnotationStyle::default(),
            Vec::new(),
            margin_x,
            margin_y,
            base_w,
            base_h,
            initial_zoom,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: u64,
        label: String,
        image: RgbaImage,
        initial_doc: AnnotationDoc,
        initial_style: AnnotationStyle,
        initial_recent_fonts: Vec<String>,
        margin_x: f64,
        margin_y: f64,
        base_w: u32,
        base_h: u32,
        initial_zoom: f32,
        output: Option<wl_output::WlOutput>,
        initial_scale: Option<f64>,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<DaemonState>,
    ) -> Result<Self, String> {
        let mut pin = Self::from_parts(
            id,
            label,
            image,
            initial_doc,
            initial_style,
            initial_recent_fonts,
            margin_x,
            margin_y,
            base_w,
            base_h,
            initial_zoom,
            output,
        );
        pin.create_surface(
            initial_scale,
            compositor,
            layer_shell,
            shm,
            viewporter,
            fractional_scale_mgr,
            qh,
        )?;
        Ok(pin)
    }

    /// Create (or recreate on a new `wl_output` / after un-hiding) the Wayland layer surface.
    #[allow(clippy::too_many_arguments)]
    pub fn create_surface(
        &mut self,
        initial_scale: Option<f64>,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<DaemonState>,
    ) -> Result<(), String> {
        self.unmap_surface();

        let wl_surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale_obj = fractional_scale_mgr
            .map(|mgr| mgr.get_fractional_scale(&wl_surface, qh, ScaleTarget::Pin(self.id)));

        let layer = layer_shell.create_layer_surface(
            qh,
            wl_surface,
            Layer::Top,
            Some("scene-pin"),
            self.output.as_ref(),
        );
        let (sw, sh) = self.transform.surface_size();
        let mx = self.transform.margin_x.round() as i32;
        let my = self.transform.margin_y.round() as i32;

        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_exclusive_zone(-1);
        layer.set_margin(my, 0, 0, mx);
        layer.set_size(sw, sh);
        layer.set_keyboard_interactivity(if self.transform.ghost {
            KeyboardInteractivity::None
        } else {
            KeyboardInteractivity::OnDemand
        });

        let init_bytes = ((sw as usize) * (sh as usize) * 4 * 4).max(256 * 1024);
        let pool =
            SlotPool::new(init_bytes, shm).map_err(|e| format!("pin SlotPool failed: {e}"))?;

        self.surface = Some(PinSurface {
            layer,
            viewport,
            fractional_scale_obj,
            pool,
            pixmap: None,
            integer_scale: 1,
            fractional_scale: initial_scale,
            configured: false,
            needs_redraw: true,
            frame_pending: false,
        });
        self.apply_input_region(compositor);
        if let Some(s) = &self.surface {
            s.layer.commit();
        }
        Ok(())
    }

    pub fn unmap_surface(&mut self) {
        if let Some(mut surf) = self.surface.take() {
            surf.destroy();
        }
        self.hovered = false;
        self.close_hovered = false;
    }

    pub fn destroy(&mut self) {
        self.unmap_surface();
    }

    pub fn wl_surface(&self) -> Option<&wl_surface::WlSurface> {
        self.surface.as_ref().map(PinSurface::wl_surface)
    }

    pub fn matches_surface(&self, surface: &wl_surface::WlSurface) -> bool {
        self.wl_surface() == Some(surface)
    }

    pub fn mark_dirty(&mut self) {
        if let Some(s) = &mut self.surface {
            s.needs_redraw = true;
        }
    }

    /// Map a surface-local logical pointer position into base-image logical canvas coordinates.
    pub fn surface_to_canvas(&self, pos: (f64, f64)) -> (f32, f32) {
        let pad = self.transform.shadow_pad as f32;
        let (cw, ch) = self.transform.content_size();
        let bw = self.transform.base_w.max(1) as f32;
        let bh = self.transform.base_h.max(1) as f32;
        let eff_zx = (cw as f32 / bw).max(0.01);
        let eff_zy = (ch as f32 / bh).max(0.01);
        let mut lx = (pos.0 as f32 - pad) / eff_zx;
        let ly = (pos.1 as f32 - pad) / eff_zy;
        if self.transform.flipped_h {
            lx = bw - lx;
        }
        (lx, ly)
    }

    /// Map a base-image logical canvas coordinate back into surface-local logical coordinates.
    pub fn canvas_to_surface(&self, pos: (f32, f32)) -> (f64, f64) {
        let pad = self.transform.shadow_pad as f32;
        let (cw, ch) = self.transform.content_size();
        let bw = self.transform.base_w.max(1) as f32;
        let bh = self.transform.base_h.max(1) as f32;
        let eff_zx = (cw as f32 / bw).max(0.01);
        let eff_zy = (ch as f32 / bh).max(0.01);
        let lx = if self.transform.flipped_h {
            bw - pos.0
        } else {
            pos.0
        };
        (
            f64::from(lx * eff_zx + pad),
            f64::from(pos.1 * eff_zy + pad),
        )
    }

    /// Export full physical-resolution image with all non-destructive annotations rasterized cleanly.
    pub fn export_image(&self, text: &mut TextEngine) -> RgbaImage {
        let rendered = annotate::render_onto_rgba(
            &self.image,
            self.transform.base_w as f32,
            self.transform.base_h as f32,
            &self.editor.doc,
            text,
        );
        if self.transform.flipped_h {
            rendered.flip_horizontal()
        } else {
            rendered
        }
    }

    pub fn summary(&self) -> PinSummary {
        let (cw, ch) = self.transform.content_size();
        PinSummary {
            id: self.id,
            x: self.transform.margin_x.round() as i32 + self.transform.shadow_pad,
            y: self.transform.margin_y.round() as i32 + self.transform.shadow_pad,
            width: cw,
            height: ch,
            zoom: self.transform.zoom,
            alpha: self.transform.alpha,
            collapsed: self.transform.collapsed,
            ghost: self.transform.ghost,
            visible: self.visible,
        }
    }

    pub fn apply_input_region(&self, compositor: &CompositorState) {
        let Some(surf) = &self.surface else {
            return;
        };
        let Ok(region) = Region::new(compositor) else {
            return;
        };
        if !self.transform.ghost {
            let (cw, ch) = self.transform.content_size();
            let pad = self.transform.shadow_pad;
            region.add(pad, pad, cw as i32, ch as i32);
        }
        surf.layer
            .wl_surface()
            .set_input_region(Some(region.wl_region()));
    }

    pub fn apply_layout_to_surface(&mut self, compositor: &CompositorState, resize: bool) {
        let (sw, sh) = self.transform.surface_size();
        let mx = self.transform.margin_x.round() as i32;
        let my = self.transform.margin_y.round() as i32;
        if let Some(surf) = &self.surface {
            surf.layer.set_margin(my, 0, 0, mx);
            if resize {
                surf.layer.set_size(sw, sh);
            }
        }
        if resize {
            self.apply_input_region(compositor);
        }
    }

    pub fn set_ghost(&mut self, ghost: bool, compositor: &CompositorState) {
        if self.transform.ghost == ghost {
            return;
        }
        self.transform.ghost = ghost;
        if ghost {
            self.hovered = false;
            self.close_hovered = false;
            self.stop_drag();
        }
        self.apply_input_region(compositor);
        if let Some(surf) = &mut self.surface {
            surf.layer.set_keyboard_interactivity(if ghost {
                KeyboardInteractivity::None
            } else {
                KeyboardInteractivity::OnDemand
            });
            surf.needs_redraw = true;
            surf.layer.commit();
        }
    }

    pub fn apply_center_zoom(&mut self, factor: f32, compositor: &CompositorState) -> bool {
        if !apply_center_zoom_transform(&mut self.transform, factor) {
            return false;
        }
        self.apply_layout_to_surface(compositor, true);
        self.mark_dirty();
        true
    }

    pub fn reset_zoom(&mut self, compositor: &CompositorState) {
        reset_zoom_transform(&mut self.transform);
        self.apply_layout_to_surface(compositor, true);
        self.mark_dirty();
    }

    pub fn toggle_collapse(&mut self, compositor: &CompositorState) {
        self.transform.toggle_collapse();
        self.apply_layout_to_surface(compositor, true);
        self.mark_dirty();
    }

    pub fn toggle_flip_h(&mut self) {
        self.transform.toggle_flip_h();
        self.mark_dirty();
    }

    pub fn adjust_alpha(&mut self, delta: f32) -> bool {
        let old = self.transform.alpha;
        self.transform.adjust_alpha(delta);
        if (self.transform.alpha - old).abs() > 1e-4 {
            self.mark_dirty();
            true
        } else {
            false
        }
    }

    pub fn hit_close_badge(&self, pos: (f64, f64)) -> bool {
        if self.transform.ghost || self.annotating {
            return false;
        }
        let cx = self.transform.shadow_pad as f64 + CLOSE_BADGE_OFFSET;
        let cy = self.transform.shadow_pad as f64 + CLOSE_BADGE_OFFSET;
        (pos.0 - cx).hypot(pos.1 - cy) <= CLOSE_BADGE_RADIUS + 2.0
    }

    /// Hit-test a surface-local logical coordinate against interactive OCR text boxes.
    pub fn hit_ocr_block(&self, pos: (f64, f64)) -> Option<usize> {
        if self.transform.ghost || self.transform.collapsed || self.annotating {
            return None;
        }
        self.ocr_overlay
            .as_ref()
            .and_then(|ov| ov.hit_test(&self.transform, pos))
    }

    /// Record a left click on the pin body and return `true` if it forms a double-click.
    pub fn register_left_click(&mut self, pos: (f64, f64)) -> bool {
        let now = Instant::now();
        if let Some((prev_t, prev_pos)) = self.last_left_click
            && is_within_double_click_window(now.duration_since(prev_t), prev_pos, pos)
        {
            self.last_left_click = None;
            return true;
        }
        self.last_left_click = Some((now, pos));
        false
    }

    pub fn start_drag(&mut self, grab_local: (f64, f64)) {
        self.dragging = true;
        self.pending_drag_dx = 0.0;
        self.pending_drag_dy = 0.0;
        self.drag_moved_since_draw = false;
        self.fallback_grab_local = Some(grab_local);
        self.fallback_sync_pending = false;
    }

    pub fn stop_drag(&mut self) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        self.pending_drag_dx = 0.0;
        self.pending_drag_dy = 0.0;
        self.fallback_grab_local = None;
        self.fallback_sync_pending = false;
        if self.drag_moved_since_draw {
            self.drag_moved_since_draw = false;
            self.mark_dirty();
        }
    }

    /// Sample the physical pixel RGBA under surface-local pointer `pos` on this pin's base image.
    pub fn sample_pixel_at(&self, pos: (f64, f64)) -> Option<[u8; 4]> {
        if self.image.width == 0 || self.image.height == 0 {
            return None;
        }
        let (cx, cy) = self.surface_to_canvas(pos);
        let bw = self.transform.base_w.max(1) as f32;
        let bh = self.transform.base_h.max(1) as f32;
        let px = ((cx / bw) * self.image.width as f32)
            .floor()
            .clamp(0.0, (self.image.width - 1) as f32) as u32;
        let py = ((cy / bh) * self.image.height as f32)
            .floor()
            .clamp(0.0, (self.image.height - 1) as f32) as u32;
        self.image.pixel_at(px, py)
    }

    /// Determine the exact Wayland cursor [`Shape`] when the pointer is at `pos` on this pin.
    pub fn cursor_shape_at(&self, pos: (f64, f64)) -> Shape {
        if self.dragging {
            return Shape::Grabbing;
        }
        if self.annotating {
            if self.editor.eyedropper_active {
                return Shape::Crosshair;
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
            if self.editor.is_text_editing() {
                return Shape::Text;
            }
            let (cx, cy) = self.surface_to_canvas(pos);
            return match self.editor.active_tool {
                Some(AnnotationTool::Text) => Shape::Text,
                Some(AnnotationTool::Select) => {
                    if let Some((_, loupe_part)) = self.editor.doc.hit_test(cx, cy, 8.0) {
                        if loupe_part == Some(LoupePart::ResizeHandle) {
                            Shape::NwseResize
                        } else {
                            Shape::Grab
                        }
                    } else {
                        Shape::Default
                    }
                }
                Some(AnnotationTool::Loupe) => {
                    if let Some((idx, Some(part))) = self.editor.doc.hit_test(cx, cy, 8.0)
                        && matches!(
                            self.editor.doc.get(idx).map(|a| &a.kind),
                            Some(crate::annotate::AnnotationKind::Loupe { .. })
                        )
                    {
                        if part == LoupePart::ResizeHandle {
                            Shape::NwseResize
                        } else {
                            Shape::Grab
                        }
                    } else {
                        Shape::Crosshair
                    }
                }
                Some(_) => Shape::Crosshair,
                None => Shape::Default,
            };
        }

        if self.hit_close_badge(pos) || self.hit_ocr_block(pos).is_some() {
            Shape::Pointer
        } else {
            Shape::Grab
        }
    }
}

pub(super) fn apply_center_zoom_transform(transform: &mut PinTransform, factor: f32) -> bool {
    if transform.collapsed {
        return false;
    }
    let old_zoom = transform.zoom;
    let (old_w, old_h) = transform.surface_size();
    transform.adjust_zoom(factor);
    if (transform.zoom - old_zoom).abs() < 1e-4 {
        return false;
    }
    let (new_w, new_h) = transform.surface_size();
    transform.margin_x += (old_w as f64 - new_w as f64) * 0.5;
    transform.margin_y += (old_h as f64 - new_h as f64) * 0.5;
    true
}

pub(super) fn reset_zoom_transform(transform: &mut PinTransform) {
    let (old_w, old_h) = transform.surface_size();
    transform.collapsed = false;
    transform.reset_zoom();
    let (new_w, new_h) = transform.surface_size();
    transform.margin_x += (old_w as f64 - new_w as f64) * 0.5;
    transform.margin_y += (old_h as f64 - new_h as f64) * 0.5;
}

pub(super) fn is_within_double_click_window(
    elapsed: Duration,
    prev_pos: (f64, f64),
    pos: (f64, f64),
) -> bool {
    elapsed <= Duration::from_millis(DOUBLE_CLICK_MAX_MS)
        && (pos.0 - prev_pos.0).hypot(pos.1 - prev_pos.1) <= DOUBLE_CLICK_MAX_DIST
}
