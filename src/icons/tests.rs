use tiny_skia::{Color, Paint, Pixmap, Stroke, Transform};

use crate::theme::IconKind;

use super::*;

#[test]
fn all_embedded_lucide_icons_parse_with_valid_24x24_bounds() {
    assert_eq!(IconKind::ALL.len(), 48);
    assert!(IconKind::ALL.contains(&IconKind::FolderDown));
    assert!(IconKind::ALL.contains(&IconKind::Trash));
    assert!(IconKind::ALL.contains(&IconKind::GripVertical));
    assert!(IconKind::ALL.contains(&IconKind::Play));
    assert!(IconKind::ALL.contains(&IconKind::Pause));
    assert!(IconKind::ALL.contains(&IconKind::StopRecord));
    assert!(IconKind::ALL.contains(&IconKind::VolumeOn));
    assert!(IconKind::ALL.contains(&IconKind::VolumeOff));
    assert!(IconKind::ALL.contains(&IconKind::MicOn));
    assert!(IconKind::ALL.contains(&IconKind::MicOff));
    assert!(IconKind::ALL.contains(&IconKind::CursorToggle));
    assert!(IconKind::ALL.contains(&IconKind::Camera));
    assert!(IconKind::ALL.contains(&IconKind::Scroll));
    for &kind in IconKind::ALL {
        let path = parse_svg_paths(svg_source(kind))
            .unwrap_or_else(|e| panic!("failed to parse icon {kind:?}: {e}"));
        assert!(
            !path.is_empty(),
            "icon {kind:?} produced an empty tiny_skia::Path"
        );

        let bounds = path.bounds();
        assert!(
            bounds.left() >= -2.0
                && bounds.top() >= -2.0
                && bounds.right() <= 26.0
                && bounds.bottom() <= 26.0,
            "icon {kind:?} bounds out of 24x24 range: {bounds:?}"
        );

        // Also ensure cached lookup succeeds and matches.
        let cached = cached_icon_path(kind);
        assert_eq!(cached.bounds(), bounds);
    }
}

#[test]
fn all_embedded_lucide_icons_render_visible_pixels() {
    for &kind in IconKind::ALL {
        let mut pixmap = Pixmap::new(36, 36).unwrap();
        pixmap.fill(Color::TRANSPARENT);
        draw_lucide_icon(
            &mut pixmap,
            kind,
            18.0,
            18.0,
            18.0,
            (248, 250, 252, 255),
            1.0,
        );
        let lit_pixels = pixmap
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 0)
            .count();
        assert!(
            lit_pixels >= 12,
            "icon {kind:?} rendered too few visible pixels ({lit_pixels})"
        );
    }
}

#[test]
fn path_parser_handles_compact_arc_flags_chained_decimals_and_negatives() {
    // Compact flags without spaces (`012`, `10-5`), chained decimals (`.5.5`), negative without space (`10-5`), scientific notation.
    let p1 = parse_path_data("M2 2a2 2 0 012 2A10 10 0 10-5 5").unwrap();
    assert!(!p1.is_empty());

    let p2 = parse_path_data("M.5.5L10-5h1e1v-2.5e0z").unwrap();
    let b2 = p2.bounds();
    assert!((b2.left() - 0.5).abs() < 1e-3);
    assert!((b2.right() - 20.0).abs() < 1e-3);
    assert!((b2.top() - (-7.5)).abs() < 1e-3);
    assert!((b2.bottom() - 0.5).abs() < 1e-3);

    // Implicit repeated M -> L and m -> l.
    let p3 = parse_path_data("M1 2 5 6 9 2m2 2 4 4").unwrap();
    let b3 = p3.bounds();
    assert!((b3.left() - 1.0).abs() < 1e-3);
    assert!((b3.right() - 15.0).abs() < 1e-3);
    assert!((b3.top() - 2.0).abs() < 1e-3);
    assert!((b3.bottom() - 8.0).abs() < 1e-3);
}

#[test]
fn path_parser_handles_all_bezier_and_basic_svg_shapes() {
    // Cubic C/c, smooth cubic S/s, quadratic Q/q, smooth quadratic T/t, H/h, V/v, Z/z.
    let d =
        "M2 12C2 6 6 2 12 2S22 6 22 12c0 4-3 8-8 8s-8-4-8-8Q6 4 12 4T18 12q-2 4-6 4t-6-4H4h2V6v2Z";
    let path = parse_path_data(d).unwrap();
    assert!(!path.is_empty());

    // Basic SVG shapes: rounded rect (rx/ry), sharp rect, circle, ellipse, line, polyline, polygon.
    let svg = r#"
        <svg viewBox="0 0 24 24">
            <!-- comment to ignore -->
            <rect x="2" y="3" width="10" height="8" rx="2" ry="1.5" />
            <rect x="14" y="3" width="6" height="6" />
            <circle cx="8" cy="17" r="3" />
            <ellipse cx="18" cy="17" rx="3" ry="2" />
            <line x1="2" y1="22" x2="22" y2="22" />
            <polyline points="1 1, 3 2, 5 1" />
            <polygon points="10,10 14,10 12,14" />
        </svg>
    "#;
    let combined = parse_svg_paths(svg).unwrap();
    assert!(!combined.is_empty());
    let b = combined.bounds();
    assert!((b.left() - 1.0).abs() < 1e-3);
    assert!((b.top() - 1.0).abs() < 1e-3);
    assert!((b.right() - 22.0).abs() < 1e-3);
    assert!((b.bottom() - 22.0).abs() < 1e-3);
}

