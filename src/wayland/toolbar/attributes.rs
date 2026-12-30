//! Magnetic-snap slider geometry and per-tool secondary attribute capsule blueprints.

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::{
    annotate::{AnnotationTool, LOUPE_ZOOM_MAX, LOUPE_ZOOM_MIN, LoupeShape},
    text::TextEngine,
    theme::{self, rgba_tuple},
};

use super::{
    ATTR_PAD_X, COLOR_SLOT_GAP, COLOR_SLOT_SIZE, ColorChannel, FONT_BTN_W, HitItem, LINK_BTN_SIZE,
    LOUPE_BADGE_W, LOUPE_SHAPE_W, PICKER_BTN_SIZE, PILL_H, SEP_W, SLIDER_HIT_H,
    SLIDER_TRACK_COMFORT, SLIDER_TRACK_LOUPE, SLIDER_TRACK_STD, SLIDER_TRACK_WIDE, SLIDER_VAL_W,
    SliderKind, ToolbarHit, ToolbarMode, ToolbarState,
};

/// Magnetic snap nodes for each slider type.
pub const SNAPS_STROKE_CLOSED: &[f32] = &[0.0, 2.0, 4.0, 8.0, 14.0];
pub const SNAPS_STROKE_OPEN: &[f32] = &[1.0, 2.0, 4.0, 8.0, 14.0];
pub const SNAPS_OPACITY: &[f32] = &[0.0, 25.0, 50.0, 75.0, 100.0];
pub const SNAPS_FONT: &[f32] = &[14.0, 20.0, 28.0, 36.0];
pub const SNAPS_MOSAIC: &[f32] = &[6.0, 12.0, 20.0, 28.0];
pub const SNAPS_LOUPE_ZOOM: &[f32] = &[1.5, 2.0, 2.5, 3.0, 4.0];

/// Magnetic snap threshold in logical pixels along a [`SnapSlider`] track.
pub const SNAP_THRESHOLD_PX: f32 = 6.0;

/// Reusable magnetic-snap slider geometry & value mapping.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SnapSlider {
    pub kind: SliderKind,
    pub min: f32,
    pub max: f32,
    pub snaps: &'static [f32],
    pub label: &'static str,
    pub label_x: f32,
    pub label_w: f32,
    pub track_x: f32,
    pub track_w: f32,
    pub center_y: f32,
    pub val_x: f32,
    pub val_w: f32,
    pub hit_x: f32,
    pub hit_y: f32,
    pub hit_w: f32,
    pub hit_h: f32,
}

impl SnapSlider {
    /// Map a logical value in `[min, max]` to its track X coordinate.
    #[inline]
    pub fn x_from_value(&self, value: f32) -> f32 {
        let span = (self.max - self.min).max(f32::EPSILON);
        let t = ((value - self.min) / span).clamp(0.0, 1.0);
        self.track_x + t * self.track_w
    }

    /// Map a pointer logical X coordinate to a snapped or smooth continuous value.
    ///
    /// When `px` falls within [`SNAP_THRESHOLD_PX`] (6 logical px) of any tick in `self.snaps`,
    /// snaps cleanly to the closest tick; otherwise interpolates smoothly across `[min, max]`.
    pub fn value_from_x(&self, px: f32) -> f32 {
        let mut best_snap: Option<(f32, f32)> = None;
        for &snap in self.snaps {
            if snap < self.min - 1e-4 || snap > self.max + 1e-4 {
                continue;
            }
            let sx = self.x_from_value(snap);
            let dist = (px - sx).abs();
            if dist <= SNAP_THRESHOLD_PX && best_snap.is_none_or(|(best_d, _)| dist < best_d) {
                best_snap = Some((dist, snap));
            }
        }
        if let Some((_, snap)) = best_snap {
            return snap.clamp(self.min, self.max);
        }

        let t = ((px - self.track_x) / self.track_w.max(1.0)).clamp(0.0, 1.0);
        let raw = self.min + t * (self.max - self.min);
        let rounded = match self.kind {
            SliderKind::StrokeWidth => {
                if raw < 0.25 && self.min <= 0.0 {
                    0.0
                } else {
                    (raw * 2.0).round() * 0.5
                }
            }
            SliderKind::StrokeOpacity
            | SliderKind::FillOpacity
            | SliderKind::FontSize
            | SliderKind::MosaicBlock => raw.round(),
            SliderKind::LoupeZoom => (raw * 10.0).round() * 0.1,
        };
        rounded.clamp(self.min, self.max)
    }

