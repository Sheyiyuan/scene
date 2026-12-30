use smithay_client_toolkit::seat::keyboard::{KeyEvent, Keysym, Modifiers};
use tiny_skia::Pixmap;

use crate::{
    annotate::{
        AnnotationKind, AnnotationTool, COLOR_CYAN, LoupeShape, PreviewViewport, is_loupe_callout,
    },
    image_io::RgbaImage,
    text::TextEngine,
    wayland::toolbar::{ColorChannel, FONT_VISIBLE_ROWS, FontPickerEntry, SliderKind, ToolbarHit},
};

use super::*;

#[test]
fn draw_loupe_then_pull_into_callout_and_update_zoom() {
    let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Loupe));

    // 1. Click to place in-place Loupe at (100, 100).
    assert_eq!(
        ed.on_press(100.0, 100.0, 400.0, 300.0),
        EditorPointerEvent::Handled
    );
    assert!(ed.on_release());
    assert_eq!(ed.doc.len(), 1);
    assert_eq!(ed.selected_item, Some(0));

    // 2. Immediately grab the lens and drag it to (220, 140) -> converts to Callout mode!
    assert_eq!(
        ed.on_press(100.0, 100.0, 400.0, 300.0),
        EditorPointerEvent::Handled
    );
    assert!(ed.on_motion(220.0, 140.0, false));
    assert!(ed.on_release());

    let AnnotationKind::Loupe {
        src_cx,
        src_cy,
        view_cx,
        view_cy,
        zoom,
        ..
    } = ed.doc.get(0).unwrap().kind
    else {
        panic!("expected loupe");
    };
    assert!((src_cx - 100.0).abs() < 0.1);
    assert!((src_cy - 100.0).abs() < 0.1);
    assert!((view_cx - 220.0).abs() < 0.1);
    assert!((view_cy - 140.0).abs() < 0.1);
    assert!(is_loupe_callout(src_cx, src_cy, view_cx, view_cy));
    assert!((zoom - 2.5).abs() < 0.01);

    // 3. Change magnification to 4.0x via attribute pill -> updates selected Loupe live.
    ed.set_loupe_zoom(4.0);
    let AnnotationKind::Loupe { zoom: z2, .. } = ed.doc.get(0).unwrap().kind else {
        panic!("expected loupe");
    };
    assert!((z2 - 4.0).abs() < 0.01);

    // 4. Undo collapses zoom, then drag, then creation cleanly.
    assert!(ed.undo());
    assert!(ed.undo());
    assert!(ed.undo());
    assert!(ed.doc.is_empty());
}

#[test]
fn text_session_ime_commit_reedit_and_render_caret() {
    let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Text));
    assert_eq!(
        ed.on_press(50.0, 60.0, 400.0, 300.0),
        EditorPointerEvent::StartedTextEdit
    );
    assert!(ed.is_text_editing());

    // Simulate Fcitx5 preedit + commit.
    {
        let ts = ed.text_session.as_mut().unwrap();
        ts.ime.queue_preedit(Some("nihao".to_string()), 5, 5);
        ts.ime.on_done(1);
    }

    // Render with active preedit onto a pixmap and verify CaretRectLogical is computed.
    let base = RgbaImage::new(400, 300, vec![40u8; 400 * 300 * 4]).unwrap();
    let mut pix = Pixmap::new(400, 300).unwrap();
    let mut text_engine = TextEngine::new();
    let vp = PreviewViewport {
        dst_x: 10.0,
        dst_y: 20.0,
        base_logical_w: 400.0,
        base_logical_h: 300.0,
        zoom: 1.0,
        scale: 1.0,
        flip_h: false,
        dst_phys_rect: None,
        clip_corner_radius: 0.0,
    };
    let caret = ed
        .render_on_pixmap(&mut pix, &base, &vp, true, &mut text_engine)
        .expect("caret rect expected");
    assert!(caret.x >= 60);
    assert_eq!(caret.y, 80);
    assert!(caret.h >= 14);

    // Commit text from IME and finish session.
    {
        let ts = ed.text_session.as_mut().unwrap();
        ts.ime.queue_commit(Some("你好\n世界".to_string()));
        ts.ime.on_done(2);
    }
    assert!(ed.commit_text_session());
    assert!(!ed.is_text_editing());
    assert_eq!(ed.doc.len(), 1);

    // Update color of selected text item live.
    ed.set_color(COLOR_CYAN);
    assert_eq!(ed.doc.get(0).unwrap().style.color, COLOR_CYAN);
}

