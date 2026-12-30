//! Toolbar hit dispatch and continuous slider / HSV color picker drag handling.

use crate::{
    annotate::PICKER_PRESETS,
    text::TextEngine,
    wayland::toolbar::{ToolbarDrag, ToolbarHit, ToolbarLayout, hsv_to_rgb, rgb_to_hsv},
};

use super::CanvasEditor;

/// Result returned by [`CanvasEditor::apply_toolbar_hit`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ToolbarHitOutcome {
    pub handled: bool,
    pub ended_text_session: bool,
    /// Font picker opened or closed, requiring the host to retarget `zwp_text_input_v3`.
    pub ime_retarget: bool,
    /// Font search query was cleared via the `×` button while the picker stayed open.
    pub font_search_cleared: bool,
    /// Style or recent font list may have changed and should be persisted.
    pub style_changed: bool,
}

impl CanvasEditor {
    /// Begin a continuous drag on a [`SnapSlider`], HSV SV square, or Hue bar.
    ///
    /// Returns `true` if `hit` started a toolbar drag and immediately updated state.
    pub fn begin_toolbar_drag(
        &mut self,
        layout: &ToolbarLayout,
        hit: ToolbarHit,
        pos: (f64, f64),
    ) -> bool {
        let drag = match hit {
            ToolbarHit::Slider(kind) => ToolbarDrag::Slider(kind),
            ToolbarHit::PickerSv => ToolbarDrag::SvSquare,
            ToolbarHit::PickerHue => ToolbarDrag::HueBar,
            _ => return false,
        };
        self.toolbar_drag = Some(drag);
        self.toolbar_drag_snapshot_pushed = false;
        let _ = self.update_toolbar_drag(layout, pos);
        true
    }

    /// Continue an active toolbar slider or HSV picker drag at surface-local `pos`.
    pub fn update_toolbar_drag(&mut self, layout: &ToolbarLayout, pos: (f64, f64)) -> bool {
        let Some(drag) = self.toolbar_drag else {
            return false;
        };
        match drag {
            ToolbarDrag::Slider(kind) => {
                let Some(slider) = layout.slider(kind) else {
                    return false;
                };
                let value = slider.value_from_x(pos.0 as f32);
                self.apply_slider_value(kind, value, true)
            }
            ToolbarDrag::SvSquare => {
                let Some((rx, ry, rw, rh)) = layout.sv_rect() else {
                    return false;
                };
                let s = ((pos.0 as f32 - rx) / rw.max(1.0)).clamp(0.0, 1.0);
                let v = (1.0 - (pos.1 as f32 - ry) / rh.max(1.0)).clamp(0.0, 1.0);
                self.picker_hsv.1 = s;
                self.picker_hsv.2 = v;
                let rgb = hsv_to_rgb(self.picker_hsv.0, s, v);
                self.apply_active_channel_rgb(rgb, true)
            }
            ToolbarDrag::HueBar => {
                let Some((rx, _ry, rw, _rh)) = layout.hue_rect() else {
                    return false;
                };
                let h = (((pos.0 as f32 - rx) / rw.max(1.0)).clamp(0.0, 1.0)) * 360.0;
                self.picker_hsv.0 = h;
                let rgb = hsv_to_rgb(h, self.picker_hsv.1, self.picker_hsv.2);
                self.apply_active_channel_rgb(rgb, true)
            }
        }
    }

    /// End an active toolbar slider or HSV picker drag. Returns `true` if a drag was active.
    pub fn end_toolbar_drag(&mut self) -> bool {
        self.toolbar_drag_snapshot_pushed = false;
        self.toolbar_drag.take().is_some()
    }

