//! Decoupled `CaptureDeck` + unified single-card `AnnotationPalette` geometry layout,
//! non-overlapping overlay anchoring, drag clamping, and standalone floating surface sizing.

use crate::geometry::RectI;

use super::{
    ACT_GAP, ATTR_DIVIDER_H, ATTR_H, BTN_CANCEL_W, BTN_CLEAR_W, BTN_COPY_W, BTN_DONE_W, BTN_PIN_W,
    BTN_SAVE_W, FULL_PALETTE_H, GRIP_GAP, GRIP_W, MAIN_PAD, POPOVER_GAP_Y, SEP_W, TOOLS_ROW_H,
    ToolbarLayout, ToolbarMode, ToolbarState,
    attributes::{self, AttrBlueprint},
    build_tools_row_items,
    color_picker::{self, PICKER_H, PICKER_W},
    deck::{self, CAPTURE_DECK_W},
    deck_popovers,
    font_picker::{self, FONT_PICKER_H, FONT_PICKER_W},
    toolbar_tools_for_mode,
};

const EDGE_MARGIN: f32 = 10.0;
const PANEL_GAP: f32 = 8.0;

struct LayoutSpec {
    deck_origin: Option<(f32, f32)>,
    selection_size: Option<(u32, u32)>,
    delay_popover_origin: Option<(f32, f32)>,
    record_popover_origin: Option<(f32, f32)>,
    palette_rect: Option<(f32, f32, f32, f32)>,
    tools_row_rect: Option<(f32, f32, f32, f32)>,
    attr_row_rect: Option<(f32, f32, f32, f32)>,
    picker_origin: Option<(f32, f32)>,
    font_picker_origin: Option<(f32, f32)>,
}

impl ToolbarLayout {
    /// Width of the top tools row inside `AnnotationPalette` for `mode`.
    pub fn tools_row_size(mode: ToolbarMode) -> (f32, f32) {
        let count = toolbar_tools_for_mode(mode).len() as f32;
        let tools_w = count * super::TOOL_SIZE + (count - 1.0).max(0.0) * super::TOOL_GAP;
        let undo_redo_w = 2.0 * super::TOOL_SIZE + super::TOOL_GAP;
        let grip_w = if mode == ToolbarMode::Record {
            0.0
        } else {
            GRIP_W + GRIP_GAP
        };
        let actions_w = match mode {
            ToolbarMode::Overlay | ToolbarMode::Record => BTN_CLEAR_W,
            ToolbarMode::Standalone => {
                BTN_PIN_W + BTN_SAVE_W + BTN_COPY_W + BTN_CANCEL_W + 3.0 * ACT_GAP
            }
            ToolbarMode::Pin => BTN_SAVE_W + BTN_COPY_W + BTN_DONE_W + 2.0 * ACT_GAP,
        };
        let w = MAIN_PAD * 2.0 + grip_w + tools_w + SEP_W + undo_redo_w + SEP_W + actions_w;
        (w, TOOLS_ROW_H)
    }

    /// Logical dimensions `(width, height)` of the top tools row (compat alias).
    pub fn main_size(mode: ToolbarMode) -> (f32, f32) {
        Self::tools_row_size(mode)
    }

    /// Logical content dimensions `(width, height)` of the attached attributes row.
    pub fn attr_size(state: &ToolbarState) -> (f32, f32) {
        Self::attr_size_for_mode(ToolbarMode::Overlay, state)
    }

    /// Logical content dimensions `(width, height)` of the attached attributes row for `mode`.
    pub fn attr_size_for_mode(mode: ToolbarMode, state: &ToolbarState) -> (f32, f32) {
        let bp = AttrBlueprint::for_state(state, mode != ToolbarMode::Record);
        (bp.width(), ATTR_H)
    }

