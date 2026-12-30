use super::*;
use crate::text::TextEngine;
use tiny_skia::{Color, Pixmap};

#[test]
fn ui_palette_dark_and_light_match_exact_tokens() {
    let dark = UiPalette::dark();
    assert_eq!(dark.surface_bg, [22, 23, 27, 242]);
    assert_eq!(dark.surface_inner, [255, 255, 255, 14]);
    assert_eq!(dark.surface_hover, [255, 255, 255, 26]);
    assert_eq!(dark.surface_active, [255, 255, 255, 41]);
    assert_eq!(dark.border_subtle, [255, 255, 255, 28]);
    assert_eq!(dark.border_strong, [255, 255, 255, 61]);
    assert_eq!(dark.sep, [255, 255, 255, 26]);
    assert_eq!(dark.accent, [248, 250, 252, 255]);
    assert_eq!(dark.on_accent, [17, 19, 24, 255]);
    assert_eq!(dark.text_primary, [248, 250, 252, 255]);
    assert_eq!(dark.text_secondary, [148, 163, 184, 255]);
    assert_eq!(dark.text_muted, [100, 116, 139, 255]);
    assert_eq!(dark.record_coral, [244, 63, 94, 255]);
    assert_eq!(dark.record_coral_hover, [251, 90, 118, 255]);
    assert_eq!(dark.record_amber, [245, 158, 11, 255]);
    assert_eq!(dark.status_red, [255, 69, 58, 255]);
    assert_eq!(dark.shadow_color, [0, 0, 0, 128]);
    assert_eq!(dark.selection_stroke, [248, 250, 252, 255]);
    assert_eq!(dark.selection_outer, [17, 19, 24, 184]);
    assert_eq!(dark.handle_fill, [248, 250, 252, 255]);
    assert_eq!(dark.handle_stroke, [17, 19, 24, 224]);

    let light = UiPalette::light();
    assert_eq!(light.surface_bg, [255, 255, 255, 244]);
    assert_eq!(light.surface_inner, [15, 23, 42, 13]);
    assert_eq!(light.surface_hover, [15, 23, 42, 23]);
    assert_eq!(light.surface_active, [15, 23, 42, 34]);
    assert_eq!(light.border_subtle, [15, 23, 42, 28]);
    assert_eq!(light.border_strong, [15, 23, 42, 56]);
    assert_eq!(light.sep, [15, 23, 42, 24]);
    assert_eq!(light.accent, [17, 19, 24, 255]);
    assert_eq!(light.on_accent, [255, 255, 255, 255]);
    assert_eq!(light.text_primary, [15, 23, 42, 255]);
    assert_eq!(light.text_secondary, [100, 116, 139, 255]);
    assert_eq!(light.text_muted, [148, 163, 184, 255]);
    assert_eq!(light.record_coral, [225, 29, 72, 255]);
    assert_eq!(light.record_coral_hover, [244, 63, 94, 255]);
    assert_eq!(light.record_amber, [217, 119, 6, 255]);
    assert_eq!(light.status_red, [220, 38, 38, 255]);
    assert_eq!(light.shadow_color, [15, 23, 42, 46]);
    assert_eq!(light.selection_stroke, [248, 250, 252, 255]);
    assert_eq!(light.selection_outer, [17, 19, 24, 184]);
    assert_eq!(light.handle_fill, [248, 250, 252, 255]);
    assert_eq!(light.handle_stroke, [17, 19, 24, 224]);
}