#[test]
fn step_badge_increments_and_delete_works() {
    let mut ed = CanvasEditor::new(false, Some(AnnotationTool::StepBadge));
    ed.on_press(20.0, 20.0, 200.0, 200.0);
    ed.on_press(60.0, 20.0, 200.0, 200.0);
    assert_eq!(ed.doc.len(), 2);
    assert!(matches!(
        ed.doc.get(0).unwrap().kind,
        AnnotationKind::StepBadge { number: 1, .. }
    ));
    assert!(matches!(
        ed.doc.get(1).unwrap().kind,
        AnnotationKind::StepBadge { number: 2, .. }
    ));
    assert!(ed.delete_selected());
    assert_eq!(ed.doc.len(), 1);
}

#[test]
fn loupe_source_first_drag_create_quick_click_zoom_and_resize() {
    use crate::annotate::loupe_view_radii;

    let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Loupe));
    ed.set_loupe_shape(LoupeShape::RoundedRect);

    // 1. Press does not pop up an intrusive draft immediately.
    assert_eq!(
        ed.on_press(100.0, 80.0, 2000.0, 1200.0),
        EditorPointerEvent::Handled
    );
    assert!(ed.draft.is_none());

    // 2. Dragging across (100,80)..(180,140) defines the exact SOURCE region:
    //    src_cx=140, src_cy=110, src_rx=40, src_ry=30 -> at 2.5x, view=(100, 75)!
    assert!(ed.on_motion(180.0, 140.0, false));
    assert!(matches!(
        ed.draft.as_ref().map(|a| &a.kind),
        Some(AnnotationKind::Loupe {
            shape: LoupeShape::RoundedRect,
            ..
        })
    ));
    assert!(ed.on_release());
    assert_eq!(ed.doc.len(), 1);
    assert_eq!(ed.selected_item, Some(0));

    let AnnotationKind::Loupe {
        shape,
        src_cx,
        src_cy,
        src_rx,
        src_ry,
        view_cx,
        view_cy,
        zoom,
    } = ed.doc.get(0).unwrap().kind
    else {
        panic!("expected loupe");
    };
    assert_eq!(shape, LoupeShape::RoundedRect);
    assert!((src_cx - 140.0).abs() < 0.1);
    assert!((src_cy - 110.0).abs() < 0.1);
    assert!((src_rx - 40.0).abs() < 0.1);
    assert!((src_ry - 30.0).abs() < 0.1);
    assert!((view_cx - 140.0).abs() < 0.1);
    assert!((view_cy - 110.0).abs() < 0.1);
    let (vx, vy) = loupe_view_radii(src_rx, src_ry, zoom);
    assert!((vx - 100.0).abs() < 0.1);
    assert!((vy - 75.0).abs() < 0.1);

    // 3. Changing zoom to 4.0x keeps src_rx/src_ry untouched while scaling view to (160, 120).
    ed.set_loupe_zoom(4.0);
    let AnnotationKind::Loupe {
        src_rx: srx_after_zoom,
        src_ry: sry_after_zoom,
        zoom: z2,
        ..
    } = ed.doc.get(0).unwrap().kind
    else {
        panic!("expected loupe");
    };
    assert!((srx_after_zoom - 40.0).abs() < 0.1);
    assert!((sry_after_zoom - 30.0).abs() < 0.1);
    let (vx2, vy2) = loupe_view_radii(srx_after_zoom, sry_after_zoom, z2);
    assert!((vx2 - 160.0).abs() < 0.1);
    assert!((vy2 - 120.0).abs() < 0.1);

    // 4. Grab the bottom-right ResizeHandle at (140+160, 110+120) = (300, 230) and drag to (740, 510):
    //    view half-extents become (600, 400) -> src half-extents become (150, 100) at 4x!
    assert_eq!(
        ed.on_press(300.0, 230.0, 2000.0, 1200.0),
        EditorPointerEvent::Handled
    );
    assert!(ed.is_resizing_loupe());
    assert!(ed.on_motion(740.0, 510.0, false));
    assert!(ed.on_release());
    assert!(!ed.is_resizing_loupe());

    let AnnotationKind::Loupe {
        src_rx: srx3,
        src_ry: sry3,
        ..
    } = ed.doc.get(0).unwrap().kind
    else {
        panic!("expected loupe");
    };
    assert!((srx3 - 150.0).abs() < 0.5);
    assert!((sry3 - 100.0).abs() < 0.5);

    // 5. Quick click without drag creates default RoundedRect source (36, 22) -> 180x110 view at 2.5x.
    let mut ed2 = CanvasEditor::new(false, Some(AnnotationTool::Loupe));
    ed2.set_loupe_shape(LoupeShape::RoundedRect);
    ed2.on_press(400.0, 300.0, 1000.0, 800.0);
    ed2.on_release();
    let AnnotationKind::Loupe {
        shape: s2,
        src_rx: qrx,
        src_ry: qry,
        ..
    } = ed2.doc.get(0).unwrap().kind
    else {
        panic!("expected loupe");
    };
    assert_eq!(s2, LoupeShape::RoundedRect);
    assert!((qrx - 36.0).abs() < 0.1);
    assert!((qry - 22.0).abs() < 0.1);
}