    /// Unified single-card `AnnotationPalette` dimensions `(width, height)` for `mode` and `state`.
    pub fn palette_size(mode: ToolbarMode, state: &ToolbarState) -> (f32, f32) {
        let (tw, th) = Self::tools_row_size(mode);
        if state.show_attributes() {
            let (aw, ah) = Self::attr_size_for_mode(mode, state);
            (tw.max(aw), th + ATTR_DIVIDER_H + ah)
        } else {
            (tw, th)
        }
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
        let (pw, ph) = Self::palette_size(mode, state);
        let (pop_w, pop_h) = if state.show_color_picker() {
            (PICKER_W, POPOVER_GAP_Y + PICKER_H)
        } else if state.show_font_picker() {
            (FONT_PICKER_W, POPOVER_GAP_Y + FONT_PICKER_H)
        } else {
            (0.0, 0.0)
        };
        let total_w = pw.max(pop_w).ceil() as u32 + shadow_pad * 2;
        let total_h = (ph + pop_h).ceil() as u32 + shadow_pad * 2 + extra_top_pad;
        (total_w, total_h)
    }

    /// Compute default `(x, y)` anchor for `CaptureDeck` relative to `selection` inside
    /// `(bounds_w, bounds_h)`.
    fn default_deck_anchor(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        state: &ToolbarState,
    ) -> (f32, f32) {
        let (dw, dh) = state.deck_mode.deck_size();
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;

        // Horizontally centered on selection using constant 324px width -> zero horizontal shift.
        let desired_x = selection.x as f32 + (selection.w as f32 - dw) * 0.5;
        let base_x = desired_x.clamp(EDGE_MARGIN, (bw - dw - EDGE_MARGIN).max(EDGE_MARGIN));

        let below_y = selection.bottom() as f32 + EDGE_MARGIN;
        let above_y = selection.y as f32 - EDGE_MARGIN - dh;
        let base_y = if below_y + dh + EDGE_MARGIN <= bh {
            below_y
        } else if above_y >= EDGE_MARGIN {
            above_y
        } else {
            (selection.bottom() as f32 - EDGE_MARGIN - dh)
                .clamp(EDGE_MARGIN, (bh - dh - EDGE_MARGIN).max(EDGE_MARGIN))
        };
        (base_x, base_y)
    }

