//! Selection state machine helpers, toolbar drag controller, hover snapping,
//! color-format/record-popover helpers, and dynamic Wayland cursor shape mapping.

use std::time::{Duration, Instant};

use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    annotate::{AnnotationTool, LoupePart},
    geometry::{
        RectI, SelectionHandle, hit_test_selection, normalize_rect, nudge_selection, snap_window_at,
    },
    image_io::RgbaImage,
    record::RecordOptions,
};

use super::super::toolbar::{
    DeckMode, DelayPopoverState, RecordPopoverState, ToolbarLayout, ToolbarMode, ToolbarState,
    cursor_shape_for_toolbar_drag, cursor_shape_for_toolbar_hit,
};
use super::{
    CaptureOverlay, HANDLE_HIT_RADIUS, OverlayPhase, OverlayPointerOutcome, OverlaySelection,
};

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

impl CaptureOverlay {
    /// Return the current user drag offset `(dx, dy)` applied to the `AnnotationPalette`.
    pub fn toolbar_offset(&self) -> (f32, f32) {
        self.toolbar_drag.offset
    }

    /// Return the current user drag offset `(dx, dy)` applied to the `CaptureDeck`.
    pub fn deck_offset(&self) -> (f32, f32) {
        self.deck_drag.offset
    }

    /// Return `true` when the user is currently dragging either `CaptureDeck` or `AnnotationPalette`.
    pub fn is_toolbar_dragging(&self) -> bool {
        self.deck_drag.is_dragging() || self.toolbar_drag.is_dragging()
    }

    pub(super) fn reset_panel_drags(&mut self) {
        self.deck_drag.reset();
        self.toolbar_drag.reset();
    }

    /// Restore saved user drag offsets after Option-A delayed recapture.
    pub fn restore_panel_offsets(&mut self, deck_offset: (f32, f32), toolbar_offset: (f32, f32)) {
        self.deck_drag.offset = deck_offset;
        self.toolbar_drag.offset = toolbar_offset;
    }

    /// Replace a monitor's captured image and invalidate all backing & cropped caches.
    pub fn replace_monitor_image(&mut self, monitor_idx: usize, image: RgbaImage) {
        if let Some(mon) = self.monitors.get_mut(monitor_idx) {
            mon.replace_image(image);
        }
        self.cached_crop = None;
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
    /// together with the non-destructive [`crate::annotate::AnnotationDoc`].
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

    pub(super) fn apply_selection_rect_change(&mut self, prev: RectI, next: RectI) {
        if next.x != prev.x || next.y != prev.y {
            self.editor
                .shift_origin((prev.x - next.x) as f32, (prev.y - next.y) as f32);
        }
        self.cached_crop = None;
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
            self.apply_selection_rect_change(rect, next);
            self.phase = OverlayPhase::Selected {
                monitor_idx,
                rect: next,
            };
            self.refresh_auto_qr();
            self.mark_dirty(monitor_idx);
        }
    }

    /// Return `true` when the `CaptureDeck` is currently in inline Record mode.
    pub fn is_record_mode(&self) -> bool {
        !self.standalone && !self.live_mode && self.deck_mode == DeckMode::Record
    }

    /// Return `true` when the `CaptureDeck` is currently in inline Scroll mode.
    pub fn is_scroll_mode(&self) -> bool {
        !self.standalone && !self.live_mode && self.deck_mode == DeckMode::Scroll
    }

    /// Close inline Record or Scroll mode back to Photo mode if active. Returns `true` if mode changed.
    pub fn close_record_mode(&mut self) -> bool {
        if matches!(self.deck_mode, DeckMode::Record | DeckMode::Scroll) {
            self.deck_mode = DeckMode::Photo;
            self.record_popover.open = false;
            self.record_countdown_remaining = None;
            self.scroll_countdown_remaining = None;
            self.annotate_open = self.photo_annotate_pref;
            self.refresh_auto_qr();
            true
        } else {
            false
        }
    }