    /// Format a compact monospace readout string for `value`.
    pub fn format_value(&self, value: f32) -> String {
        match self.kind {
            SliderKind::StrokeWidth => {
                if (value - value.round()).abs() < 0.05 {
                    format!("{}px", value.round() as i32)
                } else {
                    format!("{value:.1}px")
                }
            }
            SliderKind::StrokeOpacity | SliderKind::FillOpacity => {
                format!("{}%", value.round().clamp(0.0, 100.0) as u32)
            }
            SliderKind::FontSize | SliderKind::MosaicBlock => {
                format!("{}px", value.round() as i32)
            }
            SliderKind::LoupeZoom => {
                if (value - value.round()).abs() < 0.05 {
                    format!("{}×", value.round() as u32)
                } else {
                    format!("{value:.1}×")
                }
            }
        }
    }
}

pub(super) struct AttrBlueprint {
    pub has_stroke_slot: bool,
    pub has_fill_slot: bool,
    pub has_picker_btn: bool,
    pub has_font_picker: bool,
    pub has_loupe_shapes: bool,
    pub has_loupe_badge_toggle: bool,
    pub sliders: Vec<SliderBlueprint>,
}

pub(super) struct SliderBlueprint {
    pub kind: SliderKind,
    pub label: &'static str,
    pub label_w: f32,
    pub track_w: f32,
    pub min: f32,
    pub max: f32,
    pub snaps: &'static [f32],
}

impl AttrBlueprint {
    pub(super) fn for_state(state: &ToolbarState, allow_eyedropper: bool) -> Self {
        let mut bp = match state.effective_tool() {
            Some(AnnotationTool::Rect | AnnotationTool::Ellipse) => {
                let opacity_kind = match state.active_channel() {
                    ColorChannel::Stroke => SliderKind::StrokeOpacity,
                    ColorChannel::Fill => SliderKind::FillOpacity,
                };
                Self {
                    has_stroke_slot: true,
                    has_fill_slot: true,
                    has_picker_btn: true,
                    has_font_picker: false,
                    has_loupe_shapes: false,
                    has_loupe_badge_toggle: false,
                    sliders: vec![
                        SliderBlueprint {
                            kind: SliderKind::StrokeWidth,
                            label: "粗细",
                            label_w: 26.0,
                            track_w: SLIDER_TRACK_COMFORT,
                            min: 0.0,
                            max: 24.0,
                            snaps: SNAPS_STROKE_CLOSED,
                        },
                        SliderBlueprint {
                            kind: opacity_kind,
                            label: "透明",
                            label_w: 26.0,
                            track_w: SLIDER_TRACK_COMFORT,
                            min: 0.0,
                            max: 100.0,
                            snaps: SNAPS_OPACITY,
                        },
                    ],
                }
            }
            Some(
                AnnotationTool::Line
                | AnnotationTool::Arrow
                | AnnotationTool::Freehand
                | AnnotationTool::Highlighter,
            ) => Self {
                has_stroke_slot: true,
                has_fill_slot: false,
                has_picker_btn: true,
                has_font_picker: false,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: vec![
                    SliderBlueprint {
                        kind: SliderKind::StrokeWidth,
                        label: "粗细",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_COMFORT,
                        min: 1.0,
                        max: 24.0,
                        snaps: SNAPS_STROKE_OPEN,
                    },
                    SliderBlueprint {
                        kind: SliderKind::StrokeOpacity,
                        label: "透明",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_COMFORT,
                        min: 0.0,
                        max: 100.0,
                        snaps: SNAPS_OPACITY,
                    },
                ],
            },
            Some(AnnotationTool::Text) => Self {
                has_stroke_slot: true,
                has_fill_slot: false,
                has_picker_btn: true,
                has_font_picker: true,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: vec![
                    SliderBlueprint {
                        kind: SliderKind::FontSize,
                        label: "字号",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 12.0,
                        max: 48.0,
                        snaps: SNAPS_FONT,
                    },
                    SliderBlueprint {
                        kind: SliderKind::StrokeOpacity,
                        label: "透明",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 0.0,
                        max: 100.0,
                        snaps: SNAPS_OPACITY,
                    },
                ],
            },
            Some(AnnotationTool::StepBadge) => Self {
                has_stroke_slot: true,
                has_fill_slot: false,
                has_picker_btn: true,
                has_font_picker: false,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: vec![
                    SliderBlueprint {
                        kind: SliderKind::FontSize,
                        label: "字号",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 12.0,
                        max: 48.0,
                        snaps: SNAPS_FONT,
                    },
                    SliderBlueprint {
                        kind: SliderKind::StrokeOpacity,
                        label: "透明",
                        label_w: 26.0,
                        track_w: SLIDER_TRACK_STD,
                        min: 0.0,
                        max: 100.0,
                        snaps: SNAPS_OPACITY,
                    },
                ],
            },
            Some(AnnotationTool::Mosaic) => Self {
                has_stroke_slot: false,
                has_fill_slot: false,
                has_picker_btn: false,
                has_font_picker: false,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: vec![SliderBlueprint {
                    kind: SliderKind::MosaicBlock,
                    label: "块度",
                    label_w: 26.0,
                    track_w: SLIDER_TRACK_WIDE,
                    min: 4.0,
                    max: 32.0,
                    snaps: SNAPS_MOSAIC,
                }],
            },
            Some(AnnotationTool::Loupe) => Self {
                has_stroke_slot: true,
                has_fill_slot: false,
                has_picker_btn: true,
                has_font_picker: false,
                has_loupe_shapes: true,
                has_loupe_badge_toggle: true,
                sliders: vec![SliderBlueprint {
                    kind: SliderKind::LoupeZoom,
                    label: "倍率",
                    label_w: 26.0,
                    track_w: SLIDER_TRACK_LOUPE,
                    min: LOUPE_ZOOM_MIN,
                    max: LOUPE_ZOOM_MAX,
                    snaps: SNAPS_LOUPE_ZOOM,
                }],
            },
            Some(AnnotationTool::Select) | None => Self {
                has_stroke_slot: false,
                has_fill_slot: false,
                has_picker_btn: false,
                has_font_picker: false,
                has_loupe_shapes: false,
                has_loupe_badge_toggle: false,
                sliders: Vec::new(),
            },
        };
        if !allow_eyedropper {
            bp.has_picker_btn = false;
        }
        bp
    }

