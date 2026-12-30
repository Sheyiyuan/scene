use std::time::Duration;

use tiny_skia::Pixmap;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    action::{Action, Keymap},
    annotate::{AnnotationDoc, AnnotationKind, AnnotationStyle, AnnotationTool},
    geometry::{MonitorRect, PinTransform, physical_size},
    image_io::RgbaImage,
    text::TextEngine,
    theme::IconKind,
};

use super::{
    PIN_SHADOW_PAD, PinWindow,
    menu::{
        MENU_CARD_W, MENU_PAD_X, MENU_PAD_Y, MENU_ROW_H, MENU_SEP_H, MENU_SHADOW_PAD,
        build_menu_entries, compute_menu_margins, hit_test_menu_entries, menu_card_height,
        menu_surface_size, render_menu_pixmap,
    },
    render::{collapsed_thumbnail_rect, effective_pin_alpha},
    scroll_steps,
    toolbar_surface::{
        PIN_TOOLBAR_PAD, PIN_TOOLBAR_TOP_EXTRA, compute_pin_toolbar_position_for_transform,
    },
    window::{
        CLOSE_BADGE_OFFSET, apply_center_zoom_transform, is_within_double_click_window,
        reset_zoom_transform,
    },
};

fn sample_rgba(w: u32, h: u32) -> RgbaImage {
    let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for y in 0..h {
        for x in 0..w {
            pixels.extend_from_slice(&[
                ((x * 37) % 256) as u8,
                ((y * 53) % 256) as u8,
                (((x + y) * 19) % 256) as u8,
                255,
            ]);
        }
    }
    RgbaImage::new(w, h, pixels).unwrap()
}

fn quadrant_rgba() -> RgbaImage {
    // 4x2 physical pixels: left half red/green, right half blue/yellow.
    let pixels = vec![
        // Row 0
        255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255, // Row 1
        0, 255, 0, 255, 0, 255, 0, 255, 255, 255, 0, 255, 255, 255, 0, 255,
    ];
    RgbaImage::new(4, 2, pixels).unwrap()
}

fn has_visible_pixels(pixmap: &Pixmap) -> bool {
    pixmap.data().as_chunks::<4>().0.iter().any(|px| px[3] > 0)
}

#[test]
fn scroll_steps_handles_value120_discrete_and_continuous_axes() {
    // value120 takes precedence over discrete and absolute.
    assert_eq!(scroll_steps(-120, 5, 90.0), Some(1.0));
    assert_eq!(scroll_steps(240, -2, -30.0), Some(-2.0));
    assert_eq!(scroll_steps(-60, 0, 0.0), Some(0.5));

    // discrete takes precedence when value120 == 0.
    assert_eq!(scroll_steps(0, -1, 45.0), Some(1.0));
    assert_eq!(scroll_steps(0, 3, -45.0), Some(-3.0));

    // continuous absolute axis converts with /15.0 and clamps to [-3.0, 3.0].
    assert_eq!(scroll_steps(0, 0, -15.0), Some(1.0));
    assert_eq!(scroll_steps(0, 0, 30.0), Some(-2.0));
    assert_eq!(scroll_steps(0, 0, -120.0), Some(3.0));
    assert_eq!(scroll_steps(0, 0, 120.0), Some(-3.0));

    // Deadzone near zero yields None.
    assert_eq!(scroll_steps(0, 0, 0.0), None);
    assert_eq!(scroll_steps(0, 0, 0.01), None);
    assert_eq!(scroll_steps(0, 0, -0.005), None);
}

