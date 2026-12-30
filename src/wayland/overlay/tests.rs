use std::time::{Duration, Instant};

use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};
use tiny_skia::{BlendMode, Color, Paint, Pixmap, Rect, Transform};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    annotate::{AnnotationKind, AnnotationStyle, AnnotationTool},
    config::RecordConfig,
    geometry::{RectI, SelectionHandle},
    image_io::RgbaImage,
    protocol::CaptureDelivery,
    record::RecordFormat,
};

use super::super::toolbar::{DeckMode, ToolbarHit};
use super::{
    CaptureOverlay, MonitorImageCache, OverlayPointerOutcome, ToolbarDragController,
    blit_rgba_to_pixmap_1to1_or_scaled, handle_cursor_shape, render::should_show_magnifier_card,
};

#[test]
fn selection_handle_cursor_shapes_map_all_directions() {
    assert_eq!(
        handle_cursor_shape(SelectionHandle::TopLeft, false),
        Shape::NwseResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::BottomRight, true),
        Shape::NwseResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::TopRight, false),
        Shape::NeswResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::BottomLeft, true),
        Shape::NeswResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Top, false),
        Shape::NsResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Bottom, true),
        Shape::NsResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Left, false),
        Shape::EwResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Right, true),
        Shape::EwResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Move, false),
        Shape::Move
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Move, true),
        Shape::Grabbing
    );
}

#[test]
fn toolbar_drag_controller_drags_clamps_double_click_resets_and_auto_resets() {
    let mut ctrl = ToolbarDragController::default();
    let t0 = Instant::now();

    // First press starts a drag without resetting.
    assert!(!ctrl.on_grip_press_at((100.0, 200.0), t0));
    assert!(ctrl.is_dragging());

    // Dragging updates offset and applies clamping.
    assert!(ctrl.on_motion((140.0, 170.0), |(x, y)| (
        x.clamp(-50.0, 50.0),
        y.clamp(-50.0, 50.0)
    )));
    assert_eq!(ctrl.offset, (40.0, -30.0));
    assert!(ctrl.on_release());
    assert!(!ctrl.is_dragging());

    // Double-click within 400ms and 8px resets offset cleanly to (0.0, 0.0).
    let t1 = t0 + Duration::from_millis(500);
    assert!(!ctrl.on_grip_press_at((140.0, 170.0), t1));
    assert!(ctrl.on_release());
    let t2 = t1 + Duration::from_millis(180);
    assert!(ctrl.on_grip_press_at((143.0, 172.0), t2));
    assert_eq!(ctrl.offset, (0.0, 0.0));
    assert!(!ctrl.is_dragging());

    // Dragging again then explicit reset (selection adjust) clears offset.
    assert!(!ctrl.on_grip_press_at((50.0, 50.0), t2 + Duration::from_millis(600)));
    assert!(ctrl.on_motion((75.0, 90.0), |o| o));
    assert_eq!(ctrl.offset, (25.0, 40.0));
    ctrl.reset();
    assert_eq!(ctrl.offset, (0.0, 0.0));
    assert!(!ctrl.is_dragging());
}

#[test]
fn monitor_image_cache_invalidate_clears_base_and_dimmed_pixmaps() {
    let mut cache = MonitorImageCache::new();
    cache.base_pixmap = Pixmap::new(16, 16);
    cache.dimmed_pixmap = Pixmap::new(16, 16);
    assert!(cache.base_pixmap.is_some());
    assert!(cache.dimmed_pixmap.is_some());

    cache.invalidate();
    assert!(cache.base_pixmap.is_none());
    assert!(cache.dimmed_pixmap.is_none());
}