#[test]
fn global_theme_mode_switches_palette_and_capsule_fill() {
    let _guard = TEST_THEME_LOCK.write().unwrap();
    set_theme_mode(ThemeMode::Dark);
    assert_eq!(theme_mode(), ThemeMode::Dark);
    assert_eq!(*palette(), UiPalette::dark());

    let mut dark_pix = Pixmap::new(120, 60).unwrap();
    draw_capsule(
        &mut dark_pix,
        10.0,
        10.0,
        100.0,
        40.0,
        PANEL_RADIUS,
        true,
        1.0,
    );
    let dark_center = dark_pix.pixel(60, 30).unwrap();
    assert!(dark_center.red() < 40 && dark_center.green() < 40 && dark_center.blue() < 45);

    set_theme_mode(ThemeMode::Light);
    assert_eq!(theme_mode(), ThemeMode::Light);
    assert_eq!(*palette(), UiPalette::light());

    let mut light_pix = Pixmap::new(120, 60).unwrap();
    draw_capsule(
        &mut light_pix,
        10.0,
        10.0,
        100.0,
        40.0,
        PANEL_RADIUS,
        true,
        1.0,
    );
    let light_center = light_pix.pixel(60, 30).unwrap();
    assert!(light_center.red() > 235 && light_center.green() > 235 && light_center.blue() > 235);

    // Restore default Dark mode for sibling tests.
    set_theme_mode(ThemeMode::Dark);
}

#[test]
fn copy_pixmap_to_shm_swaps_r_and_b_preserving_premul_alpha() {
    let mut pixmap = Pixmap::new(2, 1).unwrap();
    let data = pixmap.data_mut();
    data[0..4].copy_from_slice(&[0xE0, 0x70, 0x18, 0xFF]); // opaque warm orange
    data[4..8].copy_from_slice(&[0x12, 0x34, 0x78, 0x80]); // 50% premul blue

    let mut shm = vec![0u8; 8];
    copy_pixmap_to_shm_argb8888(&pixmap, &mut shm);

    assert_eq!(&shm[0..4], &[0x18, 0x70, 0xE0, 0xFF]);
    assert_eq!(&shm[4..8], &[0x78, 0x34, 0x12, 0x80]);
}

#[test]
fn blit_rgba_scaled_nearest_and_flip_h() {
    // 2x1 source: left = red, right = blue.
    let src = [
        255, 0, 0, 255, // (0,0) red
        0, 0, 255, 255, // (1,0) blue
    ];
    let mut dst = Pixmap::new(4, 2).unwrap();
    blit_rgba_scaled(&mut dst, &src, 2, 1, 0, 0, 4, 2, 1.0, true, false);
    assert_eq!(&dst.data()[0..4], &[255, 0, 0, 255]);
    assert_eq!(&dst.data()[4..8], &[255, 0, 0, 255]);
    assert_eq!(&dst.data()[8..12], &[0, 0, 255, 255]);
    assert_eq!(&dst.data()[12..16], &[0, 0, 255, 255]);

    // Horizontal flip swaps left and right.
    dst.fill(Color::TRANSPARENT);
    blit_rgba_scaled(&mut dst, &src, 2, 1, 0, 0, 4, 2, 1.0, true, true);
    assert_eq!(&dst.data()[0..4], &[0, 0, 255, 255]);
    assert_eq!(&dst.data()[12..16], &[255, 0, 0, 255]);
}

#[test]
fn blit_rgba_scaled_bilinear_and_alpha_composite() {
    // 2x1 source: black & white -> midpoint blends to gray under bilinear.
    let src = [0, 0, 0, 255, 255, 255, 255, 255];
    let mut dst = Pixmap::new(4, 1).unwrap();
    // Fill dst with opaque green so 50% alpha compositing is verifiable.
    dst.fill(Color::from_rgba8(0, 200, 0, 255));

    blit_rgba_scaled(&mut dst, &src, 2, 1, 0, 0, 4, 1, 0.5, false, false);
    let p1 = &dst.data()[4..8];
    let p2 = &dst.data()[8..12];
    // Both inner pixels must be strictly brighter in red than 0 and have smooth ramp p2 > p1.
    assert!(p1[0] > 0 && p2[0] > p1[0]);
    // Underlying green remains partially visible due to 0.5 alpha.
    assert!(p1[1] > p1[0]);
    assert_eq!(p1[3], 255);
}

