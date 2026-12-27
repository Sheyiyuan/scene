//! Floating always-on-top pin windows (`Layer::Top`), self-drawn right-click context menu
//! (`Layer::Overlay`), and detached in-place annotation toolbar (`Layer::Top`).

use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface},
    },
    shm::{Shm, slot::SlotPool},
};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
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
    annotate::{self, AnnotationDoc, AnnotationStyle, AnnotationTool, LoupePart, PreviewViewport},
    geometry::{MonitorRect, PinTransform, physical_size},
    image_io::RgbaImage,
    ime::CaretRectLogical,
    protocol::PinSummary,
    text::TextEngine,
    theme::{
        self, ACCENT_LIME, CAPSULE_BG_ACTIVE, CAPSULE_BORDER, CAPSULE_BORDER_ACTIVE, IconKind,
        STATUS_RED, STATUS_YELLOW, TEXT_PRIMARY, TEXT_SECONDARY,
    },
};

use super::{
    DaemonState, ScaleTarget,
    editor::CanvasEditor,
    toolbar::{
        ToolbarDrag, ToolbarHit, ToolbarLayout, ToolbarMode, ToolbarState,
        cursor_shape_for_toolbar_drag, cursor_shape_for_toolbar_hit, draw_tooltip,
    },
};

/// Logical shadow padding on each side of a [`PinWindow`] surface.
pub const PIN_SHADOW_PAD: i32 = 18;
const CLOSE_BADGE_OFFSET: f64 = 14.0;
const CLOSE_BADGE_RADIUS: f64 = 10.5;
const DOUBLE_CLICK_MAX_MS: u64 = 300;
const DOUBLE_CLICK_MAX_DIST: f64 = 6.0;

const MENU_SHADOW_PAD: i32 = 16;
const MENU_CARD_W: f32 = 228.0;
const MENU_ROW_H: f32 = 30.0;
const MENU_PAD_Y: f32 = 6.0;
const MENU_PAD_X: f32 = 6.0;
const MENU_SEP_H: f32 = 9.0;

