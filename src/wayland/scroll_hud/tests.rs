use tiny_skia::Pixmap;

use crate::{
    geometry::{RectI, physical_size},
    image_io::RgbaImage,
    scroll::ScrollHint,
    text::TextEngine,
    theme::{self, ThemeMode},
    wayland::{
        editor::CanvasEditor,
        record_hud::{HUD_H, HUD_W, RecordHudLayout},
        toolbar::{CAPTURE_DECK_H, CAPTURE_DECK_W, DeckMode, ToolbarLayout, ToolbarMode},
    },
};

use super::{
    PREVIEW_CARD_W, PREVIEW_GAP, PREVIEW_MAX_H, SCROLL_HUD_H, SCROLL_HUD_W, ScrollHudChromeState,
    ScrollHudHit, ScrollHudLayout, compute_preview_card_rect, format_scroll_status_label,
    tooltip_for_scroll_hit,
};

fn rects_overlap(a: (f32, f32, f32, f32), b: RectI) -> bool {
    a.0 < b.right() as f32
        && a.0 + a.2 > b.x as f32
        && a.1 < b.bottom() as f32
        && a.1 + a.3 > b.y as f32
}

#[test]
fn scroll_hud_matches_358x38_deck_and_record_hud_with_zero_shift() {
    let rect = RectI::new(360, 220, 640, 360);
    let bw = 1920u32;
    let bh = 1080u32;

    let editor = CanvasEditor::new(true, None);
    let mut scroll_state = editor.toolbar_state();
    scroll_state.deck_mode = DeckMode::Scroll;
    scroll_state.annotate_open = false;

    let deck_layout =
        ToolbarLayout::compute_for_overlay(rect, bw, bh, ToolbarMode::Overlay, &scroll_state);
    let deck_rect = deck_layout.deck_rect.expect("CaptureDeck rect");
    let rec_layout = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), false);
    let scroll_layout = ScrollHudLayout::compute(rect, bw, bh, (0.0, 0.0));

    assert!((SCROLL_HUD_W - 358.0).abs() < 0.01);
    assert!((SCROLL_HUD_H - 38.0).abs() < 0.01);
    assert!((SCROLL_HUD_W - CAPTURE_DECK_W).abs() < 0.01);
    assert!((SCROLL_HUD_H - CAPTURE_DECK_H).abs() < 0.01);
    assert!((SCROLL_HUD_W - HUD_W).abs() < 0.01);
    assert!((SCROLL_HUD_H - HUD_H).abs() < 0.01);

    assert_eq!(scroll_layout.capsule_rect, deck_rect);
    assert_eq!(scroll_layout.capsule_rect, rec_layout.capsule_rect);

    let (cx, _, _, _) = scroll_layout.capsule_rect;
    let grip = scroll_layout.item_rect(ScrollHudHit::DragHandle).unwrap();
    let pin = scroll_layout.item_rect(ScrollHudHit::Pin).unwrap();
    let save = scroll_layout.item_rect(ScrollHudHit::Save).unwrap();
    let copy = scroll_layout.item_rect(ScrollHudHit::Copy).unwrap();
    let cancel = scroll_layout.item_rect(ScrollHudHit::Cancel).unwrap();

    assert_eq!((grip.0 - cx, grip.2), (6.0, 12.0));
    assert!((scroll_layout.sep_x - (cx + 196.0)).abs() < 0.01);
    assert_eq!((pin.0 - cx, pin.2, pin.3), (204.0, 30.0, 26.0));
    assert_eq!((save.0 - cx, save.2, save.3), (238.0, 30.0, 26.0));
    assert_eq!((copy.0 - cx, copy.2, copy.3), (274.0, 52.0, 26.0));
    assert_eq!((cancel.0 - cx, cancel.2, cancel.3), (332.0, 20.0, 26.0));
}

