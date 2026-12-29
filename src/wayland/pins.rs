//! Floating pin creation, lifecycle management, bulk operations, and drag handling.

use std::fs;

use smithay_client_toolkit::shell::WaylandSurface;
use wayland_client::protocol::wl_output;

use crate::{
    annotate::AnnotationDoc,
    clipboard::{self, ClipboardContent},
    geometry::{LayerDragTarget, MonitorRect, resolve_layer_drag},
    history::HistoryKind,
    image_io::RgbaImage,
    protocol::PinSource,
};

use super::{
    DaemonState, DragSyncCallback,
    pin::{PIN_SHADOW_PAD, PinWindow},
};

impl DaemonState {
    pub(super) fn target_pin_id(&self) -> Option<u64> {
        self.active_pin_target
            .or(self.focused_pin_id)
            .or_else(|| self.pins.last().map(|p| p.id))
    }

    // ── Pin creation & management ────────────────────────────────────────────

    pub(super) fn pin_from_source(&mut self, source: PinSource) -> Result<u64, String> {
        let (label, image, logical_size, initial_doc) = match source {
            PinSource::Clipboard => {
                let content = clipboard::read_external_or_local(Some(&self.clipboard))
                    .map_err(|e| format!("failed to read clipboard: {e}"))?
                    .ok_or_else(|| "clipboard is empty or has no PNG/text content".to_owned())?;
                match content {
                    ClipboardContent::Png(bytes) => {
                        let img = RgbaImage::decode_png(&bytes)
                            .map_err(|e| format!("failed to decode clipboard PNG: {e}"))?;
                        let dims = (img.width, img.height);
                        (
                            format!("Clipboard {}×{}", img.width, img.height),
                            img,
                            dims,
                            AnnotationDoc::new(),
                        )
                    }
                    ClipboardContent::Text(text)
                    | ClipboardContent::FileUri {
                        path_text: text, ..
                    } => {
                        let (w, h, pixels) = self.text_engine.render_text_pin_card(&text, 520);
                        let img = RgbaImage::new(w, h, pixels)
                            .map_err(|e| format!("failed to build text card image: {e}"))?;
                        (
                            "Clipboard text".to_owned(),
                            img,
                            (w, h),
                            AnnotationDoc::new(),
                        )
                    }
                }
            }
            PinSource::File(path) => {
                let bytes = fs::read(&path)
                    .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
                let img = RgbaImage::decode_png(&bytes)
                    .map_err(|e| format!("failed to decode PNG {}: {e}", path.display()))?;
                let dims = (img.width, img.height);
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("image.png");
                (name.to_owned(), img, dims, AnnotationDoc::new())
            }
            PinSource::Text(text) => {
                let (w, h, pixels) = self.text_engine.render_text_pin_card(&text, 520);
                let img = RgbaImage::new(w, h, pixels)
                    .map_err(|e| format!("failed to build text card image: {e}"))?;
                ("Text pin".to_owned(), img, (w, h), AnnotationDoc::new())
            }
            PinSource::Last => {
                let entry = self
                    .history
                    .latest()
                    .ok_or_else(|| "history is empty".to_owned())?;
                let image = entry.decode_image().map_err(|e| {
                    format!("failed to decode latest history entry #{}: {e}", entry.id)
                })?;
                let doc = entry
                    .annotations_json
                    .as_deref()
                    .and_then(|s| AnnotationDoc::from_json(s).ok())
                    .unwrap_or_default();
                let dims = self
                    .history_logical_sizes
                    .get(&entry.id)
                    .copied()
                    .unwrap_or((entry.width, entry.height));
                (entry.label.clone(), image, dims, doc)
            }
            PinSource::History(id) => {
                let entry = self
                    .history
                    .get(id)
                    .ok_or_else(|| format!("history entry #{id} not found"))?;
                let image = entry
                    .decode_image()
                    .map_err(|e| format!("failed to decode history entry #{id}: {e}"))?;
                let doc = entry
                    .annotations_json
                    .as_deref()
                    .and_then(|s| AnnotationDoc::from_json(s).ok())
                    .unwrap_or_default();
                let dims = self
                    .history_logical_sizes
                    .get(&id)
                    .copied()
                    .unwrap_or((entry.width, entry.height));
                (entry.label.clone(), image, dims, doc)
            }
        };

        let monitors = self.collect_monitors();
        let (output, mon_rect, mon_scale) = monitors
            .first()
            .map(|(o, r, s)| (Some(o.clone()), *r, *s))
            .unwrap_or((None, MonitorRect::new(0, 0, 1920, 1080), None));

        let max_w = (mon_rect.width as f32 * 0.75).max(160.0);
        let max_h = (mon_rect.height as f32 * 0.75).max(120.0);
        let fit_zoom = (max_w / logical_size.0.max(1) as f32)
            .min(max_h / logical_size.1.max(1) as f32)
            .min(1.0)
            .clamp(0.2, 1.0);

        let disp_w = (logical_size.0 as f32 * fit_zoom).round() as i32;
        let disp_h = (logical_size.1 as f32 * fit_zoom).round() as i32;
        let cascade = ((self.pins.len() % 6) as i32) * 24;
        let x = ((mon_rect.width - disp_w) / 2 + cascade).max(20) - PIN_SHADOW_PAD;
        let y = ((mon_rect.height - disp_h) / 2 + cascade).max(20) - PIN_SHADOW_PAD;

        self.spawn_pin_exact(
            label,
            image,
            initial_doc,
            x as f64,
            y as f64,
            logical_size.0,
            logical_size.1,
            fit_zoom,
            output,
            mon_scale,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_pin_exact(
        &mut self,
        label: String,
        image: RgbaImage,
        initial_doc: AnnotationDoc,
        margin_x: f64,
        margin_y: f64,
        base_w: u32,
        base_h: u32,
        initial_zoom: f32,
        output: Option<wl_output::WlOutput>,
        initial_scale: Option<f64>,
    ) -> Result<u64, String> {
        if self.pins_hidden {
            self.show_all_pins();
        }
        let pin_id = self.next_pin_id;
        self.next_pin_id += 1;

        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        let pin = PinWindow::new(
            pin_id,
            label,
            image,
            initial_doc,
            self.persisted_style.style.clone(),
            self.persisted_style.recent_fonts.clone(),
            margin_x,
            margin_y,
            base_w,
            base_h,
            initial_zoom,
            output,
            initial_scale,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        )?;
        self.pins.push(pin);
        self.focused_pin_id = Some(pin_id);
        self.sync_tray();
        let _ = self.conn.flush();
        Ok(pin_id)
    }

    pub(super) fn remove_pin(&mut self, pin_id: u64) {
        if self
            .context_menu
            .as_ref()
            .is_some_and(|m| m.pin_id == pin_id)
        {
            self.close_context_menu();
        }
        if self
            .pin_toolbar
            .as_ref()
            .is_some_and(|tb| tb.pin_id == pin_id)
        {
            self.exit_pin_annotate(pin_id);
        }
        if let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) {
            let mut pin = self.pins.remove(idx);
            let _ = pin.editor.commit_text_session();
            let logical = (pin.transform.base_w, pin.transform.base_h);
            pin.destroy();
            self.push_history(
                HistoryKind::ClosedPin,
                pin.label,
                pin.image,
                &pin.editor.doc,
                logical,
            );
        }
        if self.focused_pin_id == Some(pin_id) {
            self.focused_pin_id = self.pins.last().map(|p| p.id);
        }
        if self.active_pin_target == Some(pin_id) {
            self.active_pin_target = None;
        }
        self.sync_tray();
        let _ = self.conn.flush();
    }

    pub(super) fn hide_all_pins(&mut self) {
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.pins_hidden = true;
        for pin in &mut self.pins {
            pin.visible = false;
            pin.stop_drag();
            pin.unmap_surface();
        }
        self.sync_tray();
        let _ = self.conn.flush();
    }

    pub(super) fn show_all_pins(&mut self) {
        self.pins_hidden = false;
        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        for pin in &mut self.pins {
            pin.visible = true;
            if pin.surface.is_none()
                && let Err(err) = pin.create_surface(
                    None,
                    &self.compositor_state,
                    &self.layer_shell,
                    &self.shm,
                    viewporter.as_ref(),
                    frac_mgr.as_ref(),
                    &self.qh,
                )
            {
                eprintln!("scene: failed to re-map pin {}: {err}", pin.id);
            }
        }
        self.sync_tray();
        let _ = self.conn.flush();
    }

    pub(super) fn unghost_all_pins(&mut self) {
        for pin in &mut self.pins {
            if pin.transform.ghost {
                pin.set_ghost(false, &self.compositor_state);
            }
        }
        self.sync_tray();
        let _ = self.conn.flush();
    }

    pub(super) fn clear_all_pins(&mut self) {
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        let drained: Vec<PinWindow> = std::mem::take(&mut self.pins);
        for mut pin in drained {
            let _ = pin.editor.commit_text_session();
            let logical = (pin.transform.base_w, pin.transform.base_h);
            pin.destroy();
            self.push_history(
                HistoryKind::ClosedPin,
                pin.label,
                pin.image,
                &pin.editor.doc,
                logical,
            );
        }
        self.pins_hidden = false;
        self.focused_pin_id = None;
        self.active_pin_target = None;
        self.sync_tray();
        let _ = self.conn.flush();
    }

    /// Primary drag path (`zwp_relative_pointer_v1`): batch accumulated deltas into a single
    /// `set_margin + commit` (zero redraw during drag), switching `wl_output` when crossing edges.
    pub(super) fn flush_pin_drags(&mut self) {
        if let Some(tb) = &mut self.pin_toolbar
            && tb.dragging
        {
            let dx = std::mem::take(&mut tb.pending_drag_dx);
            let dy = std::mem::take(&mut tb.pending_drag_dy);
            if dx != 0.0 || dy != 0.0 {
                let pin_id = tb.pin_id;
                let mon_bounds = self
                    .pins
                    .iter()
                    .find(|p| p.id == pin_id)
                    .and_then(|p| self.monitor_for_output(p.output.as_ref()));
                if let (Some(pin), Some(tb)) = (
                    self.pins.iter().find(|p| p.id == pin_id),
                    &mut self.pin_toolbar,
                ) && tb.apply_drag_step(pin, mon_bounds, dx, dy)
                {
                    let _ = self.conn.flush();
                }
            }
        }

        let Some(pin_idx) = self.pins.iter().position(|p| p.dragging) else {
            return;
        };

        let dx = std::mem::take(&mut self.pins[pin_idx].pending_drag_dx);
        let dy = std::mem::take(&mut self.pins[pin_idx].pending_drag_dy);
        if dx == 0.0 && dy == 0.0 {
            return;
        }

        self.apply_pin_drag_step(pin_idx, dx, dy, false);
    }

    pub(super) fn apply_pin_drag_step(
        &mut self,
        pin_idx: usize,
        dx: f64,
        dy: f64,
        send_sync: bool,
    ) {
        let monitors = self.collect_monitors();
        let monitor_rects: Vec<MonitorRect> = monitors.iter().map(|(_, r, _)| *r).collect();

        let pin = &mut self.pins[pin_idx];
        let old_mx = pin.transform.margin_x.round() as i32;
        let old_my = pin.transform.margin_y.round() as i32;
        pin.transform.margin_x += dx;
        pin.transform.margin_y += dy;
        let target_mx = pin.transform.margin_x.round() as i32;
        let target_my = pin.transform.margin_y.round() as i32;

        if target_mx == old_mx && target_my == old_my {
            return;
        }

        let step = (target_mx - old_mx, target_my - old_my);
        let (sw, sh) = pin.transform.surface_size();
        let cur_mon_idx = pin
            .output
            .as_ref()
            .and_then(|o| monitors.iter().position(|(mo, _, _)| mo == o))
            .unwrap_or(0);

        match resolve_layer_drag(
            &monitor_rects,
            cur_mon_idx,
            (old_mx, old_my),
            step,
            (sw as i32, sh as i32),
            40,
        ) {
            LayerDragTarget::SameMonitor(nx, ny) => {
                if let Some(surf) = &pin.surface {
                    surf.layer.set_margin(ny, 0, 0, nx);
                    surf.layer.commit();
                    if send_sync {
                        let pin_id = pin.id;
                        self.conn
                            .display()
                            .sync(&self.qh, DragSyncCallback { pin_id });
                        pin.fallback_sync_pending = true;
                    }
                    let _ = self.conn.flush();
                    pin.drag_moved_since_draw = true;
                }
            }
            LayerDragTarget::SwitchMonitor { index, x, y } => {
                if let Some((new_out, _, new_scale)) = monitors.get(index) {
                    let frac_x = pin.transform.margin_x - target_mx as f64;
                    let frac_y = pin.transform.margin_y - target_my as f64;
                    pin.output = Some(new_out.clone());
                    pin.transform.margin_x = x as f64 + frac_x;
                    pin.transform.margin_y = y as f64 + frac_y;
                    pin.drag_moved_since_draw = true;

                    let viewporter = self.viewporter.as_ref().and_then(|g| g.get().ok()).cloned();
                    let frac_mgr = self
                        .fractional_scale_mgr
                        .as_ref()
                        .and_then(|g| g.get().ok())
                        .cloned();
                    if let Err(err) = pin.create_surface(
                        *new_scale,
                        &self.compositor_state,
                        &self.layer_shell,
                        &self.shm,
                        viewporter.as_ref(),
                        frac_mgr.as_ref(),
                        &self.qh,
                    ) {
                        eprintln!("scene: cross-monitor pin switch failed: {err}");
                    }
                    let _ = self.conn.flush();
                }
            }
        }
    }
}