    /// Clamp a user drag `offset` for `CaptureDeck` strictly within monitor bounds.
    pub fn clamp_deck_offset(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> (f32, f32) {
        let (dw, dh) = state.deck_mode.deck_size();
        let (base_x, base_y) = Self::default_deck_anchor(selection, bounds_w, bounds_h, state);
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let clamped_x =
            (base_x + offset.0).clamp(EDGE_MARGIN, (bw - dw - EDGE_MARGIN).max(EDGE_MARGIN));
        let clamped_y =
            (base_y + offset.1).clamp(EDGE_MARGIN, (bh - dh - EDGE_MARGIN).max(EDGE_MARGIN));
        (clamped_x - base_x, clamped_y - base_y)
    }

    /// Compute default `(x, y)` anchor for `AnnotationPalette` in `Overlay` or `Standalone` mode,
    /// avoiding overlap with `deck_rect` whenever `deck_rect` is present.
    /// Compute default `(x, y)` anchor for `AnnotationPalette` relative to `selection` and
    /// optional `deck_rect`.
    ///
    /// When `avoid_inside_selection` is `true` (`ToolbarMode::Record`), we keep the palette
    /// outside `selection` whenever space exists below the deck so the palette does not get
    /// captured inside the recorded video region. For screenshot `Overlay` (and any fullscreen
    /// selection where the deck is already inside), we keep Spectacle-style opposite-edge
    /// separation: palette anchored at top, deck anchored at bottom.
    fn default_palette_anchor(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        pw: f32,
        ph: f32,
        deck_rect: Option<(f32, f32, f32, f32)>,
        avoid_inside_selection: bool,
    ) -> (f32, f32) {
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let max_x = (bw - pw - EDGE_MARGIN).max(EDGE_MARGIN);
        let max_y = (bh - ph - EDGE_MARGIN).max(EDGE_MARGIN);

        let base_x =
            (selection.x as f32 + (selection.w as f32 - pw) * 0.5).clamp(EDGE_MARGIN, max_x);

        let fits_y = |y: f32| y >= EDGE_MARGIN && y + ph + EDGE_MARGIN <= bh;
        let overlaps_deck = |x: f32, y: f32| {
            deck_rect.is_some_and(|(dx, dy, dw, dh)| {
                x < dx + dw + PANEL_GAP
                    && x + pw + PANEL_GAP > dx
                    && y < dy + dh + PANEL_GAP
                    && y + ph + PANEL_GAP > dy
            })
        };

        let below_sel = selection.bottom() as f32 + EDGE_MARGIN;
        let above_sel = selection.y as f32 - EDGE_MARGIN - ph;
        let inside_top = (selection.y as f32 + EDGE_MARGIN).max(EDGE_MARGIN);
        let inside_bottom = (selection.bottom() as f32 - EDGE_MARGIN - ph).min(max_y);

        let base_y = if let Some((_, dy, _, dh)) = deck_rect {
            let deck_below_sel = dy >= selection.bottom() as f32 - 1.0;
            let deck_above_sel = dy + dh <= selection.y as f32 + 1.0;
            let below_deck = dy + dh + PANEL_GAP;
            let above_deck = dy - PANEL_GAP - ph;

            let candidates = if deck_below_sel {
                if avoid_inside_selection {
                    [above_sel, below_deck, inside_top, above_deck]
                } else {
                    [above_sel, inside_top, below_deck, above_deck]
                }
            } else if deck_above_sel {
                if avoid_inside_selection {
                    [below_sel, above_deck, inside_bottom, below_deck]
                } else {
                    [below_sel, inside_bottom, above_deck, below_deck]
                }
            } else {
                // Deck sits inside a large/fullscreen selection: keep palette anchored at the
                // opposite top/bottom edge instead of stacking right on top of the deck.
                let deck_in_upper_half =
                    dy + dh * 0.5 < selection.y as f32 + selection.h as f32 * 0.5;
                if deck_in_upper_half {
                    [below_sel, inside_bottom, below_deck, above_deck]
                } else {
                    [above_sel, inside_top, above_deck, below_deck]
                }
            };

            candidates
                .into_iter()
                .find(|&y| fits_y(y) && !overlaps_deck(base_x, y))
                .or_else(|| candidates.into_iter().find(|&y| fits_y(y)))
                .unwrap_or_else(|| (selection.y as f32 + EDGE_MARGIN).clamp(EDGE_MARGIN, max_y))
        } else if fits_y(below_sel) {
            below_sel
        } else if fits_y(above_sel) {
            above_sel
        } else {
            (selection.bottom() as f32 - EDGE_MARGIN - ph).clamp(EDGE_MARGIN, max_y)
        };

        (base_x, base_y)
    }

    /// Compute layout anchored near `selection` within monitor `(bounds_w, bounds_h)` at default offsets.
    pub fn compute_for_overlay(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
    ) -> Self {
        Self::compute_for_overlay_with_offsets(
            selection,
            bounds_w,
            bounds_h,
            mode,
            state,
            (0.0, 0.0),
            (0.0, 0.0),
        )
    }

    /// Compute layout anchored near `selection` with palette drag `offset` and default deck offset.
    pub fn compute_for_overlay_with_offset(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> Self {
        Self::compute_for_overlay_with_offsets(
            selection,
            bounds_w,
            bounds_h,
            mode,
            state,
            offset,
            (0.0, 0.0),
        )
    }

    /// Clamp a user drag `offset` for `AnnotationPalette` so the unified card stays strictly
    /// within monitor bounds.
    pub fn clamp_overlay_offset(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> (f32, f32) {
        Self::clamp_palette_offset(
            selection,
            bounds_w,
            bounds_h,
            mode,
            state,
            offset,
            (0.0, 0.0),
        )
    }

    /// Clamp a user drag `offset` for `AnnotationPalette` given the current `deck_offset`.
    pub fn clamp_palette_offset(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
        palette_offset: (f32, f32),
        deck_offset: (f32, f32),
    ) -> (f32, f32) {
        let (pw, ph) = Self::palette_size(mode, state);
        let anchor_h = FULL_PALETTE_H.max(ph);
        let deck_rect = (mode == ToolbarMode::Overlay).then(|| {
            let (base_dx, base_dy) =
                Self::default_deck_anchor(selection, bounds_w, bounds_h, state);
            let clamped =
                Self::clamp_deck_offset(selection, bounds_w, bounds_h, state, deck_offset);
            let (dw, dh) = state.deck_mode.deck_size();
            (base_dx + clamped.0, base_dy + clamped.1, dw, dh)
        });
        let (base_x, base_y) = Self::default_palette_anchor(
            selection,
            bounds_w,
            bounds_h,
            pw,
            anchor_h,
            deck_rect,
            mode == ToolbarMode::Record,
        );
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let clamped_x = (base_x + palette_offset.0)
            .clamp(EDGE_MARGIN, (bw - pw - EDGE_MARGIN).max(EDGE_MARGIN));
        let clamped_y = (base_y + palette_offset.1)
            .clamp(EDGE_MARGIN, (bh - ph - EDGE_MARGIN).max(EDGE_MARGIN));
        (clamped_x - base_x, clamped_y - base_y)
    }

    /// Compute full overlay layout with independent `palette_offset` and `deck_offset`.
    pub fn compute_for_overlay_with_offsets(
        selection: RectI,
        bounds_w: u32,
        bounds_h: u32,
        mode: ToolbarMode,
        state: &ToolbarState,
        palette_offset: (f32, f32),
        deck_offset: (f32, f32),
    ) -> Self {
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;

        // 1. Place decoupled CaptureDeck in Overlay mode.
        let deck_rect = (mode == ToolbarMode::Overlay).then(|| {
            let (base_dx, base_dy) =
                Self::default_deck_anchor(selection, bounds_w, bounds_h, state);
            let clamped =
                Self::clamp_deck_offset(selection, bounds_w, bounds_h, state, deck_offset);
            let (dw, dh) = state.deck_mode.deck_size();
            (
                (base_dx + clamped.0).clamp(
                    EDGE_MARGIN,
                    (bw - CAPTURE_DECK_W - EDGE_MARGIN).max(EDGE_MARGIN),
                ),
                (base_dy + clamped.1).clamp(EDGE_MARGIN, (bh - dh - EDGE_MARGIN).max(EDGE_MARGIN)),
                dw,
                dh,
            )
        });

        // 2. Place unified single-card AnnotationPalette when visible.
        let show_palette = state.show_palette(mode);
        let (palette_rect, tools_row_rect, attr_row_rect, picker_origin, font_picker_origin) =
            if show_palette {
                let (pw, ph) = Self::palette_size(mode, state);
                let anchor_h = FULL_PALETTE_H.max(ph);
                let (base_px, base_py) = Self::default_palette_anchor(
                    selection,
                    bounds_w,
                    bounds_h,
                    pw,
                    anchor_h,
                    deck_rect,
                    mode == ToolbarMode::Record,
                );
                let px = (base_px + palette_offset.0)
                    .clamp(EDGE_MARGIN, (bw - pw - EDGE_MARGIN).max(EDGE_MARGIN));
                let py = (base_py + palette_offset.1)
                    .clamp(EDGE_MARGIN, (bh - ph - EDGE_MARGIN).max(EDGE_MARGIN));

                let (tools_r, attr_r, picker_o, font_o) = Self::place_palette_subregions(
                    (px, py, pw, ph),
                    bw,
                    bh,
                    mode,
                    state,
                    deck_rect,
                );
                (
                    Some((px, py, pw, ph)),
                    Some(tools_r),
                    attr_r,
                    picker_o,
                    font_o,
                )
            } else {
                (None, None, None, None, None)
            };

        let deck_popovers = deck_popovers::compute_deck_popover_origins(
            deck_rect,
            palette_rect,
            bw,
            bh,
            mode,
            state,
        );

        Self::build(
            LayoutSpec {
                deck_origin: deck_rect.map(|(x, y, _, _)| (x, y)),
                selection_size: (!selection.is_empty()).then_some((selection.w, selection.h)),
                delay_popover_origin: deck_popovers.delay,
                record_popover_origin: deck_popovers.record,
                palette_rect,
                tools_row_rect,
                attr_row_rect,
                picker_origin,
                font_picker_origin,
            },
            mode,
            state,
        )
    }

    /// Compute default `(x, y)` anchor for `ToolbarMode::Record` palette relative to `capsule_rect`.
    fn default_record_hud_anchor(
        capsule_rect: (f32, f32, f32, f32),
        bounds_w: u32,
        bounds_h: u32,
        pw: f32,
        ph: f32,
    ) -> (f32, f32) {
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let gap = 10.0_f32;
        let (cx, cy, cw, ch) = capsule_rect;

        let base_x =
            (cx + (cw - pw) * 0.5).clamp(EDGE_MARGIN, (bw - pw - EDGE_MARGIN).max(EDGE_MARGIN));
        let below_y = cy + ch + gap;
        let above_y = cy - gap - ph;

        let base_y = if below_y + ph + EDGE_MARGIN <= bh {
            below_y
        } else if above_y >= EDGE_MARGIN {
            above_y
        } else {
            (bh - ph - EDGE_MARGIN).max(EDGE_MARGIN)
        };
        (base_x, base_y)
    }

    /// Clamp a user drag `offset` for the recording HUD annotation palette within monitor bounds.
    pub fn clamp_record_hud_offset(
        capsule_rect: (f32, f32, f32, f32),
        bounds_w: u32,
        bounds_h: u32,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> (f32, f32) {
        let (pw, ph) = Self::palette_size(ToolbarMode::Record, state);
        let anchor_h = FULL_PALETTE_H.max(ph);
        let (base_x, base_y) =
            Self::default_record_hud_anchor(capsule_rect, bounds_w, bounds_h, pw, anchor_h);
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let clamped_x =
            (base_x + offset.0).clamp(EDGE_MARGIN, (bw - pw - EDGE_MARGIN).max(EDGE_MARGIN));
        let clamped_y =
            (base_y + offset.1).clamp(EDGE_MARGIN, (bh - ph - EDGE_MARGIN).max(EDGE_MARGIN));
        (clamped_x - base_x, clamped_y - base_y)
    }

    /// Compute [`ToolbarMode::Record`] unified palette layout anchored directly to `capsule_rect`.
    pub fn compute_for_record_hud(
        capsule_rect: (f32, f32, f32, f32),
        bounds_w: u32,
        bounds_h: u32,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> Self {
        Self::compute_record_hud_inner(None, capsule_rect, bounds_w, bounds_h, state, offset)
    }

    /// Compute [`ToolbarMode::Record`] unified palette layout using Spectacle-style opposite-side
    /// placement relative to `record_rect` and `capsule_rect` (above `record_rect` when HUD sits
    /// below it, falling below HUD with an `8px` gap when `record_rect` is near the top edge).
    pub fn compute_for_record_hud_with_rect(
        record_rect: RectI,
        capsule_rect: (f32, f32, f32, f32),
        bounds_w: u32,
        bounds_h: u32,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> Self {
        Self::compute_record_hud_inner(
            Some(record_rect),
            capsule_rect,
            bounds_w,
            bounds_h,
            state,
            offset,
        )
    }

    fn compute_record_hud_inner(
        record_rect: Option<RectI>,
        capsule_rect: (f32, f32, f32, f32),
        bounds_w: u32,
        bounds_h: u32,
        state: &ToolbarState,
        offset: (f32, f32),
    ) -> Self {
        let bw = bounds_w as f32;
        let bh = bounds_h as f32;
        let (pw, ph) = Self::palette_size(ToolbarMode::Record, state);
        let anchor_h = FULL_PALETTE_H.max(ph);
        let (base_x, base_y) = match record_rect {
            Some(rect) => Self::default_palette_anchor(
                rect,
                bounds_w,
                bounds_h,
                pw,
                anchor_h,
                Some(capsule_rect),
                true,
            ),
            None => Self::default_record_hud_anchor(capsule_rect, bounds_w, bounds_h, pw, anchor_h),
        };
        let px = (base_x + offset.0).clamp(EDGE_MARGIN, (bw - pw - EDGE_MARGIN).max(EDGE_MARGIN));
        let py = (base_y + offset.1).clamp(EDGE_MARGIN, (bh - ph - EDGE_MARGIN).max(EDGE_MARGIN));

        let (tools_r, attr_r, picker_o, font_o) = Self::place_palette_subregions(
            (px, py, pw, ph),
            bw,
            bh,
            ToolbarMode::Record,
            state,
            Some(capsule_rect),
        );

        Self::build(
            LayoutSpec {
                deck_origin: None,
                selection_size: None,
                delay_popover_origin: None,
                record_popover_origin: None,
                palette_rect: Some((px, py, pw, ph)),
                tools_row_rect: Some(tools_r),
                attr_row_rect: attr_r,
                picker_origin: picker_o,
                font_picker_origin: font_o,
            },
            ToolbarMode::Record,
            state,
        )
    }

    /// Place tools row, attached attributes row, and auto-flipping HSV/font popovers inside/around
    /// the unified palette card `palette`.
    #[allow(clippy::type_complexity)]
    fn place_palette_subregions(
        palette: (f32, f32, f32, f32),
        bw: f32,
        bh: f32,
        mode: ToolbarMode,
        state: &ToolbarState,
        avoid_rect: Option<(f32, f32, f32, f32)>,
    ) -> (
        (f32, f32, f32, f32),
        Option<(f32, f32, f32, f32)>,
        Option<(f32, f32)>,
        Option<(f32, f32)>,
    ) {
        let (px, py, pw, ph) = palette;
        let tools_r = (px, py, pw, TOOLS_ROW_H);
        let show_attr = state.show_attributes();
        let attr_r = show_attr.then_some((px, py + TOOLS_ROW_H + ATTR_DIVIDER_H, pw, ATTR_H));

        let bp = AttrBlueprint::for_state(state, mode != ToolbarMode::Record);
        let attr_content_x = px + ((pw - bp.width()) * 0.5).max(0.0);

        let place_popover = |anchor_x: f32, pop_w: f32, pop_h: f32| {
            let ox = anchor_x.clamp(EDGE_MARGIN, (bw - pop_w - EDGE_MARGIN).max(EDGE_MARGIN));
            let below_y = py + ph + POPOVER_GAP_Y;
            let above_y = py - POPOVER_GAP_Y - pop_h;
            let hits_avoid = |y: f32| {
                avoid_rect.is_some_and(|(ax, ay, aw, ah)| {
                    ox < ax + aw + 4.0
                        && ox + pop_w + 4.0 > ax
                        && y < ay + ah + 4.0
                        && y + pop_h + 4.0 > ay
                })
            };
            let below_fits = below_y + pop_h + EDGE_MARGIN <= bh;
            let above_fits = above_y >= EDGE_MARGIN;
            let oy = if below_fits && !hits_avoid(below_y) {
                below_y
            } else if above_fits && !hits_avoid(above_y) {
                above_y
            } else if below_fits {
                below_y
            } else if above_fits {
                above_y
            } else {
                (bh - pop_h - EDGE_MARGIN).max(EDGE_MARGIN)
            };
            (ox, oy)
        };

        let picker_o = (show_attr && state.show_color_picker())
            .then(|| place_popover(attr_content_x, PICKER_W, PICKER_H));
        let font_o = (show_attr && state.show_font_picker()).then(|| {
            let anchor_x = attr_content_x + bp.font_btn_offset_x().unwrap_or(0.0);
            place_popover(anchor_x, FONT_PICKER_W, FONT_PICKER_H)
        });

        (tools_r, attr_r, picker_o, font_o)
    }

    /// Compute layout inside a standalone floating surface starting at `(pad, pad)`.
    pub fn compute_standalone(
        pad: f32,
        mode: ToolbarMode,
        state: &ToolbarState,
        pop_above: bool,
    ) -> Self {
        Self::compute_standalone_with_top_pad(pad, pad, mode, state, pop_above)
    }

    /// Compute layout inside a standalone floating surface starting at `(pad_x, pad_top)`.
    pub fn compute_standalone_with_top_pad(
        pad_x: f32,
        pad_top: f32,
        mode: ToolbarMode,
        state: &ToolbarState,
        pop_above: bool,
    ) -> Self {
        let (pw, ph) = Self::palette_size(mode, state);
        let show_attr = state.show_attributes();
        let show_color = state.show_color_picker();
        let show_font = state.show_font_picker();
        let bp = AttrBlueprint::for_state(state, mode != ToolbarMode::Record);

        let pop_w = if show_color {
            PICKER_W
        } else if show_font {
            FONT_PICKER_W
        } else {
            0.0
        };
        let outer_w = pw.max(pop_w);
        let pal_x = pad_x + (outer_w - pw) * 0.5;
        let attr_content_x = pal_x + ((pw - bp.width()) * 0.5).max(0.0);
        let color_x = attr_content_x.clamp(pad_x, (pad_x + outer_w - PICKER_W).max(pad_x));
        let font_x = (attr_content_x + bp.font_btn_offset_x().unwrap_or(0.0))
            .clamp(pad_x, (pad_x + outer_w - FONT_PICKER_W).max(pad_x));

        let (pal_y, picker_origin, font_picker_origin) = if pop_above {
            if show_color {
                (
                    pad_top + PICKER_H + POPOVER_GAP_Y,
                    Some((color_x, pad_top)),
                    None,
                )
            } else if show_font {
                (
                    pad_top + FONT_PICKER_H + POPOVER_GAP_Y,
                    None,
                    Some((font_x, pad_top)),
                )
            } else {
                (pad_top, None, None)
            }
        } else {
            let pop_y = pad_top + ph + POPOVER_GAP_Y;
            let picker = show_color.then_some((color_x, pop_y));
            let font = show_font.then_some((font_x, pop_y));
            (pad_top, picker, font)
        };

        let tools_r = (pal_x, pal_y, pw, TOOLS_ROW_H);
        let attr_r = show_attr.then_some((pal_x, pal_y + TOOLS_ROW_H + ATTR_DIVIDER_H, pw, ATTR_H));

        Self::build(
            LayoutSpec {
                deck_origin: None,
                selection_size: None,
                delay_popover_origin: None,
                record_popover_origin: None,
                palette_rect: Some((pal_x, pal_y, pw, ph)),
                tools_row_rect: Some(tools_r),
                attr_row_rect: attr_r,
                picker_origin,
                font_picker_origin,
            },
            mode,
            state,
        )
    }

    fn build(spec: LayoutSpec, mode: ToolbarMode, state: &ToolbarState) -> Self {
        let mut items = Vec::with_capacity(56);

        let deck_data = deck::build_layout(spec.deck_origin, state, &mut items);
        let main_seps = if let Some(tools_r) = spec.tools_row_rect {
            build_tools_row_items(tools_r, mode, &mut items)
        } else {
            [0.0, 0.0]
        };
        let attr = attributes::build_attr_capsule(spec.attr_row_rect, mode, state, &mut items);
        let picker = color_picker::build_layout(spec.picker_origin, &mut items);
        let font_picker = font_picker::build_layout(spec.font_picker_origin, state, &mut items);
        let delay_popover_rect =
            deck_popovers::build_delay_popover_layout(spec.delay_popover_origin, &mut items);
        let record_popover_rect =
            deck_popovers::build_record_popover_layout(spec.record_popover_origin, &mut items);

        let main_rect = spec
            .tools_row_rect
            .or(deck_data.rect)
            .unwrap_or((0.0, 0.0, 0.0, 0.0));

        Self {
            palette_rect: spec.palette_rect,
            main_rect,
            attr_rect: attr.rect,
            deck_rect: deck_data.rect,
            delay_popover_rect,
            record_popover_rect,
            picker_rect: picker.panel_rect,
            font_picker_rect: font_picker.panel_rect,
            mode,
            live_mode: state.live_mode,
            deck_mode: state.deck_mode,
            has_annotations: state.has_annotations,
            record_audio_supported: state.record.format.supports_audio(),
            delay_secs: state.delay.delay_secs,
            selection_size: spec.selection_size,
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
