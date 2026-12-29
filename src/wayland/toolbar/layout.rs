//! Dual-capsule toolbar geometry layout, overlay anchor/clamping, and standalone surface sizing.

use crate::{annotate::LoupeShape, geometry::RectI};

use super::{
    ACT_GAP, ATTR_GAP_Y, ATTR_H, ATTR_PAD_X, BTN_CANCEL_W, BTN_COPY_W, BTN_DONE_W, BTN_LIVE_W,
    BTN_PIN_W, BTN_RECORD_W, BTN_SAVE_W, COLOR_SLOT_GAP, COLOR_SLOT_SIZE, ColorChannel, FONT_BTN_W,
    GRIP_GAP, GRIP_W, HitItem, LINK_BTN_SIZE, LOUPE_BADGE_W, LOUPE_SHAPE_W, MAIN_H, MAIN_PAD,
    PICKER_BTN_SIZE, PILL_H, SEP_W, SLIDER_HIT_H, SLIDER_VAL_W, SnapSlider, TOOLBAR_TOOLS,
    ToolbarAction, ToolbarHit, ToolbarLayout, ToolbarMode, ToolbarState,
    attributes::AttrBlueprint,
    color_picker::{self, PICKER_H, PICKER_W},
    font_picker::{self, FONT_PICKER_H, FONT_PICKER_W},
    record_popover::{self, RECORD_POPOVER_H, RECORD_POPOVER_W},
};

struct LayoutOrigins {
    main: (f32, f32),
    attr: Option<(f32, f32)>,
    picker: Option<(f32, f32)>,
    font_picker: Option<(f32, f32)>,
    record_popover: Option<(f32, f32)>,
}

struct AttrCapsuleLayout {
    rect: Option<(f32, f32, f32, f32)>,
    seps: Vec<f32>,
    sliders: Vec<SnapSlider>,
}

impl ToolbarLayout {
    /// Horizontal offset of [`ToolbarAction::Record`] inside the main capsule in `Overlay` mode.
    fn record_btn_offset_x() -> f32 {
        let count = TOOLBAR_TOOLS.len() as f32;
        let tools_w = count * super::TOOL_SIZE + (count - 1.0).max(0.0) * super::TOOL_GAP;
        let undo_redo_w = 2.0 * super::TOOL_SIZE + super::TOOL_GAP;
        MAIN_PAD + GRIP_W + GRIP_GAP + tools_w + SEP_W + undo_redo_w + SEP_W + BTN_LIVE_W + ACT_GAP
    }

    /// Main capsule logical dimensions `(width, height)` for `mode`.
    pub fn main_size(mode: ToolbarMode) -> (f32, f32) {
        let count = TOOLBAR_TOOLS.len() as f32;
        let tools_w = count * super::TOOL_SIZE + (count - 1.0).max(0.0) * super::TOOL_GAP;
        let undo_redo_w = 2.0 * super::TOOL_SIZE + super::TOOL_GAP;
        let actions_w = match mode {
            ToolbarMode::Overlay => {
                BTN_LIVE_W
                    + BTN_RECORD_W
                    + BTN_PIN_W
                    + BTN_SAVE_W
                    + BTN_COPY_W
                    + BTN_CANCEL_W
                    + 5.0 * ACT_GAP
            }
            ToolbarMode::Standalone => {
                BTN_PIN_W + BTN_SAVE_W + BTN_COPY_W + BTN_CANCEL_W + 3.0 * ACT_GAP
            }
            ToolbarMode::Pin => BTN_SAVE_W + BTN_COPY_W + BTN_DONE_W + 2.0 * ACT_GAP,
        };
        let w =
            MAIN_PAD * 2.0 + GRIP_W + GRIP_GAP + tools_w + SEP_W + undo_redo_w + SEP_W + actions_w;
        (w, MAIN_H)
    }

    /// Secondary attribute capsule logical dimensions `(width, height)`.
    pub fn attr_size(state: &ToolbarState) -> (f32, f32) {
        let bp = AttrBlueprint::for_state(state);
        (bp.width(), ATTR_H)
    }