#[test]
fn live_mode_scrim_clears_selection_hole_to_exact_zero_alpha() {
    let mut pixmap = Pixmap::new(100, 80).unwrap();
    pixmap.fill(Color::from_rgba8(10, 12, 16, 118));
    let hole = Rect::from_xywh(20.0, 15.0, 40.0, 30.0).unwrap();
    let mut clear_paint = Paint {
        blend_mode: BlendMode::Source,
        anti_alias: false,
        ..Paint::default()
    };
    clear_paint.set_color(Color::TRANSPARENT);
    pixmap.fill_rect(hole, &clear_paint, Transform::identity(), None);

    let outside = pixmap.pixel(5, 5).unwrap();
    assert_eq!(outside.alpha(), 118);
    let inside = pixmap.pixel(35, 25).unwrap();
    assert_eq!(inside.alpha(), 0);
    assert_eq!(inside.red(), 0);
    assert_eq!(inside.green(), 0);
    assert_eq!(inside.blue(), 0);
}

#[test]
fn overlay_annotate_default_open_toggle_shortcut_and_independent_drags() {
    let mut ov = CaptureOverlay::new(
        1,
        CaptureDelivery::Interactive,
        Vec::new(),
        Vec::new(),
        Some((0, RectI::new(100, 100, 500, 320))),
        AnnotationStyle::default(),
        Vec::new(),
        &RecordConfig::default(),
        false,
        true,
    );

    // 1. Default Overlay state: Photo mode, annotate_open = true (slim strip), no active tool.
    assert_eq!(ov.deck_mode, DeckMode::Photo);
    assert!(ov.annotate_open);
    assert!(ov.photo_annotate_pref);
    assert_eq!(ov.editor.active_tool, None);

    // 2. Selecting Arrow activates drawing mode; toggling [批注] closes palette & preserves doc.
    ov.editor.doc.add(
        AnnotationStyle::default(),
        AnnotationKind::Rect {
            x: 10.0,
            y: 10.0,
            w: 80.0,
            h: 50.0,
        },
    );
    assert!(!ov.select_tool(AnnotationTool::Arrow));
    assert_eq!(ov.editor.active_tool, Some(AnnotationTool::Arrow));

    assert_eq!(ov.toggle_annotate(), OverlayPointerOutcome::None);
    assert!(!ov.annotate_open);
    assert!(!ov.photo_annotate_pref);
    assert_eq!(ov.editor.active_tool, None);
    assert_eq!(ov.editor.doc.len(), 1);

    // Clicking [批注] again reopens AnnotationPalette and restores Arrow.
    assert_eq!(ov.toggle_annotate(), OverlayPointerOutcome::None);
    assert!(ov.annotate_open);
    assert!(ov.photo_annotate_pref);
    assert_eq!(ov.editor.active_tool, Some(AnnotationTool::Arrow));

    // 3. Switching Photo -> Record closes annotate_open, popovers, and live_mode;
    //    returning to Photo restores photo_annotate_pref cleanly!
    ov.editor.color_picker_open = true;
    ov.live_mode = true;
    assert_eq!(
        ov.set_deck_mode(DeckMode::Record),
        OverlayPointerOutcome::SyncLiveInputRegion
    );
    assert_eq!(ov.deck_mode, DeckMode::Record);
    assert!(!ov.annotate_open);
    assert!(!ov.record_popover.open);
    assert!(!ov.live_mode);
    assert!(!ov.editor.color_picker_open);
    assert_eq!(ov.editor.active_tool, None);

    assert_eq!(
        ov.set_deck_mode(DeckMode::Photo),
        OverlayPointerOutcome::None
    );
    assert_eq!(ov.deck_mode, DeckMode::Photo);
    assert!(ov.annotate_open);

    // 4. Pressing an annotation tool shortcut auto-switches back to Photo and opens palette.
    assert_eq!(
        ov.set_deck_mode(DeckMode::Record),
        OverlayPointerOutcome::None
    );
    assert!(!ov.select_tool(AnnotationTool::Ellipse));
    assert_eq!(ov.deck_mode, DeckMode::Photo);
    assert!(ov.annotate_open);
    assert_eq!(ov.editor.active_tool, Some(AnnotationTool::Ellipse));

    // 5. Independent CaptureDeck vs AnnotationPalette drag controllers do not affect each other.
    let t0 = Instant::now();
    assert!(!ov.deck_drag.on_grip_press_at((200.0, 440.0), t0));
    assert!(ov.deck_drag.on_motion((240.0, 460.0), |off| off));
    assert!(ov.deck_drag.on_release());
    assert_eq!(ov.deck_offset(), (40.0, 20.0));
    assert_eq!(ov.toolbar_offset(), (0.0, 0.0));

    assert!(!ov.toolbar_drag.on_grip_press_at((300.0, 80.0), t0));
    assert!(ov.toolbar_drag.on_motion((270.0, 95.0), |off| off));
    assert!(ov.toolbar_drag.on_release());
    assert_eq!(ov.toolbar_offset(), (-30.0, 15.0));
    assert_eq!(ov.deck_offset(), (40.0, 20.0));

    // Double-clicking deck grip resets ONLY deck_drag, preserving toolbar_drag offset.
    let t1 = t0 + Duration::from_millis(500);
    assert!(!ov.deck_drag.on_grip_press_at((240.0, 460.0), t1));
    assert!(ov.deck_drag.on_release());
    assert!(
        ov.deck_drag
            .on_grip_press_at((242.0, 461.0), t1 + Duration::from_millis(120))
    );
    assert_eq!(ov.deck_offset(), (0.0, 0.0));
    assert_eq!(ov.toolbar_offset(), (-30.0, 15.0));
}

