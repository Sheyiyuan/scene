use std::fs;

use super::*;

fn sample_doc_all_nine() -> AnnotationDoc {
    let mut doc = AnnotationDoc::new();
    let style = AnnotationStyle::default();

    doc.add(
        style.clone(),
        AnnotationKind::Rect {
            x: 10.0,
            y: 10.0,
            w: 80.0,
            h: 50.0,
        },
    );
    doc.add(
        style.clone().with_color(COLOR_AMBER),
        AnnotationKind::Ellipse {
            x: 120.0,
            y: 10.0,
            w: 80.0,
            h: 60.0,
        },
    );
    doc.add(
        style.clone().with_color(COLOR_LIME),
        AnnotationKind::Arrow {
            x0: 220.0,
            y0: 20.0,
            x1: 300.0,
            y1: 70.0,
        },
    );
    doc.add(
        style.clone().with_color(COLOR_CYAN),
        AnnotationKind::Freehand {
            points: vec![(10.0, 100.0), (40.0, 120.0), (80.0, 105.0)],
        },
    );
    doc.add(
        style.clone().with_color(COLOR_AMBER),
        AnnotationKind::Highlighter {
            points: vec![(110.0, 110.0), (190.0, 110.0)],
        },
    );
    let n1 = doc.next_step_number();
    doc.add(
        style.clone().with_color(COLOR_RED),
        AnnotationKind::StepBadge {
            cx: 250.0,
            cy: 120.0,
            number: n1,
        },
    );
    doc.add(
        style.clone(),
        AnnotationKind::Mosaic {
            x: 10.0,
            y: 160.0,
            w: 60.0,
            h: 40.0,
            block_size: 12,
        },
    );
    doc.add(
        style.clone(),
        AnnotationKind::Loupe {
            shape: LoupeShape::Ellipse,
            src_cx: 130.0,
            src_cy: 190.0,
            src_rx: 16.0,
            src_ry: 16.0,
            view_cx: 230.0,
            view_cy: 210.0,
            zoom: 2.5,
        },
    );
    doc.add(
        style
            .with_color(COLOR_IVORY)
            .with_font_family(Some("MiSans".to_owned())),
        AnnotationKind::Text {
            x: 310.0,
            y: 180.0,
            content: "Hello\nScene".to_owned(),
            font_family: Some("MiSans".to_owned()),
        },
    );
    doc
}