    /// Total logical bounding size `(width, height)` needed for a standalone floating surface
    /// with `shadow_pad` logical margin on every side.
    pub fn standalone_surface_size(
        mode: ToolbarMode,
        state: &ToolbarState,
        shadow_pad: u32,
    ) -> (u32, u32) {
        Self::standalone_surface_size_with_top_pad(mode, state, shadow_pad, 0)
    }

    /// Total logical bounding size `(width, height)` needed for a standalone floating surface
    /// with `shadow_pad` on all sides plus `extra_top_pad` transparent headroom for hover tooltips.
    pub fn standalone_surface_size_with_top_pad(
        mode: ToolbarMode,
        state: &ToolbarState,
        shadow_pad: u32,
        extra_top_pad: u32,
    ) -> (u32, u32) {
        let (mw, mh) = Self::main_size(mode);
        let (aw, ah) = if state.show_attributes() {
            let (w, h) = Self::attr_size(state);
            (w, ATTR_GAP_Y + h)
        } else {
            (0.0, 0.0)
        };
        let (pw, ph) = if state.show_color_picker() {
            (PICKER_W, ATTR_GAP_Y + PICKER_H)
        } else if state.show_font_picker() {
            (FONT_PICKER_W, ATTR_GAP_Y + FONT_PICKER_H)
        } else {
            (0.0, 0.0)
        };
        let total_w = mw.max(aw).max(pw).ceil() as u32 + shadow_pad * 2;
        let total_h = (mh + ah + ph).ceil() as u32 + shadow_pad * 2 + extra_top_pad;
        (total_w, total_h)
    }

    /// Compute layout anchored near `selection` within monitor `(bounds_w, bounds_h)` at default offset `(0.0, 0.0)`.
    pub fn compute_for_overlay(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
    ) -> Self {
        Self::compute_for_overlay_with_offset(
            selection,
            bounds_w,
            bounds_h,
            mode,
            state,
            (0.0, 0.0),
        )
    }

    /// Compute the default anchor `(base_x, base_y, default_attr_above)` for `selection` inside
    /// `(bounds_w, bounds_h)`.
    fn default_overlay_anchor(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mw: f32,
        mh: f32,
        show_attr: bool,
        ah: f32,
    ) -> (f32, f32, bool) {
        let stack_h = if show_attr { mh + ATTR_GAP_Y + ah } else { mh };
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let margin = 10.0_f32;

        // Right-align to selection when it fits, else clamp inside monitor bounds.
        let desired_x = (selection.right() as f32 - mw).max(selection.x as f32);
        let base_x = desired_x.clamp(margin, (bw - mw - margin).max(margin));

        let below_y = selection.bottom() as f32 + margin;
        let above_y = selection.y as f32 - margin - stack_h;

        let (base_y, attr_above) = if below_y + stack_h + margin <= bh {
            (below_y, false)
        } else if above_y >= margin {
            (above_y, false)
        } else if below_y + mh + margin <= bh {
            (below_y, true)
        } else {
            let inside_y = (selection.bottom() as f32 - margin - stack_h)
                .clamp(margin, (bh - stack_h - margin).max(margin));
            (inside_y, false)
        };
        (base_x, base_y, attr_above)
    }