    /// Switch `CaptureDeck` to `mode`, cleanly closing popovers/live-mode when entering
    /// `DeckMode::Record` or `DeckMode::Scroll` and restoring the user's annotation palette
    /// preference on return to `Photo`.
    pub fn set_deck_mode(&mut self, mode: DeckMode) -> OverlayPointerOutcome {
        if self.standalone || self.deck_mode == mode {
            return OverlayPointerOutcome::None;
        }
        match mode {
            DeckMode::Photo => {
                let had_rec_cd = self.record_countdown_remaining.take().is_some();
                let had_scroll_cd = self.scroll_countdown_remaining.take().is_some();
                self.deck_mode = DeckMode::Photo;
                self.record_popover.open = false;
                self.close_delay_popover();
                self.annotate_open = self.photo_annotate_pref;
                self.refresh_auto_qr();
                if let Some(idx) = self.selected_monitor_idx() {
                    self.mark_dirty(idx);
                }
                if had_rec_cd {
                    OverlayPointerOutcome::CancelRecordCountdown
                } else if had_scroll_cd {
                    OverlayPointerOutcome::CancelScrollCountdown
                } else {
                    OverlayPointerOutcome::None
                }
            }
            DeckMode::Record | DeckMode::Scroll => {
                if let Some(t) = self.editor.active_tool
                    && t != AnnotationTool::Select
                {
                    self.last_annotate_tool = t;
                }
                let had_rec_cd = self.record_countdown_remaining.take().is_some();
                let had_scroll_cd = self.scroll_countdown_remaining.take().is_some();
                let was_live = self.live_mode;
                self.live_mode = false;
                self.deck_mode = mode;
                self.record_popover.open = false;
                self.close_delay_popover();
                self.annotate_open = false;
                self.editor.color_picker_open = false;
                let _ = self.editor.cancel_eyedropper();
                let was_font_open = self.editor.close_font_picker();
                let ended_text = self.editor.commit_text_session();
                self.editor.active_tool = None;
                self.editor.selected_item = None;
                self.editor.draft = None;
                self.qr_hits.clear();
                self.active_qr_idx = 0;
                self.hovered_qr_idx = None;
                self.hovered_qr_pill = None;
                self.qr_scroll_accum = 0.0;
                self.mark_all_dirty();
                if was_live {
                    OverlayPointerOutcome::SyncLiveInputRegion
                } else if had_rec_cd {
                    OverlayPointerOutcome::CancelRecordCountdown
                } else if had_scroll_cd {
                    OverlayPointerOutcome::CancelScrollCountdown
                } else if was_font_open {
                    OverlayPointerOutcome::ImeRetarget
                } else if ended_text {
                    OverlayPointerOutcome::ImeDisable
                } else {
                    OverlayPointerOutcome::None
                }
            }
        }
    }

    /// Toggle the on-demand `AnnotationPalette` in `Overlay` photo mode.
    pub fn toggle_annotate(&mut self) -> OverlayPointerOutcome {
        if self.standalone || self.live_mode || self.deck_mode != DeckMode::Photo {
            return OverlayPointerOutcome::None;
        }
        self.close_deck_popovers();
        if !self.annotate_open {
            self.annotate_open = true;
            self.photo_annotate_pref = true;
            if self.editor.active_tool.is_none() {
                let _ = self.editor.select_tool(self.last_annotate_tool, false);
            }
            if let Some(idx) = self.selected_monitor_idx() {
                self.mark_dirty(idx);
            }
            OverlayPointerOutcome::None
        } else {
            if let Some(t) = self.editor.active_tool
                && t != AnnotationTool::Select
            {
                self.last_annotate_tool = t;
            }
            self.annotate_open = false;
            self.photo_annotate_pref = false;
            self.editor.color_picker_open = false;
            let _ = self.editor.cancel_eyedropper();
            let was_font_open = self.editor.close_font_picker();
            let ended_text = self.editor.commit_text_session();
            self.editor.active_tool = None;
            self.editor.selected_item = None;
            self.editor.draft = None;
            if let Some(idx) = self.selected_monitor_idx() {
                self.mark_dirty(idx);
            }
            if was_font_open {
                OverlayPointerOutcome::ImeRetarget
            } else if ended_text {
                OverlayPointerOutcome::ImeDisable
            } else {
                OverlayPointerOutcome::None
            }
        }
    }

