//! Rendering for `CaptureDeck`, unified single-card `AnnotationPalette` (merged Tools +
//! 1px divider + Attributes row), and floating popovers.

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};

use crate::{
    annotate::LoupeShape,
    ime::CaretRectLogical,
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, draw_clipped_fade_region, rgba_tuple},
};

use super::{
    ATTR_DIVIDER_H, ATTR_H, ColorChannel, HitItem, TOOLBAR_TOOLS, TOOLS_ROW_H, ToolbarAction,
    ToolbarHit, ToolbarLayout, ToolbarMode, ToolbarState, attributes, color_picker, font_picker,
};

impl ToolbarLayout {
    /// Render `CaptureDeck` (in `Overlay` mode), unified single-card `AnnotationPalette`,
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
        self.draw_deck_layer(pixmap, state, hovered, text, scale);
        self.draw_palette_layer(pixmap, state, hovered, text, scale);
        self.draw_delay_popover_layer(pixmap, state, hovered, text, scale);
        self.draw_record_popover_layer(pixmap, state, hovered, text, scale);
        self.draw_color_picker_layer(pixmap, state, hovered, text, scale);
        self.draw_font_picker_layer(pixmap, state, hovered, text, scale)
    }

    pub(crate) fn draw_palette_layer(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let attr_t = if self.attr_rect.is_some() { 1.0 } else { 0.0 };
        self.draw_palette_layer_animated(pixmap, state, hovered, attr_t, None, text, scale);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn draw_palette_layer_animated(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        attr_t: f32,
        cached_attr: Option<(&ToolbarLayout, &ToolbarState)>,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let Some((px_x, px_y, pw, _)) = self.palette_rect else {
            return;
        };
        let pal = theme::palette();
        let xf = Transform::from_scale(scale, scale);
        let px = (1.0 / scale.max(0.5)).max(0.8);
        let t = attr_t.clamp(0.0, 1.0);
        let anim_h = TOOLS_ROW_H + (ATTR_DIVIDER_H + ATTR_H) * t;

        theme::draw_capsule(pixmap, px_x, px_y, pw, anim_h, PANEL_RADIUS, true, scale);

        let mut sep_paint = Paint::default();
        sep_paint.set_color_rgba8(pal.sep[0], pal.sep[1], pal.sep[2], pal.sep[3]);
        for sx in self.main_seps {
            if let Some(r) = Rect::from_xywh(sx - px * 0.5, px_y + 9.0, px, TOOLS_ROW_H - 18.0) {
                pixmap.fill_rect(r, &sep_paint, xf, None);
            }
        }

        // Top tools row stays strictly anchored (0px vertical shift while attr row unfolds).
        for item in &self.items {
            let is_hovered = hovered == Some(item.hit);
            draw_palette_main_item(pixmap, *item, self.mode, state, is_hovered, text, scale);
        }

        if t <= 0.01 {
            return;
        }
        let attr_src = if self.attr_rect.is_some() {
            Some((self, state, hovered))
        } else {
            cached_attr.map(|(l, s)| (l, s, None))
        };
        let Some((attr_lay, attr_st, attr_hov)) = attr_src else {
            return;
        };
        let (adx, ady) = if let Some((cx, cy, cw, _)) = attr_lay.palette_rect {
            ((px_x + pw * 0.5) - (cx + cw * 0.5), px_y - cy)
        } else {
            (0.0, 0.0)
        };

        let mut draw_attr_content = |pm: &mut Pixmap,
                                     lay: &ToolbarLayout,
                                     st: &ToolbarState,
                                     hov: Option<ToolbarHit>,
                                     div_x: f32,
                                     div_y: f32| {
            if let Some((_, ay, _, ah)) = lay.attr_rect {
                if let Some(div) = Rect::from_xywh(div_x + 1.0, div_y + TOOLS_ROW_H, pw - 2.0, px) {
                    let mut div_paint = Paint::default();
                    div_paint.set_color_rgba8(
                        pal.border_subtle[0],
                        pal.border_subtle[1],
                        pal.border_subtle[2],
                        pal.border_subtle[3],
                    );
                    pm.fill_rect(div, &div_paint, xf, None);
                }
                for &sx in &lay.attr_seps {
                    if let Some(r) = Rect::from_xywh(sx - px * 0.5, ay + 8.0, px, ah - 16.0) {
                        pm.fill_rect(r, &sep_paint, xf, None);
                    }
                }
            }
            for item in &lay.items {
                let is_hovered = hov == Some(item.hit);
                draw_palette_attr_item(pm, *item, st, is_hovered, text, scale);
            }
            for slider in &lay.sliders {
                let val = st.slider_value(slider.kind);
                let is_hovered = hov == Some(ToolbarHit::Slider(slider.kind));
                attributes::draw_snap_slider(pm, *slider, val, is_hovered, text, scale);
            }
        };

        if t >= 0.995 && adx.abs() <= 0.05 && ady.abs() <= 0.05 {
            draw_attr_content(pixmap, attr_lay, attr_st, attr_hov, px_x, px_y);
            return;
        }

        let clip_h = (anim_h - TOOLS_ROW_H - 1.0).max(0.0);
        let clip_bounds = (px_x + 1.0, px_y + TOOLS_ROW_H, (pw - 2.0).max(0.0), clip_h);
        let _ = draw_clipped_fade_region(pixmap, clip_bounds, t, 0.0, 0.0, scale, |pm, dx, dy| {
            let shifted = attr_lay.translated(adx + dx, ady + dy);
            draw_attr_content(pm, &shifted, attr_st, attr_hov, px_x + dx, px_y + dy);
        });
    }

    pub(crate) fn draw_color_picker_layer(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) {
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
    }

    pub(crate) fn draw_font_picker_layer(
        &self,
        pixmap: &mut Pixmap,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) -> Option<CaretRectLogical> {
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

fn draw_palette_main_item(
    pixmap: &mut Pixmap,
    item: HitItem,
    mode: ToolbarMode,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    match item.hit {
        ToolbarHit::DragHandle | ToolbarHit::Tool(_) | ToolbarHit::Undo | ToolbarHit::Redo => {
            draw_main_item(pixmap, item, state, is_hovered, text, scale);
        }
        ToolbarHit::Action(act) => {
            // In Overlay mode, only ClearAll lives inside AnnotationPalette; CaptureDeck owns the rest.
            if mode != ToolbarMode::Overlay || act == ToolbarAction::ClearAll {
                draw_main_item(pixmap, item, state, is_hovered, text, scale);
            }
        }
        _ => {}
    }
}

fn draw_palette_attr_item(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    if matches!(
        item.hit,
        ToolbarHit::ColorSlot(_)
            | ToolbarHit::LinkFillColor
            | ToolbarHit::Eyedropper
            | ToolbarHit::FontButton
            | ToolbarHit::LoupeShape(_)
            | ToolbarHit::LoupeBadgeToggle
    ) {
        draw_attr_item(pixmap, item, state, is_hovered, text, scale);
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_main_item(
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
            let active = state.active_tool == Some(tool);
            theme::draw_tool_button(
                pixmap, item.x, item.y, item.w, icon, active, is_hovered, false, scale,
            );
        }
        ToolbarHit::Undo => {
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
        ToolbarHit::Redo => {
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
        ToolbarHit::Action(act) => {
            draw_palette_action_button(pixmap, item, act, state, is_hovered, text, scale);
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_palette_action_button(
    pixmap: &mut Pixmap,
    item: HitItem,
    act: ToolbarAction,
    state: &ToolbarState,
    is_hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    if act == ToolbarAction::ClearAll {
        let disabled = !state.has_annotations;
        if !disabled && is_hovered {
            let xf = Transform::from_scale(scale, scale);
            let r = CONTROL_RADIUS.min(item.w * 0.5);
            if let Some(path) = theme::rounded_rect_path(item.x, item.y, item.w, item.h, r) {
                let mut fill = Paint {
                    anti_alias: true,
                    ..Paint::default()
                };
                fill.set_color_rgba8(
                    pal.danger_hover_bg[0],
                    pal.danger_hover_bg[1],
                    pal.danger_hover_bg[2],
                    pal.danger_hover_bg[3],
                );
                pixmap.fill_path(&path, &fill, FillRule::Winding, xf, None);
            }
            theme::draw_icon(
                pixmap,
                IconKind::Trash,
                item.x + item.w * 0.5,
                item.y + item.h * 0.5,
                item.w * 0.54,
                rgba_tuple(pal.danger_hover_fg),
                scale,
            );
        } else {
            theme::draw_tool_button(
                pixmap,
                item.x,
                item.y,
                item.w,
                IconKind::Trash,
                false,
                false,
                disabled,
                scale,
            );
        }
        return;
    }

    let primary = act == ToolbarAction::Copy;
    let danger = act == ToolbarAction::Cancel;
    theme::draw_pill_button(
        pixmap, item.x, item.y, item.w, item.h, is_hovered, primary, danger, scale,
    );
    match act {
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
        ToolbarAction::Done => {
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
        ToolbarAction::LiveToggle
        | ToolbarAction::ToggleAnnotate
        | ToolbarAction::Ocr
        | ToolbarAction::ClearAll => {}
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