#[test]
fn context_menu_entries_reflect_annotating_ghost_and_collapsed_states() {
    let keymap = Keymap::default();

    let normal = build_menu_entries(false, false, false, &keymap);
    assert_eq!(normal.len(), 11);
    assert_eq!(normal[0].action, Action::PinCopy);
    assert_eq!(normal[1].action, Action::PinSave);
    assert_eq!(normal[1].icon, Some(IconKind::Save));
    assert_eq!(normal[2].action, Action::PinSaveAs);
    assert_eq!(normal[2].icon, Some(IconKind::FolderDown));
    assert_ne!(normal[1].icon, normal[2].icon);
    assert_eq!(normal[3].action, Action::PinOcr);
    assert_eq!(normal[3].label, "识别文字");
    assert_eq!(normal[3].icon, Some(IconKind::Ocr));
    assert_eq!(normal[3].shortcut.as_deref(), Some("O"));
    assert!(normal[3].separator_before);
    assert_eq!(normal[4].action, Action::PinQr);
    assert_eq!(normal[4].label, "识别二维码");
    assert_eq!(normal[4].icon, Some(IconKind::QrCode));
    assert_eq!(normal[4].shortcut.as_deref(), Some("Q"));
    assert!(!normal[4].separator_before);
    assert_eq!(normal[5].action, Action::PinAnnotateToggle);
    assert_eq!(normal[5].label, "原地二次批注");
    assert!(normal[5].separator_before);
    assert_eq!(normal[6].action, Action::PinGhostToggle);
    assert_eq!(normal[6].label, "开启鼠标穿透");
    assert!(normal[6].separator_before);
    assert_eq!(normal[9].action, Action::PinCollapseToggle);
    assert_eq!(normal[9].label, "折叠为缩略图");
    assert_eq!(normal[9].icon, Some(IconKind::Collapse));
    assert_eq!(normal[10].action, Action::PinClose);
    assert!(normal[10].danger);
    assert!(normal[10].separator_before);
    assert!(normal.iter().any(|e| e.shortcut.is_some()));

    let toggled = build_menu_entries(true, true, true, &keymap);
    assert_eq!(toggled[5].label, "退出二次批注");
    assert_eq!(toggled[6].label, "关闭鼠标穿透");
    assert_eq!(toggled[9].label, "展开原图");
    assert_eq!(toggled[9].icon, Some(IconKind::Expand));
}

#[test]
fn context_menu_dimensions_and_screen_edge_clamping() {
    let keymap = Keymap::default();
    let entries = build_menu_entries(false, false, false, &keymap);
    let sep_count = entries.iter().filter(|e| e.separator_before).count() as f32;
    let expected_card_h =
        MENU_PAD_Y * 2.0 + entries.len() as f32 * MENU_ROW_H + sep_count * MENU_SEP_H;
    let card_h = menu_card_height(&entries);
    assert!((card_h - expected_card_h).abs() < 1e-4);

    let (surf_w, surf_h) = menu_surface_size(&entries);
    assert_eq!(
        surf_w,
        MENU_CARD_W.ceil() as u32 + MENU_SHADOW_PAD as u32 * 2
    );
    assert_eq!(surf_h, card_h.ceil() as u32 + MENU_SHADOW_PAD as u32 * 2);

    // Without monitor bounds, menu opens 4px bottom-right of cursor.
    assert_eq!(
        compute_menu_margins((200, 150), card_h, None),
        (204 - MENU_SHADOW_PAD, 154 - MENU_SHADOW_PAD)
    );

    let monitor = MonitorRect::new(0, 0, 1280, 720);

    // Near bottom-right corner: flips left and upward while staying within 8px screen margin.
    let (mx, my) = compute_menu_margins((1260, 700), card_h, Some(monitor));
    let card_x = mx + MENU_SHADOW_PAD;
    let card_y = my + MENU_SHADOW_PAD;
    assert!(card_x >= 8);
    assert!(card_y >= 8);
    assert!(card_x + MENU_CARD_W.ceil() as i32 <= monitor.width - 8);
    assert!(card_y + card_h.ceil() as i32 <= monitor.height - 8);
    assert!(card_x < 1260 - MENU_CARD_W.ceil() as i32);
    assert!(card_y < 700 - card_h.ceil() as i32);

    // Near top-left / negative cursor: clamps to minimum 8px inset.
    let (mx, my) = compute_menu_margins((-20, -10), card_h, Some(monitor));
    assert_eq!(mx + MENU_SHADOW_PAD, 8);
    assert_eq!(my + MENU_SHADOW_PAD, 8);

    // Tiny monitor smaller than menu card never panics and anchors cleanly at 8px.
    let tiny = MonitorRect::new(0, 0, 120, 120);
    let (mx, my) = compute_menu_margins((60, 60), card_h, Some(tiny));
    assert_eq!(mx + MENU_SHADOW_PAD, 8);
    assert_eq!(my + MENU_SHADOW_PAD, 8);
}