    /// Apply a discrete toolbar click hit (tool/undo/redo/color-slot/font-picker/preset/loupe-shape).
    ///
    /// Action buttons are left for the host to execute; slider/SV/Hue drags should be routed via
    /// [`Self::begin_toolbar_drag`].
    pub fn apply_toolbar_hit(
        &mut self,
        hit: ToolbarHit,
        text_engine: &TextEngine,
    ) -> ToolbarHitOutcome {
        match hit {
            ToolbarHit::Tool(tool) => {
                let was_font_open = self.font_picker.open;
                let ended = self.select_tool(tool, true);
                ToolbarHitOutcome {
                    handled: true,
                    ended_text_session: ended,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::Undo => {
                let was_font_open = self.close_font_picker();
                let ended = self.commit_text_session();
                self.undo();
                self.sync_picker_hsv_from_current_channel();
                ToolbarHitOutcome {
                    handled: true,
                    ended_text_session: ended,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::Redo => {
                let was_font_open = self.close_font_picker();
                let ended = self.commit_text_session();
                self.redo();
                self.sync_picker_hsv_from_current_channel();
                ToolbarHitOutcome {
                    handled: true,
                    ended_text_session: ended,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::ColorSlot(channel) => {
                let was_font_open = self.close_font_picker();
                self.eyedropper_active = false;
                if self.effective_color_channel() == channel {
                    self.color_picker_open = !self.color_picker_open;
                } else {
                    self.active_color_channel = channel;
                    self.color_picker_open = true;
                }
                self.sync_picker_hsv_from_current_channel();
                ToolbarHitOutcome {
                    handled: true,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::LinkFillColor => {
                self.toggle_link_fill_color();
                ToolbarHitOutcome {
                    handled: true,
                    style_changed: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::Eyedropper => {
                let was_font_open = self.close_font_picker();
                let ended = if !self.eyedropper_active {
                    self.color_picker_open = false;
                    self.commit_text_session()
                } else {
                    false
                };
                self.eyedropper_active = !self.eyedropper_active;
                ToolbarHitOutcome {
                    handled: true,
                    ended_text_session: ended,
                    ime_retarget: was_font_open,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::FontButton => {
                if self.font_picker.open {
                    self.close_font_picker();
                } else {
                    self.open_font_picker(text_engine);
                }
                ToolbarHitOutcome {
                    handled: true,
                    ime_retarget: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::FontPickerPanel => ToolbarHitOutcome {
                handled: true,
                ..ToolbarHitOutcome::default()
            },
            ToolbarHit::FontSearchInput => {
                self.font_picker.reset_caret_blink();
                ToolbarHitOutcome {
                    handled: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::FontSearchClear => {
                let cleared = self.font_picker.search.clear();
                if cleared {
                    self.rebuild_font_entries(text_engine);
                    self.font_picker.reset_caret_blink();
                }
                ToolbarHitOutcome {
                    handled: true,
                    font_search_cleared: cleared,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::FontListItem(idx) => {
                let mut changed = false;
                if let Some(entry) = self.font_picker.entries.get(idx).cloned() {
                    self.set_font_family(entry.family);
                    changed = true;
                }
                let was_open = self.close_font_picker();
                ToolbarHitOutcome {
                    handled: true,
                    ime_retarget: was_open,
                    style_changed: changed,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::PickerPreset(idx) => {
                let mut changed = false;
                if let Some(&preset) = PICKER_PRESETS.get(idx) {
                    let (h, s, v) = rgb_to_hsv(preset[0], preset[1], preset[2]);
                    self.picker_hsv = (h, s, v);
                    changed =
                        self.apply_active_channel_rgb([preset[0], preset[1], preset[2]], false);
                }
                ToolbarHitOutcome {
                    handled: true,
                    style_changed: changed,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::LoupeShape(shape) => {
                self.set_loupe_shape(shape);
                ToolbarHitOutcome {
                    handled: true,
                    style_changed: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::LoupeBadgeToggle => {
                self.toggle_loupe_show_badge();
                ToolbarHitOutcome {
                    handled: true,
                    style_changed: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::Slider(_) | ToolbarHit::PickerSv | ToolbarHit::PickerHue => {
                ToolbarHitOutcome {
                    handled: true,
                    ..ToolbarHitOutcome::default()
                }
            }
            ToolbarHit::DeckDragHandle
            | ToolbarHit::DeckPanel
            | ToolbarHit::DeckMode(_)
            | ToolbarHit::DeckCursorToggle
            | ToolbarHit::DeckTimerToggle
            | ToolbarHit::RecordSummaryFormat
            | ToolbarHit::RecordSummaryFps
            | ToolbarHit::DelayPopoverPanel
            | ToolbarHit::DelayPreset(_)
            | ToolbarHit::DelayStep(_)
            | ToolbarHit::DelayCustomInput
            | ToolbarHit::DelayRecapture
            | ToolbarHit::RecordPopoverPanel
            | ToolbarHit::DragHandle
            | ToolbarHit::Action(_)
            | ToolbarHit::RecordFormat(_)
            | ToolbarHit::RecordFps(_)
            | ToolbarHit::RecordSystemAudio
            | ToolbarHit::RecordMicAudio
            | ToolbarHit::RecordStart
            | ToolbarHit::ScrollStart => ToolbarHitOutcome::default(),
        }
    }
}
