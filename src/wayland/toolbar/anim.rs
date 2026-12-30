//! Animated floating layer and in-menu transition state machine (`140ms` cubic ease-out)
//! shared by [`super::super::overlay::CaptureOverlay`],
//! [`super::super::record_hud::RecordHud`], and [`super::super::pin::PinToolbarSurface`].

use std::time::Instant;

use tiny_skia::Pixmap;

use crate::{
    geometry::RectI,
    ime::CaretRectLogical,
    text::TextEngine,
    theme::{MENU_SLIDE_PX, ScalarAnim, SlideFadeAnim, draw_slide_fade_layer},
};

use super::{
    ATTR_DIVIDER_H, ATTR_H, DELAY_PRESETS, DeckMode, RECORD_FORMATS, RECORD_FPS_OPTIONS,
    TOOLS_ROW_H, ToolbarHit, ToolbarLayout, ToolbarMode, ToolbarState,
};

#[inline]
fn shift_rect(r: (f32, f32, f32, f32), dx: f32, dy: f32) -> (f32, f32, f32, f32) {
    (r.0 + dx, r.1 + dy, r.2, r.3)
}

#[inline]
fn shift_opt_rect(
    r: Option<(f32, f32, f32, f32)>,
    dx: f32,
    dy: f32,
) -> Option<(f32, f32, f32, f32)> {
    r.map(|rect| shift_rect(rect, dx, dy))
}

impl ToolbarLayout {
    /// Return a copy of this layout with every coordinate shifted by `(dx, dy)` logical pixels.
    ///
    /// Used only while a floating panel is mid-animation so offscreen `Pixmap` rendering stays
    /// tightly sized to the panel's bounding box (+ shadow margin).
    pub(crate) fn translated(&self, dx: f32, dy: f32) -> Self {
        let mut out = self.clone();
        if dx.abs() <= 1e-4 && dy.abs() <= 1e-4 {
            return out;
        }
        out.palette_rect = shift_opt_rect(out.palette_rect, dx, dy);
        out.main_rect = shift_rect(out.main_rect, dx, dy);
        out.attr_rect = shift_opt_rect(out.attr_rect, dx, dy);
        out.deck_rect = shift_opt_rect(out.deck_rect, dx, dy);
        out.delay_popover_rect = shift_opt_rect(out.delay_popover_rect, dx, dy);
        out.record_popover_rect = shift_opt_rect(out.record_popover_rect, dx, dy);
        out.picker_rect = shift_opt_rect(out.picker_rect, dx, dy);
        out.font_picker_rect = shift_opt_rect(out.font_picker_rect, dx, dy);
        out.main_seps = [out.main_seps[0] + dx, out.main_seps[1] + dx];
        for sx in &mut out.attr_seps {
            *sx += dx;
        }
        for sl in &mut out.sliders {
            sl.label_x += dx;
            sl.track_x += dx;
            sl.center_y += dy;
            sl.val_x += dx;
            sl.hit_x += dx;
            sl.hit_y += dy;
        }
        out.sv_rect = shift_opt_rect(out.sv_rect, dx, dy);
        out.hue_rect = shift_opt_rect(out.hue_rect, dx, dy);
        out.font_search_rect = shift_opt_rect(out.font_search_rect, dx, dy);
        out.font_list_rect = shift_opt_rect(out.font_list_rect, dx, dy);
        for item in &mut out.items {
            item.x += dx;
            item.y += dy;
        }
        out
    }
}

type CachedLayer = Option<(ToolbarLayout, ToolbarState, bool)>;

