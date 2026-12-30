//! Main capsule, secondary attribute capsule, and compact pill rendering.

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};

use crate::{
    annotate::LoupeShape,
    ime::CaretRectLogical,
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, rgba_tuple},
};

use super::{
    ColorChannel, HitItem, TOOLBAR_TOOLS, ToolbarAction, ToolbarHit, ToolbarLayout, ToolbarMode,
    ToolbarState, attributes, color_picker, font_picker, record_popover,
};

impl ToolbarLayout {
    /// Render main capsule, attribute capsule (color slots, font selector, sliders, shape pills),
    /// and optional HSV color picker or searchable font picker popover onto `pixmap`.
    ///
    /// Returns the surface-logical [`CaretRectLogical`] of the font search input box when the font
    /// picker popover is open, so the Wayland host can position Fcitx5's candidate window cleanly.
    pub fn draw(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) -> Option<CaretRectLogical> {
        let pal = theme::palette();
        let (mx, my, mw, mh) = self.main_rect;
        theme::draw_capsule(pixmap, mx, my, mw, mh, PANEL_RADIUS, true, scale);

        let xf = Transform::from_scale(scale, scale);
        let sep_w = (1.0 / scale).max(0.8);
        let mut sep_paint = Paint::default();
        sep_paint.set_color_rgba8(pal.sep[0], pal.sep[1], pal.sep[2], pal.sep[3]);
        for sx in self.main_seps {
            if let Some(r) = Rect::from_xywh(sx - sep_w * 0.5, my + 9.0, sep_w, mh - 18.0) {
                pixmap.fill_rect(r, &sep_paint, xf, None);
            }
        }

        if let Some((ax, ay, aw, ah)) = self.attr_rect {
            theme::draw_capsule(pixmap, ax, ay, aw, ah, PANEL_RADIUS, true, scale);
            for &sx in &self.attr_seps {
                if let Some(r) = Rect::from_xywh(sx - sep_w * 0.5, ay + 8.0, sep_w, ah - 16.0) {
                    pixmap.fill_rect(r, &sep_paint, xf, None);
                }
            }
        }

        for item in &self.items {
            let is_hovered = hovered == Some(item.hit);
            draw_capsule_item(pixmap, *item, self.mode, state, is_hovered, text, scale);
        }

        // Draw magnetic snap sliders inside the attribute capsule.
        for slider in &self.sliders {
            let val = state.slider_value(slider.kind);
            let is_hovered = hovered == Some(ToolbarHit::Slider(slider.kind));
            attributes::draw_snap_slider(pixmap, *slider, val, is_hovered, text, scale);
        }

        // Draw collapsible HSV color picker popover on top.
        if let (Some(pr), Some(sv), Some(hue)) = (self.picker_rect, self.sv_rect, self.hue_rect) {
            color_picker::draw_hsv_picker_popover(
                pixmap,
                pr,
                sv,
                hue,
                state,
                hovered,
                &self.items,
                text,
                scale,
            );
        }

        // Draw Pre-Record Setup Popover on top when open.
        if let Some(rr) = self.record_popover_rect {
            record_popover::draw_record_popover(
                pixmap,
                rr,
                state,
                hovered,
                &self.items,
                text,
                scale,
            );
        }

        // Draw searchable system font picker popover on top.
        if let (Some(fr), Some(sr), Some(lr)) = (
            self.font_picker_rect,
            self.font_search_rect,
            self.font_list_rect,
        ) {
            return Some(font_picker::draw_font_picker_popover(
                pixmap, fr, sr, lr, state, hovered, text, scale,
            ));
        }
        None
    }
}