#[test]
fn scroll_hud_border_stays_strictly_outside_scroll_rect_at_all_scales() {
    let rect = RectI::new(120, 90, 240, 140);
    let bw = 640u32;
    let bh = 420u32;
    let layout = ScrollHudLayout::compute(rect, bw, bh, (0.0, 0.0));

    for strip in layout
        .outer_border_strips
        .into_iter()
        .chain(layout.inner_border_strips)
        .flatten()
    {
        assert!(
            !rects_overlap(strip, rect),
            "border strip {strip:?} must stay strictly outside {rect:?}"
        );
    }

    let preview = RgbaImage::new(60, 120, vec![90u8; 60 * 120 * 4]).unwrap();
    let mut text = TextEngine::new();

    for scale in [1.0_f32, 1.5_f32] {
        for hint in [ScrollHint::Scrolling, ScrollHint::TooFast] {
            let (pw, ph) = physical_size(bw, bh, f64::from(scale));
            let mut pix = Pixmap::new(pw, ph).unwrap();
            layout.draw(
                &mut pix,
                ScrollHudChromeState {
                    width: 240,
                    height: 960,
                    hint,
                    pulse_phase: 2,
                    hovered: None,
                    dragging: false,
                    preview: Some(&preview),
                },
                bw as f32,
                bh as f32,
                &mut text,
                scale,
            );

            let ix0 = (rect.x as f32 * scale).ceil() as u32;
            let iy0 = (rect.y as f32 * scale).ceil() as u32;
            let ix1 = (rect.right() as f32 * scale).floor() as u32;
            let iy1 = (rect.bottom() as f32 * scale).floor() as u32;
            for y in iy0..iy1 {
                for x in ix0..ix1 {
                    let px = pix.pixel(x, y).unwrap();
                    assert_eq!(
                        px.alpha(),
                        0,
                        "interior pixel ({x}, {y}) at scale {scale} hint={hint:?} must stay transparent, got {px:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn external_preview_strip_places_right_flips_left_and_hides_when_narrow() {
    let bw = 1200u32;
    let bh = 800u32;

    // 1. Plenty of room on right -> 10px right of scroll_rect, capped at 360px height.
    let mid = RectI::new(200, 100, 500, 500);
    let cap_mid = ScrollHudLayout::compute(mid, bw, bh, (0.0, 0.0)).capsule_rect;
    let pr_right = compute_preview_card_rect(mid, bw, bh, cap_mid).expect("preview on right");
    assert!((pr_right.0 - (mid.right() as f32 + PREVIEW_GAP)).abs() < 0.01);
    assert!((pr_right.2 - PREVIEW_CARD_W).abs() < 0.01);
    assert!((pr_right.3 - PREVIEW_MAX_H).abs() < 0.01);
    assert!(!rects_overlap(pr_right, mid));

    // 2. Right side too narrow (< 88px), left side roomy -> flips 10px left of scroll_rect.
    let right_edge = RectI::new(500, 120, 650, 260);
    let cap_re = ScrollHudLayout::compute(right_edge, bw, bh, (0.0, 0.0)).capsule_rect;
    let pr_left = compute_preview_card_rect(right_edge, bw, bh, cap_re).expect("preview on left");
    assert!((pr_left.0 + pr_left.2 - (right_edge.x as f32 - PREVIEW_GAP)).abs() < 0.01);
    assert!((pr_left.3 - 260.0).abs() < 0.01);
    assert!(!rects_overlap(pr_left, right_edge));

    // 3. Neither side has >= 88px room -> hidden cleanly.
    let wide = RectI::new(40, 100, 1120, 400);
    let cap_wide = ScrollHudLayout::compute(wide, bw, bh, (0.0, 0.0)).capsule_rect;
    assert!(compute_preview_card_rect(wide, bw, bh, cap_wide).is_none());
}

#[test]
fn scroll_hud_dark_light_rendering_hit_tests_and_zero_parenthetical_tooltips() {
    let rect = RectI::new(100, 80, 320, 200);
    let bw = 720u32;
    let bh = 420u32;
    let layout = ScrollHudLayout::compute(rect, bw, bh, (0.0, 0.0));

    for hit in [
        ScrollHudHit::DragHandle,
        ScrollHudHit::Pin,
        ScrollHudHit::Save,
        ScrollHudHit::Copy,
        ScrollHudHit::Cancel,
    ] {
        let r = layout.item_rect(hit).unwrap();
        assert_eq!(
            layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(hit)
        );
        let tip = tooltip_for_scroll_hit(hit);
        assert!(!tip.is_empty());
        assert!(!tip.contains('(') && !tip.contains(')') && !tip.contains('（'));
    }

    assert_eq!(
        format_scroll_status_label(1280, 3420, ScrollHint::Scrolling),
        ("1280×3420".to_owned(), true)
    );
    assert_eq!(
        format_scroll_status_label(1280, 3420, ScrollHint::TooFast),
        ("请放慢".to_owned(), false)
    );
    assert_eq!(
        format_scroll_status_label(1280, 20000, ScrollHint::MaxHeightReached),
        ("已达上限".to_owned(), false)
    );

    let preview = RgbaImage::new(80, 160, vec![160u8; 80 * 160 * 4]).unwrap();
    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev = theme::theme_mode();
    let mut text = TextEngine::new();

    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let pal = theme::palette();

        let mut pix = Pixmap::new(bw, bh).unwrap();
        layout.draw(
            &mut pix,
            ScrollHudChromeState {
                width: 1280,
                height: 3420,
                hint: ScrollHint::Scrolling,
                pulse_phase: 0,
                hovered: Some(ScrollHudHit::Pin),
                dragging: false,
                preview: Some(&preview),
            },
            bw as f32,
            bh as f32,
            &mut text,
            1.0,
        );

        let copy_r = layout.item_rect(ScrollHudHit::Copy).unwrap();
        let cpx = pix
            .pixel((copy_r.0 + 4.0) as u32, (copy_r.1 + copy_r.3 * 0.5) as u32)
            .unwrap();
        assert_eq!(
            [cpx.red(), cpx.green(), cpx.blue(), cpx.alpha()],
            pal.accent,
            "Copy CTA must use palette accent in {mode:?}"
        );

        // Warning state renders amber status dot and amber border.
        layout.draw(
            &mut pix,
            ScrollHudChromeState {
                width: 1280,
                height: 3420,
                hint: ScrollHint::TooFast,
                pulse_phase: 3,
                hovered: None,
                dragging: false,
                preview: Some(&preview),
            },
            bw as f32,
            bh as f32,
            &mut text,
            1.0,
        );
        let dot_px = pix
            .pixel(
                layout.dot_center.0.round() as u32,
                layout.dot_center.1.round() as u32,
            )
            .unwrap();
        assert_eq!(
            [dot_px.red(), dot_px.green(), dot_px.blue(), dot_px.alpha()],
            pal.record_amber,
            "TooFast dot must use record_amber in {mode:?}"
        );
        let border_y = (80.0 - crate::wayland::record_hud::BORDER_OUTSET_GAP - 1.0) as u32;
        let border_px = pix.pixel(140, border_y).unwrap();
        assert_eq!(
            [
                border_px.red(),
                border_px.green(),
                border_px.blue(),
                border_px.alpha()
            ],
            pal.record_amber,
            "TooFast inner border must use record_amber in {mode:?}"
        );
    }

    theme::set_theme_mode(prev);
}
