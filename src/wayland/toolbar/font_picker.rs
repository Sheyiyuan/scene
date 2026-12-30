//! Searchable system font picker popover layout, selector pill, and IME-aware rendering.

use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::{
    ime::CaretRectLogical,
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, PANEL_RADIUS, rgba_tuple},
};

use super::{FONT_VISIBLE_ROWS, HitItem, ToolbarHit, ToolbarState};

pub(super) const FONT_PICKER_W: f32 = 244.0;
pub(super) const FONT_PICKER_H: f32 = 260.0;
const FONT_PICKER_PAD: f32 = 10.0;
const FONT_SEARCH_H: f32 = 28.0;
const FONT_LIST_TOP_OFF: f32 = 48.0;
const FONT_ROW_H: f32 = 28.0;

pub(super) struct FontPickerLayout {
    pub panel_rect: Option<(f32, f32, f32, f32)>,
    pub search_rect: Option<(f32, f32, f32, f32)>,
    pub list_rect: Option<(f32, f32, f32, f32)>,
}

pub(super) fn build_layout(
    font_picker_origin: Option<(f32, f32)>,
    state: &ToolbarState,
    items: &mut Vec<HitItem>,
) -> FontPickerLayout {
    let Some((fx, fy)) = font_picker_origin else {
        return FontPickerLayout {
            panel_rect: None,
            search_rect: None,
            list_rect: None,
        };
    };

    let panel_rect = Some((fx, fy, FONT_PICKER_W, FONT_PICKER_H));
    // Panel background hit item goes first so child controls pushed after take top priority.
    items.push(HitItem {
        hit: ToolbarHit::FontPickerPanel,
        x: fx,
        y: fy,
        w: FONT_PICKER_W,
        h: FONT_PICKER_H,
    });

    let sx = fx + FONT_PICKER_PAD;
    let sy = fy + FONT_PICKER_PAD;
    let sw = FONT_PICKER_W - FONT_PICKER_PAD * 2.0;
    let sh = FONT_SEARCH_H;
    let search_rect = Some((sx, sy, sw, sh));
    items.push(HitItem {
        hit: ToolbarHit::FontSearchInput,
        x: sx,
        y: sy,
        w: sw,
        h: sh,
    });

    if !state.font_search_view.full_text.is_empty() {
        items.push(HitItem {
            hit: ToolbarHit::FontSearchClear,
            x: sx + sw - 22.0,
            y: sy + 3.0,
            w: 20.0,
            h: sh - 6.0,
        });
    }

    let lx = fx + 8.0;
    let ly = fy + FONT_LIST_TOP_OFF;
    let lw = FONT_PICKER_W - 16.0;
    let lh = FONT_VISIBLE_ROWS as f32 * FONT_ROW_H;
    let list_rect = Some((lx, ly, lw, lh));

    let has_scrollbar = state.font_entries.len() > FONT_VISIBLE_ROWS;
    let row_w = lw - if has_scrollbar { 7.0 } else { 0.0 };
    let max_scroll = state.font_entries.len().saturating_sub(FONT_VISIBLE_ROWS);
    let start_idx = state.font_scroll_offset.min(max_scroll);
    for vis_i in 0..FONT_VISIBLE_ROWS {
        let entry_idx = start_idx + vis_i;
        if entry_idx >= state.font_entries.len() {
            break;
        }
        items.push(HitItem {
            hit: ToolbarHit::FontListItem(entry_idx),
            x: lx,
            y: ly + vis_i as f32 * FONT_ROW_H,
            w: row_w,
            h: FONT_ROW_H,
        });
    }

    FontPickerLayout {
        panel_rect,
        search_rect,
        list_rect,
    }
}

fn truncate_with(raw: &str, max_w: f32, mut measure_w: impl FnMut(&str) -> f32) -> String {
    if measure_w(raw) <= max_w {
        return raw.to_owned();
    }
    let ellipsis = "…";
    let ell_w = measure_w(ellipsis);
    let budget = (max_w - ell_w).max(0.0);
    let mut end = 0usize;
    for (idx, ch) in raw.char_indices() {
        let next_end = idx + ch.len_utf8();
        if measure_w(&raw[..next_end]) > budget {
            break;
        }
        end = next_end;
    }
    let mut out = raw[..end].trim_end().to_owned();
    out.push_str(ellipsis);
    out
}