#[test]
fn context_menu_hit_test_covers_rows_separators_and_bounds() {
    let keymap = Keymap::default();
    let entries = build_menu_entries(false, false, false, &keymap);
    let pad = MENU_SHADOW_PAD as f64;
    let mid_x = pad + f64::from(MENU_CARD_W) * 0.5;

    // Outside horizontal bounds (just outside left/right content edges).
    assert_eq!(
        hit_test_menu_entries(&entries, (pad + f64::from(MENU_PAD_X) - 0.5, pad + 20.0)),
        None
    );
    assert_eq!(
        hit_test_menu_entries(
            &entries,
            (
                pad + f64::from(MENU_CARD_W) - f64::from(MENU_PAD_X) + 0.5,
                pad + 20.0,
            ),
        ),
        None
    );
    // Inside top padding above first row.
    assert_eq!(hit_test_menu_entries(&entries, (mid_x, pad + 2.0)), None);

    // Walk every row and verify both row hit and separator deadzone.
    let mut y = pad + f64::from(MENU_PAD_Y);
    for (idx, entry) in entries.iter().enumerate() {
        if entry.separator_before {
            assert_eq!(
                hit_test_menu_entries(&entries, (mid_x, y + f64::from(MENU_SEP_H) * 0.5)),
                None,
                "separator before index {idx} should not hit an entry"
            );
            y += f64::from(MENU_SEP_H);
        }
        assert_eq!(
            hit_test_menu_entries(&entries, (mid_x, y + f64::from(MENU_ROW_H) * 0.5)),
            Some(idx)
        );
        y += f64::from(MENU_ROW_H);
    }

    // Below last row returns None.
    assert_eq!(hit_test_menu_entries(&entries, (mid_x, y + 2.0)), None);
}

#[test]
fn context_menu_render_pixmap_succeeds_across_hover_and_scales() {
    let keymap = Keymap::default();
    let entries = build_menu_entries(true, false, true, &keymap);
    let (surf_w, surf_h) = menu_surface_size(&entries);
    let mut text = TextEngine::new();

    for scale in [1.0_f64, 1.5, 2.0] {
        let (pw, ph) = physical_size(surf_w, surf_h, scale);
        let mut pixmap = Pixmap::new(pw, ph).unwrap();
        for hovered in [None, Some(0), Some(entries.len() - 1)] {
            render_menu_pixmap(&mut pixmap, &entries, hovered, &mut text, scale as f32);
            assert!(has_visible_pixels(&pixmap));
        }
    }
}

