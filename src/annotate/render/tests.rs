use super::primitives::contrast_text_color;
use super::*;
use crate::annotate::{
    AnnotationStyle, COLOR_AMBER, COLOR_CYAN, COLOR_IVORY, COLOR_LIME, COLOR_RED, LoupeShape,
    StrokePreset,
};

fn make_checker_image(w: u32, h: u32) -> RgbaImage {
    let mut pixels = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for y in 0..h {
        for x in 0..w {
            let dark = (x + y) % 2 == 0;
            if dark {
                pixels.extend_from_slice(&[20, 24, 30, 255]);
            } else {
                pixels.extend_from_slice(&[220, 224, 230, 255]);
            }
        }
    }
    RgbaImage::new(w, h, pixels).unwrap()
}

#[test]
fn empty_doc_returns_exact_clone() {
    let base = make_checker_image(64, 48);
    let doc = AnnotationDoc::new();
    let mut text = TextEngine::new();
    let out = render_onto_rgba(&base, 64.0, 48.0, &doc, &mut text);
    assert_eq!(out, base);
}

#[test]
fn mosaic_averages_checkerboard_region() {
    let base = make_checker_image(80, 80);
    let mut doc = AnnotationDoc::new();
    doc.add(
        AnnotationStyle::default(),
        AnnotationKind::Mosaic {
            x: 16.0,
            y: 16.0,
            w: 32.0,
            h: 32.0,
            block_size: 8,
        },
    );
    let mut text = TextEngine::new();
    let out = render_onto_rgba(&base, 80.0, 80.0, &doc, &mut text);

    // Inside mosaic block, 1px black/white checkerboard averages to ~120 gray.
    let inside = out.pixel_at(24, 24).unwrap();
    assert!((110..=130).contains(&inside[0]), "got {inside:?}");
    assert!((114..=134).contains(&inside[1]), "got {inside:?}");
    assert!((120..=140).contains(&inside[2]), "got {inside:?}");

    // Outside mosaic block remains untouched.
    assert_eq!(out.pixel_at(2, 2), base.pixel_at(2, 2));
    assert_eq!(out.pixel_at(3, 2), base.pixel_at(3, 2));
}

#[test]
fn callout_loupe_magnifies_source_color_into_target_disc() {
    // Dark base with a bright solid magenta patch at (20..40, 20..40).
    let w = 200u32;
    let h = 160u32;
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) as usize) * 4;
            if (20..40).contains(&x) && (20..40).contains(&y) {
                pixels[idx..idx + 4].copy_from_slice(&[240, 20, 200, 255]);
            } else {
                pixels[idx..idx + 4].copy_from_slice(&[18, 20, 24, 255]);
            }
        }
    }
    let base = RgbaImage::new(w, h, pixels).unwrap();

    let mut doc = AnnotationDoc::new();
    doc.add(
        AnnotationStyle::default(),
        AnnotationKind::Loupe {
            shape: LoupeShape::Ellipse,
            src_cx: 30.0,
            src_cy: 30.0,
            src_rx: 14.0,
            src_ry: 14.0,
            view_cx: 135.0,
            view_cy: 95.0,
            zoom: 2.5,
        },
    );
    let mut text = TextEngine::new();
    let out = render_onto_rgba(&base, w as f32, h as f32, &doc, &mut text);

    // Center of the callout view disc should display the magnified magenta source patch.
    let projected = out.pixel_at(135, 95).unwrap();
    assert!(
        projected[0] > 210 && projected[1] < 45 && projected[2] > 180,
        "got {projected:?}"
    );
}