/// Animation tracks and brief close-fade layout caches for `CaptureDeck`, `AnnotationPalette`,
/// and all on-demand popovers.
#[derive(Debug, Clone)]
pub struct ToolbarAnimState {
    pub palette_anim: SlideFadeAnim,
    pub delay_popover_anim: SlideFadeAnim,
    pub record_popover_anim: SlideFadeAnim,
    pub color_picker_anim: SlideFadeAnim,
    pub font_picker_anim: SlideFadeAnim,
    /// Sliding `[Camera | Video | Scroll]` pill & right-cluster crossfade (`0.0 = Photo`, `1.0 = Record`, `2.0 = Scroll`).
    pub deck_mode_anim: ScalarAnim,
    deck_from_mode: DeckMode,
    deck_target_mode: DeckMode,
    /// Unified `AnnotationPalette` attributes row expand/collapse progress (`0.0 = 38px`, `1.0 = 73px`).
    pub palette_attr_anim: ScalarAnim,
    /// Sliding Delay preset pill index (`0.0..=5.0`) and visibility (`0.0` for custom values, `1.0` for preset).
    pub delay_preset_pos: ScalarAnim,
    pub delay_preset_alpha: ScalarAnim,
    /// Sliding Record Settings Format (`0.0..=3.0`) and FPS (`0.0..=3.0`) pill indicators.
    pub record_format_pos: ScalarAnim,
    pub record_fps_pos: ScalarAnim,
    pub record_fps_alpha: ScalarAnim,
    deck_mode_seeded: bool,
    palette_attr_seeded: bool,
    delay_preset_seeded: bool,
    record_pills_seeded: bool,
    cached_palette: CachedLayer,
    cached_attr: Option<(ToolbarLayout, ToolbarState)>,
    cached_delay: CachedLayer,
    cached_record: CachedLayer,
    cached_color: CachedLayer,
    cached_font: CachedLayer,
}

impl ToolbarAnimState {
    /// Initialize all tracks settled (`palette_anim` settled to `initially_palette_open`, all
    /// popovers settled closed, and in-menu pills seeded on first `sync`).
    pub fn new(initially_palette_open: bool, now: Instant) -> Self {
        Self {
            palette_anim: SlideFadeAnim::new(initially_palette_open, now),
            delay_popover_anim: SlideFadeAnim::new(false, now),
            record_popover_anim: SlideFadeAnim::new(false, now),
            color_picker_anim: SlideFadeAnim::new(false, now),
            font_picker_anim: SlideFadeAnim::new(false, now),
            deck_mode_anim: ScalarAnim::new(0.0, now),
            deck_from_mode: DeckMode::Photo,
            deck_target_mode: DeckMode::Photo,
            palette_attr_anim: ScalarAnim::new(0.0, now),
            delay_preset_pos: ScalarAnim::new(0.0, now),
            delay_preset_alpha: ScalarAnim::new(1.0, now),
            record_format_pos: ScalarAnim::new(0.0, now),
            record_fps_pos: ScalarAnim::new(0.0, now),
            record_fps_alpha: ScalarAnim::new(1.0, now),
            deck_mode_seeded: false,
            palette_attr_seeded: false,
            delay_preset_seeded: false,
            record_pills_seeded: false,
            cached_palette: None,
            cached_attr: None,
            cached_delay: None,
            cached_record: None,
            cached_color: None,
            cached_font: None,
        }
    }

    /// Immediately settle all animations and drop cached closing layouts (used on selection reset).
    pub fn reset(&mut self, palette_open: bool) {
        self.palette_anim.snap(palette_open);
        self.delay_popover_anim.snap(false);
        self.record_popover_anim.snap(false);
        self.color_picker_anim.snap(false);
        self.font_picker_anim.snap(false);
        self.deck_mode_anim.snap(0.0);
        self.deck_from_mode = DeckMode::Photo;
        self.deck_target_mode = DeckMode::Photo;
        self.palette_attr_anim.snap(0.0);
        self.delay_preset_pos.snap(0.0);
        self.delay_preset_alpha.snap(1.0);
        self.record_format_pos.snap(0.0);
        self.record_fps_pos.snap(0.0);
        self.record_fps_alpha.snap(1.0);
        self.deck_mode_seeded = false;
        self.palette_attr_seeded = false;
        self.delay_preset_seeded = false;
        self.record_pills_seeded = false;
        self.cached_palette = None;
        self.cached_attr = None;
        self.cached_delay = None;
        self.cached_record = None;
        self.cached_color = None;
        self.cached_font = None;
    }