#[test]
fn pin_toolbar_default_position_and_screen_clamping() {
    let pad = PIN_TOOLBAR_PAD as i32;
    let top_pad = (PIN_TOOLBAR_PAD + PIN_TOOLBAR_TOP_EXTRA) as i32;
    let bar_w = 320;
    let bar_h = 44;
    let surf_w = (bar_w + pad * 2) as u32;
    let surf_h = (bar_h + pad + top_pad) as u32;
    let monitor = MonitorRect::new(0, 0, 1920, 1080);

    // 1. Centered pin in mid-screen: toolbar sits centered 8px below the pin.
    let center_pin = PinTransform::new(
        500.0 - PIN_SHADOW_PAD as f64,
        300.0 - PIN_SHADOW_PAD as f64,
        400,
        200,
        PIN_SHADOW_PAD,
    );
    let (mx, my, attr_above, offset) = compute_pin_toolbar_position_for_transform(
        &center_pin,
        surf_w,
        surf_h,
        Some(monitor),
        (0, 0),
    );
    assert!(!attr_above);
    assert_eq!(offset, (0, 0));
    assert_eq!(mx + pad, 500 + 200 - bar_w / 2);
    assert_eq!(my + top_pad, 300 + 200 + 8);

    // Without monitor bounds, preserves exact unclamped geometry.
    let (mx_nb, my_nb, attr_nb, off_nb) =
        compute_pin_toolbar_position_for_transform(&center_pin, surf_w, surf_h, None, (25, -10));
    assert!(!attr_nb);
    assert_eq!(off_nb, (25, -10));
    assert_eq!(mx_nb + pad, 500 + 200 - bar_w / 2 + 25);
    assert_eq!(my_nb + top_pad, 300 + 200 + 8 - 10);

    // 2. Pin near bottom edge: toolbar flips above pin with attr_above == true.
    let bottom_pin = PinTransform::new(
        600.0 - PIN_SHADOW_PAD as f64,
        860.0 - PIN_SHADOW_PAD as f64,
        300,
        200,
        PIN_SHADOW_PAD,
    );
    let (_, my_above, attr_above, offset_above) = compute_pin_toolbar_position_for_transform(
        &bottom_pin,
        surf_w,
        surf_h,
        Some(monitor),
        (0, 0),
    );
    assert!(attr_above);
    assert_eq!(offset_above, (0, 0));
    assert_eq!(my_above + top_pad, 860 - bar_h - 8);

    // 3. Full-height pin with no room below or above: clamps inside bottom margin.
    let tall_pin = PinTransform::new(
        600.0 - PIN_SHADOW_PAD as f64,
        0.0 - PIN_SHADOW_PAD as f64,
        300,
        1080,
        PIN_SHADOW_PAD,
    );
    let (_, my_clamped, attr_tall, _) = compute_pin_toolbar_position_for_transform(
        &tall_pin,
        surf_w,
        surf_h,
        Some(monitor),
        (0, 0),
    );
    assert!(!attr_tall);
    assert_eq!(my_clamped + top_pad, monitor.height - bar_h - 8);

    // 4. Pin near left edge + huge custom drag offset clamps to screen bounds and reports exact offset.
    let left_pin = PinTransform::new(
        0.0 - PIN_SHADOW_PAD as f64,
        200.0 - PIN_SHADOW_PAD as f64,
        100,
        100,
        PIN_SHADOW_PAD,
    );
    let (mx_left, _, _, _) = compute_pin_toolbar_position_for_transform(
        &left_pin,
        surf_w,
        surf_h,
        Some(monitor),
        (0, 0),
    );
    assert_eq!(mx_left + pad, 8);

    let (mx_drag, my_drag, _, clamped_off) = compute_pin_toolbar_position_for_transform(
        &center_pin,
        surf_w,
        surf_h,
        Some(monitor),
        (5000, -5000),
    );
    let max_x = monitor.width - bar_w - 8;
    assert_eq!(mx_drag + pad, max_x);
    assert_eq!(my_drag + top_pad, 8);
    assert_eq!(
        clamped_off,
        (max_x - (500 + 200 - bar_w / 2), 8 - (300 + 200 + 8))
    );
}

