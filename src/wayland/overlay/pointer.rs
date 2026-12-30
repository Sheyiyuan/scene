//! Pointer interaction routing for [`CaptureOverlay`]: enter/leave, motion,
//! scroll wheel, left/right press, and release across toolbar, canvas, and selection handles.

use std::time::{Duration, Instant};

use crate::{
    action::Action,
    annotate::AnnotationTool,
    geometry::{
        RectI, SelectionHandle, apply_selection_handle, hit_test_selection, normalize_rect,
        snap_window_at,
    },
    protocol::CaptureDelivery,
    text::TextEngine,
};

use super::super::{
    editor::{CanvasEditor, EditorPointerEvent},
    toolbar::{DeckMode, ToolbarAction, ToolbarHit, ToolbarLayout},
};
use super::{
    CaptureOverlay, HANDLE_HIT_RADIUS, OverlayPhase, OverlayPointerOutcome,
    state::sample_physical_coords,
};

const DOUBLE_CLICK_MAX_MS: u64 = 320;
const DOUBLE_CLICK_MAX_DIST: f64 = 8.0;

impl CaptureOverlay {
    pub fn on_pointer_enter(&mut self, monitor_idx: usize, pos: (f64, f64)) {
        let prev = self.cursor_monitor;
        self.cursor_monitor = Some(monitor_idx);
        self.cursor_pos = pos;
        self.clear_transient_vision_status();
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
            self.hovered_qr_pill = None;
            self.hovered_qr_idx = None;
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
        self.clear_transient_vision_status();

        let ix = pos.0.round() as i32;
        let iy = pos.1.round() as i32;

        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
            && self.deck_drag.is_dragging()
        {
            let mon_w = self.monitors[monitor_idx].logical_w;
            let mon_h = self.monitors[monitor_idx].logical_h;
            let state = self.toolbar_state();
            if self.deck_drag.on_motion(pos, |off| {
                ToolbarLayout::clamp_deck_offset(rect, mon_w, mon_h, &state, off)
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
            && self.toolbar_drag.is_dragging()
        {
            let mon_w = self.monitors[monitor_idx].logical_w;
            let mon_h = self.monitors[monitor_idx].logical_h;
            let mode = self.toolbar_mode();
            let state = self.toolbar_state();
            let deck_off = self.deck_drag.offset;
            if self.toolbar_drag.on_motion(pos, |off| {
                ToolbarLayout::clamp_palette_offset(rect, mon_w, mon_h, mode, &state, off, deck_off)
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
            let cleared =
                self.hovered_qr_idx.take().is_some() | self.hovered_qr_pill.take().is_some();
            let cx = pos.0 as f32 - rect.x as f32;
            let cy = pos.1 as f32 - rect.y as f32;
            if self.editor.on_motion(cx, cy, shift) || cleared {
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
                    let prev_rect = *current_rect;
                    let next_rect = apply_selection_handle(
                        start_rect,
                        handle,
                        ix - start_x,
                        iy - start_y,
                        bounds,
                    );
                    *current_rect = next_rect;
                    self.apply_selection_rect_change(prev_rect, next_rect);
                    self.mark_dirty(monitor_idx);
                }
            }
            OverlayPhase::Selected { .. } => {
                let prev = (
                    self.hovered_toolbar,
                    self.hovered_qr_pill,
                    self.hovered_qr_idx,
                    self.active_qr_idx,
                );
                self.update_hover_state(monitor_idx, pos);
                if prev
                    != (
                        self.hovered_toolbar,
                        self.hovered_qr_pill,
                        self.hovered_qr_idx,
                        self.active_qr_idx,
                    )
                    || self.editor.eyedropper_active()
                {
                    self.mark_dirty(monitor_idx);
                }
            }
        }
    }

    pub fn on_left_press(
        &mut self,
        monitor_idx: usize,
        pos: (f64, f64),
        text: &TextEngine,
    ) -> OverlayPointerOutcome {
        self.cursor_monitor = Some(monitor_idx);
        self.cursor_pos = pos;
        self.clear_transient_vision_status();
        let ix = pos.0.round() as i32;
        let iy = pos.1.round() as i32;

        // 1. CaptureDeck & unified AnnotationPalette hit-test in Selected state.
        if let OverlayPhase::Selected {
            monitor_idx: sel_mon,
            rect,
        } = self.phase
            && sel_mon == monitor_idx
        {
            let layout = self.toolbar_layout(monitor_idx, rect);
            let hit = layout.hit_test(pos.0, pos.1);
            let is_deck_drag_zone = hit == Some(ToolbarHit::DeckDragHandle)
                || (hit == Some(ToolbarHit::DeckPanel)
                    && layout.contains_deck_header(pos.0, pos.1));
            if is_deck_drag_zone {
                let reset = self.deck_drag.on_grip_press_at(pos, Instant::now());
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
            let is_palette_drag_zone = hit == Some(ToolbarHit::DragHandle)
                || (hit.is_none() && layout.contains_primary_capsule(pos.0, pos.1));
            if is_palette_drag_zone {
                let reset = self.toolbar_drag.on_grip_press_at(pos, Instant::now());
                if reset {
                    self.update_hover_state(monitor_idx, pos);
                } else {
                    self.hovered_toolbar = None;
                }
                self.mark_dirty(monitor_idx);
                return OverlayPointerOutcome::None;
            }
            if let Some(hit) = hit {
                self.deck_drag.clear_double_click_history();
                self.toolbar_drag.clear_double_click_history();
                if let Some(out) = self.handle_deck_hit(monitor_idx, pos, hit) {
                    return out;
                }
                match hit {
                    ToolbarHit::Action(ToolbarAction::LiveToggle) => {
                        self.close_deck_popovers();
                        return OverlayPointerOutcome::ToggleLiveMode;
                    }
                    ToolbarHit::Action(ToolbarAction::ToggleAnnotate) => {
                        let out = self.toggle_annotate();
                        self.update_hover_state(monitor_idx, pos);
                        return out;
                    }
                    ToolbarHit::Action(ToolbarAction::ClearAll) => {
                        self.close_deck_popovers();
                        let had_ime =
                            self.editor.is_text_editing() || self.editor.is_font_picker_open();
                        let _ = self.editor.clear_all();
                        self.update_hover_state(monitor_idx, pos);
                        self.mark_dirty(monitor_idx);
                        return if had_ime {
                            OverlayPointerOutcome::ImeDisable
                        } else {
                            OverlayPointerOutcome::None
                        };
                    }
                    ToolbarHit::Action(act) => {
                        self.close_deck_popovers();
                        let _ = self.editor.close_font_picker();
                        let _ = self.editor.commit_text_session();
                        let action = match act {
                            ToolbarAction::LiveToggle
                            | ToolbarAction::ToggleAnnotate
                            | ToolbarAction::ClearAll => unreachable!(),
                            ToolbarAction::Ocr => Action::OverlayOcr,
                            ToolbarAction::Pin => Action::OverlayPin,
                            ToolbarAction::Save => Action::OverlaySave,
                            ToolbarAction::Copy => Action::OverlayCopy,
                            ToolbarAction::Cancel | ToolbarAction::Done => Action::OverlayCancel,
                        };
                        return OverlayPointerOutcome::TriggerAction(action);
                    }
                    ToolbarHit::Slider(_) | ToolbarHit::PickerSv | ToolbarHit::PickerHue => {
                        self.close_deck_popovers();
                        if self.editor.begin_toolbar_drag(&layout, hit, pos) {
                            self.update_hover_state(monitor_idx, pos);
                            self.mark_dirty(monitor_idx);
                        }
                        return OverlayPointerOutcome::None;
                    }
                    other => {
                        self.close_deck_popovers();
                        let out = self.editor.apply_toolbar_hit(other, text);
                        if let Some(t) = self.editor.active_tool
                            && t != AnnotationTool::Select
                        {
                            self.last_annotate_tool = t;
                        }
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
            if let Some(qr_hit) = self.hit_test_qr_pill(monitor_idx, rect, pos) {
                return OverlayPointerOutcome::QrPillClick(qr_hit);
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
            if self.close_deck_popovers() {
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
                    self.hovered_qr_pill = None;
                    self.hovered_qr_idx = None;
                    self.reset_panel_drags();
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
                    self.hovered_qr_idx = None;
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
                if self.is_record_mode() || matches!(self.delivery, CaptureDelivery::Record(_)) {
                    if self.record_countdown_remaining.is_some() {
                        return OverlayPointerOutcome::None;
                    }
                    let delay = self.delay_popover.delay_secs;
                    if delay > 0 {
                        self.record_countdown_remaining = Some(delay);
                        self.mark_dirty(monitor_idx);
                        return OverlayPointerOutcome::StartRecordCountdown(delay);
                    }
                    return OverlayPointerOutcome::StartRecording(self.current_record_options());
                }
                if self.is_scroll_mode() || matches!(self.delivery, CaptureDelivery::Scroll) {
                    if self.scroll_countdown_remaining.is_some() {
                        return OverlayPointerOutcome::None;
                    }
                    let delay = self.delay_popover.delay_secs;
                    if delay > 0 {
                        self.scroll_countdown_remaining = Some(delay);
                        self.mark_dirty(monitor_idx);
                        return OverlayPointerOutcome::StartScrollCountdown(delay);
                    }
                    return OverlayPointerOutcome::StartScroll;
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
            self.hovered_qr_pill = None;
            self.hovered_qr_idx = None;
            self.reset_panel_drags();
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
        self.reset_panel_drags();
        self.close_deck_popovers();
        self.annotate_open = self.photo_annotate_pref;
        self.toolbar_anim
            .reset(self.deck_mode == DeckMode::Photo && self.annotate_open);
        let prev_style = self.editor.style.clone();
        let prev_recent = self.editor.recent_fonts.clone();
        self.editor = CanvasEditor::new_with_style_and_recent(true, None, prev_style, prev_recent);
        self.cached_crop = None;
        self.clear_vision_state();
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
        self.clear_transient_vision_status();

        if self.deck_drag.on_release() || self.toolbar_drag.on_release() {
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
            let changed = self.editor.on_release();
            let prev = (self.hovered_qr_idx, self.hovered_qr_pill);
            self.update_hover_state(monitor_idx, pos);
            if changed || prev != (self.hovered_qr_idx, self.hovered_qr_pill) {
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
                    if matches!(
                        self.delivery,
                        CaptureDelivery::Record(_) | CaptureDelivery::Scroll
                    ) {
                        self.deck_mode = if matches!(self.delivery, CaptureDelivery::Scroll) {
                            DeckMode::Scroll
                        } else {
                            DeckMode::Record
                        };
                        self.annotate_open = false;
                        self.record_popover.open = false;
                        self.close_delay_popover();
                        self.editor.color_picker_open = false;
                        let _ = self.editor.close_font_picker();
                        self.update_hover_state(monitor_idx, pos);
                        self.mark_all_dirty();
                        return OverlayPointerOutcome::None;
                    }
                    self.annotate_open = self.photo_annotate_pref;
                    if self.delivery == CaptureDelivery::Interactive {
                        self.refresh_auto_qr();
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
                self.refresh_auto_qr();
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
        if self.record_countdown_remaining.take().is_some() {
            self.mark_all_dirty();
            return OverlayPointerOutcome::CancelRecordCountdown;
        }
        if self.scroll_countdown_remaining.take().is_some() {
            self.mark_all_dirty();
            return OverlayPointerOutcome::CancelScrollCountdown;
        }
        if self.close_deck_popovers() {
            self.mark_all_dirty();
            return OverlayPointerOutcome::None;
        }
        if !matches!(
            self.delivery,
            CaptureDelivery::Record(_) | CaptureDelivery::Scroll
        ) && self.close_record_mode()
        {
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
                // without discarding the user's crop or drawn annotations.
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
                self.close_deck_popovers();
                if !matches!(
                    self.delivery,
                    CaptureDelivery::Record(_) | CaptureDelivery::Scroll
                ) {
                    self.deck_mode = DeckMode::Photo;
                    self.annotate_open = self.photo_annotate_pref;
                } else {
                    self.annotate_open = false;
                }
                self.toolbar_anim
                    .reset(self.deck_mode == DeckMode::Photo && self.annotate_open);
                self.reset_panel_drags();
                let prev_style = self.editor.style.clone();
                let prev_recent = self.editor.recent_fonts.clone();
                self.editor =
                    CanvasEditor::new_with_style_and_recent(true, None, prev_style, prev_recent);
                self.cached_crop = None;
                self.clear_vision_state();
                if let Some(idx) = self.cursor_monitor {
                    let pos = self.cursor_pos;
                    self.update_hover_state(idx, pos);
                }
                self.mark_all_dirty();
                OverlayPointerOutcome::None
            }
        }
    }
}
