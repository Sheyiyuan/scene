use std::time::{Duration, Instant};

use tiny_skia::Pixmap;

use crate::{
    geometry::{PinTransform, RectI},
    text::TextEngine,
    theme::{self, ThemeMode},
    vision::{OcrTextBlock, QrHit, QrKind, VisionError},
    wayland::pin::PIN_SHADOW_PAD,
};

use super::{
    PinOcrOverlay, QR_PILL_H, QrPillHit, compute_qr_pill_layout, compute_qr_pill_layout_multi,
    draw_qr_focus_bracket, draw_status_pill, is_safe_http_url, ocr_error_message,
};

fn rects_overlap(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)) -> bool {
    a.0 < b.0 + b.2 && a.0 + a.2 > b.0 && a.1 < b.1 + b.3 && a.1 + a.3 > b.1
}

#[test]
fn safe_http_url_validation_allows_http_https_and_rejects_dangerous_schemes() {
    assert!(is_safe_http_url("https://example.com/path?q=1&b=2#top"));
    assert!(is_safe_http_url("http://127.0.0.1:8080/test"));
    assert!(is_safe_http_url("  HTTPS://Scene.Dev/docs  "));

    assert!(!is_safe_http_url(""));
    assert!(!is_safe_http_url("javascript:alert(1)"));
    assert!(!is_safe_http_url("file:///etc/passwd"));
    assert!(!is_safe_http_url(
        "data:text/html,<script>alert(1)</script>"
    ));
    assert!(!is_safe_http_url("ftp://example.com/file"));
    assert!(!is_safe_http_url("https://"));
    assert!(!is_safe_http_url("https://example.com/has space"));
    assert!(!is_safe_http_url("https://example.com/\nnewline"));
    assert!(!is_safe_http_url("WIFI:T:WPA;S:MyNet;P:Secret;;"));
}

#[test]
fn qr_pill_layout_hit_targets_avoidance_and_dual_theme_rendering() {
    let sel = RectI::new(300, 220, 480, 320);
    let deck = (348.0, 550.0, 384.0, 38.0);
    let palette = (260.0, 172.0, 460.0, 38.0);
    let dim_pill = (300.0, 188.0, 112.0, 24.0);
    let avoid = [deck, palette, dim_pill];

    // 1. Valid HTTPS URL -> two segments: Copy + OpenUrl.
    let url_hit = QrHit {
        content: "https://example.com/scene".to_owned(),
        kind: QrKind::Url,
        px_rect: [10, 10, 90, 90],
    };
    let url_layout = compute_qr_pill_layout(&url_hit, sel, 1920, 1080, &avoid);
    assert!(url_layout.is_url);
    assert!((url_layout.rect.3 - QR_PILL_H).abs() < 0.01);
    assert!(url_layout.open_rect.is_some());
    assert!(url_layout.divider_x.is_some());
    for a in avoid {
        assert!(
            !rects_overlap(url_layout.rect, a),
            "QR pill {:?} must not overlap {:?}",
            url_layout.rect,
            a
        );
    }

    let cr = url_layout.copy_rect;
    let or = url_layout.open_rect.unwrap();
    assert_eq!(
        url_layout.hit_test((cr.0 + cr.2 * 0.5) as f64, (cr.1 + cr.3 * 0.5) as f64),
        Some(QrPillHit::Copy)
    );
    assert_eq!(
        url_layout.hit_test((or.0 + or.2 * 0.5) as f64, (or.1 + or.3 * 0.5) as f64),
        Some(QrPillHit::OpenUrl)
    );
    assert_eq!(
        url_layout.hit_test((url_layout.rect.0 - 5.0) as f64, url_layout.rect.1 as f64),
        None
    );

    // 2. Plain text & Wi-Fi -> single Copy segment only (no OpenUrl).
    for (kind, content) in [
        (QrKind::Text, "hello world"),
        (QrKind::Wifi, "WIFI:T:WPA;S:Lab;P:12345678;;"),
        (QrKind::Url, "javascript:alert(1)"),
    ] {
        let hit = QrHit {
            content: content.to_owned(),
            kind,
            px_rect: [0, 0, 50, 50],
        };
        let lay = compute_qr_pill_layout(&hit, sel, 1920, 1080, &avoid);
        assert!(!lay.is_url);
        assert!(lay.open_rect.is_none());
        assert!(lay.divider_x.is_none());
        assert_eq!(
            lay.hit_test(
                (lay.copy_rect.0 + lay.copy_rect.2 * 0.5) as f64,
                (lay.copy_rect.1 + lay.copy_rect.3 * 0.5) as f64,
            ),
            Some(QrPillHit::Copy)
        );
    }

    // 3. Render both URL and text QR pills + status pill in Dark & Light themes cleanly.
    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev = theme::theme_mode();
    let mut text = TextEngine::new();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let mut pix = Pixmap::new(1920, 1080).unwrap();
        url_layout.draw(
            &mut pix,
            Some(QrPillHit::OpenUrl),
            1920.0,
            1080.0,
            &mut text,
            1.0,
        );
        draw_status_pill(
            &mut pix,
            "识别中...",
            (300.0, 220.0, 480.0, 320.0),
            1920.0,
            1080.0,
            &mut text,
            1.0,
        );
        assert!(
            pix.data().iter().any(|&b| b != 0),
            "QR pill and status pill must render visible pixels in {mode:?}"
        );
    }
    theme::set_theme_mode(prev);
}

