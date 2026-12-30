//! Full-area hit testing, cursor shape mapping, and clamped hover tooltip rendering.

use tiny_skia::{FillRule, Paint, Pixmap, Stroke, Transform};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    action::{Action, Keymap},
    annotate::{AnnotationTool, LoupeShape},
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, rgba_tuple},
};

use super::{
    ColorChannel, DECK_HEADER_H, DELAY_MAX_SECS, DeckMode, SliderKind, SnapSlider, ToolbarAction,
    ToolbarDrag, ToolbarHit, ToolbarLayout, ToolbarMode,
};

impl ToolbarLayout {
    /// Logical bounding rect `(x, y, w, h)` of the primary interactive card (`AnnotationPalette`
    /// when visible, otherwise `CaptureDeck`).
    pub fn primary_rect(&self) -> (f32, f32, f32, f32) {
        self.palette_rect
            .or(self.deck_rect)
            .unwrap_or(self.main_rect)
    }

    /// Return `true` when `(px, py)` lies inside the top tools row of `AnnotationPalette`.
    pub fn contains_primary_capsule(&self, px: f64, py: f64) -> bool {
        if self.palette_rect.is_none() {
            return false;
        }
        let px = px as f32;
        let py = py as f32;
        let (x, y, w, h) = self.main_rect;
        px >= x && px <= x + w && py >= y && py <= y + h
    }

    /// Return `true` when `(px, py)` lies inside the `36px` draggable header of `CaptureDeck`.
    pub fn contains_deck_header(&self, px: f64, py: f64) -> bool {
        let Some((x, y, w, _)) = self.deck_rect else {
            return false;
        };
        let px = px as f32;
        let py = py as f32;
        px >= x && px <= x + w && py >= y && py <= y + DECK_HEADER_H
    }

    /// Look up a laid-out [`SnapSlider`] by kind.
    pub fn slider(&self, kind: SliderKind) -> Option<SnapSlider> {
        self.sliders.iter().copied().find(|s| s.kind == kind)
    }