fn make_key_event(keysym: Keysym) -> KeyEvent {
    KeyEvent {
        raw_code: 0,
        keysym,
        utf8: None,
        time: 0,
    }
}

#[test]
fn delay_custom_input_typing_clamping_backspace_and_shortcut_suppression() {
    let mut ov = CaptureOverlay::new(
        1,
        CaptureDelivery::Interactive,
        Vec::new(),
        Vec::new(),
        Some((0, RectI::new(100, 100, 500, 320))),
        AnnotationStyle::default(),
        Vec::new(),
        &RecordConfig::default(),
        false,
        true,
    );
    let mods = Modifiers::default();

    // Open Delay Popover and focus custom numeric input.
    assert_eq!(ov.toggle_delay_popover(), OverlayPointerOutcome::None);
    assert!(ov.delay_popover.open);
    ov.delay_popover.focus_input();
    assert!(ov.delay_input_focused());

    // Typing "7" live-applies delay_secs == 7 and consumes the key (suppresses tool shortcut '7').
    assert!(ov.handle_delay_input_key(&make_key_event(Keysym::_7), &mods));
    assert_eq!(ov.delay_popover.delay_secs, 7);
    assert_eq!(ov.delay_popover.input_text, "7");
    assert_eq!(ov.editor.active_tool, None);

    // Backspace clears "7" -> delay_secs == 0.
    assert!(ov.handle_delay_input_key(&make_key_event(Keysym::BackSpace), &mods));
    assert_eq!(ov.delay_popover.delay_secs, 0);
    assert_eq!(ov.delay_popover.input_text, "");

    // Typing "25" live-clamps delay_secs to 15; Enter commits & normalizes input_text to "15".
    assert!(ov.handle_delay_input_key(&make_key_event(Keysym::_2), &mods));
    assert_eq!(ov.delay_popover.delay_secs, 2);
    assert!(ov.handle_delay_input_key(&make_key_event(Keysym::_5), &mods));
    assert_eq!(ov.delay_popover.delay_secs, 15);
    assert_eq!(ov.delay_popover.input_text, "25");

    // Non-digit single-key shortcut like 'r' is also swallowed while delay input is focused.
    assert!(ov.handle_delay_input_key(&make_key_event(Keysym::r), &mods));
    assert_eq!(ov.deck_mode, DeckMode::Photo);
    assert_eq!(ov.editor.active_tool, None);

    // Enter commits, clamps to 15, and releases focus.
    assert!(ov.handle_delay_input_key(&make_key_event(Keysym::Return), &mods));
    assert!(!ov.delay_input_focused());
    assert_eq!(ov.delay_popover.delay_secs, 15);
    assert_eq!(ov.delay_popover.input_text, "15");
    assert!(ov.delay_popover.open);

    // Escape while focused closes the popover cleanly.
    ov.delay_popover.focus_input();
    assert!(ov.handle_delay_input_key(&make_key_event(Keysym::Escape), &mods));
    assert!(!ov.delay_input_focused());
    assert!(!ov.delay_popover.open);
}