const PIN_TOOLBAR_PAD: u32 = 16;
/// Extra transparent headroom above the detached pin toolbar so hover tooltips never clip
/// (excluded from `wl_region` so pointer events pass straight through to the pin above).
const PIN_TOOLBAR_TOP_EXTRA: u32 = 36;
const TOOLBAR_GRIP_DOUBLE_CLICK_MS: u64 = 400;
const TOOLBAR_GRIP_DOUBLE_CLICK_DIST: f64 = 8.0;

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
        let mut transform = PinTransform::new(margin_x, margin_y, base_w, base_h, PIN_SHADOW_PAD);
        transform.set_zoom(initial_zoom);

        let mut pin = Self {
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
        };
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
        let zoom = self.transform.zoom.max(0.05);
        let mut lx = (pos.0 as f32 - pad) / zoom;
        let ly = (pos.1 as f32 - pad) / zoom;
        if self.transform.flipped_h {
            lx = self.transform.base_w as f32 - lx;
        }
        (lx, ly)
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
        if self.transform.collapsed {
            return false;
        }
        let old_zoom = self.transform.zoom;
        let (old_w, old_h) = self.transform.surface_size();
        self.transform.adjust_zoom(factor);
        if (self.transform.zoom - old_zoom).abs() < 1e-4 {
            return false;
        }
        let (new_w, new_h) = self.transform.surface_size();
        self.transform.margin_x += (old_w as f64 - new_w as f64) * 0.5;
        self.transform.margin_y += (old_h as f64 - new_h as f64) * 0.5;
        self.apply_layout_to_surface(compositor, true);
        self.mark_dirty();
        true
    }

    pub fn reset_zoom(&mut self, compositor: &CompositorState) {
        let (old_w, old_h) = self.transform.surface_size();
        self.transform.collapsed = false;
        self.transform.reset_zoom();
        let (new_w, new_h) = self.transform.surface_size();
        self.transform.margin_x += (old_w as f64 - new_w as f64) * 0.5;
        self.transform.margin_y += (old_h as f64 - new_h as f64) * 0.5;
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

    /// Record a left click on the pin body and return `true` if it forms a double-click.
    pub fn register_left_click(&mut self, pos: (f64, f64)) -> bool {
        let now = Instant::now();
        if let Some((prev_t, prev_pos)) = self.last_left_click
            && now.duration_since(prev_t) <= Duration::from_millis(DOUBLE_CLICK_MAX_MS)
            && (pos.0 - prev_pos.0).hypot(pos.1 - prev_pos.1) <= DOUBLE_CLICK_MAX_DIST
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

        if self.hit_close_badge(pos) {
            Shape::Pointer
        } else {
            Shape::Grab
        }
    }

    pub fn draw(&mut self, keymap: &Keymap, text: &mut TextEngine, qh: &QueueHandle<DaemonState>) {
        let Some(surf) = self.surface.as_mut() else {
            return;
        };
        if !surf.configured || surf.frame_pending {
            return;
        }

        let (sw, sh) = self.transform.surface_size();
        let (cw, ch) = self.transform.content_size();
        let pad = self.transform.shadow_pad as f32;
        let scale = surf.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(sw, sh, scale);
        if phys_w == 0 || phys_h == 0 {
            return;
        }

        let need_new_pixmap = surf
            .pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if need_new_pixmap {
            surf.pixmap = Pixmap::new(phys_w, phys_h);
        }
        let Some(pixmap) = surf.pixmap.as_mut() else {
            return;
        };
        pixmap.fill(Color::TRANSPARENT);

        let eff_alpha = if self.transform.ghost {
            (self.transform.alpha * 0.80).clamp(0.12, 0.80)
        } else {
            self.transform.alpha
        };
        let corner_r = if self.transform.collapsed { 12.0 } else { 6.0 };

        // 1. Soft elevation shadow behind the card (skipped if nearly invisible).
        if eff_alpha > 0.25 {
            theme::draw_soft_shadow(pixmap, pad, pad, cw as f32, ch as f32, corner_r, scale_f);
        }

        let dst_x = (pad * scale_f).round() as i32;
        let dst_y = (pad * scale_f).round() as i32;
        let dst_w = ((cw as f32) * scale_f).round().max(1.0) as u32;
        let dst_h = ((ch as f32) * scale_f).round().max(1.0) as u32;
        let nearest = !self.transform.collapsed && self.transform.zoom >= 1.5;

        // 2. Image content.
        if self.transform.collapsed {
            let xf = Transform::from_scale(scale_f, scale_f);
            if let Some(bg_path) =
                theme::rounded_rect_path(pad, pad, cw as f32, ch as f32, corner_r)
            {
                let mut bg = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                bg.set_color_rgba8(
                    CAPSULE_BG_ACTIVE.0,
                    CAPSULE_BG_ACTIVE.1,
                    CAPSULE_BG_ACTIVE.2,
                    (235.0 * eff_alpha).round() as u8,
                );
                pixmap.fill_path(&bg_path, &bg, FillRule::Winding, xf, None);
            }

            let inner_pad = 4.0_f32;
            let avail_w = (cw as f32 - inner_pad * 2.0).max(1.0);
            let avail_h = (ch as f32 - inner_pad * 2.0).max(1.0);
            let src_ratio = self.image.width as f32 / self.image.height.max(1) as f32;
            let (fit_w, fit_h) = if src_ratio >= 1.0 {
                (avail_w, (avail_w / src_ratio).max(1.0))
            } else {
                ((avail_h * src_ratio).max(1.0), avail_h)
            };
            let fx = pad + (cw as f32 - fit_w) * 0.5;
            let fy = pad + (ch as f32 - fit_h) * 0.5;
            theme::blit_rgba_scaled_rounded(
                pixmap,
                &self.image.pixels,
                self.image.width,
                self.image.height,
                (fx * scale_f).round() as i32,
                (fy * scale_f).round() as i32,
                (fit_w * scale_f).round().max(1.0) as u32,
                (fit_h * scale_f).round().max(1.0) as u32,
                8.0 * scale_f,
                eff_alpha,
                false,
                self.transform.flipped_h,
            );

            if !self.transform.ghost && cw >= 24 && ch >= 24 {
                let dot_cx = pad + cw as f32 - 8.5;
                let dot_cy = pad + ch as f32 - 8.5;
                let dot_alpha = (255.0 * eff_alpha).round() as u8;
                if let Some(ring) = PathBuilder::from_circle(dot_cx, dot_cy, 4.4) {
                    let mut ring_paint = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    ring_paint.set_color_rgba8(
                        CAPSULE_BG_ACTIVE.0,
                        CAPSULE_BG_ACTIVE.1,
                        CAPSULE_BG_ACTIVE.2,
                        dot_alpha,
                    );
                    pixmap.fill_path(&ring, &ring_paint, FillRule::Winding, xf, None);
                }
                if let Some(dot) = PathBuilder::from_circle(dot_cx, dot_cy, 2.8) {
                    let mut dot_paint = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    dot_paint.set_color_rgba8(
                        ACCENT_LIME.0,
                        ACCENT_LIME.1,
                        ACCENT_LIME.2,
                        dot_alpha,
                    );
                    pixmap.fill_path(&dot, &dot_paint, FillRule::Winding, xf, None);
                }
            }
        } else {
            theme::blit_rgba_scaled_rounded(
                pixmap,
                &self.image.pixels,
                self.image.width,
                self.image.height,
                dst_x,
                dst_y,
                dst_w,
                dst_h,
                corner_r * scale_f,
                eff_alpha,
                nearest,
                self.transform.flipped_h,
            );

            // 2b. Non-destructive vector annotations overlay (plus active draft & Fcitx5 text box).
            if !self.editor.doc.is_empty()
                || self.editor.draft.is_some()
                || self.editor.text_session.is_some()
            {
                let vp = PreviewViewport {
                    dst_x: pad,
                    dst_y: pad,
                    base_logical_w: self.transform.base_w as f32,
                    base_logical_h: self.transform.base_h as f32,
                    zoom: self.transform.zoom,
                    scale: scale_f,
                    flip_h: self.transform.flipped_h,
                };
                let _ =
                    self.editor
                        .render_on_pixmap(pixmap, &self.image, &vp, self.annotating, text);
            }
        }

        // 3. Border: lime glow in annotating mode, yellow dashed in Ghost mode, else crisp hairline.
        if self.transform.ghost {
            theme::draw_dashed_rounded_rect(
                pixmap,
                pad + 0.75,
                pad + 0.75,
                (cw as f32 - 1.5).max(1.0),
                (ch as f32 - 1.5).max(1.0),
                corner_r,
                (STATUS_YELLOW.0, STATUS_YELLOW.1, STATUS_YELLOW.2, 224),
                1.75,
                6.0,
                4.0,
                scale_f,
            );
        } else if self.annotating {
            if let Some(border_path) = theme::rounded_rect_path(
                pad + 0.75,
                pad + 0.75,
                (cw as f32 - 1.5).max(1.0),
                (ch as f32 - 1.5).max(1.0),
                corner_r,
            ) {
                let mut paint = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                paint.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 235);
                let stroke = Stroke {
                    width: 1.6,
                    ..Stroke::default()
                };
                pixmap.stroke_path(
                    &border_path,
                    &paint,
                    &stroke,
                    Transform::from_scale(scale_f, scale_f),
                    None,
                );
            }
        } else if let Some(border_path) = theme::rounded_rect_path(
            pad + 0.5,
            pad + 0.5,
            cw as f32 - 1.0,
            ch as f32 - 1.0,
            corner_r,
        ) {
            let mut paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            let bc = if self.hovered {
                CAPSULE_BORDER_ACTIVE
            } else {
                CAPSULE_BORDER
            };
            paint.set_color_rgba8(
                bc.0,
                bc.1,
                bc.2,
                ((f32::from(bc.3) * eff_alpha).round() as u8).max(24),
            );
            let stroke = Stroke {
                width: (1.0 / scale_f).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(
                &border_path,
                &paint,
                &stroke,
                Transform::from_scale(scale_f, scale_f),
                None,
            );
        }

        // 4. Hover controls: top-left close badge + top-right zoom badge pill (hidden while annotating).
        if self.hovered && !self.transform.ghost && !self.annotating {
            let badge_cx = pad + CLOSE_BADGE_OFFSET as f32;
            let badge_cy = pad + CLOSE_BADGE_OFFSET as f32;
            theme::draw_close_badge(pixmap, badge_cx, badge_cy, 9.5, self.close_hovered, scale_f);

            if self.close_hovered && cw >= 110 && ch >= 44 {
                let sc = keymap.display_shortcut(Action::PinClose);
                // Place cleanly beside the close badge inside the pin card.
                let tip_anchor = (badge_cx + 16.0, badge_cy + 21.0, 56.0, 1.0);
                draw_tooltip(
                    pixmap,
                    tip_anchor,
                    sw as f32,
                    sh as f32,
                    "关闭",
                    sc.as_deref(),
                    text,
                    scale_f,
                );
            }

            if cw >= 92 && ch >= 40 {
                let badge = if self.transform.collapsed {
                    "缩略".to_owned()
                } else {
                    format!("{}%", (self.transform.zoom * 100.0).round() as u32)
                };
                let (tw, _) = text.measure_label(&badge, 10.5, true);
                let bw = (tw + 14.0).max(40.0);
                let bh = 20.0;
                let bx = pad + cw as f32 - bw - 6.0;
                let by = pad + 5.0;
                if bx > pad + 28.0 {
                    theme::draw_capsule(pixmap, bx, by, bw, bh, 10.0, false, scale_f);
                    text.draw_label_centered(
                        pixmap,
                        &badge,
                        bx,
                        by,
                        bw,
                        bh,
                        10.5,
                        true,
                        TEXT_PRIMARY,
                        scale_f,
                    );
                }
            }
        }

        // 5. Commit ARGB8888 buffer to Wayland surface.
        let stride = (phys_w * 4) as i32;
        let Ok((buffer, canvas)) = surf.pool.create_buffer(
            phys_w as i32,
            phys_h as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };

        theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);

        let wl_surface = surf.layer.wl_surface();
        if let Some(vp) = &surf.viewport {
            wl_surface.set_buffer_scale(1);
            vp.set_destination(sw as i32, sh as i32);
        } else {
            wl_surface.set_buffer_scale(surf.integer_scale.max(1));
        }

        wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
        wl_surface.frame(qh, wl_surface.clone());
        if buffer.attach_to(wl_surface).is_ok() {
            surf.layer.commit();
            surf.needs_redraw = false;
            surf.frame_pending = true;
        }
    }
}

