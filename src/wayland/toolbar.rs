//! Shared dual-capsule annotation toolbar (`Main` + secondary `Attributes` capsule).
//!
//! Used uniformly by [`super::overlay::CaptureOverlay`] (screen capture & standalone `scene annotate`)
//! and [`super::pin::PinToolbarSurface`] (in-place second-pass pin annotation).

use tiny_skia::{FillRule, Paint, Pixmap, Rect, Stroke, Transform};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    action::{Action, Keymap},
    annotate::{
        AnnotationStyle, AnnotationTool, LOUPE_ZOOM_PRESETS, LoupeShape, PALETTE, ShapeFill,
        StrokePreset,
    },
    geometry::RectI,
    text::TextEngine,
    theme::{self, ACCENT_LIME, IconKind, ON_ACCENT, STATUS_RED, TEXT_PRIMARY},
};

/// Toolbar action-cluster layout variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarMode {
    /// Overlay / standalone annotate: `[贴图]`, `[保存]`, `[复制 ✓]`, `[取消 ×]`.
    Overlay,
    /// Pin in-place annotation: `[保存]`, `[复制 ✓]`, `[完成]`.
    Pin,
}

/// Action button inside the right-hand cluster of the main capsule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolbarAction {
    Pin,
    Save,
    Copy,
    Cancel,
    Done,
}

/// Interactive hit-test result across both the main capsule and secondary attribute capsule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ToolbarHit {
    Tool(AnnotationTool),
    Undo,
    Redo,
    Action(ToolbarAction),
    Color(usize),
    Stroke(StrokePreset),
    ShapeFill(ShapeFill),
    LoupeShape(LoupeShape),
    LoupeZoom(f32),
}

/// Read-only snapshot of editor state driving toolbar layout and active/disabled highlights.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ToolbarState {
    pub active_tool: Option<AnnotationTool>,
    pub style: AnnotationStyle,
    pub can_undo: bool,
    pub can_redo: bool,
    pub selected_item_active: bool,
    pub selected_item_is_shape: bool,
    pub selected_item_is_loupe: bool,
}

impl ToolbarState {
    /// Show the secondary attribute capsule when any drawing tool is active or an item is selected.
    pub fn show_attributes(&self) -> bool {
        self.selected_item_active
            || matches!(
                self.active_tool,
                Some(t) if t != AnnotationTool::Select
            )
    }

    /// Show the three-state fill selector (`空心` · `半透` · `实心`) for `Rect` / `Ellipse`.
    pub fn show_shape_fill(&self) -> bool {
        !self.show_loupe_zoom()
            && (matches!(
                self.active_tool,
                Some(AnnotationTool::Rect | AnnotationTool::Ellipse)
            ) || self.selected_item_is_shape)
    }

    /// Show the loupe shape (`圆形` / `矩形`) and magnification (`1.5×` / `2.5×` / `4×`) pills.
    pub fn show_loupe_zoom(&self) -> bool {
        self.active_tool == Some(AnnotationTool::Loupe) || self.selected_item_is_loupe
    }
}

const MAIN_PAD: f32 = 6.0;
const MAIN_H: f32 = 40.0;
const TOOL_SIZE: f32 = 28.0;
const TOOL_GAP: f32 = 3.0;
const SEP_W: f32 = 9.0;
const ACT_GAP: f32 = 5.0;

const BTN_PIN_W: f32 = 58.0;
const BTN_SAVE_W: f32 = 58.0;
const BTN_COPY_W: f32 = 64.0;
const BTN_CANCEL_W: f32 = 28.0;
const BTN_DONE_W: f32 = 58.0;

const ATTR_GAP_Y: f32 = 8.0;
const ATTR_PAD_X: f32 = 8.0;
const ATTR_H: f32 = 34.0;
const SWATCH_SLOT: f32 = 22.0;
const SWATCH_GAP: f32 = 4.0;
const SWATCH_RADIUS: f32 = 7.0;
const PRESET_W: f32 = 26.0;
const PRESET_H: f32 = 22.0;
const FILL_PILL_W: f32 = 38.0;
const LOUPE_SHAPE_W: f32 = 40.0;
const ZOOM_W: f32 = 38.0;
const ZOOM_H: f32 = 22.0;

/// Ordered list of the 10 tool buttons in the main capsule.
pub const TOOLBAR_TOOLS: [(AnnotationTool, IconKind); 10] = [
    (AnnotationTool::Select, IconKind::Select),
    (AnnotationTool::Rect, IconKind::Rect),
    (AnnotationTool::Ellipse, IconKind::Ellipse),
    (AnnotationTool::Arrow, IconKind::Arrow),
    (AnnotationTool::Freehand, IconKind::Pen),
    (AnnotationTool::Highlighter, IconKind::Highlighter),
    (AnnotationTool::StepBadge, IconKind::StepBadge),
    (AnnotationTool::Mosaic, IconKind::Mosaic),
    (AnnotationTool::Loupe, IconKind::Loupe),
    (AnnotationTool::Text, IconKind::Text),
];

