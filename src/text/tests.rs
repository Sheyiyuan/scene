use std::collections::HashSet;

use tiny_skia::Pixmap;

use crate::config::FontConfig;
use crate::theme::{UiPalette, rgba_tuple};

use super::fonts::{filter_font_family_list, sort_font_families};
use super::{TextEngine, render_text_pin_card};

#[test]
fn measure_and_draw_labels_work_at_fractional_scale() {
    let mut engine = TextEngine::new();
    let (w, h) = engine.measure_label("Scene 1920x1080", 13.0, true);
    assert!(w > 10.0);
    assert!(h >= 13.0);

    let text_primary = rgba_tuple(UiPalette::dark().text_primary);
    let mut pixmap = Pixmap::new(320, 100).unwrap();
    let (dw, dh) = engine.draw_label(
        &mut pixmap,
        "Scene 截图贴图",
        10.0,
        12.0,
        240.0,
        13.0,
        false,
        text_primary,
        1.25,
    );
    assert!(dw > 0.0 && dh > 0.0);

    engine.draw_label_centered(
        &mut pixmap,
        "100%",
        10.0,
        40.0,
        100.0,
        28.0,
        12.0,
        true,
        text_primary,
        1.5,
    );
    assert!(pixmap.data().iter().any(|&b| b != 0));
}

#[test]
fn render_text_pin_card_produces_valid_non_empty_straight_rgba() {
    let mut engine = TextEngine::new();
    let (w, h, rgba) = engine.render_text_pin_card(
        "Hello SkyPath Scene!\n支持中文多行自动换行卡片渲染测试。",
        420,
    );
    assert!((160..=420).contains(&w));
    assert!(h >= 56);
    assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
    assert!(rgba.iter().any(|&b| b != 0));

    // Corner (0,0) should be transparent due to rounded card corners.
    assert_eq!(rgba[3], 0);
    // Center pixel should be opaque/translucent dark card or text.
    let center = ((h as usize / 2) * (w as usize) + (w as usize / 2)) * 4;
    assert!(rgba[center + 3] > 200);
}

#[test]
fn render_text_pin_card_handles_empty_text_gracefully() {
    let (w, h, rgba) = render_text_pin_card("   ", 320);
    assert!(w >= 160 && h >= 56);
    assert_eq!(rgba.len(), (w as usize) * (h as usize) * 4);
}

#[test]
fn embedded_misans_subsets_load_and_system_families_are_deduplicated_and_sorted() {
    let cfg = FontConfig {
        ui: Some("MiSans".to_owned()),
        mono: None,
        annotation: Some("Noto Sans".to_owned()),
    };
    let mut engine = TextEngine::with_config(cfg.clone());
    assert_eq!(engine.font_config(), &cfg);

    // Both embedded MiSans faces (Regular: "MiSans", Medium: "MiSans Medium") must load in fontdb.
    let misans_faces = engine
        .font_system
        .db()
        .faces()
        .filter(|f| {
            f.families
                .iter()
                .any(|(name, _)| name == "MiSans" || name == "MiSans Medium")
        })
        .count();
    assert!(
        misans_faces >= 2,
        "expected embedded MiSans Regular & Medium faces, found {misans_faces}"
    );

    // system_font_families must contain no empty or duplicate names and follow sort order.
    let fams = engine.system_font_families();
    let unique: HashSet<&str> = fams.iter().map(String::as_str).collect();
    assert_eq!(unique.len(), fams.len());
    assert!(fams.iter().all(|f| !f.trim().is_empty()));
    let mut resorted = fams.to_vec();
    sort_font_families(&mut resorted);
    assert_eq!(fams, resorted.as_slice());

    // draw_label_with_family and annotation text helpers render cleanly.
    let text_primary = rgba_tuple(UiPalette::dark().text_primary);
    let mut pixmap = Pixmap::new(300, 120).unwrap();
    let (w1, h1) = engine.draw_label_with_family(
        &mut pixmap,
        "矩形 椭圆 放大镜",
        8.0,
        8.0,
        260.0,
        14.0,
        Some("MiSans"),
        text_primary,
        1.0,
    );
    assert!(w1 > 0.0 && h1 > 0.0);

    let (aw, ah) = engine.measure_annotation_text("Hello 标注文字", 18.0, None);
    assert!(aw > 0.0 && ah >= 18.0);
    let (dw, dh) = engine.draw_annotation_text(
        &mut pixmap,
        "Hello 标注文字",
        8.0,
        40.0,
        0.0,
        18.0,
        None,
        text_primary,
        1.25,
    );
    assert!(dw > 0.0 && dh > 0.0);
    assert!(pixmap.data().iter().any(|&b| b != 0));
}