/// Convert Wayland pointer scroll axis values into a signed step count
/// (`> 0.0` = scroll up / zoom in / brighter, `< 0.0` = scroll down / zoom out / dimmer).
pub fn scroll_steps(value120: i32, discrete: i32, absolute: f64) -> Option<f32> {
    if value120 != 0 {
        Some(-(value120 as f32) / 120.0)
    } else if discrete != 0 {
        Some(-(discrete as f32))
    } else if absolute.abs() > 0.01 {
        Some((-(absolute as f32) / 15.0).clamp(-3.0, 3.0))
    } else {
        None
    }
}

/// Floating `Layer::Top` dual-capsule annotation bar attached to a [`PinWindow`].
///
/// Uses `KeyboardInteractivity::None` normally so clicking tool/color buttons never steals keyboard
/// or Fcitx5 `zwp_text_input_v3` focus from the parent [`PinWindow`], and switches dynamically to
/// `KeyboardInteractivity::Exclusive` while the searchable font picker popover is open so typing
/// and Fcitx5 IME work seamlessly on the toolbar surface.
pub struct PinToolbarSurface {
    pub id: u64,
    pub pin_id: u64,
    pub layer: LayerSurface,
    pub viewport: Option<WpViewport>,
    pub fractional_scale_obj: Option<WpFractionalScaleV1>,
    pub pool: SlotPool,
    pub pixmap: Option<Pixmap>,
    pub surface_w: u32,
    pub surface_h: u32,
    pub attr_above: bool,
    pub custom_offset: (i32, i32),
    pub dragging: bool,
    pub pending_drag_dx: f64,
    pub pending_drag_dy: f64,
    drag_frac_x: f64,
    drag_frac_y: f64,
    drag_total_dist: f64,
    pub fallback_grab_local: Option<(f64, f64)>,
    pub latest_pointer_pos: (f64, f64),
    last_grip_click: Option<(Instant, (f64, f64))>,
    pub hovered: Option<ToolbarHit>,
    pub keyboard_interactivity: KeyboardInteractivity,
    pub integer_scale: i32,
    pub fractional_scale: Option<f64>,
    pub configured: bool,
    pub needs_redraw: bool,
    pub frame_pending: bool,
}