#[test]
fn blit_rgba_scaled_rounded_clips_corners_cleanly() {
    let src = vec![255u8; 8 * 8 * 4];
    let mut dst = Pixmap::new(20, 20).unwrap();
    blit_rgba_scaled_rounded(&mut dst, &src, 8, 8, 0, 0, 20, 20, 6.0, 1.0, true, false);
    // Far top-left corner pixel (0,0) must be outside radius 6 and remain transparent.
    assert_eq!(dst.data()[3], 0);
    // Center pixel (10,10) must be fully opaque white.
    let center = (10 * 20 + 10) * 4;
    assert_eq!(&dst.data()[center..center + 4], &[255, 255, 255, 255]);
}

#[test]
fn draw_capsule_primitives_and_icons_do_not_panic_or_overflow() {
    let _guard = TEST_THEME_LOCK.write().unwrap();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        set_theme_mode(mode);
        let pal = palette();
        let mut pixmap = Pixmap::new(320, 200).unwrap();
        draw_capsule(
            &mut pixmap,
            16.0,
            16.0,
            220.0,
            44.0,
            PANEL_RADIUS,
            false,
            1.5,
        );
        draw_capsule(
            &mut pixmap,
            -10.0,
            -10.0,
            80.0,
            32.0,
            PANEL_RADIUS,
            true,
            1.25,
        );
        draw_pill_button(&mut pixmap, 24.0, 80.0, 68.0, 28.0, true, true, false, 1.5);
        draw_pill_button(
            &mut pixmap,
            100.0,
            80.0,
            68.0,
            28.0,
            false,
            false,
            true,
            1.5,
        );
        draw_close_badge(&mut pixmap, 18.0, 18.0, 10.0, true, 1.5);
        draw_close_badge(&mut pixmap, 48.0, 18.0, 10.0, false, 1.5);
        draw_dashed_rounded_rect(
            &mut pixmap,
            10.0,
            120.0,
            160.0,
            60.0,
            8.0,
            rgba_tuple(pal.record_amber),
            1.5,
            6.0,
            4.0,
            1.5,
        );
        draw_selection_chrome(&mut pixmap, 40.0, 30.0, 120.0, 80.0, 1.25);

        for (i, &icon) in IconKind::ALL.iter().enumerate() {
            draw_icon(
                &mut pixmap,
                icon,
                14.0 + (i % 11) as f32 * 26.0,
                110.0 + (i / 11) as f32 * 26.0,
                16.0,
                rgba_tuple(pal.text_primary),
                1.5,
            );
        }

        // Verify non-empty rendered output.
        assert!(pixmap.data().iter().any(|&b| b != 0));
    }
    set_theme_mode(ThemeMode::Dark);
}

#[test]
fn selection_chrome_uses_double_stroke_white_and_dark_outline_without_lime() {
    let _guard = TEST_THEME_LOCK.write().unwrap();
    set_theme_mode(ThemeMode::Dark);
    let mut pixmap = Pixmap::new(160, 120).unwrap();
    draw_selection_chrome(&mut pixmap, 30.0, 30.0, 100.0, 60.0, 1.0);

    // Top border edge at (80, 30) must be crisp white selection_stroke, not lime.
    let edge = pixmap.pixel(80, 30).unwrap();
    assert!(edge.red() > 230 && edge.green() > 230 && edge.blue() > 230);

    // 2px above the top border at (80, 28) is within the outer dark contrast stroke.
    let outer = pixmap.pixel(80, 29).unwrap();
    assert!(outer.alpha() > 100);

    // Handle center at corner (30, 30) must be crisp white handle_fill.
    let handle = pixmap.pixel(30, 30).unwrap();
    assert!(handle.red() > 230 && handle.green() > 230 && handle.blue() > 230);
}