fn draw_capsule_item(
    pixmap: &mut Pixmap,
    item: HitItem,
    mode: ToolbarMode,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    match item.hit {
        ToolbarHit::DragHandle
        | ToolbarHit::Tool(_)
        | ToolbarHit::Undo
        | ToolbarHit::Redo
        | ToolbarHit::Action(_) => {
            draw_main_item(pixmap, item, mode, state, is_hovered, text, scale);
        }
        ToolbarHit::ColorSlot(_)
        | ToolbarHit::LinkFillColor
        | ToolbarHit::Eyedropper
        | ToolbarHit::FontButton
        | ToolbarHit::LoupeShape(_)
        | ToolbarHit::LoupeBadgeToggle => {
            draw_attr_item(pixmap, item, state, is_hovered, text, scale);
        }
        ToolbarHit::Slider(_)
        | ToolbarHit::PickerSv
        | ToolbarHit::PickerHue
        | ToolbarHit::PickerPreset(_)
        | ToolbarHit::FontPickerPanel
        | ToolbarHit::FontSearchInput
        | ToolbarHit::FontSearchClear
        | ToolbarHit::FontListItem(_)
        | ToolbarHit::RecordPopoverPanel
        | ToolbarHit::RecordFormat(_)
        | ToolbarHit::RecordFps(_)
        | ToolbarHit::RecordSystemAudio
        | ToolbarHit::RecordMicAudio
        | ToolbarHit::RecordCursor
        | ToolbarHit::RecordStart => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_main_item(
    pixmap: &mut Pixmap,
    item: HitItem,
    mode: ToolbarMode,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    match item.hit {
        ToolbarHit::DragHandle => {
            let cx = item.x + item.w * 0.5;
            let cy = item.y + item.h * 0.5;
            if is_hovered
                && let Some(bg) = theme::rounded_rect_path(
                    item.x + 1.0,
                    item.y + 2.0,
                    (item.w - 2.0).max(4.0),
                    (item.h - 4.0).max(4.0),
                    5.0,
                )
            {
                let mut p = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                p.set_color_rgba8(
                    pal.surface_hover[0],
                    pal.surface_hover[1],
                    pal.surface_hover[2],
                    pal.surface_hover[3],
                );
                pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
            }
            let fg = if is_hovered {
                rgba_tuple(pal.text_primary)
            } else {
                rgba_tuple(pal.text_muted)
            };
            theme::draw_icon(pixmap, IconKind::GripVertical, cx, cy, 13.5, fg, scale);
        }
        ToolbarHit::Tool(tool) => {
            let icon = TOOLBAR_TOOLS
                .iter()
                .find(|(t, _)| *t == tool)
                .map_or(IconKind::Select, |(_, ic)| *ic);
            if state.live_mode {
                theme::draw_icon(
                    pixmap,
                    icon,
                    item.x + item.w * 0.5,
                    item.y + item.h * 0.5,
                    item.w * 0.54,
                    rgba_tuple(pal.icon_disabled),
                    scale,
                );
            } else {
                let active = state.active_tool == Some(tool);
                theme::draw_tool_button(
                    pixmap, item.x, item.y, item.w, icon, active, is_hovered, false, scale,
                );
            }
        }
        ToolbarHit::Undo => {
            if state.live_mode {
                theme::draw_icon(
                    pixmap,
                    IconKind::Undo,
                    item.x + item.w * 0.5,
                    item.y + item.h * 0.5,
                    item.w * 0.54,
                    rgba_tuple(pal.icon_disabled),
                    scale,
                );
            } else {
                theme::draw_tool_button(
                    pixmap,
                    item.x,
                    item.y,
                    item.w,
                    IconKind::Undo,
                    false,
                    is_hovered,
                    !state.can_undo,
                    scale,
                );
            }
        }
        ToolbarHit::Redo => {
            if state.live_mode {
                theme::draw_icon(
                    pixmap,
                    IconKind::Redo,
                    item.x + item.w * 0.5,
                    item.y + item.h * 0.5,
                    item.w * 0.54,
                    rgba_tuple(pal.icon_disabled),
                    scale,
                );
            } else {
                theme::draw_tool_button(
                    pixmap,
                    item.x,
                    item.y,
                    item.w,
                    IconKind::Redo,
                    false,
                    is_hovered,
                    !state.can_redo,
                    scale,
                );
            }
        }
        ToolbarHit::Action(ToolbarAction::Record) => {
            draw_record_action_button(pixmap, item, state, is_hovered, scale);
        }
        ToolbarHit::Action(act) => {
            draw_standard_action_button(pixmap, item, act, mode, state, is_hovered, text, scale);
        }
        _ => {}
    }
}

fn draw_record_action_button(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    if state.live_mode {
        theme::draw_icon(
            pixmap,
            IconKind::Record,
            item.x + item.w * 0.5,
            item.y + item.h * 0.5,
            13.0,
            rgba_tuple(pal.icon_disabled),
            scale,
        );
    } else if state.record.open {
        let r = CONTROL_RADIUS.min(item.h * 0.5);
        if let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, r) {
            let mut fill = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            let c = if is_hovered {
                pal.record_coral_hover
            } else {
                pal.record_coral
            };
            fill.set_color_rgba8(c[0], c[1], c[2], c[3]);
            pixmap.fill_path(&path, &fill, FillRule::Winding, xf, None);
        }
        theme::draw_icon(
            pixmap,
            IconKind::Record,
            item.x + item.w * 0.5,
            item.y + item.h * 0.5,
            13.0,
            (255, 255, 255, 255),
            scale,
        );
    } else {
        theme::draw_pill_button(
            pixmap, item.x, item.y, item.w, item.h, is_hovered, false, false, scale,
        );
        let fg = if is_hovered {
            rgba_tuple(pal.record_coral)
        } else {
            rgba_tuple(pal.text_primary)
        };
        theme::draw_icon(
            pixmap,
            IconKind::Record,
            item.x + item.w * 0.5,
            item.y + item.h * 0.5,
            13.0,
            fg,
            scale,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_standard_action_button(
    pixmap: &mut Pixmap,
    item: HitItem,
    act: ToolbarAction,
    mode: ToolbarMode,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let primary = act == ToolbarAction::Copy
        || (act == ToolbarAction::LiveToggle && state.live_mode)
        || (act == ToolbarAction::Done && mode == ToolbarMode::Record);
    let danger = act == ToolbarAction::Cancel;
    theme::draw_pill_button(
        pixmap, item.x, item.y, item.w, item.h, is_hovered, primary, danger, scale,
    );
    match act {
        ToolbarAction::Record => unreachable!(),
        ToolbarAction::LiveToggle => {
            let (icon, fg) = if state.live_mode {
                (IconKind::Pause, rgba_tuple(pal.on_accent))
            } else {
                (IconKind::Play, rgba_tuple(pal.text_primary))
            };
            theme::draw_icon(
                pixmap,
                icon,
                item.x + item.w * 0.5,
                item.y + item.h * 0.5,
                13.0,
                fg,
                scale,
            );
        }
        ToolbarAction::Pin => {
            theme::draw_icon(
                pixmap,
                IconKind::Pin,
                item.x + 14.0,
                item.y + item.h * 0.5,
                12.5,
                rgba_tuple(pal.text_primary),
                scale,
            );
            text.draw_label_centered(
                pixmap,
                "贴图",
                item.x + 21.0,
                item.y,
                item.w - 24.0,
                item.h,
                11.5,
                false,
                rgba_tuple(pal.text_primary),
                scale,
            );
        }
        ToolbarAction::Save => {
            theme::draw_icon(
                pixmap,
                IconKind::Save,
                item.x + 14.0,
                item.y + item.h * 0.5,
                12.5,
                rgba_tuple(pal.text_primary),
                scale,
            );
            text.draw_label_centered(
                pixmap,
                "保存",
                item.x + 21.0,
                item.y,
                item.w - 24.0,
                item.h,
                11.5,
                false,
                rgba_tuple(pal.text_primary),
                scale,
            );
        }
        ToolbarAction::Copy => {
            theme::draw_icon(
                pixmap,
                IconKind::CopyCheck,
                item.x + 15.0,
                item.y + item.h * 0.5,
                13.0,
                rgba_tuple(pal.on_accent),
                scale,
            );
            text.draw_label_centered(
                pixmap,
                "复制",
                item.x + 22.0,
                item.y,
                item.w - 25.0,
                item.h,
                11.5,
                false,
                rgba_tuple(pal.on_accent),
                scale,
            );
        }
        ToolbarAction::Cancel => {
            let color = if is_hovered {
                rgba_tuple(pal.danger_hover_fg)
            } else {
                rgba_tuple(pal.text_secondary)
            };
            theme::draw_icon(
                pixmap,
                IconKind::Cancel,
                item.x + item.w * 0.5,
                item.y + item.h * 0.5,
                12.0,
                color,
                scale,
            );
        }
        ToolbarAction::ClearAll => {
            theme::draw_icon(
                pixmap,
                IconKind::ResetZoom,
                item.x + item.w * 0.5,
                item.y + item.h * 0.5,
                13.0,
                rgba_tuple(pal.text_primary),
                scale,
            );
        }
        ToolbarAction::Done => {
            if mode == ToolbarMode::Record {
                theme::draw_icon(
                    pixmap,
                    IconKind::CopyCheck,
                    item.x + 15.0,
                    item.y + item.h * 0.5,
                    13.0,
                    rgba_tuple(pal.on_accent),
                    scale,
                );
                text.draw_label_centered(
                    pixmap,
                    "完成",
                    item.x + 22.0,
                    item.y,
                    item.w - 25.0,
                    item.h,
                    11.5,
                    false,
                    rgba_tuple(pal.on_accent),
                    scale,
                );
            } else {
                text.draw_label_centered(
                    pixmap,
                    "完成",
                    item.x,
                    item.y,
                    item.w,
                    item.h,
                    11.5,
                    false,
                    rgba_tuple(pal.text_primary),
                    scale,
                );
            }
        }
    }
}

fn draw_attr_item(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    match item.hit {
        ToolbarHit::ColorSlot(channel) => {
            let is_active = state.active_channel() == channel;
            let rgba = match channel {
                ColorChannel::Stroke => state.style.color,
                ColorChannel::Fill => state.style.effective_fill_color(),
            };
            let hollow_ring = channel == ColorChannel::Stroke && state.has_dual_color_slots();
            color_picker::draw_color_slot_badge(
                pixmap,
                item.x + item.w * 0.5,
                item.y + item.h * 0.5,
                9.0,
                rgba,
                hollow_ring,
                is_active,
                is_hovered,
                scale,
            );
        }
        ToolbarHit::LinkFillColor => {
            let linked = state.style.link_fill_color;
            let icon = if linked {
                IconKind::Link
            } else {
                IconKind::Unlink
            };
            let cx = item.x + item.w * 0.5;
            let cy = item.y + item.h * 0.5;
            if (linked || is_hovered)
                && let Some(bg) = PathBuilder::from_circle(cx, cy, item.w * 0.5)
            {
                let mut p = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                let c = if linked {
                    pal.surface_active
                } else {
                    pal.surface_hover
                };
                p.set_color_rgba8(c[0], c[1], c[2], c[3]);
                pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
            }
            let fg = if linked {
                rgba_tuple(pal.text_primary)
            } else {
                rgba_tuple(pal.text_secondary)
            };
            theme::draw_icon(pixmap, icon, cx, cy, 12.0, fg, scale);
        }
        ToolbarHit::Eyedropper => {
            let active = state.eyedropper_active;
            let cx = item.x + item.w * 0.5;
            let cy = item.y + item.h * 0.5;
            if (active || is_hovered)
                && let Some(bg) = PathBuilder::from_circle(cx, cy, item.w * 0.5)
            {
                let mut p = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                let c = if active {
                    pal.accent
                } else {
                    pal.surface_hover
                };
                p.set_color_rgba8(c[0], c[1], c[2], c[3]);
                pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
            }
            let fg = if active {
                rgba_tuple(pal.on_accent)
            } else {
                rgba_tuple(pal.text_primary)
            };
            theme::draw_icon(pixmap, IconKind::Eyedropper, cx, cy, 13.0, fg, scale);
        }
        ToolbarHit::FontButton => {
            font_picker::draw_font_selector_pill(
                pixmap,
                item.x,
                item.y,
                item.w,
                item.h,
                state.style.font_family.as_deref(),
                state.show_font_picker(),
                is_hovered,
                text,
                scale,
            );
        }
        ToolbarHit::LoupeShape(shape) => {
            let selected = state.style.loupe_shape == shape;
            draw_compact_pill(
                pixmap, item.x, item.y, item.w, item.h, selected, is_hovered, scale,
            );
            let label = match shape {
                LoupeShape::Ellipse => "椭圆",
                LoupeShape::RoundedRect => "矩形",
            };
            let fg = if selected {
                rgba_tuple(pal.on_accent)
            } else {
                rgba_tuple(pal.text_primary)
            };
            text.draw_label_centered(
                pixmap, label, item.x, item.y, item.w, item.h, 10.5, false, fg, scale,
            );
        }
        ToolbarHit::LoupeBadgeToggle => {
            let selected = state.style.loupe_show_badge;
            draw_compact_pill(
                pixmap, item.x, item.y, item.w, item.h, selected, is_hovered, scale,
            );
            let fg = if selected {
                rgba_tuple(pal.on_accent)
            } else {
                rgba_tuple(pal.text_secondary)
            };
            text.draw_label_centered(
                pixmap,
                "倍率标",
                item.x,
                item.y,
                item.w,
                item.h,
                10.5,
                false,
                fg,
                scale,
            );
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_compact_pill(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    selected: bool,
    hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let r = CONTROL_RADIUS.min(h * 0.5);
    let fill = if selected {
        pal.accent
    } else if hovered {
        pal.surface_hover
    } else {
        pal.surface_inner
    };
    if let Some(path) = theme::rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color_rgba8(fill[0], fill[1], fill[2], fill[3]);
        pixmap.fill_path(&path, &paint, FillRule::Winding, xf, None);
    }
}