    /// Logical bounding rect `(x, y, w, h)` of the HSV Saturation-Value square when open.
    pub fn sv_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.sv_rect
    }

    /// Logical bounding rect `(x, y, w, h)` of the HSV Hue rainbow bar when open.
    pub fn hue_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.hue_rect
    }

    /// Logical bounding rect `(x, y, w, h)` of the font picker search input when open.
    pub fn font_search_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.font_search_rect
    }

    /// Logical bounding rect `(x, y, w, h)` of the scrollable font list area when open.
    pub fn font_list_rect(&self) -> Option<(f32, f32, f32, f32)> {
        self.font_list_rect
    }

    /// Hit-test a surface-local logical point `(px, py)` against all interactive controls.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<ToolbarHit> {
        let px = px as f32;
        let py = py as f32;
        // Iterate in reverse so popover items (appended last) take top hit priority.
        for item in self.items.iter().rev() {
            if self.live_mode
                && matches!(
                    item.hit,
                    ToolbarHit::Tool(_)
                        | ToolbarHit::Undo
                        | ToolbarHit::Redo
                        | ToolbarHit::Action(ToolbarAction::ToggleAnnotate)
                        | ToolbarHit::DeckTimerToggle
                )
            {
                continue;
            }
            if self.deck_mode != DeckMode::Photo
                && item.hit == ToolbarHit::Action(ToolbarAction::LiveToggle)
            {
                continue;
            }
            if !self.has_annotations && item.hit == ToolbarHit::Action(ToolbarAction::ClearAll) {
                continue;
            }
            if !self.record_audio_supported
                && matches!(
                    item.hit,
                    ToolbarHit::RecordSystemAudio | ToolbarHit::RecordMicAudio
                )
            {
                continue;
            }
            if (self.delay_secs == 0
                && matches!(
                    item.hit,
                    ToolbarHit::DelayStep(-1) | ToolbarHit::DelayRecapture
                ))
                || (self.delay_secs >= DELAY_MAX_SECS && item.hit == ToolbarHit::DelayStep(1))
            {
                continue;
            }
            if item.contains(px, py) {
                return Some(item.hit);
            }
        }
        None
    }

    /// Hit-test for scroll-wheel quick-adjust controls, preserving wheel stepping even over a
    /// boundary-clamped `−` (at `0s`) or `+` (at `15s`) stepper button.
    pub fn wheel_hit_test(&self, px: f64, py: f64) -> Option<ToolbarHit> {
        let hit = self.hit_test(px, py);
        if hit == Some(ToolbarHit::DelayPopoverPanel) {
            let (px_f, py_f) = (px as f32, py as f32);
            for item in self.items.iter().rev() {
                if matches!(item.hit, ToolbarHit::DelayStep(_)) && item.contains(px_f, py_f) {
                    return Some(item.hit);
                }
            }
        }
        hit
    }

    /// Return the logical bounding rectangle `(x, y, w, h)` of a specific [`ToolbarHit`] item.
    pub fn item_rect(&self, hit: ToolbarHit) -> Option<(f32, f32, f32, f32)> {
        self.items
            .iter()
            .find(|item| item.hit == hit)
            .map(|item| (item.x, item.y, item.w, item.h))
    }

    /// Return `true` when `(px, py)` lies inside `CaptureDeck`, `AnnotationPalette`,
    /// open HSV color picker popover, or open font picker popover.
    pub fn contains_any_capsule(&self, px: f64, py: f64) -> bool {
        let px = px as f32;
        let py = py as f32;
        let in_rect =
            |(x, y, w, h): (f32, f32, f32, f32)| px >= x && px <= x + w && py >= y && py <= y + h;
        self.deck_rect.is_some_and(in_rect)
            || self.delay_popover_rect.is_some_and(in_rect)
            || self.record_popover_rect.is_some_and(in_rect)
            || self.palette_rect.is_some_and(in_rect)
            || self.picker_rect.is_some_and(in_rect)
            || self.font_picker_rect.is_some_and(in_rect)
    }

    /// Draw a floating hover tooltip bubble for `hovered` clamped within `(bounds_w, bounds_h)`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_hover_tooltip(
        &self,
        pixmap: &mut Pixmap,
        hovered: Option<ToolbarHit>,
        mode: ToolbarMode,
        keymap: &Keymap,
        bounds_w: f32,
        bounds_h: f32,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let Some(hit) = hovered else {
            return;
        };
        // Avoid obscuring the SV square or Hue bar with a tooltip while directly hovering inside them.
        if matches!(hit, ToolbarHit::PickerSv | ToolbarHit::PickerHue) {
            return;
        }
        let Some(anchor) = self.item_rect(hit) else {
            return;
        };
        let Some((label, shortcut)) = tooltip_for_hit(hit, mode, self.live_mode, keymap) else {
            return;
        };
        draw_tooltip(
            pixmap,
            anchor,
            bounds_w,
            bounds_h,
            &label,
            shortcut.as_deref(),
            text,
            scale,
        );
    }
}

/// Return the appropriate Wayland cursor [`Shape`] when hovering `hit`.
pub fn cursor_shape_for_toolbar_hit(hit: ToolbarHit, can_undo: bool, can_redo: bool) -> Shape {
    match hit {
        ToolbarHit::DeckDragHandle | ToolbarHit::DragHandle => Shape::Grab,
        ToolbarHit::Undo if !can_undo => Shape::Default,
        ToolbarHit::Redo if !can_redo => Shape::Default,
        ToolbarHit::PickerSv => Shape::Crosshair,
        ToolbarHit::FontSearchInput | ToolbarHit::DelayCustomInput => Shape::Text,
        ToolbarHit::DeckPanel
        | ToolbarHit::FontPickerPanel
        | ToolbarHit::DelayPopoverPanel
        | ToolbarHit::RecordPopoverPanel => Shape::Default,
        _ => Shape::Pointer,
    }
}

/// Return the appropriate Wayland cursor [`Shape`] while actively dragging a toolbar slider or picker.
pub fn cursor_shape_for_toolbar_drag(drag: ToolbarDrag) -> Shape {
    match drag {
        ToolbarDrag::SvSquare => Shape::Crosshair,
        ToolbarDrag::Slider(_) | ToolbarDrag::HueBar => Shape::Grabbing,
    }
}