#[test]
fn pin_window_coordinate_mapping_and_pixel_sampling() {
    let mut pin = PinWindow::new_headless(
        1,
        "quad".to_owned(),
        quadrant_rgba(),
        AnnotationDoc::new(),
        100.0,
        50.0,
        200,
        100,
        1.5,
    );

    // Forward & inverse mapping at zoom 1.5 with shadow pad.
    let pad = PIN_SHADOW_PAD as f64;
    let canvas_pt = (40.0_f32, 20.0_f32);
    let surf_pt = pin.canvas_to_surface(canvas_pt);
    assert!((surf_pt.0 - (pad + 60.0)).abs() < 1e-4);
    assert!((surf_pt.1 - (pad + 30.0)).abs() < 1e-4);
    let roundtrip = pin.surface_to_canvas(surf_pt);
    assert!((roundtrip.0 - canvas_pt.0).abs() < 1e-4);
    assert!((roundtrip.1 - canvas_pt.1).abs() < 1e-4);

    // Top-left quadrant is red, top-right is blue, bottom-left is green, bottom-right is yellow.
    let tl = pin.canvas_to_surface((25.0, 25.0));
    let tr = pin.canvas_to_surface((175.0, 25.0));
    let bl = pin.canvas_to_surface((25.0, 75.0));
    let br = pin.canvas_to_surface((175.0, 75.0));
    assert_eq!(pin.sample_pixel_at(tl), Some([255, 0, 0, 255]));
    assert_eq!(pin.sample_pixel_at(tr), Some([0, 0, 255, 255]));
    assert_eq!(pin.sample_pixel_at(bl), Some([0, 255, 0, 255]));
    assert_eq!(pin.sample_pixel_at(br), Some([255, 255, 0, 255]));

    // Flip horizontally: surface_to_canvas <-> canvas_to_surface stays exact inverse, and
    // sampling the visual left side now reads the right side of the base image (blue).
    pin.toggle_flip_h();
    let flipped_surf = pin.canvas_to_surface((40.0, 20.0));
    assert!((flipped_surf.0 - (pad + 160.0 * 1.5)).abs() < 1e-4);
    let flipped_rt = pin.surface_to_canvas(flipped_surf);
    assert!((flipped_rt.0 - 40.0).abs() < 1e-4);
    assert!((flipped_rt.1 - 20.0).abs() < 1e-4);

    assert_eq!(pin.sample_pixel_at(tl), Some([0, 0, 255, 255]));
    assert_eq!(pin.sample_pixel_at(tr), Some([255, 0, 0, 255]));

    // Out-of-bounds surface coordinates clamp safely to image edges.
    assert!(pin.sample_pixel_at((-100.0, -100.0)).is_some());
    assert!(pin.sample_pixel_at((9999.0, 9999.0)).is_some());
}

#[test]
fn pin_window_zoom_alpha_clamping_and_center_preservation() {
    let mut t = PinTransform::new(100.0, 80.0, 200, 100, PIN_SHADOW_PAD);
    let center_before = {
        let (sw, sh) = t.surface_size();
        (t.margin_x + sw as f64 * 0.5, t.margin_y + sh as f64 * 0.5)
    };

    // Zoom in preserves visual center.
    assert!(apply_center_zoom_transform(&mut t, 2.0));
    assert!((t.zoom - 2.0).abs() < 1e-4);
    let center_after = {
        let (sw, sh) = t.surface_size();
        (t.margin_x + sw as f64 * 0.5, t.margin_y + sh as f64 * 0.5)
    };
    assert!((center_after.0 - center_before.0).abs() < 1e-4);
    assert!((center_after.1 - center_before.1).abs() < 1e-4);

    // Clamps at MAX_ZOOM; further zoom-in returns false.
    assert!(apply_center_zoom_transform(&mut t, 10.0));
    assert!((t.zoom - PinTransform::MAX_ZOOM).abs() < 1e-4);
    assert!(!apply_center_zoom_transform(&mut t, 1.5));

    // Clamps at MIN_ZOOM; further zoom-out returns false.
    assert!(apply_center_zoom_transform(&mut t, 0.01));
    assert!((t.zoom - PinTransform::MIN_ZOOM).abs() < 1e-4);
    assert!(!apply_center_zoom_transform(&mut t, 0.5));

    // Zoom is ignored while collapsed; reset_zoom uncollapses and restores 1.0x centered.
    t.toggle_collapse();
    assert!(!apply_center_zoom_transform(&mut t, 1.5));
    reset_zoom_transform(&mut t);
    assert!(!t.collapsed);
    assert!((t.zoom - 1.0).abs() < 1e-4);

    // Alpha clamping on PinWindow.
    let mut pin = PinWindow::new_headless(
        2,
        "alpha".to_owned(),
        sample_rgba(32, 32),
        AnnotationDoc::new(),
        0.0,
        0.0,
        32,
        32,
        1.0,
    );
    assert!(!pin.adjust_alpha(0.5)); // already at 1.0
    assert!(pin.adjust_alpha(-0.4));
    assert!((pin.transform.alpha - 0.6).abs() < 1e-4);
    assert!(pin.adjust_alpha(-10.0));
    assert!((pin.transform.alpha - PinTransform::MIN_ALPHA).abs() < 1e-4);
    assert!(!pin.adjust_alpha(-0.1)); // already at MIN_ALPHA
}