#[test]
fn pin_ocr_overlay_hit_testing_transforms_flips_and_dual_theme_render() {
    let blocks = vec![
        OcrTextBlock {
            text: "左侧标题".to_owned(),
            confidence: 0.98,
            px_rect: [20, 40, 140, 80],
        },
        OcrTextBlock {
            text: "Right Label".to_owned(),
            confidence: 0.95,
            px_rect: [260, 120, 380, 160],
        },
    ];
    // Exported from a 400x200 physical image (2x HiDPI over 200x100 logical base).
    let mut overlay = PinOcrOverlay::new(blocks, (400, 200), false);
    let mut transform = PinTransform::new(100.0, 80.0, 200, 100, PIN_SHADOW_PAD);
    transform.set_zoom(1.5);

    let pad = PIN_SHADOW_PAD as f32;
    // Block 0: px [20..140, 40..80] in 400x200 -> logical [10..70, 20..40] -> zoom 1.5 -> [15..105, 30..60] + pad.
    let r0 = overlay.block_surface_rect(0, &transform).unwrap();
    assert!((r0.0 - (pad + 15.0)).abs() < 0.01);
    assert!((r0.1 - (pad + 30.0)).abs() < 0.01);
    assert!((r0.2 - 90.0).abs() < 0.01);
    assert!((r0.3 - 30.0).abs() < 0.01);

    assert_eq!(
        overlay.hit_test(
            &transform,
            ((r0.0 + r0.2 * 0.5) as f64, (r0.1 + r0.3 * 0.5) as f64)
        ),
        Some(0)
    );
    assert_eq!(overlay.block_text(0), Some("左侧标题"));

    // Flip pin horizontally AFTER OCR ran -> block 0 mirrors from x=[10..70] to x=[130..190] logical.
    transform.toggle_flip_h();
    let r0_flip = overlay.block_surface_rect(0, &transform).unwrap();
    assert!((r0_flip.0 - (pad + 130.0 * 1.5)).abs() < 0.01);
    assert!((r0_flip.2 - 90.0).abs() < 0.01);
    assert_eq!(
        overlay.hit_test(
            &transform,
            ((r0_flip.0 + 10.0) as f64, (r0_flip.1 + 10.0) as f64)
        ),
        Some(0)
    );
    assert_eq!(
        overlay.hit_test(&transform, ((r0.0 + 10.0) as f64, (r0.1 + 10.0) as f64)),
        None
    );

    // If OCR was executed while pin was already flipped, exported_flipped_h == true matches flipped_h == true.
    let already_flipped = PinOcrOverlay::new(overlay.blocks.clone(), (400, 200), true);
    let r0_same = already_flipped.block_surface_rect(0, &transform).unwrap();
    assert!((r0_same.0 - (pad + 15.0)).abs() < 0.01);

    // Collapsed pins hide and ignore OCR boxes.
    transform.toggle_collapse();
    assert!(overlay.block_surface_rect(0, &transform).is_none());
    assert_eq!(
        overlay.hit_test(&transform, (pad as f64 + 20.0, pad as f64 + 20.0)),
        None
    );
    transform.toggle_collapse();
    transform.toggle_flip_h();

    // Hover & copied flash lifecycle + Dark & Light theme rendering.
    let now = Instant::now();
    assert!(overlay.set_hovered(Some(0)));
    assert!(!overlay.set_hovered(Some(0)));
    overlay.mark_copied(1, now);
    assert!(!overlay.clear_expired_flash(now + Duration::from_millis(100)));
    assert!(overlay.clear_expired_flash(now + Duration::from_secs(1)));

    overlay.mark_copied(1, now);
    let (sw, sh) = transform.surface_size();
    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev = theme::theme_mode();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let mut pix = Pixmap::new(sw, sh).unwrap();
        overlay.render(&mut pix, &transform, 1.0, now);
        assert!(
            pix.data().iter().any(|&b| b != 0),
            "PinOcrOverlay must render visible box highlights in {mode:?}"
        );
    }
    theme::set_theme_mode(prev);
}