    pub(super) fn color_cluster_width(&self) -> f32 {
        let mut color_w = 0.0_f32;
        if self.has_stroke_slot {
            color_w += COLOR_SLOT_SIZE;
        }
        if self.has_fill_slot {
            if color_w > 0.0 {
                color_w += COLOR_SLOT_GAP + LINK_BTN_SIZE + COLOR_SLOT_GAP;
            }
            color_w += COLOR_SLOT_SIZE;
        }
        if self.has_picker_btn {
            if color_w > 0.0 {
                color_w += COLOR_SLOT_GAP;
            }
            color_w += PICKER_BTN_SIZE;
        }
        color_w
    }

    pub(super) fn font_btn_offset_x(&self) -> Option<f32> {
        if !self.has_font_picker {
            return None;
        }
        let mut x = ATTR_PAD_X;
        let color_w = self.color_cluster_width();
        if color_w > 0.0 {
            x += color_w + SEP_W;
        }
        Some(x)
    }

    pub(super) fn width(&self) -> f32 {
        let mut w = ATTR_PAD_X * 2.0;
        let mut need_sep = false;

        let color_w = self.color_cluster_width();
        if color_w > 0.0 {
            w += color_w;
            need_sep = true;
        }

        if self.has_font_picker {
            if need_sep {
                w += SEP_W;
            }
            w += FONT_BTN_W;
            need_sep = true;
        }

        if self.has_loupe_shapes {
            if need_sep {
                w += SEP_W;
            }
            w += LOUPE_SHAPE_W * 2.0 + 4.0;
            need_sep = true;
        }

        for sl in &self.sliders {
            if need_sep {
                w += SEP_W;
            }
            w += sl.label_w + 6.0 + sl.track_w + 6.0 + SLIDER_VAL_W;
            need_sep = true;
        }
        if self.has_loupe_badge_toggle {
            if need_sep {
                w += SEP_W;
            }
            w += LOUPE_BADGE_W;
        }
        w
    }
}