#[derive(Debug, Clone, Copy)]
struct HitItem {
    hit: ToolbarHit,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl HitItem {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Computed logical geometry for the main capsule and optional secondary attribute capsule.
#[derive(Debug, Clone)]
pub struct ToolbarLayout {
    pub main_rect: (f32, f32, f32, f32),
    pub attr_rect: Option<(f32, f32, f32, f32)>,
    main_seps: [f32; 2],
    attr_seps: Vec<f32>,
    items: Vec<HitItem>,
}

impl ToolbarLayout {
    /// Main capsule logical dimensions `(width, height)` for `mode`.
    pub fn main_size(mode: ToolbarMode) -> (f32, f32) {
        let tools_w = 10.0 * TOOL_SIZE + 9.0 * TOOL_GAP;
        let undo_redo_w = 2.0 * TOOL_SIZE + TOOL_GAP;
        let actions_w = match mode {
            ToolbarMode::Overlay => {
                BTN_PIN_W + BTN_SAVE_W + BTN_COPY_W + BTN_CANCEL_W + 3.0 * ACT_GAP
            }
            ToolbarMode::Pin => BTN_SAVE_W + BTN_COPY_W + BTN_DONE_W + 2.0 * ACT_GAP,
        };
        let w = MAIN_PAD * 2.0 + tools_w + SEP_W + undo_redo_w + SEP_W + actions_w;
        (w, MAIN_H)
    }

    /// Secondary attribute capsule logical dimensions `(width, height)`.
    pub fn attr_size(state: ToolbarState) -> (f32, f32) {
        let swatches_w = (PALETTE.len() as f32) * SWATCH_SLOT
            + (PALETTE.len().saturating_sub(1) as f32) * SWATCH_GAP;
        let mut w = ATTR_PAD_X * 2.0 + swatches_w;
        if state.show_loupe_zoom() {
            let shapes_w = 2.0 * LOUPE_SHAPE_W + 4.0;
            let zooms_w = (LOUPE_ZOOM_PRESETS.len() as f32) * ZOOM_W
                + (LOUPE_ZOOM_PRESETS.len().saturating_sub(1) as f32) * 4.0;
            w += SEP_W + shapes_w + SEP_W + zooms_w;
        } else {
            let presets_w = 3.0 * PRESET_W + 2.0 * 4.0;
            w += SEP_W + presets_w;
            if state.show_shape_fill() {
                let fills_w = 3.0 * FILL_PILL_W + 2.0 * 4.0;
                w += SEP_W + fills_w;
            }
        }
        (w, ATTR_H)
    }

    /// Total logical bounding size `(width, height)` needed for a standalone floating surface
    /// with `shadow_pad` logical margin on every side.
    pub fn standalone_surface_size(
        mode: ToolbarMode,
        state: ToolbarState,
        shadow_pad: u32,
    ) -> (u32, u32) {
        Self::standalone_surface_size_with_top_pad(mode, state, shadow_pad, 0)
    }

    /// Total logical bounding size `(width, height)` needed for a standalone floating surface
    /// with `shadow_pad` on all sides plus `extra_top_pad` transparent headroom for hover tooltips.
    pub fn standalone_surface_size_with_top_pad(
        mode: ToolbarMode,
        state: ToolbarState,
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
        let total_w = mw.max(aw).ceil() as u32 + shadow_pad * 2;
        let total_h = (mh + ah).ceil() as u32 + shadow_pad * 2 + extra_top_pad;
        (total_w, total_h)
    }

    /// Compute layout anchored near `selection` within monitor `(bounds_w, bounds_h)`.
    ///
    /// Places the main capsule below `selection` when space permits (else above, else inside bottom),
    /// and places the secondary attribute capsule 8px below the main capsule (or 8px above if near
    /// the bottom edge of the monitor).
    pub fn compute_for_overlay(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: ToolbarState,
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let (aw, ah) = if show_attr {
            Self::attr_size(state)
        } else {
            (0.0, 0.0)
        };
        let stack_h = if show_attr { mh + ATTR_GAP_Y + ah } else { mh };

        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let margin = 10.0_f32;

        // Right-align to selection when it fits, else clamp inside monitor bounds.
        let desired_x = (selection.right() as f32 - mw).max(selection.x as f32);
        let main_x = desired_x.clamp(margin, (bw - mw - margin).max(margin));

        let below_y = selection.bottom() as f32 + margin;
        let above_y = selection.y as f32 - margin - stack_h;

        let (main_y, attr_above) = if below_y + stack_h + margin <= bh {
            (below_y, false)
        } else if above_y >= margin {
            (above_y, false)
        } else if below_y + mh + margin <= bh {
            // Main fits below, put secondary capsule above it if needed.
            (below_y, true)
        } else {
            let inside_y = (selection.bottom() as f32 - margin - stack_h)
                .clamp(margin, (bh - stack_h - margin).max(margin));
            (inside_y, false)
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

        Self::build(main_x, main_y, attr_origin, mode, state)
    }

    /// Compute layout inside a standalone floating surface starting at `(pad, pad)`.
    pub fn compute_standalone(
        pad: f32,
        mode: ToolbarMode,
        state: ToolbarState,
        attr_above: bool,
    ) -> Self {
        Self::compute_standalone_with_top_pad(pad, pad, mode, state, attr_above)
    }

    /// Compute layout inside a standalone floating surface starting at `(pad_x, pad_top)`.
    pub fn compute_standalone_with_top_pad(
        pad_x: f32,
        pad_top: f32,
        mode: ToolbarMode,
        state: ToolbarState,
        attr_above: bool,
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let show_attr = state.show_attributes();
        let (aw, ah) = if show_attr {
            Self::attr_size(state)
        } else {
            (0.0, 0.0)
        };
        let outer_w = mw.max(aw);
        let main_x = pad_x + (outer_w - mw) * 0.5;
        let (main_y, attr_origin) = if show_attr {
            let ax = pad_x + (outer_w - aw) * 0.5;
            if attr_above {
                (pad_top + ah + ATTR_GAP_Y, Some((ax, pad_top)))
            } else {
                (pad_top, Some((ax, pad_top + mh + ATTR_GAP_Y)))
            }
        } else {
            (pad_top, None)
        };
        Self::build(main_x, main_y, attr_origin, mode, state)
    }

    fn build(
        main_x: f32,
        main_y: f32,
        attr_origin: Option<(f32, f32)>,
        mode: ToolbarMode,
        state: ToolbarState,
    ) -> Self {
        let (mw, mh) = Self::main_size(mode);
        let mut items = Vec::with_capacity(28);

        let mut cx = main_x + MAIN_PAD;
        let cy = main_y + MAIN_PAD;

        for (i, &(tool, _)) in TOOLBAR_TOOLS.iter().enumerate() {
            items.push(HitItem {
                hit: ToolbarHit::Tool(tool),
                x: cx,
                y: cy,
                w: TOOL_SIZE,
                h: TOOL_SIZE,
            });
            cx += TOOL_SIZE;
            if i + 1 < TOOLBAR_TOOLS.len() {
                cx += TOOL_GAP;
            }
        }

        let sep1 = cx + SEP_W * 0.5;
        cx += SEP_W;

        items.push(HitItem {
            hit: ToolbarHit::Undo,
            x: cx,
            y: cy,
            w: TOOL_SIZE,
            h: TOOL_SIZE,
        });
        cx += TOOL_SIZE + TOOL_GAP;
        items.push(HitItem {
            hit: ToolbarHit::Redo,
            x: cx,
            y: cy,
            w: TOOL_SIZE,
            h: TOOL_SIZE,
        });
        cx += TOOL_SIZE;

        let sep2 = cx + SEP_W * 0.5;
        cx += SEP_W;

        match mode {
            ToolbarMode::Overlay => {
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Pin),
                    x: cx,
                    y: cy,
                    w: BTN_PIN_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_PIN_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Save),
                    x: cx,
                    y: cy,
                    w: BTN_SAVE_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_SAVE_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Copy),
                    x: cx,
                    y: cy,
                    w: BTN_COPY_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_COPY_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Cancel),
                    x: cx,
                    y: cy,
                    w: BTN_CANCEL_W,
                    h: TOOL_SIZE,
                });
            }
            ToolbarMode::Pin => {
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Save),
                    x: cx,
                    y: cy,
                    w: BTN_SAVE_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_SAVE_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Copy),
                    x: cx,
                    y: cy,
                    w: BTN_COPY_W,
                    h: TOOL_SIZE,
                });
                cx += BTN_COPY_W + ACT_GAP;
                items.push(HitItem {
                    hit: ToolbarHit::Action(ToolbarAction::Done),
                    x: cx,
                    y: cy,
                    w: BTN_DONE_W,
                    h: TOOL_SIZE,
                });
            }
        }

        let mut attr_rect = None;
        let mut attr_seps = Vec::new();
        if let Some((ax, ay)) = attr_origin {
            let show_loupe = state.show_loupe_zoom();
            let show_fill = state.show_shape_fill();
            let (aw, ah) = Self::attr_size(state);
            attr_rect = Some((ax, ay, aw, ah));

            let mut acx = ax + ATTR_PAD_X;
            let swatch_y = ay + (ah - SWATCH_SLOT) * 0.5;
            for i in 0..PALETTE.len() {
                items.push(HitItem {
                    hit: ToolbarHit::Color(i),
                    x: acx,
                    y: swatch_y,
                    w: SWATCH_SLOT,
                    h: SWATCH_SLOT,
                });
                acx += SWATCH_SLOT;
                if i + 1 < PALETTE.len() {
                    acx += SWATCH_GAP;
                }
            }

            if show_loupe {
                attr_seps.push(acx + SEP_W * 0.5);
                acx += SEP_W;
                let py = ay + (ah - PRESET_H) * 0.5;
                for (i, shape) in [LoupeShape::Circle, LoupeShape::RoundedRect]
                    .into_iter()
                    .enumerate()
                {
                    items.push(HitItem {
                        hit: ToolbarHit::LoupeShape(shape),
                        x: acx,
                        y: py,
                        w: LOUPE_SHAPE_W,
                        h: PRESET_H,
                    });
                    acx += LOUPE_SHAPE_W;
                    if i == 0 {
                        acx += 4.0;
                    }
                }

                attr_seps.push(acx + SEP_W * 0.5);
                acx += SEP_W;
                let zy = ay + (ah - ZOOM_H) * 0.5;
                for (i, &zoom) in LOUPE_ZOOM_PRESETS.iter().enumerate() {
                    items.push(HitItem {
                        hit: ToolbarHit::LoupeZoom(zoom),
                        x: acx,
                        y: zy,
                        w: ZOOM_W,
                        h: ZOOM_H,
                    });
                    acx += ZOOM_W;
                    if i + 1 < LOUPE_ZOOM_PRESETS.len() {
                        acx += 4.0;
                    }
                }
            } else {
                attr_seps.push(acx + SEP_W * 0.5);
                acx += SEP_W;

                let py = ay + (ah - PRESET_H) * 0.5;
                for (i, preset) in [
                    StrokePreset::Small,
                    StrokePreset::Medium,
                    StrokePreset::Large,
                ]
                .into_iter()
                .enumerate()
                {
                    items.push(HitItem {
                        hit: ToolbarHit::Stroke(preset),
                        x: acx,
                        y: py,
                        w: PRESET_W,
                        h: PRESET_H,
                    });
                    acx += PRESET_W;
                    if i < 2 {
                        acx += 4.0;
                    }
                }

                if show_fill {
                    attr_seps.push(acx + SEP_W * 0.5);
                    acx += SEP_W;
                    for (i, fill) in [ShapeFill::Outline, ShapeFill::Translucent, ShapeFill::Solid]
                        .into_iter()
                        .enumerate()
                    {
                        items.push(HitItem {
                            hit: ToolbarHit::ShapeFill(fill),
                            x: acx,
                            y: py,
                            w: FILL_PILL_W,
                            h: PRESET_H,
                        });
                        acx += FILL_PILL_W;
                        if i < 2 {
                            acx += 4.0;
                        }
                    }
                }
            }
        }

        Self {
            main_rect: (main_x, main_y, mw, mh),
            attr_rect,
            main_seps: [sep1, sep2],
            attr_seps,
            items,
        }
    }

    /// Hit-test a surface-local logical point `(px, py)` against all interactive buttons/swatches.
    pub fn hit_test(&self, px: f64, py: f64) -> Option<ToolbarHit> {
        let px = px as f32;
        let py = py as f32;
        for item in &self.items {
            if item.contains(px, py) {
                return Some(item.hit);
            }
        }
        None
    }

    /// Return the logical bounding rectangle `(x, y, w, h)` of a specific [`ToolbarHit`] item.
    pub fn item_rect(&self, hit: ToolbarHit) -> Option<(f32, f32, f32, f32)> {
        self.items
            .iter()
            .find(|item| item.hit == hit)
            .map(|item| (item.x, item.y, item.w, item.h))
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
        let Some(anchor) = self.item_rect(hit) else {
            return;
        };
        let Some((label, shortcut)) = tooltip_for_hit(hit, mode, keymap) else {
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

    /// Return `true` when `(px, py)` lies inside either the main or secondary capsule background.
    pub fn contains_any_capsule(&self, px: f64, py: f64) -> bool {
        let px = px as f32;
        let py = py as f32;
        let in_rect =
            |(x, y, w, h): (f32, f32, f32, f32)| px >= x && px <= x + w && py >= y && py <= y + h;
        in_rect(self.main_rect) || self.attr_rect.is_some_and(in_rect)
    }

    /// Render both capsules, icons, swatches, and active/hover states onto `pixmap`.
    pub fn draw(
        &self,
        pixmap: &mut Pixmap,
        state: ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
    ) {
        let (mx, my, mw, mh) = self.main_rect;
        theme::draw_capsule(pixmap, mx, my, mw, mh, mh * 0.5, true, scale);

        let xf = Transform::from_scale(scale, scale);
        let sep_w = (1.0 / scale).max(0.8);
        let mut sep_paint = Paint::default();
        sep_paint.set_color_rgba8(255, 255, 255, 34);
        for sx in self.main_seps {
            if let Some(r) = Rect::from_xywh(sx - sep_w * 0.5, my + 9.0, sep_w, mh - 18.0) {
                pixmap.fill_rect(r, &sep_paint, xf, None);
            }
        }

        if let Some((ax, ay, aw, ah)) = self.attr_rect {
            theme::draw_capsule(pixmap, ax, ay, aw, ah, ah * 0.5, true, scale);
            for &sx in &self.attr_seps {
                if let Some(r) = Rect::from_xywh(sx - sep_w * 0.5, ay + 8.0, sep_w, ah - 16.0) {
                    pixmap.fill_rect(r, &sep_paint, xf, None);
                }
            }
        }

        let current_preset = StrokePreset::from_stroke_width(state.style.stroke_width);

        for item in &self.items {
            let is_hovered = hovered == Some(item.hit);
            match item.hit {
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
                                TEXT_PRIMARY,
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
                                TEXT_PRIMARY,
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
                                TEXT_PRIMARY,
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
                                TEXT_PRIMARY,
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
                                ON_ACCENT,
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
                                ON_ACCENT,
                                scale,
                            );
                        }
                        ToolbarAction::Cancel => {
                            let color = if is_hovered {
                                (255, 255, 255, 255)
                            } else {
                                STATUS_RED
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
                                TEXT_PRIMARY,
                                scale,
                            );
                        }
                    }
                }
                ToolbarHit::Color(idx) => {
                    if let Some(&color) = PALETTE.get(idx) {
                        let selected = state.style.color == color;
                        theme::draw_color_swatch(
                            pixmap,
                            item.x + item.w * 0.5,
                            item.y + item.h * 0.5,
                            SWATCH_RADIUS,
                            color,
                            selected,
                            is_hovered,
                            scale,
                        );
                    }
                }
                ToolbarHit::Stroke(preset) => {
                    let selected = current_preset == preset;
                    draw_compact_pill(
                        pixmap, item.x, item.y, item.w, item.h, selected, is_hovered, scale,
                    );
                    let label = match preset {
                        StrokePreset::Small => "S",
                        StrokePreset::Medium => "M",
                        StrokePreset::Large => "L",
                    };
                    let fg = if selected { ON_ACCENT } else { TEXT_PRIMARY };
                    text.draw_label_centered(
                        pixmap, label, item.x, item.y, item.w, item.h, 11.0, true, fg, scale,
                    );
                }
                ToolbarHit::ShapeFill(fill) => {
                    let selected = state.style.shape_fill == fill;
                    draw_compact_pill(
                        pixmap, item.x, item.y, item.w, item.h, selected, is_hovered, scale,
                    );
                    let label = match fill {
                        ShapeFill::Outline => "空心",
                        ShapeFill::Translucent => "半透",
                        ShapeFill::Solid => "实心",
                    };
                    let fg = if selected { ON_ACCENT } else { TEXT_PRIMARY };
                    text.draw_label_centered(
                        pixmap, label, item.x, item.y, item.w, item.h, 10.5, false, fg, scale,
                    );
                }
                ToolbarHit::LoupeShape(shape) => {
                    let selected = state.style.loupe_shape == shape;
                    draw_compact_pill(
                        pixmap, item.x, item.y, item.w, item.h, selected, is_hovered, scale,
                    );
                    let label = match shape {
                        LoupeShape::Circle => "圆形",
                        LoupeShape::RoundedRect => "矩形",
                    };
                    let fg = if selected { ON_ACCENT } else { TEXT_PRIMARY };
                    text.draw_label_centered(
                        pixmap, label, item.x, item.y, item.w, item.h, 10.5, false, fg, scale,
                    );
                }
                ToolbarHit::LoupeZoom(zoom) => {
                    let selected = (state.style.loupe_zoom - zoom).abs() < 0.15;
                    draw_compact_pill(
                        pixmap, item.x, item.y, item.w, item.h, selected, is_hovered, scale,
                    );
                    let label = if (zoom - zoom.round()).abs() < 0.05 {
                        format!("{}×", zoom.round() as u32)
                    } else {
                        format!("{zoom:.1}×")
                    };
                    let fg = if selected { ON_ACCENT } else { TEXT_PRIMARY };
                    text.draw_label_centered(
                        pixmap, &label, item.x, item.y, item.w, item.h, 10.5, true, fg, scale,
                    );
                }
            }
        }
    }
}

