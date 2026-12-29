//! Live screen annotation state transitions, pointer/scroll routing, and cursor shapes for
//! [`RecordHud`].

use std::time::Instant;

use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    annotate::{AnnotationStyle, AnnotationTool},
    text::TextEngine,
    wayland::{
        editor::EditorPointerEvent,
        toolbar::{
            ToolbarAction, ToolbarHit, ToolbarLayout, cursor_shape_for_toolbar_drag,
            cursor_shape_for_toolbar_hit,
        },
    },
};

use super::{RecordHud, RecordHudAction, RecordHudHit, RecordHudLayout};

/// Return `true` when `tool` is supported during live screen recording annotation.
///
/// Pixel-sampling tools ([`AnnotationTool::Mosaic`] and [`AnnotationTool::Loupe`]) are disabled
/// because the video content underneath changes continuously.
pub const fn is_record_tool_supported(tool: AnnotationTool) -> bool {
    !matches!(tool, AnnotationTool::Mosaic | AnnotationTool::Loupe)
}

impl RecordHud {
    /// Enter live screen annotation mode, syncing the latest persisted style and ensuring a valid
    /// live-video-compatible tool is selected.
    pub fn enter_annotate(&mut self, style: AnnotationStyle, recent_fonts: Vec<String>) {
        self.editor
            .set_default_style_and_recent(style, recent_fonts);
        let needs_default_tool = self
            .editor
            .active_tool
            .is_none_or(|t| !is_record_tool_supported(t));
        if needs_default_tool {
            self.editor.active_tool = Some(AnnotationTool::Arrow);
        }
        self.annotating = true;
        self.needs_redraw = true;
    }

    /// Exit live screen annotation mode back to click-through mode while keeping drawn annotations.
    ///
    /// Commits any in-progress text session and closes popovers. Returns `true` if IME was active
    /// and should be disabled by the Wayland host.
    pub fn exit_annotate(&mut self) -> bool {
        let closed_font = self.editor.close_font_picker();
        let ended_text = self.editor.commit_text_session();
        self.editor.color_picker_open = false;
        self.editor.draft = None;
        self.editor.selected_item = None;
        let _ = self.editor.end_toolbar_drag();
        let _ = self.toolbar_drag_ctrl.on_release();
        self.annotating = false;
        self.hovered_toolbar = None;
        self.needs_redraw = true;
        closed_font || ended_text
    }

    fn update_hover_state(&mut self, pos: (f64, f64)) -> bool {
        let hud_hit = self.layout().hit_test(pos.0, pos.1);
        let tb_hit = if hud_hit.is_none() && self.annotating && !self.finalizing {
            self.toolbar_layout().hit_test(pos.0, pos.1)
        } else {
            None
        };
        let changed = self.hovered != hud_hit || self.hovered_toolbar != tb_hit;
        self.hovered = hud_hit;
        self.hovered_toolbar = tb_hit;
        changed
    }

    pub fn on_pointer_enter(&mut self, pos: (f64, f64)) {
        if self.update_hover_state(pos) {
            self.needs_redraw = true;
        }
    }

    pub fn on_pointer_leave(&mut self) {
        if !self.is_dragging() && (self.hovered.is_some() || self.hovered_toolbar.is_some()) {
            self.hovered = None;
            self.hovered_toolbar = None;
            self.needs_redraw = true;
        }
    }

    pub fn on_pointer_motion(&mut self, pos: (f64, f64), shift: bool) {
        if self.drag_ctrl.is_dragging() {
            let rect = self.record_rect;
            let bw = self.logical_w;
            let bh = self.logical_h;
            if self
                .drag_ctrl
                .on_motion(pos, |off| RecordHudLayout::clamp_offset(rect, bw, bh, off))
            {
                self.needs_redraw = true;
            }
            return;
        }

        if self.toolbar_drag_ctrl.is_dragging() {
            let capsule_rect = self.layout().capsule_rect;
            let bw = self.logical_w;
            let bh = self.logical_h;
            let state = self.toolbar_state();
            if self.toolbar_drag_ctrl.on_motion(pos, |off| {
                ToolbarLayout::clamp_record_hud_offset(capsule_rect, bw, bh, &state, off)
            }) {
                self.needs_redraw = true;
            }
            return;
        }

        if self.editor.is_toolbar_dragging() {
            let tb_layout = self.toolbar_layout();
            if self.editor.update_toolbar_drag(&tb_layout, pos) {
                self.needs_redraw = true;
            }
            return;
        }

        if self.editor.is_dragging() {
            let cx = pos.0 as f32 - self.record_rect.x as f32;
            let cy = pos.1 as f32 - self.record_rect.y as f32;
            if self.editor.on_motion(cx, cy, shift) {
                self.needs_redraw = true;
            }
            return;
        }

        if self.update_hover_state(pos) {
            self.needs_redraw = true;
        }
    }