#[test]
fn independent_stroke_fill_channel_and_picker_drag_collapse_to_single_undo() {
    use crate::geometry::RectI;
    use crate::wayland::toolbar::{ToolbarLayout, ToolbarMode};

    let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Rect));
    ed.on_press(20.0, 20.0, 400.0, 300.0);
    ed.on_motion(120.0, 90.0, false);
    ed.on_release();
    assert_eq!(ed.doc.len(), 1);
    assert_eq!(ed.doc.get(0).unwrap().style.fill_color[3], 0);

    ed.select_tool(AnnotationTool::Select, false);
    ed.on_press(70.0, 20.0, 400.0, 300.0);
    ed.on_release();
    assert_eq!(ed.selected_item, Some(0));

    let text_engine = TextEngine::new();

    // Clicking inactive Fill slot immediately switches to Fill AND opens HSV picker!
    ed.apply_toolbar_hit(ToolbarHit::ColorSlot(ColorChannel::Fill), &text_engine);
    assert_eq!(ed.active_color_channel, ColorChannel::Fill);
    assert!(ed.color_picker_open);
    ed.apply_toolbar_hit(ToolbarHit::PickerPreset(4), &text_engine); // Cyan
    let fill_after = ed.doc.get(0).unwrap().style.effective_fill_color();
    assert_eq!(&fill_after[..3], &[56, 189, 248]);
    assert_eq!(fill_after[3], 0);
    // Stroke color must remain untouched (vivid red #ef4444) when editing Fill!
    assert_eq!(&ed.doc.get(0).unwrap().style.color[..3], &[239, 68, 68]);
    assert!(!ed.doc.get(0).unwrap().style.link_fill_color);

    // Clicking active Fill slot again toggles the picker closed.
    ed.apply_toolbar_hit(ToolbarHit::ColorSlot(ColorChannel::Fill), &text_engine);
    assert!(!ed.color_picker_open);

    // Eyedropper samples into active Fill channel, auto-exits eyedropper, and supports Undo!
    ed.apply_toolbar_hit(ToolbarHit::Eyedropper, &text_engine);
    assert!(ed.eyedropper_active);
    assert!(ed.apply_eyedropper_rgb(0xF5, 0xB8, 0x2E));
    assert!(!ed.eyedropper_active);
    assert_eq!(
        &ed.doc.get(0).unwrap().style.effective_fill_color()[..3],
        &[0xF5, 0xB8, 0x2E]
    );
    assert_eq!(&ed.doc.get(0).unwrap().style.color[..3], &[239, 68, 68]);
    assert!(ed.undo());
    assert_eq!(
        &ed.doc.get(0).unwrap().style.effective_fill_color()[..3],
        &[56, 189, 248]
    );

    // Adjust independent FillOpacity slider to 50% (128).
    let tb_state = ed.toolbar_state();
    let layout = ToolbarLayout::compute_for_overlay(
        RectI::new(20, 20, 400, 300),
        1280,
        720,
        ToolbarMode::Overlay,
        &tb_state,
    );
    let fop = layout.slider(SliderKind::FillOpacity).unwrap();
    assert!(ed.begin_toolbar_drag(
        &layout,
        ToolbarHit::Slider(SliderKind::FillOpacity),
        (fop.x_from_value(50.0) as f64, fop.center_y as f64),
    ));
    assert!(ed.end_toolbar_drag());
    assert_eq!(ed.doc.get(0).unwrap().style.fill_color[3], 128);
    assert_eq!(ed.doc.get(0).unwrap().style.color[3], 255);

    // Toggling LinkFillColor on syncs fill RGB to stroke RGB; toggling off restores Cyan!
    ed.apply_toolbar_hit(ToolbarHit::LinkFillColor, &text_engine);
    assert!(ed.doc.get(0).unwrap().style.link_fill_color);
    assert_eq!(
        &ed.doc.get(0).unwrap().style.effective_fill_color()[..3],
        &ed.doc.get(0).unwrap().style.color[..3]
    );
    ed.apply_toolbar_hit(ToolbarHit::LinkFillColor, &text_engine);
    assert!(!ed.doc.get(0).unwrap().style.link_fill_color);
    assert_eq!(
        &ed.doc.get(0).unwrap().style.effective_fill_color()[..3],
        &[56, 189, 248]
    );

    // Dragging the StrokeWidth slider across multiple motion steps collapses into a single undo!
    let sl = layout.slider(SliderKind::StrokeWidth).unwrap();
    let x0 = sl.x_from_value(0.0);
    assert!(ed.begin_toolbar_drag(
        &layout,
        ToolbarHit::Slider(SliderKind::StrokeWidth),
        (sl.x_from_value(8.0) as f64, sl.center_y as f64),
    ));
    assert!(ed.update_toolbar_drag(&layout, (x0 as f64, sl.center_y as f64)));
    assert!(ed.end_toolbar_drag());
    assert_eq!(ed.doc.get(0).unwrap().style.stroke_width, 0.0);

    // Single undo restores stroke_width from before the entire slider drag.
    assert!(ed.undo());
    assert!((ed.doc.get(0).unwrap().style.stroke_width - 3.5).abs() < 0.01);
}