/// Return the appropriate Wayland cursor [`Shape`] when hovering `hit`.
pub fn cursor_shape_for_toolbar_hit(hit: ToolbarHit, can_undo: bool, can_redo: bool) -> Shape {
    match hit {
        ToolbarHit::Undo if !can_undo => Shape::Default,
        ToolbarHit::Redo if !can_redo => Shape::Default,
        _ => Shape::Pointer,
    }
}

/// Return `(Chinese description, optional live shortcut label)` for any [`ToolbarHit`].
pub fn tooltip_for_hit(
    hit: ToolbarHit,
    mode: ToolbarMode,
    keymap: &Keymap,
) -> Option<(String, Option<String>)> {
    match hit {
        ToolbarHit::Tool(tool) => {
            let (label, action) = match tool {
                AnnotationTool::Select => ("选择与移动", Action::AnnotateToolSelect),
                AnnotationTool::Rect => ("矩形框", Action::AnnotateToolRect),
                AnnotationTool::Ellipse => ("椭圆", Action::AnnotateToolEllipse),
                AnnotationTool::Arrow => ("箭头", Action::AnnotateToolArrow),
                AnnotationTool::Freehand => ("自由画笔", Action::AnnotateToolPen),
                AnnotationTool::Highlighter => ("荧光笔", Action::AnnotateToolHighlighter),
                AnnotationTool::StepBadge => ("序号气泡", Action::AnnotateToolStep),
                AnnotationTool::Mosaic => ("马赛克打码", Action::AnnotateToolMosaic),
                AnnotationTool::Loupe => ("局部放大镜（拖镜面可引出）", Action::AnnotateToolLoupe),
                AnnotationTool::Text => ("文字批注（支持中文输入法）", Action::AnnotateToolText),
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
            ToolbarAction::Pin => Some((
                "原地贴图".to_owned(),
                keymap.display_shortcut(Action::OverlayPin),
            )),
            ToolbarAction::Save => {
                let action = match mode {
                    ToolbarMode::Overlay => Action::OverlaySave,
                    ToolbarMode::Pin => Action::PinSave,
                };
                Some(("静默保存 PNG".to_owned(), keymap.display_shortcut(action)))
            }
            ToolbarAction::Copy => {
                let action = match mode {
                    ToolbarMode::Overlay => Action::OverlayCopy,
                    ToolbarMode::Pin => Action::PinCopy,
                };
                Some(("复制到剪贴板".to_owned(), keymap.display_shortcut(action)))
            }
            ToolbarAction::Cancel => Some((
                "取消".to_owned(),
                keymap.display_shortcut(Action::OverlayCancel),
            )),
            ToolbarAction::Done => Some((
                "完成批注".to_owned(),
                keymap.display_shortcut(Action::PinAnnotateToggle),
            )),
        },
        ToolbarHit::Color(idx) => {
            let name = match idx {
                0 => "红",
                1 => "琥珀",
                2 => "稀音绿",
                3 => "青",
                4 => "象牙白",
                _ => "自定义",
            };
            Some((format!("切换颜色 · {name}"), None))
        }
        ToolbarHit::Stroke(preset) => {
            let label = match preset {
                StrokePreset::Small => "细线 / 小字",
                StrokePreset::Medium => "中线 / 中字",
                StrokePreset::Large => "粗线 / 大字",
            };
            Some((label.to_owned(), None))
        }
        ToolbarHit::ShapeFill(fill) => {
            let label = match fill {
                ShapeFill::Outline => "空心描边",
                ShapeFill::Translucent => "半透明填充",
                ShapeFill::Solid => "实心填充",
            };
            Some((label.to_owned(), None))
        }
        ToolbarHit::LoupeShape(shape) => {
            let label = match shape {
                LoupeShape::Circle => "圆形放大镜",
                LoupeShape::RoundedRect => "矩形放大镜（自由宽高）",
            };
            Some((label.to_owned(), None))
        }
        ToolbarHit::LoupeZoom(zoom) => {
            let label = if (zoom - zoom.round()).abs() < 0.05 {
                format!("放大倍率 {}×", zoom.round() as u32)
            } else {
                format!("放大倍率 {zoom:.1}×")
            };
            Some((label, None))
        }
    }
}

/// Compute clamped `(x, y)` origin for a tooltip of size `(tip_w, tip_h)` anchored to `anchor`.
///
/// Prefers placing the bubble 8px above `anchor` centered horizontally; flips 8px below `anchor`
/// if top headroom is insufficient, and clamps cleanly inside `[6, bounds - tip - 6]`.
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

/// Render a SkyPath Apple Modern Dark + Scene fluorescent-lime tooltip bubble anchored to `anchor`.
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
    let r = 8.0_f32;

    // 1. Subtle drop shadow.
    for (spread, dy, alpha) in [(5.0_f32, 2.5_f32, 26u8), (2.2_f32, 1.2_f32, 46u8)] {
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
            p.set_color_rgba8(0, 0, 0, alpha);
            pixmap.fill_path(&sh, &p, FillRule::Winding, xf, None);
        }
    }

    // 2. Dark translucent tooltip capsule + crisp 1px hairline border.
    if let Some(bg) = theme::rounded_rect_path(tx, ty, tip_w, tip_h, r) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(18, 20, 24, 245);
        pixmap.fill_path(&bg, &fill, FillRule::Winding, xf, None);

        let px = 1.0 / scale.max(0.5);
        let mut border = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        border.set_color_rgba8(255, 255, 255, 46);
        let st = Stroke {
            width: px.max(0.85),
            ..Stroke::default()
        };
        pixmap.stroke_path(&bg, &border, &st, xf, None);
    }

    // 3. Ivory label text on the left.
    text.draw_label(
        pixmap,
        label,
        tx + pad_x,
        ty + (tip_h - label_font * 1.35) * 0.5,
        lw + 4.0,
        label_font,
        false,
        (244, 243, 236, 255),
        scale,
    );

    // 4. Optional soft Scene-lime monospace shortcut badge on the right.
    if let (Some(sc), Some(bw)) = (shortcut, sc_badge_w) {
        let bx = tx + pad_x + lw + gap_sc;
        let by = ty + (tip_h - sc_h) * 0.5;
        if let Some(badge) = theme::rounded_rect_path(bx, by, bw, sc_h, 4.5) {
            let mut fill = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            fill.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 36);
            pixmap.fill_path(&badge, &fill, FillRule::Winding, xf, None);

            let mut border = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            border.set_color_rgba8(ACCENT_LIME.0, ACCENT_LIME.1, ACCENT_LIME.2, 108);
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
            ACCENT_LIME,
            scale,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_compact_pill(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    selected: bool,
    hovered: bool,
    scale: f32,
) {
    let xf = Transform::from_scale(scale, scale);
    let r = h * 0.5;
    let fill = if selected {
        ACCENT_LIME
    } else if hovered {
        (255, 255, 255, 38)
    } else {
        (255, 255, 255, 16)
    };
    if let Some(path) = theme::rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color_rgba8(fill.0, fill.1, fill.2, fill.3);
        pixmap.fill_path(&path, &paint, FillRule::Winding, xf, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_and_pin_layouts_render_and_hit_test_all_controls() {
        let state = ToolbarState {
            active_tool: Some(AnnotationTool::Loupe),
            style: AnnotationStyle::default(),
            can_undo: true,
            can_redo: false,
            selected_item_active: false,
            selected_item_is_shape: false,
            selected_item_is_loupe: false,
        };
        assert!(state.show_attributes());
        assert!(state.show_loupe_zoom());
        assert!(!state.show_shape_fill());

        let layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 150, 600, 400),
            1920,
            1080,
            ToolbarMode::Overlay,
            state,
        );
        assert!(layout.attr_rect.is_some());
        assert!(
            layout
                .item_rect(ToolbarHit::LoupeShape(LoupeShape::Circle))
                .is_some()
        );
        assert!(
            layout
                .item_rect(ToolbarHit::LoupeShape(LoupeShape::RoundedRect))
                .is_some()
        );
        assert!(layout.item_rect(ToolbarHit::LoupeZoom(2.5)).is_some());

        // Hit-test every single generated item at its center.
        for item in &layout.items {
            let cx = (item.x + item.w * 0.5) as f64;
            let cy = (item.y + item.h * 0.5) as f64;
            assert_eq!(layout.hit_test(cx, cy), Some(item.hit));
            assert!(layout.contains_any_capsule(cx, cy));
        }

        // Rect / Ellipse exposes the 3 shape-fill pills alongside S/M/L and color swatches.
        let shape_state = ToolbarState {
            active_tool: Some(AnnotationTool::Rect),
            style: AnnotationStyle::default().with_shape_fill(ShapeFill::Translucent),
            can_undo: false,
            can_redo: false,
            selected_item_active: false,
            selected_item_is_shape: false,
            selected_item_is_loupe: false,
        };
        assert!(shape_state.show_shape_fill());
        let shape_layout = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 150, 600, 400),
            1920,
            1080,
            ToolbarMode::Overlay,
            shape_state,
        );
        for fill in [ShapeFill::Outline, ShapeFill::Translucent, ShapeFill::Solid] {
            let r = shape_layout
                .item_rect(ToolbarHit::ShapeFill(fill))
                .expect("shape fill pill missing");
            assert_eq!(
                shape_layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
                Some(ToolbarHit::ShapeFill(fill))
            );
        }

        // Render standalone pin toolbar onto a Pixmap at fractional scale 1.25x.
        let (sw, sh) = ToolbarLayout::standalone_surface_size(ToolbarMode::Pin, state, 16);
        let standalone = ToolbarLayout::compute_standalone(16.0, ToolbarMode::Pin, state, false);
        let mut pix = Pixmap::new((sw as f32 * 1.25) as u32, (sh as f32 * 1.25) as u32).unwrap();
        let mut text = TextEngine::new();
        standalone.draw(
            &mut pix,
            state,
            Some(ToolbarHit::LoupeShape(LoupeShape::RoundedRect)),
            &mut text,
            1.25,
        );
        assert!(pix.data().iter().any(|&b| b != 0));
    }

    #[test]
    fn secondary_capsule_hides_when_no_drawing_tool_and_no_selection() {
        let state = ToolbarState {
            active_tool: None,
            style: AnnotationStyle::default(),
            can_undo: false,
            can_redo: false,
            selected_item_active: false,
            selected_item_is_shape: false,
            selected_item_is_loupe: false,
        };
        assert!(!state.show_attributes());
        let layout = ToolbarLayout::compute_for_overlay(
            RectI::new(100, 100, 300, 200),
            1280,
            720,
            ToolbarMode::Overlay,
            state,
        );
        assert!(layout.attr_rect.is_none());
    }

    #[test]
    fn tooltip_covers_all_hits_and_clamps_within_bounds() {
        let km = Keymap::default_map();
        let all_hits = [
            ToolbarHit::Tool(AnnotationTool::Select),
            ToolbarHit::Tool(AnnotationTool::Rect),
            ToolbarHit::Tool(AnnotationTool::Ellipse),
            ToolbarHit::Tool(AnnotationTool::Arrow),
            ToolbarHit::Tool(AnnotationTool::Freehand),
            ToolbarHit::Tool(AnnotationTool::Highlighter),
            ToolbarHit::Tool(AnnotationTool::StepBadge),
            ToolbarHit::Tool(AnnotationTool::Mosaic),
            ToolbarHit::Tool(AnnotationTool::Loupe),
            ToolbarHit::Tool(AnnotationTool::Text),
            ToolbarHit::Undo,
            ToolbarHit::Redo,
            ToolbarHit::Action(ToolbarAction::Pin),
            ToolbarHit::Action(ToolbarAction::Save),
            ToolbarHit::Action(ToolbarAction::Copy),
            ToolbarHit::Action(ToolbarAction::Cancel),
            ToolbarHit::Action(ToolbarAction::Done),
            ToolbarHit::Color(0),
            ToolbarHit::Color(2),
            ToolbarHit::Color(4),
            ToolbarHit::Stroke(StrokePreset::Small),
            ToolbarHit::Stroke(StrokePreset::Medium),
            ToolbarHit::Stroke(StrokePreset::Large),
            ToolbarHit::ShapeFill(ShapeFill::Outline),
            ToolbarHit::ShapeFill(ShapeFill::Translucent),
            ToolbarHit::ShapeFill(ShapeFill::Solid),
            ToolbarHit::LoupeShape(LoupeShape::Circle),
            ToolbarHit::LoupeShape(LoupeShape::RoundedRect),
            ToolbarHit::LoupeZoom(1.5),
            ToolbarHit::LoupeZoom(2.5),
            ToolbarHit::LoupeZoom(4.0),
        ];

        for hit in all_hits {
            let (label, _) = tooltip_for_hit(hit, ToolbarMode::Overlay, &km)
                .expect("every toolbar hit must have a tooltip");
            assert!(!label.is_empty());
        }
        // Shortcut dynamically reflects Keymap for both Overlay and Pin modes.
        assert_eq!(
            tooltip_for_hit(
                ToolbarHit::Tool(AnnotationTool::Loupe),
                ToolbarMode::Overlay,
                &km
            )
            .unwrap()
            .1
            .as_deref(),
            Some("8")
        );
        assert_eq!(
            tooltip_for_hit(
                ToolbarHit::Action(ToolbarAction::Done),
                ToolbarMode::Pin,
                &km
            )
            .unwrap()
            .1
            .as_deref(),
            Some("E")
        );

        // Placement prefers above anchor when headroom exists.
        let (x_above, y_above) =
            place_tooltip_rect((200.0, 120.0, 28.0, 28.0), 120.0, 26.0, 800.0, 600.0);
        assert!(y_above < 120.0);
        assert!(x_above >= 6.0 && x_above + 120.0 <= 794.0);

        // Near top edge flips below anchor cleanly.
        let (_, y_below) = place_tooltip_rect((200.0, 10.0, 28.0, 28.0), 120.0, 26.0, 800.0, 600.0);
        assert!(y_below >= 38.0);

        // Near left & right edges clamps horizontally without overflow.
        let (x_left, _) = place_tooltip_rect((2.0, 120.0, 20.0, 28.0), 140.0, 26.0, 400.0, 300.0);
        assert_eq!(x_left, 6.0);
        let (x_right, _) =
            place_tooltip_rect((380.0, 120.0, 20.0, 28.0), 140.0, 26.0, 400.0, 300.0);
        assert_eq!(x_right, 400.0 - 140.0 - 6.0);

        // Disabled undo/redo use Default cursor; active controls use Pointer.
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::Undo, false, true),
            Shape::Default
        );
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::Undo, true, false),
            Shape::Pointer
        );
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::Redo, true, false),
            Shape::Default
        );
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::Redo, false, true),
            Shape::Pointer
        );
        assert_eq!(
            cursor_shape_for_toolbar_hit(ToolbarHit::Color(2), false, false),
            Shape::Pointer
        );

        // Smoke-render a tooltip bubble onto a pixmap.
        let mut pix = Pixmap::new(320, 120).unwrap();
        let mut text = TextEngine::new();
        draw_tooltip(
            &mut pix,
            (100.0, 60.0, 28.0, 28.0),
            320.0,
            120.0,
            "局部放大镜（拖镜面可引出）",
            Some("8"),
            &mut text,
            1.0,
        );
        assert!(pix.data().iter().any(|&b| b != 0));
    }
}