    /// Scroll the open font picker popover when the pointer hovers over it.
    pub fn on_pointer_axis(&mut self, pos: (f64, f64), steps: f32) -> bool {
        if !self.annotating || self.finalizing || !self.editor.is_font_picker_open() {
            return false;
        }
        let tb_layout = self.toolbar_layout();
        let over_panel = tb_layout.font_picker_rect.is_some_and(|(x, y, w, h)| {
            let px = pos.0 as f32;
            let py = pos.1 as f32;
            px >= x && px <= x + w && py >= y && py <= y + h
        });
        if !over_panel {
            return false;
        }
        if self.editor.scroll_font_picker(steps) {
            let _ = self.update_hover_state(pos);
            self.needs_redraw = true;
        }
        true
    }

    pub fn on_left_press(&mut self, pos: (f64, f64), text: &TextEngine) -> RecordHudAction {
        // 1. Main control capsule always has highest hit priority.
        let layout = self.layout();
        let hit = layout.hit_test(pos.0, pos.1);
        let is_drag_zone = hit == Some(RecordHudHit::DragHandle)
            || (hit.is_none() && layout.contains_capsule(pos.0, pos.1));
        if is_drag_zone {
            let reset = self.drag_ctrl.on_grip_press_at(pos, Instant::now());
            if reset {
                let _ = self.update_hover_state(pos);
            } else {
                self.hovered = None;
                self.hovered_toolbar = None;
            }
            self.needs_redraw = true;
            return RecordHudAction::SyncInputRegion;
        }

        if let Some(hit) = hit {
            self.drag_ctrl.clear_double_click_history();
            return match hit {
                RecordHudHit::DragHandle => unreachable!(),
                RecordHudHit::AnnotateToggle => RecordHudAction::ToggleAnnotate,
                RecordHudHit::Snapshot => RecordHudAction::Snapshot,
                RecordHudHit::PauseToggle => RecordHudAction::TogglePause,
                RecordHudHit::Stop => RecordHudAction::Stop,
                RecordHudHit::Cancel => RecordHudAction::Cancel,
            };
        }

        if !self.annotating || self.finalizing {
            return RecordHudAction::None;
        }

        // 2. Annotation toolbar capsule, attribute capsule, color picker, and font picker.
        let tb_layout = self.toolbar_layout();
        let tb_hit = tb_layout.hit_test(pos.0, pos.1);
        let is_tb_drag_zone = tb_hit == Some(ToolbarHit::DragHandle)
            || (tb_hit.is_none() && tb_layout.contains_primary_capsule(pos.0, pos.1));
        if is_tb_drag_zone {
            let reset = self.toolbar_drag_ctrl.on_grip_press_at(pos, Instant::now());
            if reset {
                let _ = self.update_hover_state(pos);
            } else {
                self.hovered = None;
                self.hovered_toolbar = None;
            }
            self.needs_redraw = true;
            return RecordHudAction::SyncInputRegion;
        }

        if let Some(tb_hit) = tb_hit {
            self.toolbar_drag_ctrl.clear_double_click_history();
            return match tb_hit {
                ToolbarHit::DragHandle => unreachable!(),
                ToolbarHit::Action(ToolbarAction::ClearAll) => {
                    let had_ime =
                        self.editor.is_text_editing() || self.editor.is_font_picker_open();
                    let _ = self.editor.clear_all();
                    let _ = self.update_hover_state(pos);
                    self.needs_redraw = true;
                    if had_ime {
                        RecordHudAction::ImeDisable
                    } else {
                        RecordHudAction::SyncInputRegion
                    }
                }
                ToolbarHit::Action(ToolbarAction::Done) => RecordHudAction::ToggleAnnotate,
                ToolbarHit::Action(_) => RecordHudAction::None,
                ToolbarHit::Slider(_) | ToolbarHit::PickerSv | ToolbarHit::PickerHue => {
                    if self.editor.begin_toolbar_drag(&tb_layout, tb_hit, pos) {
                        let _ = self.update_hover_state(pos);
                        self.needs_redraw = true;
                        return RecordHudAction::SyncInputRegion;
                    }
                    RecordHudAction::None
                }
                other => {
                    if let ToolbarHit::Tool(tool) = other
                        && !is_record_tool_supported(tool)
                    {
                        return RecordHudAction::None;
                    }
                    let out = self.editor.apply_toolbar_hit(other, text);
                    let _ = self.update_hover_state(pos);
                    self.needs_redraw = true;
                    if out.ime_retarget {
                        RecordHudAction::ImeRetarget
                    } else if out.font_search_cleared {
                        RecordHudAction::ImeSyncSearch
                    } else if out.ended_text_session {
                        RecordHudAction::ImeDisable
                    } else {
                        RecordHudAction::SyncInputRegion
                    }
                }
            };
        }

        if tb_layout.contains_any_capsule(pos.0, pos.1) {
            return RecordHudAction::None;
        }

        // 3. Clicking outside open popovers dismisses them first.
        if self.editor.close_font_picker() {
            let _ = self.update_hover_state(pos);
            self.needs_redraw = true;
            return RecordHudAction::ImeRetarget;
        }
        if self.editor.color_picker_open {
            self.editor.color_picker_open = false;
            let _ = self.update_hover_state(pos);
            self.needs_redraw = true;
            return RecordHudAction::SyncInputRegion;
        }

        // 4. Canvas annotation interaction inside `record_rect` (local coordinates).
        let ix = pos.0.round() as i32;
        let iy = pos.1.round() as i32;
        if self.editor.is_text_editing() || self.record_rect.contains(ix, iy) {
            let cx = pos.0 as f32 - self.record_rect.x as f32;
            let cy = pos.1 as f32 - self.record_rect.y as f32;
            let evt =
                self.editor
                    .on_press(cx, cy, self.record_rect.w as f32, self.record_rect.h as f32);
            self.needs_redraw = true;
            return match evt {
                EditorPointerEvent::StartedTextEdit => RecordHudAction::ImeEnable,
                EditorPointerEvent::EndedTextEdit => RecordHudAction::ImeDisable,
                EditorPointerEvent::Handled => RecordHudAction::SyncInputRegion,
                EditorPointerEvent::NotHandled => RecordHudAction::None,
            };
        }

        RecordHudAction::None
    }