#[test]
fn pin_window_double_click_collapse_close_badge_and_cursor_shapes() {
    // Pure double-click window predicate (time & distance thresholds).
    assert!(is_within_double_click_window(
        Duration::from_millis(120),
        (50.0, 50.0),
        (53.0, 54.0),
    ));
    assert!(!is_within_double_click_window(
        Duration::from_millis(350),
        (50.0, 50.0),
        (50.0, 50.0),
    ));
    assert!(!is_within_double_click_window(
        Duration::from_millis(50),
        (50.0, 50.0),
        (60.0, 50.0),
    ));

    let mut pin = PinWindow::new_headless(
        7,
        "clicks".to_owned(),
        sample_rgba(160, 120),
        AnnotationDoc::new(),
        20.0,
        30.0,
        160,
        120,
        1.0,
    );

    // Two immediate close clicks trigger double-click; third starts a fresh pair.
    assert!(!pin.register_left_click((80.0, 60.0)));
    assert!(pin.register_left_click((82.0, 61.0)));
    assert!(!pin.register_left_click((82.0, 61.0)));
    // Far-apart second click does not trigger double-click.
    assert!(!pin.register_left_click((120.0, 61.0)));

    // Collapse sets content size to COLLAPSED_SIZE x COLLAPSED_SIZE and reflects in summary().
    pin.transform.toggle_collapse();
    assert_eq!(
        pin.transform.content_size(),
        (PinTransform::COLLAPSED_SIZE, PinTransform::COLLAPSED_SIZE)
    );
    let pad = PIN_SHADOW_PAD as u32 * 2;
    assert_eq!(
        pin.transform.surface_size(),
        (
            PinTransform::COLLAPSED_SIZE + pad,
            PinTransform::COLLAPSED_SIZE + pad
        )
    );
    let summary = pin.summary();
    assert_eq!(summary.id, 7);
    assert_eq!(summary.x, 20 + PIN_SHADOW_PAD);
    assert_eq!(summary.y, 30 + PIN_SHADOW_PAD);
    assert_eq!(summary.width, PinTransform::COLLAPSED_SIZE);
    assert_eq!(summary.height, PinTransform::COLLAPSED_SIZE);
    assert!(summary.collapsed);

    // Close badge hit-testing & cursor shapes.
    let badge_pos = (
        PIN_SHADOW_PAD as f64 + CLOSE_BADGE_OFFSET,
        PIN_SHADOW_PAD as f64 + CLOSE_BADGE_OFFSET,
    );
    let body_pos = (PIN_SHADOW_PAD as f64 + 60.0, PIN_SHADOW_PAD as f64 + 60.0);
    assert!(pin.hit_close_badge(badge_pos));
    assert!(!pin.hit_close_badge(body_pos));
    assert_eq!(pin.cursor_shape_at(badge_pos), Shape::Pointer);
    assert_eq!(pin.cursor_shape_at(body_pos), Shape::Grab);

    pin.start_drag(body_pos);
    assert_eq!(pin.cursor_shape_at(badge_pos), Shape::Grabbing);
    pin.stop_drag();

    // Ghost and annotating modes suppress close badge hits.
    pin.transform.ghost = true;
    assert!(!pin.hit_close_badge(badge_pos));
    pin.transform.ghost = false;

    pin.annotating = true;
    assert!(!pin.hit_close_badge(badge_pos));
    pin.editor.active_tool = Some(AnnotationTool::Text);
    assert_eq!(pin.cursor_shape_at(body_pos), Shape::Text);
    pin.editor.active_tool = Some(AnnotationTool::Arrow);
    assert_eq!(pin.cursor_shape_at(body_pos), Shape::Crosshair);
    pin.editor.active_tool = None;
    assert_eq!(pin.cursor_shape_at(body_pos), Shape::Default);
}