fn truncate_ui_label(text: &mut TextEngine, raw: &str, font_size: f32, max_w: f32) -> String {
    truncate_with(raw, max_w, |s| text.measure_label(s, font_size, false).0)
}

fn truncate_family_label(
    text: &mut TextEngine,
    raw: &str,
    family: &str,
    font_size: f32,
    max_w: f32,
) -> String {
    truncate_with(raw, max_w, |s| {
        text.measure_annotation_text(s, font_size, Some(family)).0
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_font_selector_pill(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    font_family: Option<&str>,
    open: bool,
    hovered: bool,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let r = CONTROL_RADIUS.min(h * 0.5);
    let (fill, border, fg, chevron_fg) = if open {
        (
            pal.surface_active,
            pal.border_strong,
            rgba_tuple(pal.text_primary),
            rgba_tuple(pal.text_primary),
        )
    } else if hovered {
        (
            pal.surface_hover,
            pal.border_strong,
            rgba_tuple(pal.text_primary),
            rgba_tuple(pal.text_primary),
        )
    } else {
        (
            pal.surface_inner,
            pal.border_subtle,
            rgba_tuple(pal.text_primary),
            rgba_tuple(pal.text_secondary),
        )
    };

    if let Some(path) = theme::rounded_rect_path(x, y, w, h, r) {
        let mut paint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        paint.set_color_rgba8(fill[0], fill[1], fill[2], fill[3]);
        pixmap.fill_path(&path, &paint, FillRule::Winding, xf, None);

        let px = 1.0 / scale.max(0.5);
        let mut bpaint = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        bpaint.set_color_rgba8(border[0], border[1], border[2], border[3]);
        let st = Stroke {
            width: px.max(0.85),
            ..Stroke::default()
        };
        pixmap.stroke_path(&path, &bpaint, &st, xf, None);
    }

    let raw_label = font_family.unwrap_or("默认字体");
    let label_max_w = (w - 26.0).max(24.0);
    let label = truncate_ui_label(text, raw_label, 11.0, label_max_w);
    let line_h = 11.0 * 1.35;
    text.draw_label(
        pixmap,
        &label,
        x + 8.0,
        y + (h - line_h) * 0.5,
        label_max_w,
        11.0,
        false,
        fg,
        scale,
    );

    theme::draw_icon(
        pixmap,
        IconKind::ChevronDown,
        x + w - 11.0,
        y + h * 0.5,
        11.0,
        chevron_fg,
        scale,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_font_picker_popover(
    pixmap: &mut Pixmap,
    panel_rect: (f32, f32, f32, f32),
    search_rect: (f32, f32, f32, f32),
    list_rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    text: &mut TextEngine,
    scale: f32,
) -> CaretRectLogical {
    let pal = theme::palette();
    let (fx, fy, fw, fh) = panel_rect;
    let (_, sy, _, sh) = search_rect;
    let xf = Transform::from_scale(scale, scale);

    // 1. Flat-minimal floating popover card.
    theme::draw_capsule(pixmap, fx, fy, fw, fh, PANEL_RADIUS, true, scale);

    // 2. Inset search input row with magnifying glass icon, live query + preedit, caret, and clear `×`.
    let caret_surf_x = draw_font_search_box(pixmap, search_rect, state, hovered, text, scale);

    // 3. Subtle horizontal divider between search bar and list.
    let div_y = sy + sh + 5.0;
    if let Some(div) = Rect::from_xywh(
        fx + FONT_PICKER_PAD,
        div_y,
        fw - FONT_PICKER_PAD * 2.0,
        (1.0 / scale.max(0.5)).max(0.75),
    ) {
        let mut p = Paint::default();
        p.set_color_rgba8(pal.sep[0], pal.sep[1], pal.sep[2], pal.sep[3]);
        pixmap.fill_rect(div, &p, xf, None);
    }

    // 4. Scrollable font list (or empty state) + subtle scrollbar.
    draw_font_list(pixmap, list_rect, state, hovered, text, scale);

    CaretRectLogical::new(
        caret_surf_x.round() as i32,
        sy.round() as i32,
        2,
        sh.round().max(18.0) as i32,
    )
}

fn draw_font_search_box(
    pixmap: &mut Pixmap,
    search_rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    text: &mut TextEngine,
    scale: f32,
) -> f32 {
    let pal = theme::palette();
    let (sx, sy, sw, sh) = search_rect;
    let xf = Transform::from_scale(scale, scale);

    if let Some(bg) = theme::rounded_rect_path(sx, sy, sw, sh, CONTROL_RADIUS) {
        let mut fill = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        fill.set_color_rgba8(
            pal.input_bg[0],
            pal.input_bg[1],
            pal.input_bg[2],
            pal.input_bg[3],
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
            width: px.max(0.95),
            ..Stroke::default()
        };
        pixmap.stroke_path(&bg, &border, &st, xf, None);
    }

    theme::draw_icon(
        pixmap,
        IconKind::Search,
        sx + 13.0,
        sy + sh * 0.5,
        12.5,
        rgba_tuple(pal.text_secondary),
        scale,
    );

    let composed = &state.font_search_view;
    let has_text = !composed.full_text.is_empty();
    let text_x = sx + 24.0;
    let text_max_w = (sw - 24.0 - if has_text { 24.0 } else { 8.0 }).max(32.0);
    let search_font = 11.5_f32;
    let search_line_h = search_font * 1.35;
    let text_y = sy + (sh - search_line_h) * 0.5;

    let caret_surf_x = if !has_text {
        text.draw_label(
            pixmap,
            "搜索字体…",
            text_x,
            text_y,
            text_max_w,
            search_font,
            false,
            rgba_tuple(pal.text_muted),
            scale,
        );
        text_x
    } else {
        let full = &composed.full_text;
        let caret_idx = composed.caret_byte_index.min(full.len());
        let caret_prefix_w = if caret_idx > 0 && full.is_char_boundary(caret_idx) {
            text.measure_label(&full[..caret_idx], search_font, false).0
        } else {
            0.0
        };

        // Keep caret inside visible search input field when query overflows.
        let scroll_x = if caret_prefix_w > text_max_w - 4.0 {
            caret_prefix_w - (text_max_w - 4.0)
        } else {
            0.0
        };

        // Determine visible slice starting near scroll_x to keep text cleanly clipped on left too.
        let mut slice_start = 0usize;
        if scroll_x > 0.5 {
            for (idx, _) in full.char_indices() {
                if text.measure_label(&full[..idx], search_font, false).0 >= scroll_x {
                    slice_start = idx;
                    break;
                }
            }
        }
        let visible_str = &full[slice_start..];
        let vis_caret_rel = caret_idx.saturating_sub(slice_start).min(visible_str.len());
        let vis_caret_w = if vis_caret_rel > 0 && visible_str.is_char_boundary(vis_caret_rel) {
            text.measure_label(&visible_str[..vis_caret_rel], search_font, false)
                .0
        } else {
            0.0
        };

        // Highlight preedit selection range if present.
        if let Some((pre_w, seg_w)) = composed
            .preedit_selection_range
            .and_then(|r| measure_visible_span(text, full, slice_start, r, search_font))
        {
            let rx = text_x + pre_w;
            let rw = seg_w.min((text_x + text_max_w - rx).max(0.0));
            if rw > 0.5
                && let Some(hl) = Rect::from_xywh(rx, text_y, rw, search_line_h)
            {
                let mut hl_paint = Paint::default();
                hl_paint.set_color_rgba8(
                    pal.surface_active[0],
                    pal.surface_active[1],
                    pal.surface_active[2],
                    pal.surface_active[3].max(52),
                );
                pixmap.fill_rect(hl, &hl_paint, xf, None);
            }
        }

        text.draw_label(
            pixmap,
            visible_str,
            text_x,
            text_y,
            text_max_w,
            search_font,
            false,
            rgba_tuple(pal.text_primary),
            scale,
        );

        // Crisp accent underline beneath active Fcitx5 preedit string.
        if let Some((pre_w, seg_w)) = composed
            .preedit_range
            .and_then(|r| measure_visible_span(text, full, slice_start, r, search_font))
        {
            let ux0 = text_x + pre_w;
            let ux1 = (ux0 + seg_w.max(4.0)).min(text_x + text_max_w);
            let uy = sy + sh - 5.0;
            if ux1 > ux0 {
                let mut pb = PathBuilder::new();
                pb.move_to(ux0, uy);
                pb.line_to(ux1, uy);
                if let Some(ul) = pb.finish() {
                    let mut ul_paint = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    ul_paint.set_color_rgba8(
                        pal.accent[0],
                        pal.accent[1],
                        pal.accent[2],
                        pal.accent[3],
                    );
                    let st = Stroke {
                        width: 1.6,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(&ul, &ul_paint, &st, xf, None);
                }
            }
        }

        (text_x + vis_caret_w).min(text_x + text_max_w)
    };

    // Blinking search input caret.
    if state.font_caret_visible
        && !composed.caret_hidden
        && let Some(cr) = Rect::from_xywh(caret_surf_x, sy + 6.0, 1.6, sh - 12.0)
    {
        let mut cp = Paint::default();
        cp.set_color_rgba8(pal.accent[0], pal.accent[1], pal.accent[2], pal.accent[3]);
        pixmap.fill_rect(cr, &cp, xf, None);
    }

    // Optional clear `×` button when query is non-empty.
    if has_text {
        let clear_cx = sx + sw - 12.0;
        let clear_cy = sy + sh * 0.5;
        let clear_hov = hovered == Some(ToolbarHit::FontSearchClear);
        if clear_hov && let Some(bg) = PathBuilder::from_circle(clear_cx, clear_cy, 8.0) {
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
        let fg = if clear_hov {
            rgba_tuple(pal.text_primary)
        } else {
            rgba_tuple(pal.text_secondary)
        };
        theme::draw_icon(
            pixmap,
            IconKind::Cancel,
            clear_cx,
            clear_cy,
            10.5,
            fg,
            scale,
        );
    }

    caret_surf_x
}

fn measure_visible_span(
    text: &mut TextEngine,
    full: &str,
    slice_start: usize,
    range: (usize, usize),
    font_size: f32,
) -> Option<(f32, f32)> {
    let visible_str = &full[slice_start..];
    let ov_s = range.0.max(slice_start);
    let ov_e = range.1.min(full.len());
    if ov_s >= ov_e
        || !visible_str.is_char_boundary(ov_s - slice_start)
        || !visible_str.is_char_boundary(ov_e - slice_start)
    {
        return None;
    }
    let pre_w = text
        .measure_label(&visible_str[..ov_s - slice_start], font_size, false)
        .0;
    let seg_w = text
        .measure_label(
            &visible_str[ov_s - slice_start..ov_e - slice_start],
            font_size,
            false,
        )
        .0;
    Some((pre_w, seg_w))
}

fn draw_font_list(
    pixmap: &mut Pixmap,
    list_rect: (f32, f32, f32, f32),
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let (lx, ly, lw, lh) = list_rect;
    let xf = Transform::from_scale(scale, scale);
    let total = state.font_entries.len();

    if total == 0 {
        text.draw_label_centered(
            pixmap,
            "未找到匹配字体",
            lx,
            ly,
            lw,
            lh,
            12.0,
            false,
            rgba_tuple(pal.text_secondary),
            scale,
        );
        return;
    }

    let has_scrollbar = total > FONT_VISIBLE_ROWS;
    let row_w = lw - if has_scrollbar { 7.0 } else { 0.0 };
    let max_scroll = total.saturating_sub(FONT_VISIBLE_ROWS);
    let start_idx = state.font_scroll_offset.min(max_scroll);
    let cfg_default_label = text.font_config().annotation_family().map(str::to_owned);

    for vis_i in 0..FONT_VISIBLE_ROWS {
        let entry_idx = start_idx + vis_i;
        let Some(entry) = state.font_entries.get(entry_idx) else {
            break;
        };
        let ry = ly + vis_i as f32 * FONT_ROW_H;
        let is_selected = match (&entry.family, &state.style.font_family) {
            (None, None) => true,
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => false,
        };
        let is_highlighted = entry_idx == state.font_highlighted;
        let is_hovered = hovered == Some(ToolbarHit::FontListItem(entry_idx));

        if (is_highlighted || is_hovered)
            && let Some(hl) =
                theme::rounded_rect_path(lx, ry + 1.0, row_w, FONT_ROW_H - 2.0, CONTROL_RADIUS)
        {
            let mut fill = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            let bg = if is_highlighted {
                pal.surface_active
            } else {
                pal.surface_hover
            };
            fill.set_color_rgba8(bg[0], bg[1], bg[2], bg[3]);
            pixmap.fill_path(&hl, &fill, FillRule::Winding, xf, None);

            if is_highlighted {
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
                    width: (1.0 / scale.max(0.5)).max(0.85),
                    ..Stroke::default()
                };
                pixmap.stroke_path(&hl, &border, &st, xf, None);
            }
        }

        if is_selected {
            theme::draw_icon(
                pixmap,
                IconKind::CopyCheck,
                lx + 11.0,
                ry + FONT_ROW_H * 0.5,
                12.0,
                rgba_tuple(pal.accent),
                scale,
            );
        }

        // Optional right-aligned subtle tag ("最近" or configured default family name).
        let mut right_tag_w = 0.0_f32;
        if entry.is_recent {
            let tag_w = 26.0;
            right_tag_w = tag_w + 4.0;
            text.draw_label_centered(
                pixmap,
                "最近",
                lx + row_w - tag_w - 4.0,
                ry,
                tag_w,
                FONT_ROW_H,
                9.5,
                false,
                rgba_tuple(pal.text_secondary),
                scale,
            );
        } else if entry.family.is_none()
            && let Some(cfg_fam) = cfg_default_label.as_deref()
        {
            let max_tag = 72.0_f32;
            let tag = truncate_ui_label(text, cfg_fam, 9.5, max_tag);
            let (tw, _) = text.measure_label(&tag, 9.5, false);
            let tag_w = tw.min(max_tag);
            right_tag_w = tag_w + 8.0;
            text.draw_label(
                pixmap,
                &tag,
                lx + row_w - tag_w - 6.0,
                ry + (FONT_ROW_H - 9.5 * 1.35) * 0.5,
                tag_w + 2.0,
                9.5,
                false,
                rgba_tuple(pal.text_secondary),
                scale,
            );
        }

        let label_x = lx + 23.0;
        let label_max_w = (row_w - 23.0 - right_tag_w - 6.0).max(40.0);
        let fg = if is_selected {
            rgba_tuple(pal.accent)
        } else {
            rgba_tuple(pal.text_primary)
        };
        let row_font = 12.0_f32;
        let row_y_text = ry + (FONT_ROW_H - row_font * 1.35) * 0.5;

        match &entry.family {
            None => {
                text.draw_label(
                    pixmap,
                    "默认字体",
                    label_x,
                    row_y_text,
                    label_max_w,
                    row_font,
                    false,
                    fg,
                    scale,
                );
            }
            Some(fam) => {
                let display = truncate_family_label(text, fam, fam, row_font, label_max_w);
                text.draw_label_with_family(
                    pixmap,
                    &display,
                    label_x,
                    row_y_text,
                    label_max_w,
                    row_font,
                    Some(fam),
                    fg,
                    scale,
                );
            }
        }
    }

    // Thin subtle scrollbar indicator when list overflows.
    if has_scrollbar {
        let track_x = lx + lw - 3.5;
        let track_y = ly + 2.0;
        let track_h = (lh - 4.0).max(20.0);
        let thumb_h = ((FONT_VISIBLE_ROWS as f32 / total as f32) * track_h).clamp(18.0, track_h);
        let ratio = if max_scroll > 0 {
            start_idx as f32 / max_scroll as f32
        } else {
            0.0
        };
        let thumb_y = track_y + ratio * (track_h - thumb_h);

        if let Some(track_p) = theme::rounded_rect_path(track_x, track_y, 3.0, track_h, 1.5) {
            let mut tp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            tp.set_color_rgba8(
                pal.surface_inner[0],
                pal.surface_inner[1],
                pal.surface_inner[2],
                pal.surface_inner[3],
            );
            pixmap.fill_path(&track_p, &tp, FillRule::Winding, xf, None);
        }
        if let Some(thumb_p) = theme::rounded_rect_path(track_x, thumb_y, 3.0, thumb_h, 1.5) {
            let mut thp = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            thp.set_color_rgba8(
                pal.scrollbar_thumb[0],
                pal.scrollbar_thumb[1],
                pal.scrollbar_thumb[2],
                pal.scrollbar_thumb[3],
            );
            pixmap.fill_path(&thumb_p, &thp, FillRule::Winding, xf, None);
        }
    }
}