#[test]
fn render_all_nine_primitives_and_out_of_bounds_safe() {
    // HiDPI 2x physical base (400x300) over logical 200x150.
    let base = make_checker_image(400, 300);
    let mut doc = AnnotationDoc::new();
    let style = AnnotationStyle::default();

    doc.add(
        style.clone().with_color(COLOR_RED),
        AnnotationKind::Rect {
            x: 8.0,
            y: 8.0,
            w: 40.0,
            h: 30.0,
        },
    );
    doc.add(
        style.clone().with_color(COLOR_CYAN),
        AnnotationKind::Ellipse {
            x: 60.0,
            y: 8.0,
            w: 42.0,
            h: 30.0,
        },
    );
    doc.add(
        style.clone().with_color(COLOR_LIME),
        AnnotationKind::Arrow {
            x0: 110.0,
            y0: 14.0,
            x1: 180.0,
            y1: 38.0,
        },
    );
    doc.add(
        style.clone().with_color(COLOR_AMBER),
        AnnotationKind::Freehand {
            points: vec![(10.0, 60.0), (28.0, 74.0), (50.0, 58.0)],
        },
    );
    doc.add(
        style.clone().with_color(COLOR_AMBER),
        AnnotationKind::Highlighter {
            points: vec![(60.0, 65.0), (115.0, 65.0)],
        },
    );
    doc.add(
        style
            .clone()
            .with_color(COLOR_LIME)
            .with_preset(StrokePreset::Small),
        AnnotationKind::StepBadge {
            cx: 150.0,
            cy: 68.0,
            number: 1,
        },
    );
    doc.add(
        style.clone(),
        AnnotationKind::Mosaic {
            x: 10.0,
            y: 95.0,
            w: 36.0,
            h: 30.0,
            block_size: 10,
        },
    );
    doc.add(
        style.clone(),
        AnnotationKind::loupe_in_place(90.0, 110.0, 24.0, 2.5),
    );
    doc.add(
        style.clone().with_color(COLOR_IVORY),
        AnnotationKind::Text {
            x: 125.0,
            y: 100.0,
            content: "Line 1\n第二行".into(),
            font_family: None,
        },
    );
    // Intentionally out-of-bounds shapes must not panic.
    doc.add(
        style.clone(),
        AnnotationKind::Mosaic {
            x: -50.0,
            y: -50.0,
            w: 600.0,
            h: 20.0,
            block_size: 12,
        },
    );
    doc.add(
        style.clone(),
        AnnotationKind::Loupe {
            shape: LoupeShape::RoundedRect,
            src_cx: -40.0,
            src_cy: 500.0,
            src_rx: 12.0,
            src_ry: 8.0,
            view_cx: 260.0,
            view_cy: -20.0,
            zoom: 4.0,
        },
    );

    let mut text = TextEngine::new();
    let exported = render_onto_rgba(&base, 200.0, 150.0, &doc, &mut text);
    assert_eq!(exported.width, base.width);
    assert_eq!(exported.height, base.height);
    assert_ne!(exported.pixels, base.pixels);

    // Also test interactive preview rendering with flip_h, draft, and selection overlay.
    let mut preview = Pixmap::new(300, 240).unwrap();
    let vp = PreviewViewport {
        dst_x: 12.0,
        dst_y: 10.0,
        base_logical_w: 200.0,
        base_logical_h: 150.0,
        zoom: 0.9,
        scale: 1.5,
        flip_h: true,
    };
    let draft = Annotation {
        id: 999,
        style,
        kind: AnnotationKind::Arrow {
            x0: 15.0,
            y0: 15.0,
            x1: 80.0,
            y1: 90.0,
        },
    };
    render_doc_on_pixmap(
        &mut preview,
        &base,
        &vp,
        &doc,
        Some(&draft),
        Some(7),
        &mut text,
    );
    assert!(preview.data().iter().any(|&b| b != 0));
}

#[test]
fn contrast_text_switches_between_dark_and_light() {
    assert_eq!(contrast_text_color(COLOR_LIME), (20, 22, 26, 255));
    assert_eq!(contrast_text_color(COLOR_AMBER), (20, 22, 26, 255));
    assert_eq!(contrast_text_color(COLOR_IVORY), (20, 22, 26, 255));
    assert_eq!(contrast_text_color(COLOR_RED), (255, 255, 255, 255));
}

#[test]
fn independent_stroke_and_fill_render_distinctly() {
    let base = RgbaImage::new(120, 60, [20, 24, 30, 255].repeat(120 * 60)).unwrap();
    let mut doc = AnnotationDoc::new();
    let s = AnnotationStyle::default().with_color(COLOR_RED);

    // 1. Hollow outline only (fill alpha = 0).
    doc.add(
        s.clone(),
        AnnotationKind::Rect {
            x: 5.0,
            y: 10.0,
            w: 30.0,
            h: 30.0,
        },
    );
    // 2. Translucent cyan fill + red outline.
    doc.add(
        s.clone().with_fill_color([56, 189, 248, 80]),
        AnnotationKind::Rect {
            x: 45.0,
            y: 10.0,
            w: 30.0,
            h: 30.0,
        },
    );
    // 3. Borderless solid lime ellipse (stroke_width = 0.0, opaque fill).
    doc.add(
        s.with_stroke_width(0.0).with_fill_color(COLOR_LIME),
        AnnotationKind::Ellipse {
            x: 85.0,
            y: 10.0,
            w: 30.0,
            h: 30.0,
        },
    );

    let mut text = TextEngine::new();
    let out = render_onto_rgba(&base, 120.0, 60.0, &doc, &mut text);

    // Hollow rect interior untouched.
    assert_eq!(out.pixel_at(20, 25), Some([20, 24, 30, 255]));
    // Translucent cyan fill blended cleanly over dark background; top border is red.
    let trans = out.pixel_at(60, 25).unwrap();
    assert!(trans[2] > 75 && trans[0] < 60, "got {trans:?}");
    let border = out.pixel_at(60, 10).unwrap();
    assert!(border[0] > 200, "expected red stroke, got {border:?}");
    // Borderless solid lime ellipse filled cleanly with no red stroke on rim.
    assert_eq!(out.pixel_at(100, 25), Some(COLOR_LIME));
}