#[test]
fn pin_render_helpers_and_software_render_modes() {
    // effective_pin_alpha: ghost scales by 0.80 and clamps into [0.12, 0.80].
    let mut t = PinTransform::new(0.0, 0.0, 120, 80, PIN_SHADOW_PAD);
    assert!((effective_pin_alpha(&t) - 1.0).abs() < 1e-4);
    t.ghost = true;
    assert!((effective_pin_alpha(&t) - 0.80).abs() < 1e-4);
    t.set_alpha(0.15);
    assert!((effective_pin_alpha(&t) - 0.12).abs() < 1e-4);

    // collapsed_thumbnail_rect preserves aspect ratio and centers inside (cw - 8, ch - 8).
    let pad = PIN_SHADOW_PAD as f32;
    let (fx, fy, fw, fh) = collapsed_thumbnail_rect(pad, 96, 96, 200, 100);
    assert!((fw - 88.0).abs() < 1e-4);
    assert!((fh - 44.0).abs() < 1e-4);
    assert!((fx - (pad + 4.0)).abs() < 1e-4);
    assert!((fy - (pad + 26.0)).abs() < 1e-4);

    let (fx_p, fy_p, fw_p, fh_p) = collapsed_thumbnail_rect(pad, 96, 96, 100, 200);
    assert!((fw_p - 44.0).abs() < 1e-4);
    assert!((fh_p - 88.0).abs() < 1e-4);
    assert!((fx_p - (pad + 26.0)).abs() < 1e-4);
    assert!((fy_p - (pad + 4.0)).abs() < 1e-4);

    // Software render across normal, hovered, collapsed, ghost, annotating, and HiDPI scales.
    let mut doc = AnnotationDoc::new();
    doc.add(
        AnnotationStyle::default(),
        AnnotationKind::Rect {
            x: 10.0,
            y: 10.0,
            w: 60.0,
            h: 40.0,
        },
    );
    let mut pin = PinWindow::new_headless(
        9,
        "render".to_owned(),
        sample_rgba(160, 100),
        doc,
        0.0,
        0.0,
        160,
        100,
        1.0,
    );
    let keymap = Keymap::default();
    let mut text = TextEngine::new();

    let modes = [
        (false, false, false, false, false, 1.0_f64),
        (false, false, true, true, false, 1.0_f64),
        (true, false, true, false, false, 1.5_f64),
        (false, true, false, false, true, 1.0_f64),
        (false, false, false, false, true, 2.0_f64),
    ];
    for (collapsed, ghost, hovered, close_hovered, annotating, scale) in modes {
        pin.transform.collapsed = collapsed;
        pin.transform.ghost = ghost;
        pin.hovered = hovered;
        pin.close_hovered = close_hovered;
        pin.annotating = annotating;

        let (sw, sh) = pin.transform.surface_size();
        let (pw, ph) = physical_size(sw, sh, scale);
        let mut pixmap = Pixmap::new(pw, ph).unwrap();
        pin.render_to_pixmap(&mut pixmap, scale as f32, &keymap, &mut text);
        assert!(has_visible_pixels(&pixmap));
    }

    // Export image preserves dimensions and mirrors pixels when flipped_h is active.
    let mut quad_pin = PinWindow::new_headless(
        10,
        "export".to_owned(),
        quadrant_rgba(),
        AnnotationDoc::new(),
        0.0,
        0.0,
        4,
        2,
        1.0,
    );
    let normal_exp = quad_pin.export_image(&mut text);
    assert_eq!(normal_exp.pixel_at(0, 0), Some([255, 0, 0, 255]));
    quad_pin.toggle_flip_h();
    let flipped_exp = quad_pin.export_image(&mut text);
    assert_eq!(flipped_exp.pixel_at(0, 0), Some([0, 0, 255, 255]));
}