    /// Current interpolated logical height (`38.0..=73.0`) of the unified `AnnotationPalette` card.
    pub fn palette_animated_height(&self, now: Instant) -> f32 {
        TOOLS_ROW_H + (ATTR_DIVIDER_H + ATTR_H) * self.palette_attr_anim.value(now).clamp(0.0, 1.0)
    }

    /// Synchronize animation target states against the current [`ToolbarState`].
    pub fn sync(
        &mut self,
        state: &ToolbarState,
        mode: ToolbarMode,
        palette_open_override: Option<bool>,
        now: Instant,
    ) {
        let was_palette_open = self.palette_anim.is_open();
        let was_delay_open = self.delay_popover_anim.is_open();
        let was_record_open = self.record_popover_anim.is_open();

        let palette_open = palette_open_override.unwrap_or_else(|| state.show_palette(mode));
        let delay_open = state.show_delay_popover(mode);
        let record_open = state.show_record_popover(mode);
        let color_open = palette_open && state.show_color_picker();
        let font_open = palette_open && state.show_font_picker();

        self.palette_anim.set_open(palette_open, now);
        self.delay_popover_anim.set_open(delay_open, now);
        self.record_popover_anim.set_open(record_open, now);
        self.color_picker_anim.set_open(color_open, now);
        self.font_picker_anim.set_open(font_open, now);

        // CaptureDeck Photo <-> Record <-> Scroll mode pill & right-cluster crossfade.
        let deck_target = state.deck_mode.index();
        if !self.deck_mode_seeded {
            self.deck_mode_anim.snap(deck_target);
            self.deck_from_mode = state.deck_mode;
            self.deck_target_mode = state.deck_mode;
            self.deck_mode_seeded = true;
        } else if state.deck_mode != self.deck_target_mode {
            self.deck_from_mode = self.deck_target_mode;
            self.deck_target_mode = state.deck_mode;
            self.deck_mode_anim.set_target(deck_target, now);
        } else if !self.deck_mode_anim.is_animating(now) {
            self.deck_from_mode = self.deck_target_mode;
        }

        // Unified AnnotationPalette attributes row expand/collapse (`38px <-> 73px`).
        let attr_target = if palette_open && state.show_attributes() {
            1.0
        } else {
            0.0
        };
        if !self.palette_attr_seeded || (!was_palette_open && palette_open) {
            self.palette_attr_anim.snap(attr_target);
            self.palette_attr_seeded = true;
        } else if palette_open {
            self.palette_attr_anim.set_target(attr_target, now);
        }

        // Delay Timer Popover preset sliding pill (`0 / 1 / 3 / 5 / 10 / 15s`).
        let preset_idx = DELAY_PRESETS
            .iter()
            .position(|&s| s == state.delay.delay_secs)
            .map(|i| i as f32);
        if !self.delay_preset_seeded || (!was_delay_open && delay_open) {
            if let Some(idx) = preset_idx {
                self.delay_preset_pos.snap(idx);
                self.delay_preset_alpha.snap(1.0);
            } else {
                self.delay_preset_alpha.snap(0.0);
            }
            self.delay_preset_seeded = true;
        } else if delay_open {
            if let Some(idx) = preset_idx {
                if self.delay_preset_alpha.value(now) <= 0.01 {
                    self.delay_preset_pos.snap(idx);
                } else {
                    self.delay_preset_pos.set_target(idx, now);
                }
                self.delay_preset_alpha.set_target(1.0, now);
            } else {
                self.delay_preset_alpha.set_target(0.0, now);
            }
        }

        // Record Settings Popover Format & FPS sliding pills.
        let fmt_idx = RECORD_FORMATS
            .iter()
            .position(|&f| f == state.record.format)
            .unwrap_or(0) as f32;
        let fps_idx = RECORD_FPS_OPTIONS
            .iter()
            .position(|&f| f == state.record.fps)
            .map(|i| i as f32);
        if !self.record_pills_seeded || (!was_record_open && record_open) {
            self.record_format_pos.snap(fmt_idx);
            if let Some(idx) = fps_idx {
                self.record_fps_pos.snap(idx);
                self.record_fps_alpha.snap(1.0);
            } else {
                self.record_fps_alpha.snap(0.0);
            }
            self.record_pills_seeded = true;
        } else if record_open {
            self.record_format_pos.set_target(fmt_idx, now);
            if let Some(idx) = fps_idx {
                if self.record_fps_alpha.value(now) <= 0.01 {
                    self.record_fps_pos.snap(idx);
                } else {
                    self.record_fps_pos.set_target(idx, now);
                }
                self.record_fps_alpha.set_target(1.0, now);
            } else {
                self.record_fps_alpha.set_target(0.0, now);
            }
        }
    }