    /// Build [`RecordOptions`] reflecting the current inline Record settings.
    pub fn current_record_options(&self) -> RecordOptions {
        self.record_popover
            .to_options(self.record_out_path.clone(), self.record_encoder.clone())
    }

    /// Select an annotation tool via keyboard shortcut; auto-opens `AnnotationPalette` in `Overlay`
    /// Photo mode and returns `true` if IME should be disabled.
    pub fn select_tool(&mut self, tool: AnnotationTool) -> bool {
        if !matches!(self.phase, OverlayPhase::Selected { .. }) {
            return false;
        }
        if !self.standalone {
            self.deck_mode = DeckMode::Photo;
            self.close_deck_popovers();
            self.record_countdown_remaining = None;
            self.scroll_countdown_remaining = None;
            self.annotate_open = true;
            self.photo_annotate_pref = true;
        }
        if tool != AnnotationTool::Select {
            self.last_annotate_tool = tool;
        }
        let was_font_open = self.editor.is_font_picker_open();
        let ended = self.editor.select_tool(tool, false);
        if let Some(idx) = self.selected_monitor_idx() {
            self.mark_dirty(idx);
        }
        ended || was_font_open
    }

    pub(super) fn update_hover_state(&mut self, monitor_idx: usize, pos: (f64, f64)) {
        match self.phase {
            OverlayPhase::HoverSnap {
                ref mut hovered_window,
            } => {
                self.hovered_toolbar = None;
                self.hovered_qr_pill = None;
                self.hovered_qr_idx = None;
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
                let over_chrome =
                    self.hovered_toolbar.is_some() || layout.contains_any_capsule(pos.0, pos.1);
                self.hovered_qr_pill = if !over_chrome {
                    self.hit_test_qr_pill(monitor_idx, rect, pos)
                } else {
                    None
                };
                let can_hover_qr = !over_chrome
                    && self.hovered_qr_pill.is_none()
                    && !self.live_mode
                    && !self.is_toolbar_dragging()
                    && !self.editor.is_toolbar_dragging()
                    && !self.editor.is_dragging()
                    && !self.editor.eyedropper_active();
                if can_hover_qr {
                    let qr_idx = self.hit_test_qr_region(monitor_idx, rect, pos);
                    self.hovered_qr_idx = qr_idx;
                    if let Some(idx) = qr_idx {
                        self.active_qr_idx = idx;
                    }
                } else {
                    self.hovered_qr_idx = None;
                }
            }
            _ => {
                self.hovered_toolbar = None;
                self.hovered_qr_pill = None;
                self.hovered_qr_idx = None;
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
        state.deck_mode = if self.standalone {
            DeckMode::Photo
        } else {
            self.deck_mode
        };
        state.annotate_open = self.standalone || self.annotate_open;
        state.capture_show_cursor = self.capture_show_cursor;
        state.delay = if self.standalone {
            DelayPopoverState::default()
        } else {
            let mut d = self.delay_popover.clone();
            d.caret_visible = self.delay_caret_visible_now();
            d
        };
        state.record = if self.standalone {
            RecordPopoverState::default()
        } else {
            self.record_popover
        };
        state.record_countdown_remaining = if self.standalone {
            None
        } else {
            self.record_countdown_remaining
        };
        state.scroll_countdown_remaining = if self.standalone {
            None
        } else {
            self.scroll_countdown_remaining
        };
        state
    }

    pub(crate) fn toolbar_layout(&self, monitor_idx: usize, rect: RectI) -> ToolbarLayout {
        let mon = &self.monitors[monitor_idx];
        let state = self.toolbar_state();
        ToolbarLayout::compute_for_overlay_with_offsets(
            rect,
            mon.logical_w,
            mon.logical_h,
            self.toolbar_mode(),
            &state,
            self.toolbar_drag.offset,
            self.deck_drag.offset,
        )
    }

    pub(crate) fn ensure_crop_image(
        &mut self,
        monitor_idx: usize,
        rect: RectI,
    ) -> Option<RgbaImage> {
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
                if self.is_toolbar_dragging() {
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
                if self.hit_test_qr_pill(monitor_idx, rect, pos).is_some() {
                    return Shape::Pointer;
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
}

pub(super) fn sample_physical_coords(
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