#[test]
fn pin_zoom_and_fractional_scale_align_annotations_without_drift_and_clip_rounded_corners() {
    // Odd logical dimensions (103x77) stress integer rounding across zoom & fractional scales.
    let base_w = 103u32;
    let base_h = 77u32;
    let img = RgbaImage::new(
        base_w,
        base_h,
        [24, 28, 36, 255].repeat((base_w * base_h) as usize),
    )
    .unwrap();

    // Filled bright green rect covering the exact entire base canvas (0..base_w, 0..base_h),
    // plus an oversized red rect extending well outside canvas bounds to test rounded clipping.
    let mut doc = AnnotationDoc::new();
    doc.add(
        AnnotationStyle::default()
            .with_stroke_width(0.0)
            .with_fill_color([20, 230, 80, 255]),
        AnnotationKind::Rect {
            x: 0.0,
            y: 0.0,
            w: base_w as f32,
            h: base_h as f32,
        },
    );
    doc.add(
        AnnotationStyle::default()
            .with_stroke_width(0.0)
            .with_fill_color([240, 30, 30, 255]),
        AnnotationKind::Rect {
            x: -20.0,
            y: -20.0,
            w: 40.0,
            h: 40.0,
        },
    );

    let keymap = Keymap::default();
    let mut text = TextEngine::new();

    for zoom in [0.5_f32, 1.25_f32, 2.0_f32] {
        let mut pin = PinWindow::new_headless(
            42,
            "zoom-align".to_owned(),
            img.clone(),
            doc.clone(),
            0.0,
            0.0,
            base_w,
            base_h,
            zoom,
        );
        // Pointer roundtrip aligns exactly with content_size() right/bottom edge.
        let (cw, ch) = pin.transform.content_size();
        let pad = pin.transform.shadow_pad as f64;
        let br_surf = pin.canvas_to_surface((base_w as f32, base_h as f32));
        assert!((br_surf.0 - (pad + cw as f64)).abs() < 1e-3);
        assert!((br_surf.1 - (pad + ch as f64)).abs() < 1e-3);
        let br_rt = pin.surface_to_canvas(br_surf);
        assert!((br_rt.0 - base_w as f32).abs() < 1e-3);
        assert!((br_rt.1 - base_h as f32).abs() < 1e-3);

        // Render at fractional scale 1.3x and verify exact right/bottom alignment + zero bleed.
        let scale = 1.3_f64;
        let scale_f = scale as f32;
        let (sw, sh) = pin.transform.surface_size();
        let (pw, ph) = physical_size(sw, sh, scale);
        let mut pixmap = Pixmap::new(pw, ph).unwrap();
        pin.render_to_pixmap(&mut pixmap, scale_f, &keymap, &mut text);

        let dst_x = (pin.transform.shadow_pad as f32 * scale_f).round() as u32;
        let dst_y = (pin.transform.shadow_pad as f32 * scale_f).round() as u32;
        let dst_w = ((cw as f32) * scale_f).round().max(1.0) as u32;
        let dst_h = ((ch as f32) * scale_f).round().max(1.0) as u32;

        // Interior near right/bottom edge must show the green annotation aligned with blitted card.
        let inner_px = pixmap.pixel(dst_x + dst_w - 3, dst_y + dst_h / 2).unwrap();
        assert!(
            inner_px.green() > 180,
            "zoom={zoom} expected green inside right edge, got {inner_px:?}"
        );

        // Strictly outside the top-left card boundary (inside shadow pad where oversized red rect
        // lives) must contain ZERO red annotation bleed!
        let outside_tl = pixmap
            .pixel(dst_x.saturating_sub(4), dst_y.saturating_sub(4))
            .unwrap();
        assert!(
            outside_tl.red() < 20,
            "zoom={zoom} oversized red rect bled outside card: {outside_tl:?}"
        );

        // Extreme rounded corner pixel `(dst_x, dst_y)` is clipped outside the 6px rounded radius.
        let corner_px = pixmap.pixel(dst_x, dst_y).unwrap();
        assert!(
            corner_px.red() < 40,
            "zoom={zoom} red rect bled past rounded corner: {corner_px:?}"
        );
    }
}