#[test]
fn deck_wheel_quick_adjust_and_popover_mutual_exclusivity() {
    let mut ov = CaptureOverlay::new(
        1,
        CaptureDelivery::Interactive,
        Vec::new(),
        Vec::new(),
        Some((0, RectI::new(100, 100, 500, 320))),
        AnnotationStyle::default(),
        Vec::new(),
        &RecordConfig::default(),
        false,
        true,
    );

    // Wheel over Delay Timer accumulates fractional notches (0.5 + 0.5 -> +1) and clamps 0..=15.
    assert!(ov.handle_deck_wheel(ToolbarHit::DeckTimerToggle, 0.5));
    assert_eq!(ov.delay_popover.delay_secs, 0);
    assert!(ov.handle_deck_wheel(ToolbarHit::DeckTimerToggle, 0.5));
    assert_eq!(ov.delay_popover.delay_secs, 1);
    assert!(ov.handle_deck_wheel(ToolbarHit::DeckTimerToggle, -1.0));
    assert_eq!(ov.delay_popover.delay_secs, 0);
    assert!(ov.handle_deck_wheel(ToolbarHit::DeckTimerToggle, -1.0));
    assert_eq!(ov.delay_popover.delay_secs, 0);

    // Wheel over DelayCustomInput & DelayStep(-1)/(1) reuses identical 1s clamped 0..=15 logic
    // and keeps input_text synchronized live.
    assert!(ov.handle_deck_wheel(ToolbarHit::DelayCustomInput, 1.0));
    assert_eq!(ov.delay_popover.delay_secs, 1);
    assert_eq!(ov.delay_popover.input_text, "1");
    assert!(ov.handle_deck_wheel(ToolbarHit::DelayStep(1), 1.0));
    assert_eq!(ov.delay_popover.delay_secs, 2);
    assert_eq!(ov.delay_popover.input_text, "2");
    assert!(ov.handle_deck_wheel(ToolbarHit::DelayStep(-1), -1.0));
    assert_eq!(ov.delay_popover.delay_secs, 1);
    assert_eq!(ov.delay_popover.input_text, "1");
    ov.delay_popover.set_delay(15);
    assert!(ov.handle_deck_wheel(ToolbarHit::DelayCustomInput, 1.0));
    assert_eq!(ov.delay_popover.delay_secs, 15);
    assert_eq!(ov.delay_popover.input_text, "15");
    ov.delay_popover.set_delay(0);
    assert!(ov.handle_deck_wheel(ToolbarHit::DelayStep(-1), -1.0));
    assert_eq!(ov.delay_popover.delay_secs, 0);
    assert_eq!(ov.delay_popover.input_text, "0");

    // Switch to Record mode -> wheel wraps Format circularly & clamps FPS.
    assert_eq!(
        ov.set_deck_mode(DeckMode::Record),
        OverlayPointerOutcome::None
    );
    ov.record_popover.select_format(RecordFormat::Webm);
    assert!(ov.handle_deck_wheel(ToolbarHit::RecordSummaryFormat, 1.0));
    assert_eq!(ov.record_popover.format, RecordFormat::Mp4);
    assert!(ov.handle_deck_wheel(ToolbarHit::RecordSummaryFormat, -1.0));
    assert_eq!(ov.record_popover.format, RecordFormat::Webm);

    ov.record_popover.fps = 60;
    assert!(ov.handle_deck_wheel(ToolbarHit::RecordSummaryFps, 1.0));
    assert_eq!(ov.record_popover.fps, 60);
    assert!(ov.handle_deck_wheel(ToolbarHit::RecordSummaryFps, -1.0));
    assert_eq!(ov.record_popover.fps, 30);

    // Popovers are strictly mutually exclusive.
    assert_eq!(ov.toggle_record_popover(), OverlayPointerOutcome::None);
    assert!(ov.record_popover.open);
    assert!(!ov.delay_popover.open);

    assert_eq!(ov.toggle_delay_popover(), OverlayPointerOutcome::None);
    assert!(ov.delay_popover.open);
    assert!(!ov.record_popover.open);

    assert_eq!(ov.toggle_record_popover(), OverlayPointerOutcome::None);
    assert!(ov.record_popover.open);
    assert!(!ov.delay_popover.open);
}