/// Return `(concise Chinese label, optional live shortcut label)` for any [`ToolbarHit`].
pub fn tooltip_for_hit(
    hit: ToolbarHit,
    mode: ToolbarMode,
    live_mode: bool,
    keymap: &Keymap,
) -> Option<(String, Option<String>)> {
    match hit {
        ToolbarHit::DeckDragHandle => Some(("拖动面板".to_owned(), None)),
        ToolbarHit::DeckPanel
        | ToolbarHit::DelayPopoverPanel
        | ToolbarHit::RecordPopoverPanel
        | ToolbarHit::DelayCustomInput
        | ToolbarHit::DelayPreset(_)
        | ToolbarHit::DelayStep(_)
        | ToolbarHit::DelayRecapture => None,
        ToolbarHit::DeckMode(DeckMode::Photo) => Some(("拍照".to_owned(), None)),
        ToolbarHit::DeckMode(DeckMode::Record) => Some((
            "录屏".to_owned(),
            keymap.display_shortcut(Action::RecordRegion),
        )),
        ToolbarHit::DeckMode(DeckMode::Scroll) => Some(("长截图".to_owned(), None)),
        ToolbarHit::DeckCursorToggle => Some(("含光标".to_owned(), None)),
        ToolbarHit::DeckTimerToggle => Some(("倒计时".to_owned(), None)),
        ToolbarHit::RecordSummaryFormat => Some(("录制格式".to_owned(), None)),
        ToolbarHit::RecordSummaryFps => Some(("录制帧率".to_owned(), None)),
        ToolbarHit::DragHandle => Some(("拖动工具栏".to_owned(), None)),
        ToolbarHit::Tool(tool) => {
            let (label, action) = match tool {
                AnnotationTool::Select => ("选择", Action::AnnotateToolSelect),
                AnnotationTool::Rect => ("矩形", Action::AnnotateToolRect),
                AnnotationTool::Ellipse => ("椭圆", Action::AnnotateToolEllipse),
                AnnotationTool::Line => ("直线", Action::AnnotateToolLine),
                AnnotationTool::Arrow => ("箭头", Action::AnnotateToolArrow),
                AnnotationTool::Freehand => ("画笔", Action::AnnotateToolPen),
                AnnotationTool::Highlighter => ("荧光笔", Action::AnnotateToolHighlighter),
                AnnotationTool::StepBadge => ("序号", Action::AnnotateToolStep),
                AnnotationTool::Mosaic => ("马赛克", Action::AnnotateToolMosaic),
                AnnotationTool::Loupe => ("放大镜", Action::AnnotateToolLoupe),
                AnnotationTool::Text => ("文字", Action::AnnotateToolText),
            };
            Some((label.to_owned(), keymap.display_shortcut(action)))
        }
        ToolbarHit::Undo => Some((
            "撤销".to_owned(),
            keymap.display_shortcut(Action::AnnotateUndo),
        )),
        ToolbarHit::Redo => Some((
            "重做".to_owned(),
            keymap.display_shortcut(Action::AnnotateRedo),
        )),
        ToolbarHit::Action(act) => match act {
            ToolbarAction::LiveToggle => {
                let label = if live_mode { "定格" } else { "播放" };
                Some((label.to_owned(), None))
            }
            ToolbarAction::ToggleAnnotate => Some(("批注".to_owned(), None)),
            ToolbarAction::Ocr => Some((
                "提取文字".to_owned(),
                keymap.display_shortcut(Action::OverlayOcr),
            )),
            ToolbarAction::Pin => Some((
                "贴图".to_owned(),
                keymap.display_shortcut(Action::OverlayPin),
            )),
            ToolbarAction::Save => {
                let action = match mode {
                    ToolbarMode::Overlay | ToolbarMode::Standalone | ToolbarMode::Record => {
                        Action::OverlaySave
                    }
                    ToolbarMode::Pin => Action::PinSave,
                };
                Some(("保存".to_owned(), keymap.display_shortcut(action)))
            }
            ToolbarAction::Copy => {
                let action = match mode {
                    ToolbarMode::Overlay | ToolbarMode::Standalone | ToolbarMode::Record => {
                        Action::OverlayCopy
                    }
                    ToolbarMode::Pin => Action::PinCopy,
                };
                Some(("复制".to_owned(), keymap.display_shortcut(action)))
            }
            ToolbarAction::Cancel => Some((
                "取消".to_owned(),
                keymap.display_shortcut(Action::OverlayCancel),
            )),
            ToolbarAction::ClearAll => Some(("清空批注".to_owned(), None)),
            ToolbarAction::Done => match mode {
                ToolbarMode::Record => Some(("退出批注".to_owned(), Some("Esc".to_owned()))),
                ToolbarMode::Overlay | ToolbarMode::Standalone | ToolbarMode::Pin => Some((
                    "完成".to_owned(),
                    keymap.display_shortcut(Action::PinAnnotateToggle),
                )),
            },
        },
        ToolbarHit::ColorSlot(ColorChannel::Stroke) => Some(("描边".to_owned(), None)),
        ToolbarHit::ColorSlot(ColorChannel::Fill) => Some(("填充".to_owned(), None)),
        ToolbarHit::LinkFillColor => Some(("关联颜色".to_owned(), None)),
        ToolbarHit::Eyedropper => Some(("吸管".to_owned(), None)),
        ToolbarHit::FontButton => Some(("字体".to_owned(), None)),
        ToolbarHit::FontSearchClear => Some(("清空".to_owned(), None)),
        ToolbarHit::FontPickerPanel
        | ToolbarHit::FontSearchInput
        | ToolbarHit::FontListItem(_)
        | ToolbarHit::RecordFormat(_)
        | ToolbarHit::RecordFps(_) => None,
        ToolbarHit::RecordSystemAudio => Some(("系统音频".to_owned(), None)),
        ToolbarHit::RecordMicAudio => Some(("麦克风".to_owned(), None)),
        ToolbarHit::RecordStart => Some(("开始录制".to_owned(), None)),
        ToolbarHit::ScrollStart => Some(("开始长截图".to_owned(), None)),
        ToolbarHit::Slider(kind) => {
            let label = match kind {
                SliderKind::StrokeWidth => "粗细",
                SliderKind::StrokeOpacity => "描边透明",
                SliderKind::FillOpacity => "填充透明",
                SliderKind::FontSize => "字号",
                SliderKind::MosaicBlock => "块度",
                SliderKind::LoupeZoom => "倍率",
            };
            Some((label.to_owned(), None))
        }
        ToolbarHit::LoupeShape(shape) => {
            let label = match shape {
                LoupeShape::Ellipse => "椭圆",
                LoupeShape::RoundedRect => "矩形",
            };
            Some((label.to_owned(), None))
        }
        ToolbarHit::LoupeBadgeToggle => Some(("倍率标".to_owned(), None)),
        ToolbarHit::PickerSv => Some(("色域".to_owned(), None)),
        ToolbarHit::PickerHue => Some(("色相".to_owned(), None)),
        ToolbarHit::PickerPreset(idx) => {
            let name = match idx {
                0 => "红",
                1 => "橙",
                2 => "琥珀",
                3 => "稀音绿",
                4 => "青",
                5 => "蓝",
                6 => "紫",
                7 => "象牙白",
                8 => "炭黑",
                _ => "配色",
            };
            Some((name.to_owned(), None))
        }
    }
}