#[test]
fn rounded_rect_callout_loupe_magnifies_large_dimensions() {
    let w = 600u32;
    let h = 400u32;
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) as usize) * 4;
            if (80..140).contains(&x) && (80..120).contains(&y) {
                pixels[idx..idx + 4].copy_from_slice(&[56, 189, 248, 255]);
            } else {
                pixels[idx..idx + 4].copy_from_slice(&[18, 20, 24, 255]);
            }
        }
    }
    let base = RgbaImage::new(w, h, pixels).unwrap();
    let mut doc = AnnotationDoc::new();
    // Source (104, 56) at 2.5x -> view (260, 140) = 520x280 magnified lens.
    doc.add(
        AnnotationStyle::default().with_loupe_shape(LoupeShape::RoundedRect),
        AnnotationKind::Loupe {
            shape: LoupeShape::RoundedRect,
            src_cx: 110.0,
            src_cy: 100.0,
            src_rx: 104.0,
            src_ry: 56.0,
            view_cx: 330.0,
            view_cy: 210.0,
            zoom: 2.5,
        },
    );
    let mut text = TextEngine::new();
    let out = render_onto_rgba(&base, w as f32, h as f32, &doc, &mut text);
    let center = out.pixel_at(330, 210).unwrap();
    assert!(center[2] > 220 && center[1] > 160, "got {center:?}");
}

#[test]
fn loupe_draft_keeps_center_unobstructed_and_ellipse_supports_non_square_aspect() {
    let w = 240u32;
    let h = 160u32;
    let mut pixels = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) as usize) * 4;
            if (116..=124).contains(&x) && (76..=84).contains(&y) {
                pixels[idx..idx + 4].copy_from_slice(&[20, 240, 80, 255]);
            } else {
                pixels[idx..idx + 4].copy_from_slice(&[18, 30, 80, 255]);
            }
        }
    }
    let base = RgbaImage::new(w, h, pixels).unwrap();
    let mut text = TextEngine::new();

    // 1. Live draft Loupe: center pixels of preview pixmap remain transparent (unobstructed)!
    let draft = Annotation {
        id: 0,
        style: AnnotationStyle::default().with_loupe_shape(LoupeShape::Ellipse),
        kind: AnnotationKind::loupe_in_place_shaped(
            LoupeShape::Ellipse,
            120.0,
            80.0,
            40.0,
            16.0,
            2.5,
        ),
    };
    let mut draft_pix = Pixmap::new(w, h).unwrap();
    let vp = PreviewViewport {
        dst_x: 0.0,
        dst_y: 0.0,
        base_logical_w: w as f32,
        base_logical_h: h as f32,
        zoom: 1.0,
        scale: 1.0,
        flip_h: false,
    };
    let empty = AnnotationDoc::new();
    render_doc_on_pixmap(
        &mut draft_pix,
        &base,
        &vp,
        &empty,
        Some(&draft),
        None,
        &mut text,
    );
    let center_idx = ((80 * w + 120) as usize) * 4;
    assert_eq!(draft_pix.data()[center_idx + 3], 0);
    assert!(draft_pix.data().iter().any(|&b| b != 0));

    // 2. Committed free-aspect Ellipse Loupe (rx=40, ry=16 at 2x -> view rx=80, ry=32):
    let mut doc = AnnotationDoc::new();
    doc.add(
        AnnotationStyle::default().with_loupe_shape(LoupeShape::Ellipse),
        AnnotationKind::Loupe {
            shape: LoupeShape::Ellipse,
            src_cx: 120.0,
            src_cy: 80.0,
            src_rx: 40.0,
            src_ry: 16.0,
            view_cx: 120.0,
            view_cy: 80.0,
            zoom: 2.0,
        },
    );
    let committed = render_onto_rgba(&base, w as f32, h as f32, &doc, &mut text);
    let c = committed.pixel_at(120, 80).unwrap();
    assert!(c[1] > 200, "expected magnified green at center, got {c:?}");
    assert_eq!(committed.pixel_at(120, 135), Some([18, 30, 80, 255]));
}