#[test]
fn crud_step_numbering_and_style_sync() {
    let mut doc = AnnotationDoc::new();
    assert!(doc.is_empty());
    assert_eq!(doc.next_step_number(), 1);

    let s = AnnotationStyle::default();
    let i0 = doc.add(
        s.clone(),
        AnnotationKind::StepBadge {
            cx: 20.0,
            cy: 20.0,
            number: doc.next_step_number(),
        },
    );
    assert_eq!(i0, 0);
    assert_eq!(doc.next_step_number(), 2);

    let i1 = doc.add(
        s.clone(),
        AnnotationKind::StepBadge {
            cx: 60.0,
            cy: 20.0,
            number: doc.next_step_number(),
        },
    );
    assert_eq!(i1, 1);
    assert_eq!(doc.next_step_number(), 3);

    // Removing the tail step badge lets numbering cleanly continue from 2.
    assert!(doc.remove(i1));
    assert_eq!(doc.next_step_number(), 2);
    assert!(!doc.remove(99));

    // Source-first Loupe: changing zoom preserves src_rx/src_ry while scaling view_radii.
    let i_loupe = doc.add(
        s.clone(),
        AnnotationKind::loupe_in_place(50.0, 50.0, 20.0, 2.5),
    );
    let updated_style = s
        .clone()
        .with_loupe_zoom(4.0)
        .with_loupe_shape(LoupeShape::RoundedRect)
        .with_preset(StrokePreset::Large);
    doc.set_item_style(i_loupe, updated_style.clone());
    match doc.get(i_loupe).unwrap().kind {
        AnnotationKind::Loupe {
            shape,
            zoom,
            src_rx,
            src_ry,
            ..
        } => {
            assert_eq!(shape, LoupeShape::RoundedRect);
            assert!((zoom - 4.0).abs() < 1e-4);
            // Source extent remains untouched when zoom increases!
            assert!((src_rx - 20.0).abs() < 1e-4);
            assert!((src_ry - 20.0).abs() < 1e-4);
            let (vx, vy) = loupe_view_radii(src_rx, src_ry, zoom);
            assert!((vx - 80.0).abs() < 1e-4);
            assert!((vy - 80.0).abs() < 1e-4);
        }
        _ => panic!("expected loupe"),
    }

    // Resize RoundedRect Loupe via cursor at (650, 450) -> view=(600, 400), src=(150, 100) at 4x.
    doc.resize_loupe(i_loupe, 650.0, 450.0, false);
    match doc.get(i_loupe).unwrap().kind {
        AnnotationKind::Loupe {
            src_rx,
            src_ry,
            zoom,
            ..
        } => {
            assert!((src_rx - 150.0).abs() < 1e-3);
            assert!((src_ry - 100.0).abs() < 1e-3);
            let (vx, vy) = loupe_view_radii(src_rx, src_ry, zoom);
            assert!((vx - 600.0).abs() < 1e-3);
            assert!((vy - 400.0).abs() < 1e-3);
        }
        _ => panic!("expected loupe"),
    }

    // Switching back to Ellipse preserves non-square (150, 100) aspect ratio!
    doc.set_item_style(i_loupe, updated_style.with_loupe_shape(LoupeShape::Ellipse));
    match doc.get(i_loupe).unwrap().kind {
        AnnotationKind::Loupe {
            shape,
            src_rx,
            src_ry,
            ..
        } => {
            assert_eq!(shape, LoupeShape::Ellipse);
            assert!((src_rx - 150.0).abs() < 1e-3);
            assert!((src_ry - 100.0).abs() < 1e-3);
        }
        _ => panic!("expected loupe"),
    }

    // Resizing Ellipse with Shift constrained locks src_rx == src_ry.
    doc.resize_loupe(i_loupe, 450.0, 250.0, true);
    match doc.get(i_loupe).unwrap().kind {
        AnnotationKind::Loupe { src_rx, src_ry, .. } => {
            assert!((src_rx - src_ry).abs() < 1e-3);
        }
        _ => panic!("expected loupe"),
    }

    let i_text = doc.add(
        s,
        AnnotationKind::Text {
            x: 10.0,
            y: 10.0,
            content: "old".into(),
            font_family: None,
        },
    );
    doc.update_text(i_text, "new".into());
    assert!(matches!(
        &doc.get(i_text).unwrap().kind,
        AnnotationKind::Text { content, .. } if content == "new"
    ));
}

#[test]
fn undo_redo_stack_cap_and_redo_clearing() {
    let mut doc = AnnotationDoc::new();
    let style = AnnotationStyle::default();
    assert!(!doc.can_undo());
    assert!(!doc.can_redo());
    assert!(!doc.undo());
    assert!(!doc.redo());

    // Add more than MAX_UNDO_STEPS items and verify cap at 64.
    for n in 0..(MAX_UNDO_STEPS + 10) {
        doc.add(
            style.clone(),
            AnnotationKind::StepBadge {
                cx: n as f32 * 5.0,
                cy: 10.0,
                number: doc.next_step_number(),
            },
        );
    }
    assert_eq!(doc.len(), MAX_UNDO_STEPS + 10);

    let mut undone = 0;
    while doc.undo() {
        undone += 1;
    }
    assert_eq!(undone, MAX_UNDO_STEPS);
    assert_eq!(doc.len(), 10);
    assert!(!doc.can_undo());
    assert!(doc.can_redo());

    assert!(doc.redo());
    assert_eq!(doc.len(), 11);

    // New edit clears redo stack.
    doc.add(
        style,
        AnnotationKind::Rect {
            x: 0.0,
            y: 0.0,
            w: 20.0,
            h: 20.0,
        },
    );
    assert!(!doc.can_redo());
    assert!(!doc.redo());
}