impl PinToolbarSurface {
    #[allow(clippy::too_many_arguments)]
    pub fn open_for_pin(
        toolbar_id: u64,
        pin: &PinWindow,
        monitor_bounds: Option<MonitorRect>,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<DaemonState>,
    ) -> Result<Self, String> {
        let state = pin.editor.toolbar_state();
        let (surface_w, surface_h) = ToolbarLayout::standalone_surface_size_with_top_pad(
            ToolbarMode::Pin,
            &state,
            PIN_TOOLBAR_PAD,
            PIN_TOOLBAR_TOP_EXTRA,
        );
        let (margin_x, margin_y, attr_above, custom_offset) =
            compute_pin_toolbar_position(pin, surface_w, surface_h, monitor_bounds, (0, 0));

        let wl_surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale_obj = fractional_scale_mgr.map(|mgr| {
            mgr.get_fractional_scale(&wl_surface, qh, ScaleTarget::PinToolbar(toolbar_id))
        });

        // Use Layer::Top (spawned after the parent PinWindow so it stacks above the pin) instead
        // of Layer::Overlay so Fcitx5 candidate popups remain visible above the toolbar too.
        let layer = layer_shell.create_layer_surface(
            qh,
            wl_surface,
            Layer::Top,
            Some("scene-pin-toolbar"),
            pin.output.as_ref(),
        );
        let keyboard_interactivity = if state.show_font_picker() {
            KeyboardInteractivity::Exclusive
        } else {
            KeyboardInteractivity::None
        };
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_exclusive_zone(-1);
        layer.set_margin(margin_y, 0, 0, margin_x);
        layer.set_size(surface_w, surface_h);
        layer.set_keyboard_interactivity(keyboard_interactivity);

        let init_bytes = ((surface_w as usize) * (surface_h as usize) * 4 * 4).max(256 * 1024);
        let pool = SlotPool::new(init_bytes, shm)
            .map_err(|e| format!("pin toolbar SlotPool failed: {e}"))?;

        let initial_scale = pin.surface.as_ref().and_then(|s| s.fractional_scale);

        let toolbar = Self {
            id: toolbar_id,
            pin_id: pin.id,
            layer,
            viewport,
            fractional_scale_obj,
            pool,
            pixmap: None,
            surface_w,
            surface_h,
            attr_above,
            custom_offset,
            dragging: false,
            pending_drag_dx: 0.0,
            pending_drag_dy: 0.0,
            drag_frac_x: 0.0,
            drag_frac_y: 0.0,
            drag_total_dist: 0.0,
            fallback_grab_local: None,
            latest_pointer_pos: (0.0, 0.0),
            last_grip_click: None,
            hovered: None,
            keyboard_interactivity,
            integer_scale: pin.surface.as_ref().map_or(1, |s| s.integer_scale),
            fractional_scale: initial_scale,
            configured: false,
            needs_redraw: true,
            frame_pending: false,
        };
        toolbar.apply_input_region(&state, compositor);
        toolbar.layer.commit();
        Ok(toolbar)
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

    pub fn effective_scale(&self) -> f64 {
        if let Some(fs) = self.fractional_scale
            && self.viewport.is_some()
        {
            return fs;
        }
        f64::from(self.integer_scale.max(1))
    }

    /// Restrict pointer input strictly to the visible main/attribute capsules and open popovers so
    /// the transparent 36px top tooltip headroom and outer shadow margins stay click-through.
    pub fn apply_input_region(&self, state: &ToolbarState, compositor: &CompositorState) {
        let Ok(region) = Region::new(compositor) else {
            return;
        };
        let layout = self.layout(state);
        let (mx, my, mw, mh) = layout.main_rect;
        region.add(
            mx.floor() as i32,
            my.floor() as i32,
            mw.ceil() as i32,
            mh.ceil() as i32,
        );
        if let Some((ax, ay, aw, ah)) = layout.attr_rect {
            region.add(
                ax.floor() as i32,
                ay.floor() as i32,
                aw.ceil() as i32,
                ah.ceil() as i32,
            );
        }
        if let Some((px, py, pw, ph)) = layout.picker_rect {
            region.add(
                px.floor() as i32,
                py.floor() as i32,
                pw.ceil() as i32,
                ph.ceil() as i32,
            );
        }
        if let Some((fx, fy, fw, fh)) = layout.font_picker_rect {
            region.add(
                fx.floor() as i32,
                fy.floor() as i32,
                fw.ceil() as i32,
                fh.ceil() as i32,
            );
        }
        self.layer
            .wl_surface()
            .set_input_region(Some(region.wl_region()));
    }

    /// Register a left click on the toolbar drag handle / blank primary area.
    ///
    /// Returns `true` when it forms a double-click (resetting `custom_offset` to `(0, 0)`).
    pub fn register_grip_click(&mut self, pos: (f64, f64)) -> bool {
        let now = Instant::now();
        if let Some((prev_t, prev_pos)) = self.last_grip_click
            && now.duration_since(prev_t) <= Duration::from_millis(TOOLBAR_GRIP_DOUBLE_CLICK_MS)
            && (pos.0 - prev_pos.0).hypot(pos.1 - prev_pos.1) <= TOOLBAR_GRIP_DOUBLE_CLICK_DIST
        {
            self.last_grip_click = None;
            self.custom_offset = (0, 0);
            self.stop_drag();
            return true;
        }
        self.last_grip_click = Some((now, pos));
        false
    }

    pub fn clear_grip_double_click(&mut self) {
        self.last_grip_click = None;
    }

    pub fn start_drag(&mut self, grab_local: (f64, f64)) {
        self.dragging = true;
        self.pending_drag_dx = 0.0;
        self.pending_drag_dy = 0.0;
        self.drag_frac_x = 0.0;
        self.drag_frac_y = 0.0;
        self.drag_total_dist = 0.0;
        self.fallback_grab_local = Some(grab_local);
        self.hovered = None;
        self.needs_redraw = true;
    }

    pub fn stop_drag(&mut self) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        self.pending_drag_dx = 0.0;
        self.pending_drag_dy = 0.0;
        self.drag_frac_x = 0.0;
        self.drag_frac_y = 0.0;
        self.drag_total_dist = 0.0;
        self.fallback_grab_local = None;
    }