#[test]
fn filter_font_families_ranks_recent_prefix_and_multi_token_matches() {
    let mut families = vec![
        "Source Han Sans SC".to_owned(),
        "Noto Serif CJK SC".to_owned(),
        "Noto Sans CJK SC".to_owned(),
        "iA Writer Mono".to_owned(),
        "DejaVu Sans".to_owned(),
        "思源黑体".to_owned(),
        "霞鹜文楷".to_owned(),
        "Fira Code".to_owned(),
    ];
    sort_font_families(&mut families);

    // ASCII/Latin sorted case-insensitively before CJK.
    assert_eq!(
        families,
        vec![
            "DejaVu Sans",
            "Fira Code",
            "iA Writer Mono",
            "Noto Sans CJK SC",
            "Noto Serif CJK SC",
            "Source Han Sans SC",
            "思源黑体",
            "霞鹜文楷",
        ]
    );

    let recent = vec![
        "Noto Serif CJK SC".to_owned(),
        "NonExistentFont".to_owned(),
        "Fira Code".to_owned(),
        "fira code".to_owned(),
    ];

    // Empty / whitespace query: valid recent first (deduped), then remaining system fonts.
    let empty_res = filter_font_family_list(&families, "   ", &recent);
    assert_eq!(
        empty_res,
        vec![
            "Noto Serif CJK SC",
            "Fira Code",
            "DejaVu Sans",
            "iA Writer Mono",
            "Noto Sans CJK SC",
            "Source Han Sans SC",
            "思源黑体",
            "霞鹜文楷",
        ]
    );

    // Query "noto": matching recent first ("Noto Serif CJK SC"), then prefix ("Noto Sans CJK SC").
    let noto_res = filter_font_family_list(&families, "NOTO", &recent);
    assert_eq!(noto_res, vec!["Noto Serif CJK SC", "Noto Sans CJK SC"]);

    // Query "sans": no recent match, no prefix match -> sorted substring matches.
    let sans_res = filter_font_family_list(&families, "sans", &recent);
    assert_eq!(
        sans_res,
        vec!["DejaVu Sans", "Noto Sans CJK SC", "Source Han Sans SC"]
    );

    // Multi-token query "noto cjk" matches both Noto CJK fonts with recent first.
    let multi_res = filter_font_family_list(&families, "noto cjk", &recent);
    assert_eq!(multi_res, vec!["Noto Serif CJK SC", "Noto Sans CJK SC"]);

    // Prefix beats non-prefix substring when neither is recent.
    let prefix_vs_sub = filter_font_family_list(&families, "deja", &[]);
    assert_eq!(prefix_vs_sub, vec!["DejaVu Sans"]);

    let f_prefix_vs_sub = filter_font_family_list(
        &[
            "Alpha Noto".to_owned(),
            "Noto Mono".to_owned(),
            "Noto Sans".to_owned(),
        ],
        "noto",
        &[],
    );
    assert_eq!(
        f_prefix_vs_sub,
        vec!["Noto Mono", "Noto Sans", "Alpha Noto"]
    );

    // CJK substring query.
    let cjk_res = filter_font_family_list(&families, "文楷", &recent);
    assert_eq!(cjk_res, vec!["霞鹜文楷"]);
}