    /// Clamp a user drag `offset` so the primary capsule stays cleanly within monitor bounds
    /// without accumulating dead-zone overrun past edges.
    pub fn clamp_overlay_offset(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> (f32, f32) {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let ah = if show_attr { ATTR_H } else { 0.0 };
        let (base_x, base_y, _) =
            Self::default_overlay_anchor(selection, bounds_w, bounds_h, mw, mh, show_attr, ah);
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let margin = 10.0_f32;
        let clamped_x = (base_x + offset.0).clamp(margin, (bw - mw - margin).max(margin));
        let clamped_y = (base_y + offset.1).clamp(margin, (bh - mh - margin).max(margin));
        (clamped_x - base_x, clamped_y - base_y)
    }

    /// Compute layout anchored near `selection` within monitor `(bounds_w, bounds_h)`, shifted by
    /// user drag `offset` and clamped strictly within monitor bounds.
    pub fn compute_for_overlay_with_offset(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let bp = AttrBlueprint::for_state(state);
        let (aw, ah) = if show_attr {
            (bp.width(), ATTR_H)
        } else {
            (0.0, 0.0)
        };

        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let margin = 10.0_f32;

        let (base_x, base_y, default_attr_above) =
            Self::default_overlay_anchor(selection, bounds_w, bounds_h, mw, mh, show_attr, ah);

        let has_offset = offset.0.abs() > 1e-4 || offset.1.abs() > 1e-4;
        let main_x = (base_x + offset.0).clamp(margin, (bw - mw - margin).max(margin));
        let main_y = (base_y + offset.1).clamp(margin, (bh - mh - margin).max(margin));

        let attr_above = if !has_offset {
            default_attr_above
        } else if main_y + mh + ATTR_GAP_Y + ah + margin <= bh {
            false
        } else if main_y - ATTR_GAP_Y - ah >= margin {
            true
        } else {
            default_attr_above
        };

        let attr_origin = if show_attr {
            let ax = (main_x + (mw - aw) * 0.5).clamp(margin, (bw - aw - margin).max(margin));
            let ay = if attr_above {
                (main_y - ATTR_GAP_Y - ah).max(margin)
            } else {
                (main_y + mh + ATTR_GAP_Y).min((bh - ah - margin).max(margin))
            };
            Some((ax, ay))
        } else {
            None
        };

        let place_popover = |anchor_x: f32, ay: f32, pop_w: f32, pop_h: f32| {
            let px = anchor_x.clamp(margin, (bw - pop_w - margin).max(margin));
            let below_attr = ay + ah + ATTR_GAP_Y;
            let top_most = main_y.min(ay);
            let py = if !attr_above && below_attr + pop_h + margin <= bh {
                below_attr
            } else if top_most - ATTR_GAP_Y - pop_h >= margin {
                top_most - ATTR_GAP_Y - pop_h
            } else if below_attr + pop_h + margin <= bh {
                below_attr
            } else {
                (bh - pop_h - margin).max(margin)
            };
            (px, py)
        };

        let picker_origin = if let Some((ax, ay)) = attr_origin
            && state.show_color_picker()
        {
            Some(place_popover(ax, ay, PICKER_W, PICKER_H))
        } else {
            None
        };

        let font_picker_origin = if let Some((ax, ay)) = attr_origin
            && state.show_font_picker()
        {
            let anchor_x = ax + bp.font_btn_offset_x().unwrap_or(0.0);
            Some(place_popover(anchor_x, ay, FONT_PICKER_W, FONT_PICKER_H))
        } else {
            None
        };

        let record_popover_origin = if mode == ToolbarMode::Overlay && state.show_record_popover() {
            let rec_center_x = main_x + Self::record_btn_offset_x() + BTN_RECORD_W * 0.5;
            let px = (rec_center_x - RECORD_POPOVER_W * 0.5)
                .clamp(margin, (bw - RECORD_POPOVER_W - margin).max(margin));
            let bottom_most = attr_origin.map_or(main_y + mh, |(_, ay)| (ay + ah).max(main_y + mh));
            let top_most = attr_origin.map_or(main_y, |(_, ay)| main_y.min(ay));
            let below_y = bottom_most + ATTR_GAP_Y;
            let py = if below_y + RECORD_POPOVER_H + margin <= bh {
                below_y
            } else if top_most - ATTR_GAP_Y - RECORD_POPOVER_H >= margin {
                top_most - ATTR_GAP_Y - RECORD_POPOVER_H
            } else {
                (bh - RECORD_POPOVER_H - margin).max(margin)
            };
            Some((px, py))
        } else {
            None
        };

        Self::build(
            LayoutOrigins {
                main: (main_x, main_y),
                attr: attr_origin,
                picker: picker_origin,
                font_picker: font_picker_origin,
                record_popover: record_popover_origin,
            },
            mode,
            state,
        )
    }

    /// Compute layout inside a standalone floating surface starting at `(pad, pad)`.
    pub fn compute_standalone(
        pad: f32,
        mode: ToolbarMode,
        state: &ToolbarState,
        attr_above: bool,
    ) -> Self {
        Self::compute_standalone_with_top_pad(pad, pad, mode, state, attr_above)
    }

    /// Compute layout inside a standalone floating surface starting at `(pad_x, pad_top)`.
    pub fn compute_standalone_with_top_pad(
        pad_x: f32,
        pad_top: f32,
        mode: ToolbarMode,
        state: &ToolbarState,
        attr_above: bool,
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let show_color = state.show_color_picker();
        let show_font = state.show_font_picker();
        let bp = AttrBlueprint::for_state(state);
        let (aw, ah) = if show_attr {
            (bp.width(), ATTR_H)
        } else {
            (0.0, 0.0)
        };
        let pop_w = if show_color {
            PICKER_W
        } else if show_font {
            FONT_PICKER_W
        } else {
            0.0
        };
        let outer_w = mw.max(aw).max(pop_w);
        let main_x = pad_x + (outer_w - mw) * 0.5;
        let ax = pad_x + (outer_w - aw) * 0.5;
        let px = ax.clamp(pad_x, (pad_x + outer_w - PICKER_W).max(pad_x));
        let fx = (ax + bp.font_btn_offset_x().unwrap_or(0.0))
            .clamp(pad_x, (pad_x + outer_w - FONT_PICKER_W).max(pad_x));

        let (main_y, attr_origin, picker_origin, font_picker_origin) = if show_attr {
            if attr_above {
                if show_color {
                    let py = pad_top;
                    let ay = py + PICKER_H + ATTR_GAP_Y;
                    let my = ay + ah + ATTR_GAP_Y;
                    (my, Some((ax, ay)), Some((px, py)), None)
                } else if show_font {
                    let fy = pad_top;
                    let ay = fy + FONT_PICKER_H + ATTR_GAP_Y;
                    let my = ay + ah + ATTR_GAP_Y;
                    (my, Some((ax, ay)), None, Some((fx, fy)))
                } else {
                    let ay = pad_top;
                    let my = ay + ah + ATTR_GAP_Y;
                    (my, Some((ax, ay)), None, None)
                }
            } else {
                let my = pad_top;
                let ay = my + mh + ATTR_GAP_Y;
                let picker = if show_color {
                    Some((px, ay + ah + ATTR_GAP_Y))
                } else {
                    None
                };
                let font_picker = if show_font {
                    Some((fx, ay + ah + ATTR_GAP_Y))
                } else {
                    None
                };
                (my, Some((ax, ay)), picker, font_picker)
            }
        } else {
            (pad_top, None, None, None)
        };

        Self::build(
            LayoutOrigins {
                main: (main_x, main_y),
                attr: attr_origin,
                picker: picker_origin,
                font_picker: font_picker_origin,
                record_popover: None,
            },
            mode,
            state,
        )
    }

    fn build(origins: LayoutOrigins, mode: ToolbarMode, state: &ToolbarState) -> Self {
        let (main_x, main_y) = origins.main;
        let (mw, mh) = Self::main_size(mode);
        let mut items = Vec::with_capacity(36);

        let main_seps = build_main_capsule_items(main_x, main_y, mode, &mut items);
        let attr = build_attr_capsule(origins.attr, state, &mut items);
        let picker = color_picker::build_layout(origins.picker, &mut items);
        let font_picker = font_picker::build_layout(origins.font_picker, state, &mut items);
        let record_popover_rect = record_popover::build_layout(origins.record_popover, &mut items);

        Self {
            main_rect: (main_x, main_y, mw, mh),
            attr_rect: attr.rect,
            picker_rect: picker.panel_rect,
            font_picker_rect: font_picker.panel_rect,
            record_popover_rect,
            live_mode: state.live_mode,
            record_audio_supported: state.record.format.supports_audio(),
            main_seps,
            attr_seps: attr.seps,
            sliders: attr.sliders,
            sv_rect: picker.sv_rect,
            hue_rect: picker.hue_rect,
            font_search_rect: font_picker.search_rect,
            font_list_rect: font_picker.list_rect,
            items,
        }
    }
}

fn build_main_capsule_items(
    main_x: f32,
    main_y: f32,
    mode: ToolbarMode,
    items: &mut Vec<HitItem>,
) -> [f32; 2] {
    let tool_size = super::TOOL_SIZE;
    let tool_gap = super::TOOL_GAP;
    let mut cx = main_x + MAIN_PAD;
    let cy = main_y + MAIN_PAD;

    items.push(HitItem {
        hit: ToolbarHit::DragHandle,
        x: cx,
        y: cy,
        w: GRIP_W,
        h: tool_size,
    });
    cx += GRIP_W + GRIP_GAP;

    for (i, &(tool, _)) in TOOLBAR_TOOLS.iter().enumerate() {
        items.push(HitItem {
            hit: ToolbarHit::Tool(tool),
            x: cx,
            y: cy,
            w: tool_size,
            h: tool_size,
        });
        cx += tool_size;
        if i + 1 < TOOLBAR_TOOLS.len() {
            cx += tool_gap;
        }
    }

    let sep1 = cx + SEP_W * 0.5;
    cx += SEP_W;

    items.push(HitItem {
        hit: ToolbarHit::Undo,
        x: cx,
        y: cy,
        w: tool_size,
        h: tool_size,
    });
    cx += tool_size + tool_gap;
    items.push(HitItem {
        hit: ToolbarHit::Redo,
        x: cx,
        y: cy,
        w: tool_size,
        h: tool_size,
    });
    cx += tool_size;

    let sep2 = cx + SEP_W * 0.5;
    cx += SEP_W;

    let actions: &[(ToolbarAction, f32)] = match mode {
        ToolbarMode::Overlay => &[
            (ToolbarAction::LiveToggle, BTN_LIVE_W),
            (ToolbarAction::Record, BTN_RECORD_W),
            (ToolbarAction::Pin, BTN_PIN_W),
            (ToolbarAction::Save, BTN_SAVE_W),
            (ToolbarAction::Copy, BTN_COPY_W),
            (ToolbarAction::Cancel, BTN_CANCEL_W),
        ],
        ToolbarMode::Standalone => &[
            (ToolbarAction::Pin, BTN_PIN_W),
            (ToolbarAction::Save, BTN_SAVE_W),
            (ToolbarAction::Copy, BTN_COPY_W),
            (ToolbarAction::Cancel, BTN_CANCEL_W),
        ],
        ToolbarMode::Pin => &[
            (ToolbarAction::Save, BTN_SAVE_W),
            (ToolbarAction::Copy, BTN_COPY_W),
            (ToolbarAction::Done, BTN_DONE_W),
        ],
    };

    for &(act, w) in actions {
        items.push(HitItem {
            hit: ToolbarHit::Action(act),
            x: cx,
            y: cy,
            w,
            h: tool_size,
        });
        cx += w + ACT_GAP;
    }

    [sep1, sep2]
}

fn build_attr_capsule(
    attr_origin: Option<(f32, f32)>,
    state: &ToolbarState,
    items: &mut Vec<HitItem>,
) -> AttrCapsuleLayout {
    let Some((ax, ay)) = attr_origin else {
        return AttrCapsuleLayout {
            rect: None,
            seps: Vec::new(),
            sliders: Vec::new(),
        };
    };

    let bp = AttrBlueprint::for_state(state);
    let aw = bp.width();
    let ah = ATTR_H;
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
        rect: Some((ax, ay, aw, ah)),
        seps: attr_seps,
        sliders,
    }
}