    /// Apply a fractional drag delta `(dx, dy)` to `custom_offset`, clamped to `monitor_bounds`,
    /// updating `layer.set_margin(...)` without triggering a buffer redraw.
    pub fn apply_drag_step(
        &mut self,
        pin: &PinWindow,
        monitor_bounds: Option<MonitorRect>,
        dx: f64,
        dy: f64,
    ) -> bool {
        self.drag_total_dist += dx.hypot(dy);
        if self.drag_total_dist >= 2.0 {
            self.last_grip_click = None;
        }
        self.drag_frac_x += dx;
        self.drag_frac_y += dy;
        let ix = self.drag_frac_x.trunc() as i32;
        let iy = self.drag_frac_y.trunc() as i32;
        if ix == 0 && iy == 0 {
            return false;
        }
        self.drag_frac_x -= f64::from(ix);
        self.drag_frac_y -= f64::from(iy);

        let desired = (self.custom_offset.0 + ix, self.custom_offset.1 + iy);
        let (mx, my, _, clamped_offset) = compute_pin_toolbar_position(
            pin,
            self.surface_w,
            self.surface_h,
            monitor_bounds,
            desired,
        );
        if clamped_offset == self.custom_offset {
            return false;
        }
        self.custom_offset = clamped_offset;
        self.layer.set_margin(my, 0, 0, mx);
        self.layer.commit();
        true
    }

    /// Update floating toolbar size, screen position, input region, and keyboard interactivity when
    /// pin moves/zooms or attribute bar / HSV picker / font picker toggles.
    pub fn sync_geometry(
        &mut self,
        pin: &PinWindow,
        monitor_bounds: Option<MonitorRect>,
        compositor: &CompositorState,
    ) {
        let state = pin.editor.toolbar_state();
        let (new_w, new_h) = ToolbarLayout::standalone_surface_size_with_top_pad(
            ToolbarMode::Pin,
            &state,
            PIN_TOOLBAR_PAD,
            PIN_TOOLBAR_TOP_EXTRA,
        );
        let (mx, my, attr_above, clamped_offset) =
            compute_pin_toolbar_position(pin, new_w, new_h, monitor_bounds, self.custom_offset);

        let size_changed = new_w != self.surface_w || new_h != self.surface_h;
        self.surface_w = new_w;
        self.surface_h = new_h;
        self.attr_above = attr_above;
        self.custom_offset = clamped_offset;
        self.layer.set_margin(my, 0, 0, mx);
        if size_changed {
            self.layer.set_size(new_w, new_h);
        }
        let want_kbd = if state.show_font_picker() {
            KeyboardInteractivity::Exclusive
        } else {
            KeyboardInteractivity::None
        };
        if self.keyboard_interactivity != want_kbd {
            self.keyboard_interactivity = want_kbd;
            self.layer.set_keyboard_interactivity(want_kbd);
        }
        self.apply_input_region(&state, compositor);
        self.needs_redraw = true;
        self.layer.commit();
    }

    pub fn layout(&self, state: &ToolbarState) -> ToolbarLayout {
        ToolbarLayout::compute_standalone_with_top_pad(
            PIN_TOOLBAR_PAD as f32,
            (PIN_TOOLBAR_PAD + PIN_TOOLBAR_TOP_EXTRA) as f32,
            ToolbarMode::Pin,
            state,
            self.attr_above,
        )
    }

    pub fn hit_test(&self, state: &ToolbarState, pos: (f64, f64)) -> Option<ToolbarHit> {
        self.layout(state).hit_test(pos.0, pos.1)
    }

    pub fn cursor_shape_at(
        &self,
        state: &ToolbarState,
        drag: Option<ToolbarDrag>,
        pos: (f64, f64),
    ) -> Shape {
        if self.dragging {
            return Shape::Grabbing;
        }
        if let Some(td) = drag {
            return cursor_shape_for_toolbar_drag(td);
        }
        if let Some(hit) = self.hit_test(state, pos) {
            cursor_shape_for_toolbar_hit(hit, state.can_undo, state.can_redo)
        } else {
            Shape::Default
        }
    }