#[test]
fn qr_code_micro_dot_segments_render_distinct_round_dots() {
    // Lucide's qr-code.svg uses `M21 21v.01` and `M3 12h.01` for round dot pixels.
    let mut pixmap = Pixmap::new(48, 48).unwrap();
    pixmap.fill(Color::TRANSPARENT);
    draw_lucide_icon(
        &mut pixmap,
        IconKind::QrCode,
        24.0,
        24.0,
        48.0,
        (255, 255, 255, 255),
        1.0,
    );
    // Bottom-right dot at (21, 21) in 24x24 space -> pixel (42, 42) in 48x48 pixmap.
    let idx = (42 * 48 + 42) * 4;
    assert!(
        pixmap.data()[idx + 3] > 200,
        "expected QrCode (21,21) dot to be visibly stroked"
    );
}

#[test]
fn arc_edge_cases_and_invalid_inputs_behave_per_spec() {
    // Zero radius degenerates to straight line; identical endpoints are skipped safely;
    // undersized radii auto-scale per W3C F.6.6; rotated ellipse parses cleanly.
    let path = parse_path_data("M2 2A0 5 0 0 1 10 2A5 5 0 0 1 10 2A1 1 0 0 1 20 2A6 3 45 1 0 4 18")
        .unwrap();
    assert!(!path.is_empty());

    // Invalid arc flag and unknown command must return explicit errors.
    assert!(parse_path_data("M0 0A5 5 0 2 1 10 10").is_err());
    assert!(parse_path_data("M0 0X10 10").is_err());
}

#[test]
fn render_contact_sheet_on_dark_background() {
    use crate::text::TextEngine;
    use crate::theme::{UiPalette, rgba_tuple, rounded_rect_path};
    use tiny_skia::FillRule;

    let pal = UiPalette::dark();
    let text_primary = rgba_tuple(pal.text_primary);
    let text_secondary = rgba_tuple(pal.text_secondary);
    let accent_coral = rgba_tuple(pal.record_coral);

    let cols = 6_usize;
    let rows = IconKind::ALL.len().div_ceil(cols);
    let cell_w = 188.0_f32;
    let cell_h = 104.0_f32;
    let gap = 12.0_f32;
    let header_h = 50.0_f32;
    let width = (cols as f32 * cell_w + (cols + 1) as f32 * gap).ceil() as u32;
    let height = (header_h + rows as f32 * cell_h + (rows + 1) as f32 * gap).ceil() as u32;

    let mut pixmap = Pixmap::new(width, height).unwrap();
    // #181a1f dark canvas
    pixmap.fill(Color::from_rgba8(0x18, 0x1a, 0x1f, 255));

    let mut text = TextEngine::new();
    text.draw_label(
        &mut pixmap,
        "Scene — Official Lucide SVG Icons (18px & 36px · White & Coral)",
        gap,
        16.0,
        width as f32 - gap * 2.0,
        15.0,
        true,
        text_primary,
        1.0,
    );

    let mut card_bg = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    card_bg.set_color_rgba8(0x21, 0x24, 0x2b, 255);

    let mut card_border = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    card_border.set_color_rgba8(255, 255, 255, 24);
    let border_stroke = Stroke {
        width: 1.0,
        ..Stroke::default()
    };

    for (idx, &kind) in IconKind::ALL.iter().enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let x = gap + col as f32 * (cell_w + gap);
        let y = header_h + gap + row as f32 * (cell_h + gap);

        if let Some(card) = rounded_rect_path(x, y, cell_w, cell_h, 10.0) {
            pixmap.fill_path(
                &card,
                &card_bg,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
            pixmap.stroke_path(
                &card,
                &card_border,
                &border_stroke,
                Transform::identity(),
                None,
            );
        }

        let label = format!("{kind:?}");
        text.draw_label_centered(
            &mut pixmap,
            &label,
            x,
            y + 8.0,
            cell_w,
            18.0,
            11.5,
            true,
            text_secondary,
            1.0,
        );

        let icon_y = y + 64.0;
        // 18px white, 18px coral, 36px white, 36px coral
        draw_lucide_icon(&mut pixmap, kind, x + 26.0, icon_y, 18.0, text_primary, 1.0);
        draw_lucide_icon(&mut pixmap, kind, x + 56.0, icon_y, 18.0, accent_coral, 1.0);
        draw_lucide_icon(
            &mut pixmap,
            kind,
            x + 102.0,
            icon_y,
            36.0,
            text_primary,
            1.0,
        );
        draw_lucide_icon(
            &mut pixmap,
            kind,
            x + 154.0,
            icon_y,
            36.0,
            accent_coral,
            1.0,
        );
    }

    // Verify coral pixels are present across the rendered contact sheet.
    assert!(
        pixmap
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[0] >= 200 && px[1] <= 90 && px[2] >= 70)
    );

    if let Some(out_path) = std::env::var_os("SCENE_ICON_PREVIEW_PATH") {
        let path = std::path::PathBuf::from(out_path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        pixmap.save_png(&path).unwrap();
    }
}
