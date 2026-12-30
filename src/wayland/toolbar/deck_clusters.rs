//! Right-hand mode-specific action clusters for `CaptureDeck` (`Photo`, `Record`, and `Scroll`)
//! sharing identical `x = 172..357` bounding coordinates for zero-shift crossfade transitions.

use tiny_skia::{FillRule, Pixmap, Rect, Transform};

use crate::{
    text::TextEngine,
    theme::{self, CONTROL_RADIUS, IconKind, rgba_tuple},
};

use super::{
    HitItem, ToolbarAction, ToolbarHit, ToolbarState,
    deck::{
        CTRL_H, DECK_SUMMARY_X, PHOTO_DIV2_X, RECORD_DIV2_X, ROW_Y, aa_paint, draw_deck_toggle_box,
        hairline_stroke,
    },
    record_popover::{draw_compact_record_cta, draw_record_summary_pill},
};

pub(super) fn draw_photo_right_cluster(
    pixmap: &mut Pixmap,
    dx: f32,
    dy: f32,
    dh: f32,
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let px = (1.0 / scale.max(0.5)).max(0.8);
    let y = dy + ROW_Y;
    if let Some(r) = Rect::from_xywh(dx + PHOTO_DIV2_X - px * 0.5, dy + 9.0, px, dh - 18.0) {
        pixmap.fill_rect(r, &aa_paint(pal.sep), xf, None);
    }
    let item = |hit, ox, w| HitItem {
        hit,
        x: dx + ox,
        y,
        w,
        h: CTRL_H,
    };
    let ann = item(
        ToolbarHit::Action(ToolbarAction::ToggleAnnotate),
        177.0,
        26.0,
    );
    draw_annotate_toggle(pixmap, ann, state, hovered == Some(ann.hit), scale);
    let live = item(ToolbarHit::Action(ToolbarAction::LiveToggle), 206.0, 26.0);
    draw_deck_live_toggle(pixmap, live, state, hovered == Some(live.hit), scale);
    let ocr = item(ToolbarHit::Action(ToolbarAction::Ocr), 243.0, 24.0);
    draw_ocr_action(pixmap, ocr, hovered == Some(ocr.hit), scale);
    let pin = item(ToolbarHit::Action(ToolbarAction::Pin), 269.0, 24.0);
    draw_icon_action(
        pixmap,
        pin,
        IconKind::Pin,
        false,
        hovered == Some(pin.hit),
        scale,
    );
    let save = item(ToolbarHit::Action(ToolbarAction::Save), 295.0, 24.0);
    draw_icon_action(
        pixmap,
        save,
        IconKind::Save,
        false,
        hovered == Some(save.hit),
        scale,
    );
    let copy = item(ToolbarHit::Action(ToolbarAction::Copy), 323.0, 32.0);
    draw_icon_action(
        pixmap,
        copy,
        IconKind::CopyCheck,
        true,
        hovered == Some(copy.hit),
        scale,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_record_right_cluster(
    pixmap: &mut Pixmap,
    dx: f32,
    dy: f32,
    dh: f32,
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let px = (1.0 / scale.max(0.5)).max(0.8);
    if let Some(r) = Rect::from_xywh(dx + RECORD_DIV2_X - px * 0.5, dy + 9.0, px, dh - 18.0) {
        pixmap.fill_rect(r, &aa_paint(pal.sep), xf, None);
    }
    draw_record_summary_pill(pixmap, dx, dy, state, hovered, text, scale);
    let start = HitItem {
        hit: ToolbarHit::RecordStart,
        x: dx + 288.0,
        y: dy + ROW_Y,
        w: 67.0,
        h: CTRL_H,
    };
    draw_compact_record_cta(
        pixmap,
        start,
        state,
        hovered == Some(start.hit),
        text,
        scale,
    );
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_scroll_right_cluster(
    pixmap: &mut Pixmap,
    dx: f32,
    dy: f32,
    dh: f32,
    state: &ToolbarState,
    hovered: Option<ToolbarHit>,
    selection_size: Option<(u32, u32)>,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let xf = Transform::from_scale(scale, scale);
    let px = (1.0 / scale.max(0.5)).max(0.8);
    let sy = dy + ROW_Y;

    if let Some(r) = Rect::from_xywh(dx + RECORD_DIV2_X - px * 0.5, dy + 9.0, px, dh - 18.0) {
        pixmap.fill_rect(r, &aa_paint(pal.sep), xf, None);
    }

    // Read-only selection size pill (x = 177..277, 100 x 26, r = 6).
    let sx = dx + DECK_SUMMARY_X;
    let sw = 100.0_f32;
    if let Some(path) = theme::rounded_rect_path(sx, sy, sw, CTRL_H, CONTROL_RADIUS) {
        pixmap.fill_path(
            &path,
            &aa_paint(pal.surface_inner),
            FillRule::Winding,
            xf,
            None,
        );
        pixmap.stroke_path(
            &path,
            &aa_paint(pal.border_subtle),
            &hairline_stroke(scale),
            xf,
            None,
        );
    }
    let (pill_label, monospace) = match selection_size {
        Some((w, h)) if w > 0 && h > 0 => (format!("{w}×{h}"), true),
        _ => ("长截图".to_owned(), false),
    };
    text.draw_label_centered(
        pixmap,
        &pill_label,
        sx + 3.0,
        sy,
        sw - 6.0,
        CTRL_H,
        if monospace { 9.5 } else { 10.5 },
        monospace,
        rgba_tuple(pal.badge_text),
        scale,
    );

    // Primary accent Start Scroll CTA (x = 288..355, 67 x 26, r = 6).
    let cx = dx + 288.0;
    let cw = 67.0_f32;
    let is_hov = hovered == Some(ToolbarHit::ScrollStart);
    let fill = if is_hov { pal.accent_hover } else { pal.accent };
    if let Some(path) = theme::rounded_rect_path(cx, sy, cw, CTRL_H, CONTROL_RADIUS) {
        pixmap.fill_path(&path, &aa_paint(fill), FillRule::Winding, xf, None);
    }
    let fg = rgba_tuple(pal.on_accent);
    if let Some(rem) = state.scroll_countdown_remaining {
        let label = format!("{rem}s");
        text.draw_label_centered(pixmap, &label, cx, sy, cw, CTRL_H, 12.0, true, fg, scale);
    } else {
        theme::draw_icon(
            pixmap,
            IconKind::Scroll,
            cx + 15.0,
            sy + CTRL_H * 0.5,
            12.5,
            fg,
            scale,
        );
        text.draw_label_centered(
            pixmap,
            "开始",
            cx + 21.0,
            sy,
            cw - 25.0,
            CTRL_H,
            11.5,
            false,
            fg,
            scale,
        );
    }
}

fn draw_annotate_toggle(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let disabled = state.live_mode;
    let active = !disabled && state.annotate_open;
    draw_deck_toggle_box(pixmap, item, active, is_hovered, disabled, scale);
    let fg = rgba_tuple(if disabled {
        pal.icon_disabled
    } else if active || is_hovered {
        pal.text_primary
    } else {
        pal.icon_default
    });
    theme::draw_icon(
        pixmap,
        IconKind::Pen,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        13.5,
        fg,
        scale,
    );
}

fn draw_deck_live_toggle(
    pixmap: &mut Pixmap,
    item: HitItem,
    state: &ToolbarState,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let (icon, fg) = if state.live_mode {
        theme::draw_pill_button(
            pixmap, item.x, item.y, item.w, item.h, is_hovered, true, false, scale,
        );
        (IconKind::Pause, rgba_tuple(pal.on_accent))
    } else {
        draw_deck_toggle_box(pixmap, item, false, is_hovered, false, scale);
        let c = if is_hovered {
            pal.text_primary
        } else {
            pal.icon_default
        };
        (IconKind::Play, rgba_tuple(c))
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

fn draw_ocr_action(pixmap: &mut Pixmap, item: HitItem, is_hovered: bool, scale: f32) {
    let pal = theme::palette();
    draw_deck_toggle_box(pixmap, item, false, is_hovered, false, scale);
    let fg = if !crate::vision::OCR_COMPILED_IN {
        rgba_tuple(if is_hovered {
            pal.text_secondary
        } else {
            pal.icon_disabled
        })
    } else if is_hovered {
        rgba_tuple(pal.text_primary)
    } else {
        rgba_tuple(pal.icon_default)
    };
    theme::draw_icon(
        pixmap,
        IconKind::Ocr,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        13.5,
        fg,
        scale,
    );
}

fn draw_icon_action(
    pixmap: &mut Pixmap,
    item: HitItem,
    icon: IconKind,
    primary: bool,
    is_hovered: bool,
    scale: f32,
) {
    let pal = theme::palette();
    let (size, fg) = if primary {
        theme::draw_pill_button(
            pixmap, item.x, item.y, item.w, item.h, is_hovered, true, false, scale,
        );
        (14.0, rgba_tuple(pal.on_accent))
    } else {
        draw_deck_toggle_box(pixmap, item, false, is_hovered, false, scale);
        let c = if is_hovered {
            pal.text_primary
        } else {
            pal.icon_default
        };
        (13.5, rgba_tuple(c))
    };
    theme::draw_icon(
        pixmap,
        icon,
        item.x + item.w * 0.5,
        item.y + item.h * 0.5,
        size,
        fg,
        scale,
    );
}
