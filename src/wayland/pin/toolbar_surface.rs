//! Detached in-place annotation floating toolbar (`Layer::Top`) attached to a [`PinWindow`].

use std::time::{Duration, Instant};

use smithay_client_toolkit::{
    compositor::{CompositorState, Region},
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerSurface},
    },
    shm::{Shm, slot::SlotPool},
};
use tiny_skia::{Color, Pixmap};
use wayland_client::{
    QueueHandle,
    protocol::{wl_shm, wl_surface},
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
    action::Keymap,
    geometry::{MonitorRect, PinTransform, physical_size},
    ime::CaretRectLogical,
    text::TextEngine,
    theme,
    wayland::{
        DaemonState, ScaleTarget,
        toolbar::{
            ToolbarAnimState, ToolbarDrag, ToolbarHit, ToolbarLayout, ToolbarMode, ToolbarState,
            cursor_shape_for_toolbar_drag, cursor_shape_for_toolbar_hit,
        },
    },
};

use super::PinWindow;

pub(super) const PIN_TOOLBAR_PAD: u32 = 16;
/// Extra transparent headroom above the detached pin toolbar so hover tooltips never clip
/// (excluded from `wl_region` so pointer events pass straight through to the pin above).
pub(super) const PIN_TOOLBAR_TOP_EXTRA: u32 = 36;
const TOOLBAR_GRIP_DOUBLE_CLICK_MS: u64 = 400;
const TOOLBAR_GRIP_DOUBLE_CLICK_DIST: f64 = 8.0;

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
    pub(crate) toolbar_anim: ToolbarAnimState,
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
        let (surface_w, surface_h) = pin_surface_size(&state);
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
            toolbar_anim: ToolbarAnimState::new(true, Instant::now()),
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

    /// Restrict pointer input strictly to the unified palette card and open popovers so
    /// the transparent 36px top tooltip headroom and outer shadow margins stay click-through.
    pub fn apply_input_region(&self, state: &ToolbarState, compositor: &CompositorState) {
        let Ok(region) = Region::new(compositor) else {
            return;
        };
        let layout = self.layout(state);
        if let Some((px, py, pw, ph)) = layout.palette_rect {
            region.add(
                px.floor() as i32,
                py.floor() as i32,
                pw.ceil() as i32,
                ph.ceil() as i32,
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
        let (new_w, new_h) = pin_surface_size(&state);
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

    /// Return `true` only while the pin toolbar's attributes row expand/collapse animation is active.
    pub fn has_active_animations(&self, now: Instant) -> bool {
        self.toolbar_anim.has_active_animations(now)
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
        let now = Instant::now();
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

        let search_caret = self
            .toolbar_anim
            .draw_pin_layers(pixmap, &layout, state, hovered, text, scale_f, now);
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
            self.needs_redraw = self.has_active_animations(now);
            self.frame_pending = true;
        }
        search_caret
    }
}

/// Reserve full 2-row palette height on `PinToolbarSurface` so `Select <-> drawing tool`
/// smoothly animates `38px <-> 73px` in place without Wayland surface resize flicker or jump.
fn pin_surface_size(state: &ToolbarState) -> (u32, u32) {
    let (w, h) = ToolbarLayout::standalone_surface_size_with_top_pad(
        ToolbarMode::Pin,
        state,
        PIN_TOOLBAR_PAD,
        PIN_TOOLBAR_TOP_EXTRA,
    );
    let mut expanded = state.clone();
    expanded.active_tool = Some(crate::annotate::AnnotationTool::Rect);
    expanded.color_picker_open = false;
    expanded.font_picker_open = false;
    let (ew, eh) = ToolbarLayout::standalone_surface_size_with_top_pad(
        ToolbarMode::Pin,
        &expanded,
        PIN_TOOLBAR_PAD,
        PIN_TOOLBAR_TOP_EXTRA,
    );
    (w.max(ew), h.max(eh))
}

fn compute_pin_toolbar_position(
    pin: &PinWindow,
    surface_w: u32,
    surface_h: u32,
    monitor_bounds: Option<MonitorRect>,
    custom_offset: (i32, i32),
) -> (i32, i32, bool, (i32, i32)) {
    compute_pin_toolbar_position_for_transform(
        &pin.transform,
        surface_w,
        surface_h,
        monitor_bounds,
        custom_offset,
    )
}

pub(super) fn compute_pin_toolbar_position_for_transform(
    transform: &PinTransform,
    surface_w: u32,
    surface_h: u32,
    monitor_bounds: Option<MonitorRect>,
    custom_offset: (i32, i32),
) -> (i32, i32, bool, (i32, i32)) {
    let pad = PIN_TOOLBAR_PAD as i32;
    let top_pad = (PIN_TOOLBAR_PAD + PIN_TOOLBAR_TOP_EXTRA) as i32;
    let bar_w = surface_w as i32 - pad * 2;
    let bar_h = surface_h as i32 - pad - top_pad;

    let (cw, ch) = transform.content_size();
    let pin_left = transform.margin_x.round() as i32 + transform.shadow_pad;
    let pin_top = transform.margin_y.round() as i32 + transform.shadow_pad;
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