#[test]
fn hit_test_covers_all_nine_kinds_and_loupe_parts() {
    let mut doc = sample_doc_all_nine();

    // 0: Rect edge hits, deep interior misses.
    assert_eq!(doc.hit_test(10.0, 35.0, 5.0), Some((0, None)));
    assert_eq!(doc.hit_test(50.0, 35.0, 5.0), None);

    // 1: Ellipse perimeter hits, center misses.
    assert_eq!(doc.hit_test(160.0, 10.0, 5.0), Some((1, None)));
    assert_eq!(doc.hit_test(160.0, 40.0, 5.0), None);

    // 2: Arrow shaft hits.
    assert_eq!(doc.hit_test(260.0, 45.0, 5.0), Some((2, None)));

    // 3: Freehand polyline hits.
    assert_eq!(doc.hit_test(40.0, 120.0, 5.0), Some((3, None)));

    // 4: Highlighter wide stroke hits.
    assert_eq!(doc.hit_test(150.0, 116.0, 4.0), Some((4, None)));

    // 5: StepBadge circle hits.
    assert_eq!(doc.hit_test(250.0, 120.0, 4.0), Some((5, None)));

    // 6: Mosaic solid rectangle hits inside.
    assert_eq!(doc.hit_test(40.0, 180.0, 4.0), Some((6, None)));

    // 7: Callout Loupe differentiates Source vs View handles.
    assert_eq!(
        doc.hit_test(130.0, 190.0, 4.0),
        Some((7, Some(LoupePart::Source)))
    );
    assert_eq!(
        doc.hit_test(230.0, 210.0, 4.0),
        Some((7, Some(LoupePart::View)))
    );

    // 8: Text bounding box hits.
    assert_eq!(doc.hit_test(325.0, 195.0, 4.0), Some((8, None)));

    // Independent LoupePart dragging: move View only, then Source only.
    doc.push_snapshot();
    doc.translate(7, 20.0, -10.0, Some(LoupePart::View));
    match doc.get(7).unwrap().kind {
        AnnotationKind::Loupe {
            src_cx,
            src_cy,
            view_cx,
            view_cy,
            ..
        } => {
            assert!((src_cx - 130.0).abs() < 1e-4);
            assert!((src_cy - 190.0).abs() < 1e-4);
            assert!((view_cx - 250.0).abs() < 1e-4);
            assert!((view_cy - 200.0).abs() < 1e-4);
        }
        _ => panic!("expected loupe"),
    }
    doc.translate(7, -15.0, 5.0, Some(LoupePart::Source));
    match doc.get(7).unwrap().kind {
        AnnotationKind::Loupe {
            src_cx,
            src_cy,
            view_cx,
            view_cy,
            ..
        } => {
            assert!((src_cx - 115.0).abs() < 1e-4);
            assert!((src_cy - 195.0).abs() < 1e-4);
            assert!((view_cx - 250.0).abs() < 1e-4);
            assert!((view_cy - 200.0).abs() < 1e-4);
        }
        _ => panic!("expected loupe"),
    }

    // In-place Loupe defaults to dragging View so pulling creates a callout.
    let in_place_idx = doc.add(
        AnnotationStyle::default(),
        AnnotationKind::loupe_in_place(400.0, 400.0, 36.0, 2.5),
    );
    assert_eq!(
        doc.hit_test(400.0, 400.0, 4.0),
        Some((in_place_idx, Some(LoupePart::View)))
    );
    doc.translate(in_place_idx, 60.0, 0.0, Some(LoupePart::View));
    match doc.get(in_place_idx).unwrap().kind {
        AnnotationKind::Loupe {
            src_cx,
            src_cy,
            view_cx,
            view_cy,
            ..
        } => {
            assert!(is_loupe_callout(src_cx, src_cy, view_cx, view_cy));
        }
        _ => panic!("expected loupe"),
    }
}