/// Compute clamped `(x, y)` origin for a tooltip of size `(tip_w, tip_h)` anchored to `anchor`.
pub fn place_tooltip_rect(
    anchor: (f32, f32, f32, f32),
    tip_w: f32,
    tip_h: f32,
    bounds_w: f32,
    bounds_h: f32,
) -> (f32, f32) {
    const MARGIN: f32 = 6.0;
    const GAP: f32 = 8.0;

    let (ax, ay, aw, ah) = anchor;
    let max_x = (bounds_w - tip_w - MARGIN).max(MARGIN);
    let max_y = (bounds_h - tip_h - MARGIN).max(MARGIN);

    let x = (ax + aw * 0.5 - tip_w * 0.5).clamp(MARGIN, max_x);
    let above_y = ay - GAP - tip_h;
    let y = if above_y >= MARGIN {
        above_y
    } else {
        (ay + ah + GAP).clamp(MARGIN, max_y)
    };
    (x, y)
}

/// Render a flat-minimal tooltip bubble anchored to `anchor` using the active [`theme::UiPalette`].
#[allow(clippy::too_many_arguments)]
pub fn draw_tooltip(
    pixmap: &mut Pixmap,
    anchor: (f32, f32, f32, f32),
    bounds_w: f32,
    bounds_h: f32,
    label: &str,
    shortcut: Option<&str>,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let label_font = 11.5_f32;
    let sc_font = 10.0_f32;
    let pad_x = 9.0_f32;
    let tip_h = 26.0_f32;
    let gap_sc = 7.0_f32;
    let sc_pad_x = 5.5_f32;
    let sc_h = 16.5_f32;

    let (lw, _) = text.measure_label(label, label_font, false);
    let sc_badge_w = shortcut.map(|sc| {
        let (sw, _) = text.measure_label(sc, sc_font, true);
        (sw + sc_pad_x * 2.0).max(18.0)
    });

    let tip_w = match sc_badge_w {
        Some(bw) => pad_x * 2.0 + lw + gap_sc + bw,
        None => pad_x * 2.0 + lw,
    };

    let (tx, ty) = place_tooltip_rect(anchor, tip_w, tip_h, bounds_w, bounds_h);
    let xf = Transform::from_scale(scale, scale);
    let r = CONTROL_RADIUS;
    let sh_scale = f32::from(pal.shadow_color[3]) / 128.0;

    for (spread, dy, base_alpha) in [(5.0_f32, 2.5_f32, 26u8), (2.2_f32, 1.2_f32, 46u8)] {
        if let Some(sh) = theme::rounded_rect_path(
            tx - spread,
            ty - spread + dy,
            tip_w + spread * 2.0,
            tip_h + spread * 2.0,
            r + spread * 0.5,
        ) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            let a = (f32::from(base_alpha) * sh_scale).round().clamp(1.0, 255.0) as u8;
            p.set_color_rgba8(
                pal.shadow_color[0],
                pal.shadow_color[1],
                pal.shadow_color[2],
                a,
            );
            pixmap.fill_path(&sh, &p, FillRule::Winding, xf, None);
        }
    }

    if let Some(bg) = theme::rounded_rect_path(tx, ty, tip_w, tip_h, r) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(
            pal.tooltip_bg[0],
            pal.tooltip_bg[1],
            pal.tooltip_bg[2],
            pal.tooltip_bg[3],
        );
        pixmap.fill_path(&bg, &fill, FillRule::Winding, xf, None);

        let px = 1.0 / scale.max(0.5);
        let mut border = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        border.set_color_rgba8(
            pal.border_strong[0],
            pal.border_strong[1],
            pal.border_strong[2],
            pal.border_strong[3],
        );
        let st = Stroke {
            width: px.max(0.85),
            ..Stroke::default()
        };
        pixmap.stroke_path(&bg, &border, &st, xf, None);
    }

    text.draw_label(
        pixmap,
        label,
        tx + pad_x,
        ty + (tip_h - label_font * 1.35) * 0.5,
        lw + 4.0,
        label_font,
        false,
        rgba_tuple(pal.text_primary),
        scale,
    );

    if let (Some(sc), Some(bw)) = (shortcut, sc_badge_w) {
        let bx = tx + pad_x + lw + gap_sc;
        let by = ty + (tip_h - sc_h) * 0.5;
        if let Some(badge) = theme::rounded_rect_path(bx, by, bw, sc_h, 4.0) {
            let mut fill = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            fill.set_color_rgba8(
                pal.badge_bg[0],
                pal.badge_bg[1],
                pal.badge_bg[2],
                pal.badge_bg[3],
            );
            pixmap.fill_path(&badge, &fill, FillRule::Winding, xf, None);

            let mut border = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            border.set_color_rgba8(
                pal.border_subtle[0],
                pal.border_subtle[1],
                pal.border_subtle[2],
                pal.border_subtle[3],
            );
            let st = Stroke {
                width: (1.0 / scale.max(0.5)).max(0.75),
                ..Stroke::default()
            };
            pixmap.stroke_path(&badge, &border, &st, xf, None);
        }
        text.draw_label_centered(
            pixmap,
            sc,
            bx,
            by,
            bw,
            sc_h,
            sc_font,
            true,
            rgba_tuple(pal.badge_text),
            scale,
        );
    }
}