    /// Return `true` only while at least one track is mid-transition (`0%` idle CPU once settled).
    pub fn has_active_animations(&self, now: Instant) -> bool {
        self.palette_anim.is_animating(now)
            || self.palette_attr_anim.is_animating(now)
            || self.delay_popover_anim.is_animating(now)
            || self.record_popover_anim.is_animating(now)
            || self.color_picker_anim.is_animating(now)
            || self.font_picker_anim.is_animating(now)
            || self.deck_mode_anim.is_animating(now)
            || self.delay_preset_pos.is_animating(now)
            || self.delay_preset_alpha.is_animating(now)
            || self.record_format_pos.is_animating(now)
            || self.record_fps_pos.is_animating(now)
            || self.record_fps_alpha.is_animating(now)
    }

    fn update_attr_cache(
        &mut self,
        layout: Option<&ToolbarLayout>,
        state: &ToolbarState,
        now: Instant,
    ) {
        if let Some(lay) = layout
            && lay.attr_rect.is_some()
        {
            self.cached_attr = Some((lay.clone(), state.clone()));
        } else if self.palette_attr_anim.value(now) <= 0.01 && !self.palette_anim.is_visible(now) {
            self.cached_attr = None;
        }
    }

    /// Render `CaptureDeck` (sliding mode pill + right-cluster crossfade) plus animated
    /// `AnnotationPalette` (including smooth `38px <-> 73px` attributes row expand/collapse) and
    /// popovers (including sliding segmented pills) for `CaptureOverlay`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_overlay_layers(
        &mut self,
        pixmap: &mut Pixmap,
        layout: &ToolbarLayout,
        state: &ToolbarState,
        mode: ToolbarMode,
        selection: RectI,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
        now: Instant,
    ) -> Option<CaretRectLogical> {
        self.sync(state, mode, None, now);
        self.update_attr_cache(Some(layout), state, now);

        let mode_t = self.deck_mode_anim.value(now);
        let attr_t = self.palette_attr_anim.value(now);
        let delay_pos = self.delay_preset_pos.value(now);
        let delay_alpha = self.delay_preset_alpha.value(now);
        let fmt_pos = self.record_format_pos.value(now);
        let fps_pos = self.record_fps_pos.value(now);
        let fps_alpha = self.record_fps_alpha.value(now);
        let anim_pal_h = self.palette_animated_height(now);

        // 1. CaptureDeck stays anchored with smooth internal mode pill glide + crossfade.
        let prev_mode = if self.deck_mode_anim.is_animating(now) {
            self.deck_from_mode
        } else {
            state.deck_mode
        };
        layout.draw_deck_layer_animated(pixmap, state, hovered, mode_t, prev_mode, text, scale);

        let sel_mid_y = selection.y as f32 + selection.h as f32 * 0.5;
        let deck_y = layout.deck_rect.map_or(sel_mid_y, |r| r.1);

        // 2. Unified AnnotationPalette (open/close slide+fade + smooth attr row height unfold).
        let cached_attr_ref = self.cached_attr.as_ref().map(|(l, s)| (l, s));
        draw_animated_panel(
            pixmap,
            &self.palette_anim,
            &mut self.cached_palette,
            layout
                .palette_rect
                .map(|(x, y, w, h)| ((x, y, w, h.max(anim_pal_h)), y >= sel_mid_y)),
            |l| {
                l.palette_rect
                    .map(|(x, y, w, h)| (x, y, w, h.max(anim_pal_h)))
            },
            layout,
            state,
            hovered,
            scale,
            now,
            |pm, lay, st, hov| {
                lay.draw_palette_layer_animated(pm, st, hov, attr_t, cached_attr_ref, text, scale);
            },
        );

        // 3. Compact Delay Timer & Record Settings popovers anchored to CaptureDeck.
        draw_animated_panel(
            pixmap,
            &self.delay_popover_anim,
            &mut self.cached_delay,
            layout.delay_popover_rect.map(|r| (r, r.1 >= deck_y)),
            |l| l.delay_popover_rect,
            layout,
            state,
            hovered,
            scale,
            now,
            |pm, lay, st, hov| {
                lay.draw_delay_popover_layer_animated(
                    pm,
                    st,
                    hov,
                    delay_pos,
                    delay_alpha,
                    text,
                    scale,
                );
            },
        );
        draw_animated_panel(
            pixmap,
            &self.record_popover_anim,
            &mut self.cached_record,
            layout.record_popover_rect.map(|r| (r, r.1 >= deck_y)),
            |l| l.record_popover_rect,
            layout,
            state,
            hovered,
            scale,
            now,
            |pm, lay, st, hov| {
                lay.draw_record_popover_layer_animated(
                    pm, st, hov, fmt_pos, fps_pos, fps_alpha, text, scale,
                );
            },
        );

        // 4. HSV Color Picker & Searchable Font Picker popovers anchored to AnnotationPalette.
        let pal_y = layout
            .palette_rect
            .or_else(|| {
                self.cached_palette
                    .as_ref()
                    .and_then(|(l, _, _)| l.palette_rect)
            })
            .map_or(sel_mid_y, |r| r.1);

        draw_animated_panel(
            pixmap,
            &self.color_picker_anim,
            &mut self.cached_color,
            layout.picker_rect.map(|r| (r, r.1 >= pal_y)),
            |l| l.picker_rect,
            layout,
            state,
            hovered,
            scale,
            now,
            |pm, lay, st, hov| lay.draw_color_picker_layer(pm, st, hov, text, scale),
        );

        draw_animated_font_picker(
            pixmap,
            &self.font_picker_anim,
            &mut self.cached_font,
            layout.font_picker_rect.map(|r| (r, r.1 >= pal_y)),
            Some(layout),
            state,
            hovered,
            text,
            scale,
            now,
        )
    }

    /// Render animated `ToolbarMode::Record` palette (with smooth attr row height unfold) and its
    /// color/font popovers for `RecordHud`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_record_hud_layers(
        &mut self,
        pixmap: &mut Pixmap,
        layout: Option<&ToolbarLayout>,
        state: &ToolbarState,
        record_rect: RectI,
        palette_open: bool,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
        now: Instant,
    ) -> Option<CaretRectLogical> {
        self.sync(state, ToolbarMode::Record, Some(palette_open), now);
        self.update_attr_cache(layout, state, now);

        let attr_t = self.palette_attr_anim.value(now);
        let anim_pal_h = self.palette_animated_height(now);
        let cached_attr_ref = self.cached_attr.as_ref().map(|(l, s)| (l, s));
        let rect_mid_y = record_rect.y as f32 + record_rect.h as f32 * 0.5;
        if let Some(live) = layout {
            draw_animated_panel(
                pixmap,
                &self.palette_anim,
                &mut self.cached_palette,
                live.palette_rect
                    .map(|(x, y, w, h)| ((x, y, w, h.max(anim_pal_h)), y >= rect_mid_y)),
                |l| {
                    l.palette_rect
                        .map(|(x, y, w, h)| (x, y, w, h.max(anim_pal_h)))
                },
                live,
                state,
                hovered,
                scale,
                now,
                |pm, lay, st, hov| {
                    lay.draw_palette_layer_animated(
                        pm,
                        st,
                        hov,
                        attr_t,
                        cached_attr_ref,
                        text,
                        scale,
                    );
                },
            );
            let pal_y = live.palette_rect.map_or(rect_mid_y, |r| r.1);
            draw_animated_panel(
                pixmap,
                &self.color_picker_anim,
                &mut self.cached_color,
                live.picker_rect.map(|r| (r, r.1 >= pal_y)),
                |l| l.picker_rect,
                live,
                state,
                hovered,
                scale,
                now,
                |pm, lay, st, hov| lay.draw_color_picker_layer(pm, st, hov, text, scale),
            );
            return draw_animated_font_picker(
                pixmap,
                &self.font_picker_anim,
                &mut self.cached_font,
                live.font_picker_rect.map(|r| (r, r.1 >= pal_y)),
                Some(live),
                state,
                hovered,
                text,
                scale,
                now,
            );
        }

        // Palette is closed: render any in-flight close fade-outs from cache.
        draw_closing_cached(
            pixmap,
            &self.palette_anim,
            &mut self.cached_palette,
            |l| {
                l.palette_rect
                    .map(|(x, y, w, h)| (x, y, w, h.max(anim_pal_h)))
            },
            scale,
            now,
            |pm, lay, st| {
                lay.draw_palette_layer_animated(pm, st, None, attr_t, cached_attr_ref, text, scale);
            },
        );
        draw_closing_cached(
            pixmap,
            &self.color_picker_anim,
            &mut self.cached_color,
            |l| l.picker_rect,
            scale,
            now,
            |pm, lay, st| lay.draw_color_picker_layer(pm, st, None, text, scale),
        );
        let _ = draw_animated_font_picker(
            pixmap,
            &self.font_picker_anim,
            &mut self.cached_font,
            None,
            None,
            state,
            None,
            text,
            scale,
            now,
        );
        None
    }

    /// Render `ToolbarMode::Pin` unified palette with smooth `38px <-> 73px` attributes row
    /// expand/collapse inside `PinToolbarSurface`.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_pin_layers(
        &mut self,
        pixmap: &mut Pixmap,
        layout: &ToolbarLayout,
        state: &ToolbarState,
        hovered: Option<ToolbarHit>,
        text: &mut TextEngine,
        scale: f32,
        now: Instant,
    ) -> Option<CaretRectLogical> {
        let attr_target = if state.show_attributes() { 1.0 } else { 0.0 };
        if !self.palette_attr_seeded {
            self.palette_attr_anim.snap(attr_target);
            self.palette_attr_seeded = true;
        } else {
            self.palette_attr_anim.set_target(attr_target, now);
        }
        self.update_attr_cache(Some(layout), state, now);

        let attr_t = self.palette_attr_anim.value(now);
        let cached_attr_ref = self.cached_attr.as_ref().map(|(l, s)| (l, s));
        layout.draw_palette_layer_animated(
            pixmap,
            state,
            hovered,
            attr_t,
            cached_attr_ref,
            text,
            scale,
        );
        layout.draw_color_picker_layer(pixmap, state, hovered, text, scale);
        layout.draw_font_picker_layer(pixmap, state, hovered, text, scale)
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_animated_panel(
    pixmap: &mut Pixmap,
    anim: &SlideFadeAnim,
    cache: &mut CachedLayer,
    live_bounds: Option<((f32, f32, f32, f32), bool)>,
    rect_of: impl FnOnce(&ToolbarLayout) -> Option<(f32, f32, f32, f32)>,
    live_layout: &ToolbarLayout,
    live_state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    scale: f32,
    now: Instant,
    draw_fn: impl FnOnce(&mut Pixmap, &ToolbarLayout, &ToolbarState, Option<ToolbarHit>),
) {
    if let Some((bounds, from_above)) = live_bounds {
        *cache = Some((live_layout.clone(), live_state.clone(), from_above));
        let alpha = anim.value(now);
        let offset_y = anim.slide_offset_y(now, MENU_SLIDE_PX, from_above);
        let _ = draw_slide_fade_layer(pixmap, bounds, alpha, offset_y, scale, |pm, dx, dy| {
            if dx.abs() <= 1e-4 && dy.abs() <= 1e-4 {
                draw_fn(pm, live_layout, live_state, hovered);
            } else {
                let shifted = live_layout.translated(dx, dy);
                draw_fn(pm, &shifted, live_state, hovered);
            }
        });
    } else if anim.is_visible(now) {
        if let Some((cached_layout, cached_state, from_above)) = cache.as_ref()
            && let Some(rect) = rect_of(cached_layout)
        {
            let alpha = anim.value(now);
            let offset_y = anim.slide_offset_y(now, MENU_SLIDE_PX, *from_above);
            let _ = draw_slide_fade_layer(pixmap, rect, alpha, offset_y, scale, |pm, dx, dy| {
                if dx.abs() <= 1e-4 && dy.abs() <= 1e-4 {
                    draw_fn(pm, cached_layout, cached_state, None);
                } else {
                    let shifted = cached_layout.translated(dx, dy);
                    draw_fn(pm, &shifted, cached_state, None);
                }
            });
        }
    } else {
        *cache = None;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_closing_cached(
    pixmap: &mut Pixmap,
    anim: &SlideFadeAnim,
    cache: &mut CachedLayer,
    rect_of: impl FnOnce(&ToolbarLayout) -> Option<(f32, f32, f32, f32)>,
    scale: f32,
    now: Instant,
    draw_fn: impl FnOnce(&mut Pixmap, &ToolbarLayout, &ToolbarState),
) {
    if !anim.is_visible(now) {
        *cache = None;
        return;
    }
    let Some((cached_layout, cached_state, from_above)) = cache.as_ref() else {
        return;
    };
    let Some(rect) = rect_of(cached_layout) else {
        return;
    };
    let alpha = anim.value(now);
    let offset_y = anim.slide_offset_y(now, MENU_SLIDE_PX, *from_above);
    let _ = draw_slide_fade_layer(pixmap, rect, alpha, offset_y, scale, |pm, dx, dy| {
        if dx.abs() <= 1e-4 && dy.abs() <= 1e-4 {
            draw_fn(pm, cached_layout, cached_state);
        } else {
            let shifted = cached_layout.translated(dx, dy);
            draw_fn(pm, &shifted, cached_state);
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn draw_animated_font_picker(
    pixmap: &mut Pixmap,
    anim: &SlideFadeAnim,
    cache: &mut CachedLayer,
    live_bounds: Option<((f32, f32, f32, f32), bool)>,
    live_layout: Option<&ToolbarLayout>,
    live_state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    text: &mut TextEngine,
    scale: f32,
    now: Instant,
) -> Option<CaretRectLogical> {
    if let (Some((bounds, from_above)), Some(live)) = (live_bounds, live_layout) {
        *cache = Some((live.clone(), live_state.clone(), from_above));
        let alpha = anim.value(now);
        let offset_y = anim.slide_offset_y(now, MENU_SLIDE_PX, from_above);
        let drawn = draw_slide_fade_layer(pixmap, bounds, alpha, offset_y, scale, |pm, dx, dy| {
            let mut caret = if dx.abs() <= 1e-4 && dy.abs() <= 1e-4 {
                live.draw_font_picker_layer(pm, live_state, hovered, text, scale)
            } else {
                let shifted = live.translated(dx, dy);
                shifted.draw_font_picker_layer(pm, live_state, hovered, text, scale)
            };
            if let Some(c) = caret.as_mut() {
                c.x += (-dx).round() as i32;
                c.y += (-dy + offset_y).round() as i32;
            }
            caret
        });
        return drawn.flatten();
    }

    draw_closing_cached(
        pixmap,
        anim,
        cache,
        |l| l.font_picker_rect,
        scale,
        now,
        |pm, lay, st| {
            let _ = lay.draw_font_picker_layer(pm, st, None, text, scale);
        },
    );
    None
}