#[test]
fn json_serialization_roundtrip_and_bounding_boxes() {
    let doc = sample_doc_all_nine();
    for idx in 0..doc.len() {
        let bbox = doc.bounding_box(idx).expect("every sample item has bbox");
        assert!(bbox.2 >= 1.0 && bbox.3 >= 1.0);
    }

    let json = doc.to_json().expect("serialize");
    let restored = AnnotationDoc::from_json(&json).expect("deserialize");
    assert_eq!(restored.items(), doc.items());
    assert_eq!(restored.next_step_number(), doc.next_step_number());
    assert!(!restored.can_undo());
    assert!(!restored.can_redo());
}

#[test]
fn hit_test_prefers_topmost_and_drag_collapses_into_single_undo() {
    let mut doc = AnnotationDoc::new();
    let style = AnnotationStyle::default();
    let bottom = doc.add(
        style.clone(),
        AnnotationKind::Mosaic {
            x: 10.0,
            y: 10.0,
            w: 80.0,
            h: 80.0,
            block_size: 12,
        },
    );
    let top = doc.add(
        style,
        AnnotationKind::StepBadge {
            cx: 50.0,
            cy: 50.0,
            number: 1,
        },
    );
    assert_eq!(bottom, 0);
    assert_eq!(top, 1);

    // Overlapping point hits the topmost item first.
    assert_eq!(doc.hit_test(50.0, 50.0, 4.0), Some((top, None)));

    // Multiple incremental translates after one push_snapshot collapse into a single undo.
    doc.push_snapshot();
    doc.translate(top, 10.0, 5.0, None);
    doc.translate(top, 15.0, -5.0, None);
    assert!(matches!(
        doc.get(top).unwrap().kind,
        AnnotationKind::StepBadge { cx, cy, .. } if (cx - 75.0).abs() < 1e-4 && (cy - 50.0).abs() < 1e-4
    ));
    assert!(doc.undo());
    assert!(matches!(
        doc.get(top).unwrap().kind,
        AnnotationKind::StepBadge { cx, cy, .. } if (cx - 50.0).abs() < 1e-4 && (cy - 50.0).abs() < 1e-4
    ));
}

#[test]
fn filled_shapes_hit_interior_and_loupe_resize_handle_hits() {
    let mut doc = AnnotationDoc::new();
    let solid_rect = doc.add(
        AnnotationStyle::default()
            .with_stroke_width(0.0)
            .with_fill_color([255, 69, 58, 255]),
        AnnotationKind::Rect {
            x: 10.0,
            y: 10.0,
            w: 100.0,
            h: 80.0,
        },
    );
    let trans_ellipse = doc.add(
        AnnotationStyle::default().with_fill_color([56, 189, 248, 80]),
        AnnotationKind::Ellipse {
            x: 150.0,
            y: 10.0,
            w: 100.0,
            h: 80.0,
        },
    );
    assert_eq!(doc.hit_test(60.0, 50.0, 4.0), Some((solid_rect, None)));
    assert_eq!(doc.hit_test(200.0, 50.0, 4.0), Some((trans_ellipse, None)));

    // Source (36, 24) at 2.5x -> view (90, 60) -> ResizeHandle at (390, 360).
    let loupe = doc.add(
        AnnotationStyle::default().with_loupe_shape(LoupeShape::RoundedRect),
        AnnotationKind::loupe_in_place_shaped(
            LoupeShape::RoundedRect,
            300.0,
            300.0,
            36.0,
            24.0,
            2.5,
        ),
    );
    assert_eq!(
        doc.hit_test(390.0, 360.0, 6.0),
        Some((loupe, Some(LoupePart::ResizeHandle)))
    );
    assert_eq!(
        doc.hit_test(300.0, 300.0, 6.0),
        Some((loupe, Some(LoupePart::View)))
    );
}