#[test]
fn shift_constrains_square_circle_45deg_arrow_and_loupe_resize() {
    // 1. Shift constrains Rect to exact square (even when toggling Shift mid-drag!).
    let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Rect));
    ed.on_press(10.0, 20.0, 500.0, 500.0);
    ed.on_motion(110.0, 60.0, false);
    assert!(ed.update_shift_modifier(true));
    ed.on_release();
    match ed.doc.get(0).unwrap().kind {
        AnnotationKind::Rect { w, h, .. } => {
            assert!((w - 100.0).abs() < 0.1);
            assert!((h - 100.0).abs() < 0.1);
        }
        _ => panic!("expected rect"),
    }

    // 2. Shift snaps Arrow to 45° multiples while preserving length.
    ed.select_tool(AnnotationTool::Arrow, false);
    ed.on_press(100.0, 100.0, 500.0, 500.0);
    ed.on_motion(200.0, 110.0, true);
    ed.on_release();
    match ed.doc.get(1).unwrap().kind {
        AnnotationKind::Arrow { x0, y0, x1, y1 } => {
            assert!((y1 - y0).abs() < 0.1);
            assert!((x1 - x0 - 100.0_f32.hypot(10.0)).abs() < 0.2);
        }
        _ => panic!("expected arrow"),
    }

    // 3. Free-aspect Ellipse Loupe without Shift vs Circle with Shift.
    ed.select_tool(AnnotationTool::Loupe, false);
    ed.set_loupe_shape(LoupeShape::Ellipse);
    ed.on_press(50.0, 50.0, 800.0, 600.0);
    ed.on_motion(170.0, 110.0, false);
    ed.on_release();
    match ed.doc.get(2).unwrap().kind {
        AnnotationKind::Loupe {
            shape,
            src_rx,
            src_ry,
            ..
        } => {
            assert_eq!(shape, LoupeShape::Ellipse);
            assert!((src_rx - 60.0).abs() < 0.1);
            assert!((src_ry - 30.0).abs() < 0.1);
        }
        _ => panic!("expected ellipse loupe"),
    }

    // Constrain to circle with Shift while dragging new Ellipse Loupe.
    ed.on_press(200.0, 200.0, 800.0, 600.0);
    ed.on_motion(320.0, 240.0, true);
    ed.on_release();
    match ed.doc.get(3).unwrap().kind {
        AnnotationKind::Loupe {
            shape,
            src_rx,
            src_ry,
            ..
        } => {
            assert_eq!(shape, LoupeShape::Ellipse);
            assert!((src_rx - 60.0).abs() < 0.1);
            assert!((src_ry - 60.0).abs() < 0.1);
        }
        _ => panic!("expected circle loupe"),
    }

    // 4. Toggle loupe magnification badge via toolbar hit and undo.
    let text_engine = TextEngine::new();
    assert!(ed.doc.get(3).unwrap().style.loupe_show_badge);
    let out = ed.apply_toolbar_hit(ToolbarHit::LoupeBadgeToggle, &text_engine);
    assert!(out.handled);
    assert!(!ed.doc.get(3).unwrap().style.loupe_show_badge);
    assert!(ed.undo());
    assert!(ed.doc.get(3).unwrap().style.loupe_show_badge);

    // 5. Line tool draws straight segment with Shift 45° snap and hit-tests cleanly.
    ed.select_tool(AnnotationTool::Line, false);
    ed.on_press(20.0, 20.0, 500.0, 500.0);
    ed.on_motion(120.0, 112.0, true); // ~42.6° -> snaps cleanly to 45° diagonal
    ed.on_release();
    match ed.doc.get(4).unwrap().kind {
        AnnotationKind::Line { x0, y0, x1, y1 } => {
            assert!(((x1 - x0) - (y1 - y0)).abs() < 0.2);
            assert_eq!(
                ed.doc.hit_test((x0 + x1) * 0.5, (y0 + y1) * 0.5, 4.0),
                Some((4, None))
            );
        }
        _ => panic!("expected line"),
    }
}