pub(super) fn draw_snap_slider(
    pixmap: &mut Pixmap,
    slider: SnapSlider,
    value: f32,
    hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);

    // 1. Left short CJK label.
    text.draw_label_centered(
        pixmap,
        slider.label,
        slider.label_x,
        slider.center_y - 10.0,
        slider.label_w,
        20.0,
        10.5,
        false,
        rgba_tuple(pal.text_secondary),
        scale,
    );

    // 2. Grooved track.
    let track_h = 4.0_f32;
    let track_y = slider.center_y - track_h * 0.5;
    if let Some(bg) =
        theme::rounded_rect_path(slider.track_x, track_y, slider.track_w, track_h, 2.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(
            pal.slider_track[0],
            pal.slider_track[1],
            pal.slider_track[2],
            pal.slider_track[3],
        );
        pixmap.fill_path(&bg, &p, FillRule::Winding, xf, None);
    }

    // 3. Filled progress track.
    let thumb_x = slider.x_from_value(value);
    let fill_w = (thumb_x - slider.track_x).clamp(0.0, slider.track_w);
    if fill_w > 0.5
        && let Some(fg) = theme::rounded_rect_path(slider.track_x, track_y, fill_w, track_h, 2.0)
    {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(
            pal.slider_fill[0],
            pal.slider_fill[1],
            pal.slider_fill[2],
            pal.slider_fill[3],
        );
        pixmap.fill_path(&fg, &p, FillRule::Winding, xf, None);
    }

    // 4. Magnetic snap tick dots along the track.
    for &snap in slider.snaps {
        if snap < slider.min - 1e-4 || snap > slider.max + 1e-4 {
            continue;
        }
        let sx = slider.x_from_value(snap);
        let active_tick = sx <= thumb_x + 0.5;
        let is_snapped = (value - snap).abs() < 0.06;
        let tick_r = if is_snapped { 2.4 } else { 1.75 };
        if let Some(dot) = PathBuilder::from_circle(sx, slider.center_y, tick_r) {
            let mut p = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            let tc = if active_tick {
                pal.slider_tick_active
            } else {
                pal.slider_tick_inactive
            };
            p.set_color_rgba8(tc[0], tc[1], tc[2], tc[3]);
            pixmap.fill_path(&dot, &p, FillRule::Winding, xf, None);
        }
    }

    // 5. Crisp circular thumb handle.
    let thumb_r = if hovered { 6.2 } else { 5.4 };
    if let Some(sh) = PathBuilder::from_circle(thumb_x, slider.center_y + 0.8, thumb_r + 1.0) {
        let mut p = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        p.set_color_rgba8(
            pal.shadow_color[0],
            pal.shadow_color[1],
            pal.shadow_color[2],
            (pal.shadow_color[3] / 2).max(28),
        );
        pixmap.fill_path(&sh, &p, FillRule::Winding, xf, None);
    }
    if let Some(knob) = PathBuilder::from_circle(thumb_x, slider.center_y, thumb_r) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(
            pal.handle_fill[0],
            pal.handle_fill[1],
            pal.handle_fill[2],
            pal.handle_fill[3],
        );
        pixmap.fill_path(&knob, &fill, FillRule::Winding, xf, None);

        let mut rim = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        rim.set_color_rgba8(
            pal.handle_stroke[0],
            pal.handle_stroke[1],
            pal.handle_stroke[2],
            pal.handle_stroke[3],
        );
        let st = Stroke {
            width: 1.4,
            ..Stroke::default()
        };
        pixmap.stroke_path(&knob, &rim, &st, xf, None);
    }

    // 6. Right monospace live value readout.
    let readout = slider.format_value(value);
    text.draw_label_centered(
        pixmap,
        &readout,
        slider.val_x,
        slider.center_y - 10.0,
        slider.val_w,
        20.0,
        10.5,
        true,
        rgba_tuple(pal.text_primary),
        scale,
    );
}

pub(super) struct AttrCapsuleLayout {
    pub rect: Option<(f32, f32, f32, f32)>,
    pub seps: Vec<f32>,
    pub sliders: Vec<SnapSlider>,
}