#[test]
fn draw_tool_button_and_color_swatch_render_all_states() {
    let _guard = TEST_THEME_LOCK.write().unwrap();
    set_theme_mode(ThemeMode::Dark);
    let mut pixmap = Pixmap::new(260, 120).unwrap();

    // Tool button states: active, active+hovered, hovered, normal, disabled.
    draw_tool_button(
        &mut pixmap,
        10.0,
        10.0,
        28.0,
        IconKind::Rect,
        true,
        false,
        false,
        1.5,
    );
    draw_tool_button(
        &mut pixmap,
        44.0,
        10.0,
        28.0,
        IconKind::Arrow,
        true,
        true,
        false,
        1.5,
    );
    draw_tool_button(
        &mut pixmap,
        78.0,
        10.0,
        28.0,
        IconKind::Pen,
        false,
        true,
        false,
        1.5,
    );
    draw_tool_button(
        &mut pixmap,
        112.0,
        10.0,
        28.0,
        IconKind::Text,
        false,
        false,
        false,
        1.5,
    );
    draw_tool_button(
        &mut pixmap,
        146.0,
        10.0,
        28.0,
        IconKind::Undo,
        false,
        true,
        true,
        1.5,
    );

    // Color swatches: selected, hovered, plain, and zero-radius guard.
    draw_color_swatch(
        &mut pixmap,
        24.0,
        62.0,
        7.0,
        [239, 68, 68, 255],
        true,
        false,
        1.5,
    );
    draw_color_swatch(
        &mut pixmap,
        48.0,
        62.0,
        7.0,
        [200, 245, 38, 255],
        false,
        true,
        1.5,
    );
    draw_color_swatch(
        &mut pixmap,
        72.0,
        62.0,
        7.0,
        [20, 22, 26, 255],
        false,
        false,
        1.5,
    );
    draw_color_swatch(
        &mut pixmap,
        96.0,
        62.0,
        0.0,
        [255, 255, 255, 255],
        true,
        true,
        1.5,
    );

    // Active button fill should be restrained neutral surface_active (no green/lime bias).
    let sample_px = ((10.0 + 4.0) * 1.5) as usize;
    let sample_py = ((10.0 + 4.0) * 1.5) as usize;
    let idx = (sample_py * 260 + sample_px) * 4;
    assert!(pixmap.data()[idx + 3] > 0);
    assert_eq!(pixmap.data()[idx], pixmap.data()[idx + 1]);
    assert_eq!(pixmap.data()[idx + 1], pixmap.data()[idx + 2]);

    // Selected swatch center must be vivid red (#ef4444).
    let scx = (24.0 * 1.5) as usize;
    let scy = (62.0 * 1.5) as usize;
    let sidx = (scy * 260 + scx) * 4;
    assert_eq!(&pixmap.data()[sidx..sidx + 4], &[239, 68, 68, 255]);
}

#[test]
fn draw_magnifier_card_handles_in_bounds_and_out_of_bounds_edges() {
    let _guard = TEST_THEME_LOCK.write().unwrap();
    let mut text = TextEngine::new();
    let mut src = vec![0u8; 16 * 16 * 4];
    for y in 0..16 {
        for x in 0..16 {
            let idx = (y * 16 + x) * 4;
            src[idx] = (x * 16) as u8;
            src[idx + 1] = (y * 16) as u8;
            src[idx + 2] = 180;
            src[idx + 3] = 255;
        }
    }

    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        set_theme_mode(mode);
        let mut pixmap = Pixmap::new(300, 300).unwrap();
        // Center sample, HEX mode.
        draw_magnifier_card(
            &mut pixmap,
            &mut text,
            10.0,
            10.0,
            &src,
            16,
            16,
            8,
            8,
            8,
            8,
            false,
            1.25,
        );
        // Out-of-bounds sample & partially off-screen card, RGB mode.
        draw_magnifier_card(
            &mut pixmap,
            &mut text,
            240.0,
            220.0,
            &src,
            16,
            16,
            -2,
            18,
            -2,
            18,
            true,
            1.0,
        );
        assert!(pixmap.data().iter().any(|&b| b != 0));
    }
    set_theme_mode(ThemeMode::Dark);
}