#[test]
fn line_renders_cleanly_and_loupe_badge_can_be_hidden() {
    let base = RgbaImage::new(200, 160, [20, 24, 30, 255].repeat(200 * 160)).unwrap();
    let mut text = TextEngine::new();

    // 1. Line primitive draws red pixels along its segment and leaves off-segment untouched.
    let mut line_doc = AnnotationDoc::new();
    line_doc.add(
        AnnotationStyle::default()
            .with_color(COLOR_RED)
            .with_stroke_width(4.0),
        AnnotationKind::Line {
            x0: 20.0,
            y0: 40.0,
            x1: 120.0,
            y1: 40.0,
        },
    );
    let line_out = render_onto_rgba(&base, 200.0, 160.0, &line_doc, &mut text);
    assert_eq!(line_out.pixel_at(70, 40), Some(COLOR_RED));
    assert_eq!(line_out.pixel_at(70, 80), Some([20, 24, 30, 255]));

    // 2. Loupe with loupe_show_badge = false omits the bottom magnification pill.
    let mut make_loupe = |show_badge: bool| {
        let mut d = AnnotationDoc::new();
        d.add(
            AnnotationStyle::default()
                .with_loupe_shape(LoupeShape::RoundedRect)
                .with_loupe_show_badge(show_badge),
            AnnotationKind::loupe_in_place_shaped(
                LoupeShape::RoundedRect,
                100.0,
                70.0,
                30.0,
                20.0,
                2.0,
            ),
        );
        render_onto_rgba(&base, 200.0, 160.0, &d, &mut text)
    };
    let with_badge = make_loupe(true);
    let without_badge = make_loupe(false);
    assert_ne!(with_badge.pixels, without_badge.pixels);
    let p_with = with_badge.pixel_at(100, 116).unwrap();
    let p_without = without_badge.pixel_at(100, 116).unwrap();
    assert_ne!(p_with, p_without);
}

#[test]
fn text_annotation_renders_with_per_item_font_family_and_selection_box() {
    let base = RgbaImage::new(260, 100, [18, 20, 24, 255].repeat(260 * 100)).unwrap();
    let mut text = TextEngine::new();
    let chosen = text.system_font_families().first().cloned();

    let mut doc = AnnotationDoc::new();
    let style = AnnotationStyle::default()
        .with_color(COLOR_IVORY)
        .with_font_family(chosen.clone());
    doc.add(
        style,
        AnnotationKind::Text {
            x: 16.0,
            y: 20.0,
            content: "Scene 字体测试".to_owned(),
            font_family: chosen,
        },
    );

    let exported = render_onto_rgba(&base, 260.0, 100.0, &doc, &mut text);
    assert_ne!(exported.pixels, base.pixels);

    let mut preview = Pixmap::new(260, 100).unwrap();
    let vp = PreviewViewport {
        dst_x: 0.0,
        dst_y: 0.0,
        base_logical_w: 260.0,
        base_logical_h: 100.0,
        zoom: 1.0,
        scale: 1.0,
        flip_h: false,
    };
    render_doc_on_pixmap(&mut preview, &base, &vp, &doc, None, Some(0), &mut text);
    assert!(preview.data().iter().any(|&b| b != 0));
}

#[test]
fn live_mode_wireframe_renders_mosaic_and_loupe_without_base_image() {
    let mut text = TextEngine::new();
    let mut doc = AnnotationDoc::new();
    let style = AnnotationStyle::default();
    doc.add(
        style.clone(),
        AnnotationKind::Mosaic {
            x: 20.0,
            y: 20.0,
            w: 80.0,
            h: 60.0,
            block_size: 12,
        },
    );
    doc.add(
        style.clone(),
        AnnotationKind::Loupe {
            shape: LoupeShape::Ellipse,
            src_cx: 150.0,
            src_cy: 60.0,
            src_rx: 20.0,
            src_ry: 20.0,
            view_cx: 230.0,
            view_cy: 110.0,
            zoom: 2.5,
        },
    );
    doc.add(
        style,
        AnnotationKind::Arrow {
            x0: 10.0,
            y0: 150.0,
            x1: 90.0,
            y1: 150.0,
        },
    );

    let mut pix = Pixmap::new(320, 200).unwrap();
    let vp = PreviewViewport {
        dst_x: 0.0,
        dst_y: 0.0,
        base_logical_w: 320.0,
        base_logical_h: 200.0,
        zoom: 1.0,
        scale: 1.0,
        flip_h: false,
    };
    render_doc_on_pixmap_opt_base(&mut pix, None, &vp, &doc, None, None, &mut text);

    // Mosaic region interior has subtle non-opaque wireframe tint (never opaque stale pixels).
    let mosaic_center = pix.pixel(60, 50).unwrap();
    assert!(
        mosaic_center.alpha() > 0 && mosaic_center.alpha() < 120,
        "expected translucent wireframe tint in mosaic live preview, got {mosaic_center:?}"
    );
    // Loupe view interior has subtle non-opaque wireframe tint.
    let loupe_center = pix.pixel(230, 110).unwrap();
    assert!(
        loupe_center.alpha() > 0 && loupe_center.alpha() < 120,
        "expected translucent wireframe tint in loupe live preview, got {loupe_center:?}"
    );
    // Vector arrow still renders at full opacity.
    let arrow_mid = pix.pixel(40, 150).unwrap();
    assert_eq!(arrow_mid.alpha(), 255);
}