pub(super) fn build_attr_capsule(
    attr_row_rect: Option<(f32, f32, f32, f32)>,
    mode: ToolbarMode,
    state: &ToolbarState,
    items: &mut Vec<HitItem>,
) -> AttrCapsuleLayout {
    let Some((row_x, ay, row_w, ah)) = attr_row_rect else {
        return AttrCapsuleLayout {
            rect: None,
            seps: Vec::new(),
            sliders: Vec::new(),
        };
    };

    let bp = AttrBlueprint::for_state(state, mode != ToolbarMode::Record);
    let content_w = bp.width();
    let ax = row_x + ((row_w - content_w) * 0.5).max(0.0);
    let mut attr_seps = Vec::new();
    let mut sliders = Vec::new();

    let mut acx = ax + ATTR_PAD_X;
    let mut need_sep = false;

    if bp.has_stroke_slot {
        items.push(HitItem {
            hit: ToolbarHit::ColorSlot(ColorChannel::Stroke),
            x: acx,
            y: ay + (ah - COLOR_SLOT_SIZE) * 0.5,
            w: COLOR_SLOT_SIZE,
            h: COLOR_SLOT_SIZE,
        });
        acx += COLOR_SLOT_SIZE;
        need_sep = true;
    }
    if bp.has_fill_slot {
        if need_sep {
            acx += COLOR_SLOT_GAP;
            items.push(HitItem {
                hit: ToolbarHit::LinkFillColor,
                x: acx,
                y: ay + (ah - LINK_BTN_SIZE) * 0.5,
                w: LINK_BTN_SIZE,
                h: LINK_BTN_SIZE,
            });
            acx += LINK_BTN_SIZE + COLOR_SLOT_GAP;
        }
        items.push(HitItem {
            hit: ToolbarHit::ColorSlot(ColorChannel::Fill),
            x: acx,
            y: ay + (ah - COLOR_SLOT_SIZE) * 0.5,
            w: COLOR_SLOT_SIZE,
            h: COLOR_SLOT_SIZE,
        });
        acx += COLOR_SLOT_SIZE;
        need_sep = true;
    }
    if bp.has_picker_btn {
        if need_sep {
            acx += COLOR_SLOT_GAP;
        }
        items.push(HitItem {
            hit: ToolbarHit::Eyedropper,
            x: acx,
            y: ay + (ah - PICKER_BTN_SIZE) * 0.5,
            w: PICKER_BTN_SIZE,
            h: PICKER_BTN_SIZE,
        });
        acx += PICKER_BTN_SIZE;
        need_sep = true;
    }

    if bp.has_font_picker {
        if need_sep {
            attr_seps.push(acx + SEP_W * 0.5);
            acx += SEP_W;
        }
        items.push(HitItem {
            hit: ToolbarHit::FontButton,
            x: acx,
            y: ay + (ah - PILL_H) * 0.5,
            w: FONT_BTN_W,
            h: PILL_H,
        });
        acx += FONT_BTN_W;
        need_sep = true;
    }

    if bp.has_loupe_shapes {
        if need_sep {
            attr_seps.push(acx + SEP_W * 0.5);
            acx += SEP_W;
        }
        let py = ay + (ah - PILL_H) * 0.5;
        for (i, shape) in [LoupeShape::Ellipse, LoupeShape::RoundedRect]
            .into_iter()
            .enumerate()
        {
            items.push(HitItem {
                hit: ToolbarHit::LoupeShape(shape),
                x: acx,
                y: py,
                w: LOUPE_SHAPE_W,
                h: PILL_H,
            });
            acx += LOUPE_SHAPE_W;
            if i == 0 {
                acx += 4.0;
            }
        }
        need_sep = true;
    }

    for sl in &bp.sliders {
        if need_sep {
            attr_seps.push(acx + SEP_W * 0.5);
            acx += SEP_W;
        }
        let label_x = acx;
        let track_x = label_x + sl.label_w + 6.0;
        let val_x = track_x + sl.track_w + 6.0;
        let hit_x = track_x - 6.0;
        let hit_w = sl.track_w + 12.0;
        let hit_y = ay + (ah - SLIDER_HIT_H) * 0.5;
        let slider = SnapSlider {
            kind: sl.kind,
            min: sl.min,
            max: sl.max,
            snaps: sl.snaps,
            label: sl.label,
            label_x,
            label_w: sl.label_w,
            track_x,
            track_w: sl.track_w,
            center_y: ay + ah * 0.5,
            val_x,
            val_w: SLIDER_VAL_W,
            hit_x,
            hit_y,
            hit_w,
            hit_h: SLIDER_HIT_H,
        };
        items.push(HitItem {
            hit: ToolbarHit::Slider(sl.kind),
            x: hit_x,
            y: hit_y,
            w: hit_w,
            h: SLIDER_HIT_H,
        });
        sliders.push(slider);
        acx = val_x + SLIDER_VAL_W;
        need_sep = true;
    }

    if bp.has_loupe_badge_toggle {
        if need_sep {
            attr_seps.push(acx + SEP_W * 0.5);
            acx += SEP_W;
        }
        items.push(HitItem {
            hit: ToolbarHit::LoupeBadgeToggle,
            x: acx,
            y: ay + (ah - PILL_H) * 0.5,
            w: LOUPE_BADGE_W,
            h: PILL_H,
        });
    }

    AttrCapsuleLayout {
        rect: Some((row_x, ay, row_w, ah)),
        seps: attr_seps,
        sliders,
    }
}