#[test]
fn multi_qr_pill_has_zero_layout_shift_and_renders_focus_brackets_in_both_themes() {
    let sel = RectI::new(200, 150, 600, 320);
    let crop_size = (1200, 640);
    let deck = (308.0, 480.0, 384.0, 38.0);
    let palette = (270.0, 102.0, 460.0, 38.0);
    let dim_pill = (200.0, 118.0, 112.0, 24.0);
    let avoid = [deck, palette, dim_pill];

    let qr_right_url = QrHit {
        content: "https://github.com/Sheyiyuan/scene".to_owned(),
        kind: QrKind::Url,
        px_rect: [900, 120, 1120, 340],
    };
    let qr_left_text = QrHit {
        content: "WIFI:T:WPA;S:Lab;P:12345678;;".to_owned(),
        kind: QrKind::Wifi,
        px_rect: [80, 120, 300, 340],
    };

    // Anchoring on qr_hits[0] keeps the exact same pill rect even when switching
    // from a right-side URL QR (1/2) to a left-side non-URL QR (2/2).
    let lay_0 = compute_qr_pill_layout_multi(
        &qr_right_url,
        &qr_right_url,
        0,
        2,
        sel,
        Some(crop_size),
        1920,
        1080,
        &avoid,
    );
    let lay_1 = compute_qr_pill_layout_multi(
        &qr_left_text,
        &qr_right_url,
        1,
        2,
        sel,
        Some(crop_size),
        1920,
        1080,
        &avoid,
    );
    assert_eq!(
        lay_0.rect, lay_1.rect,
        "multi-QR wheel switching must have zero layout shift"
    );
    assert!(lay_0.is_url && lay_0.open_rect.is_some());
    assert!(!lay_1.is_url && lay_1.open_rect.is_none());
    assert_eq!((lay_0.active_index, lay_0.total_count), (0, 2));
    assert_eq!((lay_1.active_index, lay_1.total_count), (1, 2));

    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev = theme::theme_mode();
    let mut text = TextEngine::new();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let mut pix = Pixmap::new(1920, 1080).unwrap();
        draw_qr_focus_bracket(&mut pix, &qr_right_url, sel, crop_size, 1.0);
        // Verify icon-matched #C8F526 lime pixels were painted on the focused QR bracket.
        let has_lime = pix
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[0] >= 170 && px[1] >= 210 && px[2] <= 70 && px[3] >= 200);
        assert!(
            has_lime,
            "focus bracket must render #C8F526 lime in {mode:?}"
        );

        lay_0.draw(
            &mut pix,
            Some(QrPillHit::Copy),
            1920.0,
            1080.0,
            &mut text,
            1.0,
        );
        lay_1.draw(&mut pix, None, 1920.0, 1080.0, &mut text, 1.0);
    }
    theme::set_theme_mode(prev);
}

#[test]
fn ocr_error_messages_are_concise_and_have_no_parenthetical_hints() {
    for err in [
        VisionError::FeatureDisabled,
        VisionError::ModelsMissing(std::path::PathBuf::from("/tmp/models")),
        VisionError::Inference("boom".to_owned()),
    ] {
        let msg = ocr_error_message(&err);
        assert!(!msg.is_empty());
        assert!(!msg.contains('(') && !msg.contains(')') && !msg.contains('（'));
    }
}