    pub fn draw(
        &mut self,
        state: &ToolbarState,
        keymap: &Keymap,
        text: &mut TextEngine,
        qh: &QueueHandle<DaemonState>,
    ) -> Option<CaretRectLogical> {
        if !self.configured || self.frame_pending {
            return None;
        }
        let scale = self.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(self.surface_w, self.surface_h, scale);
        if phys_w == 0 || phys_h == 0 {
            return None;
        }

        let layout = self.layout(state);
        let hovered = self.hovered;

        let need_new = self
            .pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if need_new {
            self.pixmap = Pixmap::new(phys_w, phys_h);
        }
        let pixmap = self.pixmap.as_mut()?;
        pixmap.fill(Color::TRANSPARENT);

        let search_caret = layout.draw(pixmap, state, hovered, text, scale_f);
        layout.draw_hover_tooltip(
            pixmap,
            hovered,
            ToolbarMode::Pin,
            keymap,
            self.surface_w as f32,
            self.surface_h as f32,
            text,
            scale_f,
        );

        let stride = (phys_w * 4) as i32;
        let Ok((buffer, canvas)) = self.pool.create_buffer(
            phys_w as i32,
            phys_h as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return search_caret;
        };

        theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);

        let wl_surface = self.layer.wl_surface();
        if let Some(vp) = &self.viewport {
            wl_surface.set_buffer_scale(1);
            vp.set_destination(self.surface_w as i32, self.surface_h as i32);
        } else {
            wl_surface.set_buffer_scale(self.integer_scale.max(1));
        }

        wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
        wl_surface.frame(qh, wl_surface.clone());
        if buffer.attach_to(wl_surface).is_ok() {
            self.layer.commit();
            self.needs_redraw = false;
            self.frame_pending = true;
        }
        search_caret
    }
}

fn compute_pin_toolbar_position(
    pin: &PinWindow,
    surface_w: u32,
    surface_h: u32,
    monitor_bounds: Option<MonitorRect>,
    custom_offset: (i32, i32),
) -> (i32, i32, bool, (i32, i32)) {
    let pad = PIN_TOOLBAR_PAD as i32;
    let top_pad = (PIN_TOOLBAR_PAD + PIN_TOOLBAR_TOP_EXTRA) as i32;
    let bar_w = surface_w as i32 - pad * 2;
    let bar_h = surface_h as i32 - pad - top_pad;

    let (cw, ch) = pin.transform.content_size();
    let pin_left = pin.transform.margin_x.round() as i32 + pin.transform.shadow_pad;
    let pin_top = pin.transform.margin_y.round() as i32 + pin.transform.shadow_pad;
    let pin_bottom = pin_top + ch as i32;
    let pin_cx = pin_left + (cw as i32) / 2;

    let mut default_bar_x = pin_cx - bar_w / 2;
    let mut default_bar_y = pin_bottom + 8;
    let mut attr_above = false;

    if let Some(m) = monitor_bounds {
        let max_x = (m.width - bar_w - 8).max(8);
        default_bar_x = default_bar_x.clamp(8, max_x);

        if default_bar_y + bar_h + 8 > m.height {
            let above_y = pin_top - bar_h - 8;
            if above_y >= 8 {
                default_bar_y = above_y;
                attr_above = true;
            } else {
                default_bar_y = (m.height - bar_h - 8).max(8);
            }
        }
    }

    let mut bar_x = default_bar_x + custom_offset.0;
    let mut bar_y = default_bar_y + custom_offset.1;
    if let Some(m) = monitor_bounds {
        let max_x = (m.width - bar_w - 8).max(8);
        let max_y = (m.height - bar_h - 8).max(8);
        bar_x = bar_x.clamp(8, max_x);
        bar_y = bar_y.clamp(8, max_y);
    }
    let clamped_offset = (bar_x - default_bar_x, bar_y - default_bar_y);

    (bar_x - pad, bar_y - top_pad, attr_above, clamped_offset)
}

/// Single entry in the pin right-click [`ContextMenu`].
#[derive(Debug, Clone)]
pub struct MenuEntry {
    pub action: Action,
    pub label: String,
    pub shortcut: Option<String>,
    pub icon: Option<IconKind>,
    pub danger: bool,
    pub separator_before: bool,
}

/// Compact standalone SkyPath Apple Modern Dark context menu (`Layer::Overlay`).
pub struct ContextMenu {
    pub id: u64,
    pub pin_id: u64,
    pub entries: Vec<MenuEntry>,
    pub hovered_index: Option<usize>,
    pub layer: LayerSurface,
    pub viewport: Option<WpViewport>,
    pub fractional_scale_obj: Option<WpFractionalScaleV1>,
    pub pool: SlotPool,
    pub pixmap: Option<Pixmap>,
    pub surface_w: u32,
    pub surface_h: u32,
    pub integer_scale: i32,
    pub fractional_scale: Option<f64>,
    pub configured: bool,
    pub needs_redraw: bool,
    pub frame_pending: bool,
    pub keyboard_focused: bool,
}