fn make_checkerboard_rgba(w: u32, h: u32) -> RgbaImage {
    let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for y in 0..h {
        for x in 0..w {
            let v = if (x + y) & 1 == 0 { 240u8 } else { 20u8 };
            pixels.extend_from_slice(&[v, v, v, 255]);
        }
    }
    RgbaImage::new(w, h, pixels).unwrap()
}

#[test]
fn blit_rgba_1to1_or_scaled_preserves_sharpness_within_2px_and_scales_beyond() {
    // 1. Exact 0px diff preserves 1px alternating pattern 1:1 with zero blurring.
    let src_exact = make_checkerboard_rgba(16, 12);
    let pix_exact = blit_rgba_to_pixmap_1to1_or_scaled(&src_exact, 16, 12).unwrap();
    for y in 0..12 {
        for x in 0..16 {
            let expected = if (x + y) & 1 == 0 { 240 } else { 20 };
            let px = pix_exact.pixel(x, y).unwrap();
            assert_eq!(
                (px.red(), px.green(), px.blue(), px.alpha()),
                (expected, expected, expected, 255),
                "0px diff pixel mismatch at ({x}, {y})"
            );
        }
    }

    // 2. -1px / -2px diff (simulating 1.3x fractional scale rounding, e.g. 2559 vs 2560):
    //    preserves crisp 1:1 alternating pixels in [0..15, 0..10] and clamp-extends right/bottom
    //    edges with zero black fringe and zero bilinear blur.
    let src_smaller = make_checkerboard_rgba(15, 10);
    let pix_ext = blit_rgba_to_pixmap_1to1_or_scaled(&src_smaller, 16, 12).unwrap();
    for y in 0..10 {
        for x in 0..15 {
            let expected = if (x + y) & 1 == 0 { 240 } else { 20 };
            let px = pix_ext.pixel(x, y).unwrap();
            assert_eq!(
                (px.red(), px.green(), px.blue(), px.alpha()),
                (expected, expected, expected, 255),
                "overlap pixel blurred at ({x}, {y})"
            );
        }
        // Right edge column x=15 extends x=14 cleanly (never black 0).
        let edge_src = pix_ext.pixel(14, y).unwrap();
        let edge_ext = pix_ext.pixel(15, y).unwrap();
        assert_eq!(edge_ext, edge_src, "right edge seam mismatch at row {y}");
    }
    // Bottom extended rows y=10,11 clamp-extend row y=9 (including bottom-right corner).
    for y in 10..12 {
        for x in 0..16 {
            assert_eq!(
                pix_ext.pixel(x, y).unwrap(),
                pix_ext.pixel(x, 9).unwrap(),
                "bottom edge seam mismatch at ({x}, {y})"
            );
        }
    }

    // 3. +1px / +2px diff crops right/bottom excess while preserving 1:1 pixels.
    let src_larger = make_checkerboard_rgba(17, 14);
    let pix_crop = blit_rgba_to_pixmap_1to1_or_scaled(&src_larger, 16, 12).unwrap();
    for y in 0..12 {
        for x in 0..16 {
            let expected = if (x + y) & 1 == 0 { 240 } else { 20 };
            let px = pix_crop.pixel(x, y).unwrap();
            assert_eq!(
                (px.red(), px.green(), px.blue(), px.alpha()),
                (expected, expected, expected, 255),
                "+1/+2px crop pixel mismatch at ({x}, {y})"
            );
        }
    }

    // 4. Diff > 2px falls through to smooth bilinear scaling and fills the entire target.
    let src_small = make_checkerboard_rgba(16, 12);
    let pix_scaled = blit_rgba_to_pixmap_1to1_or_scaled(&src_small, 24, 18).unwrap();
    assert_eq!((pix_scaled.width(), pix_scaled.height()), (24, 18));
    let has_interpolated = pix_scaled
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .any(|p| p[3] == 255 && p[0] > 20 && p[0] < 240);
    assert!(
        has_interpolated,
        "expected >2px diff to use smooth bilinear scaling"
    );
    assert!(
        pix_scaled
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255),
        "scaled pixmap must cover every target pixel"
    );
}