#[test]
fn default_style_is_vivid_red_with_linked_fill_and_persists_cleanly() {
    let mut s = AnnotationStyle::default();
    assert_eq!(s.color, DEFAULT_COLOR);
    assert_eq!(DEFAULT_COLOR, [239, 68, 68, 255]);
    assert!(PICKER_PRESETS.contains(&COLOR_LIME));
    assert_eq!(
        s.fill_color,
        [DEFAULT_COLOR[0], DEFAULT_COLOR[1], DEFAULT_COLOR[2], 0]
    );
    assert!(s.link_fill_color);
    assert_eq!(
        s.effective_fill_color(),
        [DEFAULT_COLOR[0], DEFAULT_COLOR[1], DEFAULT_COLOR[2], 0]
    );

    // While linked, updating stroke RGB synchronizes fill RGB without touching fill alpha.
    s.set_fill_alpha(96);
    s.set_stroke_rgb(56, 189, 248);
    assert_eq!(s.color, [56, 189, 248, 255]);
    assert_eq!(s.effective_fill_color(), [56, 189, 248, 96]);

    // Picking an explicit fill color unlinks and preserves stroke RGB + independent alphas.
    s.set_fill_rgb(255, 69, 58);
    assert!(!s.link_fill_color);
    assert_eq!(s.unlinked_fill_rgb, [255, 69, 58]);
    assert_eq!(s.effective_fill_color(), [255, 69, 58, 96]);
    assert_eq!(s.color, [56, 189, 248, 255]);

    // Re-linking backs up fill RGB and syncs fill RGB to stroke; unlinking restores red losslessly!
    s.toggle_link_fill_color();
    assert!(s.link_fill_color);
    assert_eq!(s.effective_fill_color(), [56, 189, 248, 96]);
    s.toggle_link_fill_color();
    assert!(!s.link_fill_color);
    assert_eq!(s.effective_fill_color(), [255, 69, 58, 96]);

    // Style persistence round-trip via temporary style.json.
    let tmp_dir = std::env::temp_dir().join(format!(
        "scene-style-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let path = tmp_dir.join("scene").join("style.json");
    assert_eq!(load_persisted_style(&path), PersistedStyle::default());
    let persisted = PersistedStyle {
        style: s.clone().with_font_family(Some("MiSans".to_owned())),
        recent_fonts: vec!["MiSans".to_owned(), "Noto Sans CJK SC".to_owned()],
    };
    save_persisted_style(&path, &persisted).unwrap();
    assert_eq!(load_persisted_style(&path), persisted);
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn font_family_and_recent_fonts_backward_compat_and_undo() {
    // 1. Legacy style.json without `font_family` or `recent_fonts` deserializes cleanly.
    let legacy_style_json = r#"{
        "color": [255, 69, 58, 255],
        "stroke_width": 4.0,
        "font_size": 22.0,
        "mosaic_block": 12,
        "loupe_zoom": 2.5
    }"#;
    let parsed: PersistedStyle = serde_json::from_str(legacy_style_json).unwrap();
    let parsed = parsed.sanitized();
    assert_eq!(parsed.style.color, COLOR_RED);
    assert_eq!(parsed.style.font_family, None);
    assert!(parsed.recent_fonts.is_empty());

    // 2. Legacy AnnotationDoc JSON with Text missing `font_family` deserializes cleanly.
    let legacy_doc_json = r#"{
        "items": [{
            "id": 1,
            "style": {
                "color": [200, 245, 38, 255],
                "stroke_width": 3.5,
                "font_size": 20.0,
                "mosaic_block": 12,
                "loupe_zoom": 2.5
            },
            "kind": {
                "Text": {
                    "x": 12.0,
                    "y": 34.0,
                    "content": "旧版批注"
                }
            }
        }],
        "next_id": 2,
        "next_step": 1
    }"#;
    let mut doc = AnnotationDoc::from_json(legacy_doc_json).unwrap();
    assert_eq!(doc.len(), 1);
    assert_eq!(doc.get(0).unwrap().style.font_family, None);
    assert!(matches!(
        &doc.get(0).unwrap().kind,
        AnnotationKind::Text {
            font_family: None,
            ..
        }
    ));

    // 3. Updating text font_family syncs both style & Text kind, and Undo/Redo restores cleanly.
    let next_style = doc
        .get(0)
        .unwrap()
        .style
        .clone()
        .with_font_family(Some("Noto Serif".to_owned()));
    doc.set_item_style(0, next_style);
    assert_eq!(
        doc.get(0).unwrap().style.font_family.as_deref(),
        Some("Noto Serif")
    );
    assert!(matches!(
        &doc.get(0).unwrap().kind,
        AnnotationKind::Text {
            font_family: Some(f),
            ..
        } if f == "Noto Serif"
    ));

    assert!(doc.undo());
    assert_eq!(doc.get(0).unwrap().style.font_family, None);
    assert!(matches!(
        &doc.get(0).unwrap().kind,
        AnnotationKind::Text {
            font_family: None,
            ..
        }
    ));

    assert!(doc.redo());
    assert_eq!(
        doc.get(0).unwrap().style.font_family.as_deref(),
        Some("Noto Serif")
    );

    // 4. `record_recent_font` deduplicates case-insensitively and caps at MAX_RECENT_FONTS.
    let mut recents = Vec::new();
    for name in [
        "FontA", "FontB", "FontC", "FontD", "FontE", "FontF", "FontG",
    ] {
        record_recent_font(&mut recents, name);
    }
    assert_eq!(recents.len(), MAX_RECENT_FONTS);
    assert_eq!(recents[0], "FontG");
    assert!(!recents.contains(&"FontA".to_owned()));

    record_recent_font(&mut recents, "fontc");
    assert_eq!(recents.len(), MAX_RECENT_FONTS);
    assert_eq!(recents[0], "fontc");
    assert_eq!(
        recents
            .iter()
            .filter(|r| r.eq_ignore_ascii_case("FontC"))
            .count(),
        1
    );
}

#[test]
fn translate_all_no_undo_shifts_items_loupe_and_undo_redo_snapshots() {
    let mut doc = AnnotationDoc::new();
    let style = AnnotationStyle::default();

    doc.add(
        style.clone(),
        AnnotationKind::Rect {
            x: 20.0,
            y: 30.0,
            w: 50.0,
            h: 40.0,
        },
    );
    doc.add(
        style.clone(),
        AnnotationKind::Loupe {
            shape: LoupeShape::Ellipse,
            src_cx: 40.0,
            src_cy: 50.0,
            src_rx: 15.0,
            src_ry: 15.0,
            view_cx: 120.0,
            view_cy: 110.0,
            zoom: 2.5,
        },
    );
    doc.add(
        style,
        AnnotationKind::Text {
            x: 10.0,
            y: 15.0,
            content: "anchor".to_owned(),
            font_family: None,
        },
    );
    // Undo once so both undo_stack and redo_stack are populated.
    assert!(doc.undo());
    assert_eq!(doc.len(), 2);
    assert!(doc.can_undo());
    assert!(doc.can_redo());

    // Shift origin by (+25, -10) without pushing any undo step.
    doc.translate_all_no_undo(25.0, -10.0);

    // Current Rect & Loupe (BOTH src and view!) shifted cleanly.
    assert!(matches!(
        doc.get(0).unwrap().kind,
        AnnotationKind::Rect { x, y, .. } if (x - 45.0).abs() < 1e-4 && (y - 20.0).abs() < 1e-4
    ));
    assert!(matches!(
        doc.get(1).unwrap().kind,
        AnnotationKind::Loupe {
            src_cx,
            src_cy,
            view_cx,
            view_cy,
            ..
        } if (src_cx - 65.0).abs() < 1e-4
            && (src_cy - 40.0).abs() < 1e-4
            && (view_cx - 145.0).abs() < 1e-4
            && (view_cy - 100.0).abs() < 1e-4
    ));

    // Redo restores the Text item already shifted by (+25, -10)!
    assert!(doc.redo());
    assert_eq!(doc.len(), 3);
    assert!(matches!(
        &doc.get(2).unwrap().kind,
        AnnotationKind::Text { x, y, .. } if (*x - 35.0).abs() < 1e-4 && (*y - 5.0).abs() < 1e-4
    ));

    // Undoing twice returns to snapshot with only Rect, also shifted by (+25, -10)!
    assert!(doc.undo());
    assert!(doc.undo());
    assert_eq!(doc.len(), 1);
    assert!(matches!(
        doc.get(0).unwrap().kind,
        AnnotationKind::Rect { x, y, .. } if (x - 45.0).abs() < 1e-4 && (y - 20.0).abs() < 1e-4
    ));
}