impl ContextMenu {
    #[allow(clippy::too_many_arguments)]
    pub fn open_for_pin(
        menu_id: u64,
        pin: &PinWindow,
        cursor_local_on_monitor: (i32, i32),
        monitor_bounds: Option<MonitorRect>,
        keymap: &Keymap,
        compositor: &CompositorState,
        layer_shell: &LayerShell,
        shm: &Shm,
        viewporter: Option<&WpViewporter>,
        fractional_scale_mgr: Option<&WpFractionalScaleManagerV1>,
        qh: &QueueHandle<DaemonState>,
    ) -> Result<Self, String> {
        let entry = |action: Action,
                     label: &str,
                     icon: Option<IconKind>,
                     danger: bool,
                     separator_before: bool| MenuEntry {
            action,
            label: label.to_owned(),
            shortcut: keymap.display_shortcut(action),
            icon,
            danger,
            separator_before,
        };

        let annotate_label = if pin.annotating {
            "退出二次批注"
        } else {
            "原地二次批注"
        };
        let ghost_label = if pin.transform.ghost {
            "关闭鼠标穿透"
        } else {
            "开启鼠标穿透"
        };
        let (collapse_label, collapse_icon) = if pin.transform.collapsed {
            ("展开原图", IconKind::Expand)
        } else {
            ("折叠为缩略图", IconKind::Collapse)
        };

        let entries = vec![
            entry(
                Action::PinCopy,
                "复制图片",
                Some(IconKind::Copy),
                false,
                false,
            ),
            entry(
                Action::PinSave,
                "保存 PNG",
                Some(IconKind::Save),
                false,
                false,
            ),
            entry(
                Action::PinSaveAs,
                "另存为…",
                Some(IconKind::Save),
                false,
                false,
            ),
            entry(
                Action::PinAnnotateToggle,
                annotate_label,
                Some(IconKind::Annotate),
                false,
                true,
            ),
            entry(
                Action::PinGhostToggle,
                ghost_label,
                Some(IconKind::Ghost),
                false,
                true,
            ),
            entry(
                Action::PinResetZoom,
                "重置 100% 大小",
                Some(IconKind::ResetZoom),
                false,
                false,
            ),
            entry(
                Action::PinFlipH,
                "水平翻转",
                Some(IconKind::FlipH),
                false,
                false,
            ),
            entry(
                Action::PinCollapseToggle,
                collapse_label,
                Some(collapse_icon),
                false,
                false,
            ),
            entry(
                Action::PinClose,
                "关闭贴图",
                Some(IconKind::Close),
                true,
                true,
            ),
        ];

        let card_h = menu_card_height(&entries);
        let pad = MENU_SHADOW_PAD as u32;
        let surface_w = MENU_CARD_W.ceil() as u32 + pad * 2;
        let surface_h = card_h.ceil() as u32 + pad * 2;

        // Clamp card within monitor bounds so small pins never truncate the menu.
        let mut card_x = cursor_local_on_monitor.0 + 4;
        let mut card_y = cursor_local_on_monitor.1 + 4;
        if let Some(m) = monitor_bounds {
            let max_x = (m.width - MENU_CARD_W.ceil() as i32 - 8).max(8);
            let max_y = (m.height - card_h.ceil() as i32 - 8).max(8);
            if card_x > max_x {
                card_x =
                    (cursor_local_on_monitor.0 - MENU_CARD_W.ceil() as i32 - 4).clamp(8, max_x);
            } else {
                card_x = card_x.clamp(8, max_x);
            }
            if card_y > max_y {
                card_y = (cursor_local_on_monitor.1 - card_h.ceil() as i32 - 4).clamp(8, max_y);
            } else {
                card_y = card_y.clamp(8, max_y);
            }
        }
        let margin_x = card_x - MENU_SHADOW_PAD;
        let margin_y = card_y - MENU_SHADOW_PAD;

        let wl_surface = compositor.create_surface(qh);
        let viewport = viewporter.map(|vp| vp.get_viewport(&wl_surface, qh, ()));
        let fractional_scale_obj = fractional_scale_mgr
            .map(|mgr| mgr.get_fractional_scale(&wl_surface, qh, ScaleTarget::Menu(menu_id)));

        let layer = layer_shell.create_layer_surface(
            qh,
            wl_surface,
            Layer::Overlay,
            Some("scene-menu"),
            pin.output.as_ref(),
        );
        layer.set_anchor(Anchor::TOP | Anchor::LEFT);
        layer.set_exclusive_zone(-1);
        layer.set_margin(margin_y, 0, 0, margin_x);
        layer.set_size(surface_w, surface_h);
        layer.set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
        layer.commit();

        let init_bytes = ((surface_w as usize) * (surface_h as usize) * 4 * 4).max(128 * 1024);
        let pool =
            SlotPool::new(init_bytes, shm).map_err(|e| format!("menu SlotPool failed: {e}"))?;

        let initial_scale = pin.surface.as_ref().and_then(|s| s.fractional_scale);

        Ok(Self {
            id: menu_id,
            pin_id: pin.id,
            entries,
            hovered_index: None,
            layer,
            viewport,
            fractional_scale_obj,
            pool,
            pixmap: None,
            surface_w,
            surface_h,
            integer_scale: pin.surface.as_ref().map_or(1, |s| s.integer_scale),
            fractional_scale: initial_scale,
            configured: false,
            needs_redraw: true,
            frame_pending: false,
            keyboard_focused: false,
        })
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

    pub fn effective_scale(&self) -> f64 {
        if let Some(fs) = self.fractional_scale
            && self.viewport.is_some()
        {
            return fs;
        }
        f64::from(self.integer_scale.max(1))
    }

    pub fn hit_test(&self, pos: (f64, f64)) -> Option<usize> {
        let px = pos.0 as f32;
        let py = pos.1 as f32;
        let pad = MENU_SHADOW_PAD as f32;
        if px < pad + MENU_PAD_X || px > pad + MENU_CARD_W - MENU_PAD_X {
            return None;
        }
        let mut y = pad + MENU_PAD_Y;
        for (idx, entry) in self.entries.iter().enumerate() {
            if entry.separator_before {
                y += MENU_SEP_H;
            }
            if py >= y && py < y + MENU_ROW_H {
                return Some(idx);
            }
            y += MENU_ROW_H;
        }
        None
    }

    pub fn draw(&mut self, text: &mut TextEngine, qh: &QueueHandle<DaemonState>) {
        if !self.configured || self.frame_pending {
            return;
        }

        let scale = self.effective_scale();
        let scale_f = scale as f32;
        let (phys_w, phys_h) = physical_size(self.surface_w, self.surface_h, scale);
        if phys_w == 0 || phys_h == 0 {
            return;
        }

        let need_new = self
            .pixmap
            .as_ref()
            .is_none_or(|p| p.width() != phys_w || p.height() != phys_h);
        if need_new {
            self.pixmap = Pixmap::new(phys_w, phys_h);
        }
        let Some(pixmap) = self.pixmap.as_mut() else {
            return;
        };
        pixmap.fill(Color::TRANSPARENT);

        let pad = MENU_SHADOW_PAD as f32;
        let card_h = menu_card_height(&self.entries);
        theme::draw_capsule(pixmap, pad, pad, MENU_CARD_W, card_h, 12.0, true, scale_f);

        let xf = Transform::from_scale(scale_f, scale_f);
        let mut y = pad + MENU_PAD_Y;
        for (idx, entry) in self.entries.iter().enumerate() {
            if entry.separator_before {
                let sep_y = y + MENU_SEP_H * 0.5;
                if let Some(rect) = tiny_skia::Rect::from_xywh(
                    pad + 12.0,
                    sep_y,
                    MENU_CARD_W - 24.0,
                    (1.0 / scale_f).max(0.75),
                ) {
                    let mut p = Paint::default();
                    p.set_color_rgba8(255, 255, 255, 24);
                    pixmap.fill_rect(rect, &p, xf, None);
                }
                y += MENU_SEP_H;
            }

            let hovered = self.hovered_index == Some(idx);
            if hovered
                && let Some(hl) = theme::rounded_rect_path(
                    pad + MENU_PAD_X,
                    y + 1.0,
                    MENU_CARD_W - MENU_PAD_X * 2.0,
                    MENU_ROW_H - 2.0,
                    7.0,
                )
            {
                let mut paint = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                if entry.danger {
                    paint.set_color_rgba8(STATUS_RED.0, STATUS_RED.1, STATUS_RED.2, 64);
                } else {
                    paint.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 56);
                }
                pixmap.fill_path(&hl, &paint, FillRule::Winding, xf, None);
            }

            let fg = if entry.danger {
                if hovered {
                    (255, 255, 255, 255)
                } else {
                    STATUS_RED
                }
            } else if hovered {
                (255, 255, 255, 255)
            } else {
                TEXT_PRIMARY
            };

            let icon_fg = if !entry.danger && hovered {
                ACCENT_LIME
            } else {
                fg
            };

            if let Some(icon) = entry.icon {
                theme::draw_icon(
                    pixmap,
                    icon,
                    pad + MENU_PAD_X + 14.0,
                    y + MENU_ROW_H * 0.5,
                    13.0,
                    icon_fg,
                    scale_f,
                );
            }

            let label_x = pad + MENU_PAD_X + 28.0;
            let text_y = y + (MENU_ROW_H - 16.5) * 0.5;
            text.draw_label(
                pixmap,
                &entry.label,
                label_x,
                text_y,
                126.0,
                12.5,
                false,
                fg,
                scale_f,
            );

            if let Some(shortcut) = &entry.shortcut {
                let sc_color = if hovered {
                    if entry.danger {
                        (255, 224, 222, 230)
                    } else {
                        (224, 246, 152, 235)
                    }
                } else {
                    TEXT_SECONDARY
                };
                let (sw, _) = text.measure_label(shortcut, 11.0, true);
                let sc_x = pad + MENU_CARD_W - MENU_PAD_X - 10.0 - sw;
                text.draw_label(
                    pixmap,
                    shortcut,
                    sc_x.max(label_x + 92.0),
                    y + (MENU_ROW_H - 14.5) * 0.5,
                    sw + 4.0,
                    11.0,
                    true,
                    sc_color,
                    scale_f,
                );
            }

            y += MENU_ROW_H;
        }

        let stride = (phys_w * 4) as i32;
        let Ok((buffer, canvas)) = self.pool.create_buffer(
            phys_w as i32,
            phys_h as i32,
            stride,
            wl_shm::Format::Argb8888,
        ) else {
            return;
        };

        theme::copy_pixmap_to_shm_argb8888(pixmap, canvas);

        let wl_surface = self.layer.wl_surface();
        if let Some(vp) = &self.viewport {
            wl_surface.set_buffer_scale(1);
            vp.set_destination(self.surface_w as i32, self.surface_h as i32);
        } else {
            wl_surface.set_buffer_scale(self.integer_scale.max(1));
        }

        wl_surface.damage_buffer(0, 0, phys_w as i32, phys_h as i32);
        wl_surface.frame(qh, wl_surface.clone());
        if buffer.attach_to(wl_surface).is_ok() {
            self.layer.commit();
            self.needs_redraw = false;
            self.frame_pending = true;
        }
    }
}

fn menu_card_height(entries: &[MenuEntry]) -> f32 {
    let sep_count = entries.iter().filter(|e| e.separator_before).count() as f32;
    MENU_PAD_Y * 2.0 + entries.len() as f32 * MENU_ROW_H + sep_count * MENU_SEP_H
}