fn key_evt(keysym: Keysym, utf8: Option<&str>) -> KeyEvent {
    KeyEvent {
        time: 0,
        raw_code: 0,
        keysym,
        utf8: utf8.map(str::to_owned),
    }
}

#[test]
fn font_picker_keyboard_navigation_search_scrolling_mutual_exclusivity_and_undo() {
    let text_engine = TextEngine::new();
    let mut ed = CanvasEditor::new(false, Some(AnnotationTool::Text));
    let mods = Modifiers::default();

    // Start a live TextEditSession so we can verify Escape on font picker does NOT discard it.
    assert_eq!(
        ed.on_press(40.0, 50.0, 400.0, 300.0),
        EditorPointerEvent::StartedTextEdit
    );
    ed.text_session
        .as_mut()
        .unwrap()
        .ime
        .insert_text("示例文字");

    // Open HSV color picker first, then click FontButton -> HSV color picker must close!
    ed.apply_toolbar_hit(ToolbarHit::ColorSlot(ColorChannel::Stroke), &text_engine);
    assert!(ed.color_picker_open);
    assert!(!ed.is_font_picker_open());

    let open_out = ed.apply_toolbar_hit(ToolbarHit::FontButton, &text_engine);
    assert!(open_out.handled && open_out.ime_retarget);
    assert!(ed.is_font_picker_open());
    assert!(!ed.color_picker_open);
    // Row 0 is always "默认字体" (None) when query is empty.
    assert_eq!(ed.font_picker.entries[0].family, None);

    // Escape closes font picker WITHOUT discarding the active TextEditSession!
    assert_eq!(
        ed.handle_font_picker_key(&key_evt(Keysym::Escape, None), &mods, &text_engine),
        FontKeyOutcome::Closed
    );
    assert!(!ed.is_font_picker_open());
    assert!(ed.is_text_editing());
    assert_eq!(ed.text_session.as_ref().unwrap().ime.text(), "示例文字");

    // Re-open font picker; opening HSV ColorSlot closes font picker mutually exclusively.
    ed.apply_toolbar_hit(ToolbarHit::FontButton, &text_engine);
    assert!(ed.is_font_picker_open());
    ed.apply_toolbar_hit(ToolbarHit::ColorSlot(ColorChannel::Stroke), &text_engine);
    assert!(ed.color_picker_open);
    assert!(!ed.is_font_picker_open());

    // Re-open font picker and test Down / Up / Enter / Search / Scrolling.
    ed.apply_toolbar_hit(ToolbarHit::FontButton, &text_engine);
    assert!(ed.is_font_picker_open());

    // Populate a deterministic list to verify scroll & keyboard navigation independent of host fonts.
    ed.font_picker.entries = (0..16)
        .map(|i| FontPickerEntry {
            family: if i == 0 {
                None
            } else {
                Some(format!("MockFont {i:02}"))
            },
            is_recent: false,
        })
        .collect();
    ed.font_picker.highlighted = 0;
    ed.font_picker.scroll_offset = 0;

    // Scroll down with mouse wheel (`steps < 0.0` scrolls down by 2 rows per detent).
    assert!(ed.scroll_font_picker(-1.0));
    assert_eq!(ed.font_picker.scroll_offset, 2);
    assert!(ed.scroll_font_picker(1.0));
    assert_eq!(ed.font_picker.scroll_offset, 0);

    // PageDown moves highlight by FONT_VISIBLE_ROWS and auto-scrolls into view.
    assert_eq!(
        ed.handle_font_picker_key(&key_evt(Keysym::Page_Down, None), &mods, &text_engine),
        FontKeyOutcome::Updated {
            query_changed: false
        }
    );
    assert_eq!(ed.font_picker.highlighted, FONT_VISIBLE_ROWS);
    assert!(ed.font_picker.scroll_offset >= 1);

    // Up moves highlight back by 1, Enter applies it to live TextEditSession + default style + recents.
    assert_eq!(
        ed.handle_font_picker_key(&key_evt(Keysym::Up, None), &mods, &text_engine),
        FontKeyOutcome::Updated {
            query_changed: false
        }
    );
    let expected_fam = ed.font_picker.entries[ed.font_picker.highlighted]
        .family
        .clone();
    assert_eq!(
        ed.handle_font_picker_key(&key_evt(Keysym::Return, None), &mods, &text_engine),
        FontKeyOutcome::Applied
    );
    assert!(!ed.is_font_picker_open());
    assert_eq!(ed.style.font_family, expected_fam);
    assert_eq!(
        ed.text_session.as_ref().unwrap().style.font_family,
        expected_fam
    );
    assert_eq!(ed.recent_fonts.first().cloned(), expected_fam);

    // Commit text session -> Text annotation keeps the chosen font_family.
    assert!(ed.commit_text_session());
    assert_eq!(ed.selected_item, Some(0));
    assert_eq!(ed.doc.get(0).unwrap().style.font_family, expected_fam);
    assert!(matches!(
        &ed.doc.get(0).unwrap().kind,
        AnnotationKind::Text { font_family, .. } if *font_family == expected_fam
    ));

    // Change font on committed selected Text item -> Undo restores previous font!
    ed.set_font_family(Some("AnotherFont".to_owned()));
    assert_eq!(
        ed.doc.get(0).unwrap().style.font_family.as_deref(),
        Some("AnotherFont")
    );
    assert_eq!(ed.recent_fonts[0], "AnotherFont");
    assert!(ed.undo());
    assert_eq!(ed.doc.get(0).unwrap().style.font_family, expected_fam);
    assert!(ed.redo());
    assert_eq!(
        ed.doc.get(0).unwrap().style.font_family.as_deref(),
        Some("AnotherFont")
    );

    // Search typing & Ctrl+U clear work cleanly and filter "默认" / nonexistent queries.
    ed.apply_toolbar_hit(ToolbarHit::FontButton, &text_engine);
    assert_eq!(
        ed.handle_font_picker_key(
            &key_evt(Keysym::z, Some("zzz_no_such_font")),
            &mods,
            &text_engine
        ),
        FontKeyOutcome::Updated {
            query_changed: true
        }
    );
    assert!(ed.font_picker.entries.is_empty());

    let ctrl_mods = Modifiers {
        ctrl: true,
        ..Modifiers::default()
    };
    assert_eq!(
        ed.handle_font_picker_key(&key_evt(Keysym::u, None), &ctrl_mods, &text_engine),
        FontKeyOutcome::Updated {
            query_changed: true
        }
    );
    assert!(ed.font_picker.search.text().is_empty());
    assert_eq!(ed.font_picker.entries[0].family, None);

    // Searching "默认" retains the "默认字体" row!
    assert_eq!(
        ed.handle_font_picker_key(&key_evt(Keysym::d, Some("默认")), &mods, &text_engine),
        FontKeyOutcome::Updated {
            query_changed: true
        }
    );
    assert_eq!(ed.font_picker.entries[0].family, None);
}