#[test]
fn magnifier_card_is_hidden_during_selection_and_shown_only_for_eyedropper() {
    // Normal selection states (eyedropper_active == false) never show the magnifier card.
    assert!(!should_show_magnifier_card(
        false, true, false, true, false, false
    ));
    // Explicitly activating Eyedropper shows the magnifier card on canvas.
    assert!(should_show_magnifier_card(
        false, true, false, true, false, true
    ));
    // Suppressed over toolbar, in live mode, during text editing, or when cursor is elsewhere.
    assert!(!should_show_magnifier_card(
        true, true, false, true, false, true
    ));
    assert!(!should_show_magnifier_card(
        false, false, false, true, false, true
    ));
    assert!(!should_show_magnifier_card(
        false, true, true, true, false, true
    ));
    assert!(!should_show_magnifier_card(
        false, true, false, false, false, true
    ));
    assert!(!should_show_magnifier_card(
        false, true, false, true, true, true
    ));
}

#[test]
fn overlay_selection_resize_and_nudge_keep_annotations_anchored_to_desktop_pixels() {
    use crate::annotate::LoupeShape;
    use crate::geometry::{apply_selection_handle, nudge_selection};

    let bounds = RectI::new(0, 0, 1920, 1080);
    let mut rect = RectI::new(200, 150, 400, 300);
    let mut ov = CaptureOverlay::new(
        1,
        CaptureDelivery::Interactive,
        Vec::new(),
        Vec::new(),
        Some((0, rect)),
        AnnotationStyle::default(),
        Vec::new(),
        &RecordConfig::default(),
        false,
        true,
    );

    // Draw a Rect at desktop (240, 200) -> local (40, 50)
    // and a Callout Loupe with src=(260, 230), view=(360, 270) -> local src=(60, 80), view=(160, 120).
    ov.editor.doc.add(
        AnnotationStyle::default(),
        AnnotationKind::Rect {
            x: 40.0,
            y: 50.0,
            w: 80.0,
            h: 60.0,
        },
    );
    ov.editor.doc.add(
        AnnotationStyle::default(),
        AnnotationKind::Loupe {
            shape: LoupeShape::Ellipse,
            src_cx: 60.0,
            src_cy: 80.0,
            src_rx: 18.0,
            src_ry: 18.0,
            view_cx: 160.0,
            view_cy: 120.0,
            zoom: 2.5,
        },
    );
    // Also place a live draft and an active TextEditSession anchored at desktop (300, 250).
    ov.editor.draft = Some(crate::annotate::Annotation {
        id: 0,
        style: AnnotationStyle::default(),
        kind: AnnotationKind::Line {
            x0: 100.0,
            y0: 100.0,
            x1: 150.0,
            y1: 140.0,
        },
    });
    ov.editor.text_session = Some(super::super::editor::TextEditSession::new_at(
        100.0,
        100.0,
        AnnotationStyle::default(),
    ));

    let assert_desktop_locked = |ov: &CaptureOverlay, cur: RectI| {
        match ov.editor.doc.get(0).unwrap().kind {
            AnnotationKind::Rect { x, y, .. } => {
                assert!((cur.x as f32 + x - 240.0).abs() < 1e-3);
                assert!((cur.y as f32 + y - 200.0).abs() < 1e-3);
            }
            _ => panic!("expected rect"),
        }
        if let Some(item) = ov.editor.doc.get(1) {
            match item.kind {
                AnnotationKind::Loupe {
                    src_cx,
                    src_cy,
                    view_cx,
                    view_cy,
                    ..
                } => {
                    assert!((cur.x as f32 + src_cx - 260.0).abs() < 1e-3);
                    assert!((cur.y as f32 + src_cy - 230.0).abs() < 1e-3);
                    assert!((cur.x as f32 + view_cx - 360.0).abs() < 1e-3);
                    assert!((cur.y as f32 + view_cy - 270.0).abs() < 1e-3);
                }
                _ => panic!("expected loupe"),
            }
        }
        if let Some(draft) = &ov.editor.draft {
            match draft.kind {
                AnnotationKind::Line { x0, y0, x1, y1 } => {
                    assert!((cur.x as f32 + x0 - 300.0).abs() < 1e-3);
                    assert!((cur.y as f32 + y0 - 250.0).abs() < 1e-3);
                    assert!((cur.x as f32 + x1 - 350.0).abs() < 1e-3);
                    assert!((cur.y as f32 + y1 - 290.0).abs() < 1e-3);
                }
                _ => panic!("expected draft line"),
            }
        }
        if let Some(ts) = &ov.editor.text_session {
            assert!((cur.x as f32 + ts.canvas_x - 300.0).abs() < 1e-3);
            assert!((cur.y as f32 + ts.canvas_y - 250.0).abs() < 1e-3);
        }
    };

    // Drag EVERY handle that moves or resizes the selection, plus arrow-key nudges.
    for (handle, dx, dy) in [
        (SelectionHandle::TopLeft, -30, -25),
        (SelectionHandle::Left, 15, 0),
        (SelectionHandle::Top, 0, 20),
        (SelectionHandle::BottomLeft, -10, 35),
        (SelectionHandle::TopRight, 40, -15),
        (SelectionHandle::Right, -20, 0),
        (SelectionHandle::Bottom, 0, -10),
        (SelectionHandle::BottomRight, 25, 25),
        (SelectionHandle::Move, 45, -30),
    ] {
        let next = apply_selection_handle(rect, handle, dx, dy, bounds);
        ov.apply_selection_rect_change(rect, next);
        rect = next;
        assert_desktop_locked(&ov, rect);
    }

    // Keyboard nudge move & resize.
    for (dx, dy, resize) in [(10, -5, false), (-15, 12, false), (20, 15, true)] {
        let next = nudge_selection(rect, dx, dy, resize, bounds);
        ov.apply_selection_rect_change(rect, next);
        rect = next;
        assert_desktop_locked(&ov, rect);
    }

    // Undo and Redo AFTER all those resizes still keep every annotation locked at desktop coords!
    assert!(ov.editor.undo());
    assert_eq!(ov.editor.doc.len(), 1);
    assert_desktop_locked(&ov, rect);

    assert!(ov.editor.redo());
    assert_eq!(ov.editor.doc.len(), 2);
    assert_desktop_locked(&ov, rect);
}