    pub fn on_left_release(&mut self, pos: (f64, f64)) -> RecordHudAction {
        let mut changed = false;
        if self.drag_ctrl.on_release() {
            changed = true;
        }
        if self.toolbar_drag_ctrl.on_release() {
            changed = true;
        }
        if self.editor.end_toolbar_drag() {
            changed = true;
        }
        if self.editor.is_dragging() && self.editor.on_release() {
            changed = true;
        }
        if changed {
            let _ = self.update_hover_state(pos);
            self.needs_redraw = true;
            return RecordHudAction::SyncInputRegion;
        }
        RecordHudAction::None
    }

    pub fn on_right_press(&mut self) -> RecordHudAction {
        if !self.annotating || self.finalizing {
            return RecordHudAction::None;
        }
        if self.editor.close_font_picker() {
            self.needs_redraw = true;
            return RecordHudAction::ImeRetarget;
        }
        if self.editor.color_picker_open {
            self.editor.color_picker_open = false;
            self.needs_redraw = true;
            return RecordHudAction::SyncInputRegion;
        }
        if self.editor.cancel_text_session() {
            self.needs_redraw = true;
            return RecordHudAction::ImeDisable;
        }
        RecordHudAction::None
    }

    pub fn cursor_shape_at(&self, pos: (f64, f64)) -> Shape {
        if self.drag_ctrl.is_dragging() || self.toolbar_drag_ctrl.is_dragging() {
            return Shape::Grabbing;
        }
        if let Some(td) = self.editor.toolbar_drag {
            return cursor_shape_for_toolbar_drag(td);
        }
        if self.editor.is_dragging() {
            return if self.editor.is_moving_item() {
                Shape::Grabbing
            } else {
                Shape::Crosshair
            };
        }

        let layout = self.layout();
        match layout.hit_test(pos.0, pos.1) {
            Some(RecordHudHit::DragHandle) => return Shape::Grab,
            Some(
                RecordHudHit::AnnotateToggle
                | RecordHudHit::Snapshot
                | RecordHudHit::PauseToggle
                | RecordHudHit::Stop
                | RecordHudHit::Cancel,
            ) => return Shape::Pointer,
            None => {
                if layout.contains_capsule(pos.0, pos.1) {
                    return Shape::Grab;
                }
            }
        }

        if !self.annotating || self.finalizing {
            return Shape::Default;
        }

        let tb_layout = self.toolbar_layout();
        if let Some(tb_hit) = tb_layout.hit_test(pos.0, pos.1) {
            return cursor_shape_for_toolbar_hit(
                tb_hit,
                self.editor.doc.can_undo(),
                self.editor.doc.can_redo(),
            );
        }
        if tb_layout.contains_primary_capsule(pos.0, pos.1) {
            return Shape::Grab;
        }
        if tb_layout.contains_any_capsule(pos.0, pos.1) {
            return Shape::Default;
        }

        if self.editor.is_text_editing() {
            return Shape::Text;
        }

        let ix = pos.0.round() as i32;
        let iy = pos.1.round() as i32;
        if !self.record_rect.contains(ix, iy) {
            return Shape::Default;
        }

        let cx = pos.0 as f32 - self.record_rect.x as f32;
        let cy = pos.1 as f32 - self.record_rect.y as f32;
        match self.editor.active_tool {
            Some(AnnotationTool::Text) => Shape::Text,
            Some(AnnotationTool::Select) => {
                if self.editor.doc.hit_test(cx, cy, 8.0).is_some() {
                    Shape::Grab
                } else {
                    Shape::Default
                }
            }
            Some(_) => Shape::Crosshair,
            None => Shape::Default,
        }
    }
}
