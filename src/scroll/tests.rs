//! Comprehensive offline unit tests for [`ScrollStitcher`] and scroll capture primitives.

use crate::image_io::RgbaImage;

use super::{MAX_SCROLL_HEIGHT, ScrollFrameStatus, ScrollStitcher};

/// Deterministic synthetic tall textured document (`width x height`) simulating rich text rows,
/// varied paragraph blocks, accent bars, and non-repeating visual structure.
fn synthesize_textured_document(width: u32, height: u32) -> RgbaImage {
    let w = width as usize;
    let h = height as usize;
    let mut pixels = vec![0u8; w * h * 4];

    for y in 0..h {
        let block = y / 36;
        let local_y = y % 36;
        // Distinct light/tinted card backgrounds per paragraph block.
        let bg_r = (232 + ((block * 13) % 20)) as u8;
        let bg_g = (236 + ((block * 7) % 16)) as u8;
        let bg_b = (240 + ((block * 11) % 14)) as u8;

        // Deterministic line length and word-gap rhythm unique to each row.
        let seed = (y as u32)
            .wrapping_mul(2_654_435_761)
            .wrapping_add((block as u32).wrapping_mul(374_761_393));
        let line_end = 40 + ((seed as usize) % (w.saturating_sub(64).max(1)));
        let is_heading = (4..10).contains(&local_y) && block % 3 == 0;
        let is_text_row = (13..18).contains(&local_y)
            || (22..27).contains(&local_y)
            || (local_y == 32 && block % 2 == 1);
        let accent_color = [
            (40 + (block * 53) % 180) as u8,
            (50 + (block * 89) % 160) as u8,
            (70 + (block * 37) % 170) as u8,
        ];

        for x in 0..w {
            let mut rgb = [bg_r, bg_g, bg_b];

            // Left vertical accent stripe unique per block.
            if (8..14).contains(&x) && (3..33).contains(&local_y) {
                rgb = accent_color;
            } else if is_heading && x >= 24 && x < line_end.min(w - 16) {
                let glyph_hash = ((x as u32)
                    .wrapping_mul(17)
                    .wrapping_add(seed)
                    .wrapping_mul(668_265_263))
                    >> 24;
                if (x % 19) < 15 && glyph_hash > 70 {
                    rgb = [28, 34, 48];
                }
            } else if is_text_row && x >= 24 && x < line_end.min(w - 12) {
                let word_pos = (x + ((seed as usize) & 15)) % 23;
                let char_pos = x % 5;
                if word_pos < 18 && char_pos != 4 {
                    let ink = (35 + ((seed.wrapping_add(x as u32 * 31) >> 16) % 55)) as u8;
                    rgb = [ink, ink.saturating_add(5), ink.saturating_add(12)];
                }
            } else if local_y == 35 {
                // Subtle divider line every 36px.
                rgb = [195, 200, 210];
            }

            let off = (y * w + x) * 4;
            pixels[off] = rgb[0];
            pixels[off + 1] = rgb[1];
            pixels[off + 2] = rgb[2];
            pixels[off + 3] = 255;
        }
    }

    RgbaImage::new(width, height, pixels).unwrap()
}

/// Crop a `viewport_h`-tall window starting at `scroll_y` from `doc`.
fn viewport_slice(doc: &RgbaImage, scroll_y: u32, viewport_h: u32) -> RgbaImage {
    let rb = (doc.width as usize) * 4;
    let start = (scroll_y as usize) * rb;
    let end = ((scroll_y + viewport_h) as usize) * rb;
    RgbaImage::new(doc.width, viewport_h, doc.pixels[start..end].to_vec()).unwrap()
}

/// Build a viewport frame with a fixed sticky header (`header_h`), scrolling dynamic slice from
/// `content_doc` starting at `scroll_y`, and a fixed sticky footer (`footer_h`).
fn viewport_with_sticky_bars(
    content_doc: &RgbaImage,
    scroll_y: u32,
    viewport_h: u32,
    header_h: u32,
    footer_h: u32,
) -> RgbaImage {
    let w = content_doc.width as usize;
    let dyn_h = viewport_h - header_h - footer_h;
    let mut pixels = Vec::with_capacity(w * (viewport_h as usize) * 4);

    // Sticky top navbar: dark slate with crisp title pills and a bottom border.
    for y in 0..header_h as usize {
        for x in 0..w {
            let rgb = if y + 1 == header_h as usize {
                [85, 95, 115]
            } else if (14..32).contains(&y)
                && ((16..110).contains(&x) || (w - 72..w - 16).contains(&x))
            {
                [235, 240, 248]
            } else {
                [32, 38, 52]
            };
            pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }

    // Dynamic middle slice.
    let rb = w * 4;
    let start = (scroll_y as usize) * rb;
    let end = ((scroll_y + dyn_h) as usize) * rb;
    pixels.extend_from_slice(&content_doc.pixels[start..end]);

    // Sticky bottom bar: light toolbar with input box and top border.
    for y in 0..footer_h as usize {
        for x in 0..w {
            let rgb = if y == 0 {
                [165, 172, 185]
            } else if y >= 8 && y + 8 < footer_h as usize && x >= 20 && x + 20 < w {
                [252, 252, 255]
            } else {
                [220, 224, 232]
            };
            pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }

    RgbaImage::new(content_doc.width, viewport_h, pixels).unwrap()
}

/// Mean absolute per-channel difference across the overlapping height of two same-width images.
fn image_mean_abs_diff(a: &RgbaImage, b: &RgbaImage) -> f32 {
    assert_eq!(a.width, b.width);
    let h = a.height.min(b.height) as usize;
    let len = (a.width as usize) * h * 4;
    let sum: u64 = a.pixels[..len]
        .iter()
        .zip(b.pixels[..len].iter())
        .map(|(&p, &q)| u64::from(p.abs_diff(q)))
        .sum();
    sum as f32 / (len.max(1) as f32)
}

#[test]
fn stitches_constant_step_textured_document_accurately() {
    let doc = synthesize_textured_document(360, 2000);
    let viewport_h = 400u32;
    let step = 80u32;

    let mut stitcher = ScrollStitcher::new();
    let mut scroll_y = 0u32;
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
        ScrollFrameStatus::Initial
    );

    while scroll_y + viewport_h < doc.height {
        scroll_y = (scroll_y + step).min(doc.height - viewport_h);
        let status = stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h));
        assert_eq!(
            status,
            ScrollFrameStatus::Appended { delta_y: step },
            "failed at scroll_y={scroll_y}"
        );
    }

    let stitched = stitcher.finish().expect("stitched image");
    assert_eq!(stitched.width, 360);
    assert!(
        stitched.height.abs_diff(doc.height) <= 1,
        "expected height ~{}, got {}",
        doc.height,
        stitched.height
    );
    let mad = image_mean_abs_diff(&stitched, &doc);
    assert!(mad < 2.0, "expected MAD < 2.0, got {mad}");
}

#[test]
fn stitches_variable_step_textured_document_accurately() {
    let doc = synthesize_textured_document(360, 2000);
    let viewport_h = 400u32;
    let steps = [
        25u32, 110, 175, 40, 150, 80, 175, 25, 110, 175, 135, 175, 110, 115,
    ];
    assert_eq!(steps.iter().sum::<u32>(), doc.height - viewport_h);

    let mut stitcher = ScrollStitcher::new();
    let mut scroll_y = 0u32;
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
        ScrollFrameStatus::Initial
    );

    for step in steps {
        scroll_y += step;
        let status = stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h));
        assert_eq!(
            status,
            ScrollFrameStatus::Appended { delta_y: step },
            "failed at scroll_y={scroll_y}"
        );
    }

    let stitched = stitcher.finish().expect("stitched image");
    assert_eq!(stitched.width, 360);
    assert!(
        stitched.height.abs_diff(doc.height) <= 1,
        "expected height ~{}, got {}",
        doc.height,
        stitched.height
    );
    let mad = image_mean_abs_diff(&stitched, &doc);
    assert!(mad < 2.0, "expected MAD < 2.0, got {mad}");
}

#[test]
fn suppresses_sticky_header_and_footer_without_duplication() {
    let width = 360u32;
    let header_h = 48u32;
    let footer_h = 40u32;
    let viewport_h = 400u32;
    let dyn_h = viewport_h - header_h - footer_h;
    let content_h = 1200u32;
    let content_doc = synthesize_textured_document(width, content_h);

    let mut stitcher = ScrollStitcher::new();
    let mut scroll_y = 0u32;
    let first = viewport_with_sticky_bars(&content_doc, scroll_y, viewport_h, header_h, footer_h);
    assert_eq!(
        stitcher.push_frame(first.clone()),
        ScrollFrameStatus::Initial
    );

    let step = 80u32;
    while scroll_y + dyn_h < content_h {
        let next_y = (scroll_y + step).min(content_h - dyn_h);
        let expected_dy = next_y - scroll_y;
        scroll_y = next_y;
        let frame =
            viewport_with_sticky_bars(&content_doc, scroll_y, viewport_h, header_h, footer_h);
        assert_eq!(
            stitcher.push_frame(frame),
            ScrollFrameStatus::Appended {
                delta_y: expected_dy
            }
        );
    }

    let stitched = stitcher.finish().expect("stitched sticky image");
    let expected_h = header_h + content_h + footer_h;
    assert_eq!(stitched.width, width);
    assert_eq!(stitched.height, expected_h);

    // Construct ground-truth: header once + full content + footer once.
    let rb = (width as usize) * 4;
    let mut expected_pixels = Vec::with_capacity((expected_h as usize) * rb);
    expected_pixels.extend_from_slice(&first.pixels[..(header_h as usize) * rb]);
    expected_pixels.extend_from_slice(&content_doc.pixels);
    let footer_start = ((viewport_h - footer_h) as usize) * rb;
    expected_pixels.extend_from_slice(&first.pixels[footer_start..]);
    let expected = RgbaImage::new(width, expected_h, expected_pixels).unwrap();

    let mad = image_mean_abs_diff(&stitched, &expected);
    assert!(mad < 1.0, "expected sticky-suppressed MAD < 1.0, got {mad}");

    // Verify no dark header bar color ([32, 38, 52]) leaked into the middle scrolling region.
    for y in header_h..(header_h + content_h) {
        let px = stitched.pixel_at(4, y).unwrap();
        assert_ne!(
            [px[0], px[1], px[2]],
            [32, 38, 52],
            "sticky header leaked into middle at row {y}"
        );
    }
}

#[test]
fn stationary_duplicate_frames_return_no_movement() {
    let doc = synthesize_textured_document(320, 900);
    let mut stitcher = ScrollStitcher::new();
    let f0 = viewport_slice(&doc, 0, 360);
    assert_eq!(stitcher.push_frame(f0.clone()), ScrollFrameStatus::Initial);

    for _ in 0..5 {
        assert_eq!(
            stitcher.push_frame(f0.clone()),
            ScrollFrameStatus::NoMovement
        );
        assert_eq!(stitcher.dimensions(), (320, 360));
        assert_eq!(stitcher.frames_stitched(), 1);
    }

    let f1 = viewport_slice(&doc, 90, 360);
    assert_eq!(
        stitcher.push_frame(f1.clone()),
        ScrollFrameStatus::Appended { delta_y: 90 }
    );
    assert_eq!(stitcher.push_frame(f1), ScrollFrameStatus::NoMovement);
    assert_eq!(stitcher.dimensions(), (320, 450));
    assert_eq!(stitcher.frames_stitched(), 2);
}

#[test]
fn backtracking_upward_inside_stitched_region_updates_cursor_without_duplication() {
    let doc = synthesize_textured_document(360, 1200);
    let mut stitcher = ScrollStitcher::new();

    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 100, 400)),
        ScrollFrameStatus::Initial
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 180, 400)),
        ScrollFrameStatus::Appended { delta_y: 80 }
    );
    assert_eq!(stitcher.dimensions(), (360, 480));

    // Scroll back upward by 60px inside already-stitched territory: cursor moves cleanly with
    // zero duplicate rows and prev_luma stays synced.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 120, 400)),
        ScrollFrameStatus::NoMovement
    );
    assert_eq!(stitcher.dimensions(), (360, 480));
    assert_eq!(stitcher.frames_stitched(), 2);

    // Scrolling partway back down inside already-stitched territory also adds zero rows.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 160, 400)),
        ScrollFrameStatus::NoMovement
    );
    assert_eq!(stitcher.dimensions(), (360, 480));
    assert_eq!(stitcher.frames_stitched(), 2);

    // Continuing downward past the previous bottom (y=180 -> y=260) appends only the 80 new rows.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 260, 400)),
        ScrollFrameStatus::Appended { delta_y: 80 }
    );
    assert_eq!(stitcher.dimensions(), (360, 560));
    assert_eq!(stitcher.frames_stitched(), 3);

    let stitched = stitcher.finish().unwrap();
    let expected = viewport_slice(&doc, 100, 560);
    assert!(image_mean_abs_diff(&stitched, &expected) < 1.0);
}

#[test]
fn pure_upward_scroll_from_bottom_stitches_full_document_accurately() {
    let doc = synthesize_textured_document(360, 1800);
    let viewport_h = 400u32;
    let step = 80u32;

    let mut stitcher = ScrollStitcher::new();
    let mut scroll_y = doc.height - viewport_h; // 1400
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
        ScrollFrameStatus::Initial
    );

    while scroll_y > 0 {
        let next_y = scroll_y.saturating_sub(step);
        let expected_dy = scroll_y - next_y;
        scroll_y = next_y;
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
            ScrollFrameStatus::Appended {
                delta_y: expected_dy
            },
            "upward stitch failed at scroll_y={scroll_y}"
        );
    }

    assert_eq!(stitcher.dimensions(), (360, 1800));

    // Preview strip on an upward-grown tall stitch shows the top growing edge.
    let preview = stitcher.render_tail_preview(180, 320).unwrap();
    assert_eq!(preview.width, 180);
    assert_eq!(preview.height, 320);

    let stitched = stitcher.finish().expect("stitched upward image");
    assert_eq!(stitched.width, 360);
    assert_eq!(stitched.height, 1800);
    let mad = image_mean_abs_diff(&stitched, &doc);
    assert!(mad < 1.5, "expected upward MAD < 1.5, got {mad}");
}

#[test]
fn bidirectional_scroll_middle_down_then_up_stitches_entire_range_without_duplication() {
    let doc = synthesize_textured_document(360, 1600);
    let viewport_h = 360u32;
    let mut stitcher = ScrollStitcher::new();

    // Start in the middle at y = 600 (covers 600..960).
    let mut scroll_y = 600u32;
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
        ScrollFrameStatus::Initial
    );

    // Scroll downward from 600 to 1200 (covers 600..1560).
    while scroll_y < 1200 {
        let next_y = (scroll_y + 100).min(1200);
        let dy = next_y - scroll_y;
        scroll_y = next_y;
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
            ScrollFrameStatus::Appended { delta_y: dy },
            "downward phase failed at scroll_y={scroll_y}"
        );
    }
    assert_eq!(stitcher.dimensions(), (360, 960));

    // Scroll all the way upward from 1200 back through 600 (already stitched -> NoMovement)
    // and onward to 0 (prepends 0..600 -> Appended).
    while scroll_y > 0 {
        let prev_y = scroll_y;
        let next_y = scroll_y.saturating_sub(100);
        scroll_y = next_y;
        let status = stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h));
        if prev_y > 600 {
            assert_eq!(
                status,
                ScrollFrameStatus::NoMovement,
                "expected NoMovement backtracking at scroll_y={scroll_y}"
            );
        } else {
            assert_eq!(
                status,
                ScrollFrameStatus::Appended {
                    delta_y: prev_y - next_y
                },
                "upward prepend failed at scroll_y={scroll_y}"
            );
        }
    }

    assert_eq!(stitcher.dimensions(), (360, 1560));
    let stitched = stitcher.finish().expect("stitched bidirectional image");
    assert_eq!(stitched.width, 360);
    assert_eq!(stitched.height, 1560);
    let expected = viewport_slice(&doc, 0, 1560);
    let mad = image_mean_abs_diff(&stitched, &expected);
    assert!(mad < 1.5, "expected bidirectional MAD < 1.5, got {mad}");
}

#[test]
fn upward_scroll_with_sticky_header_and_footer_keeps_chrome_once() {
    let width = 360u32;
    let header_h = 48u32;
    let footer_h = 40u32;
    let viewport_h = 400u32;
    let dyn_h = viewport_h - header_h - footer_h;
    let content_h = 1200u32;
    let content_doc = synthesize_textured_document(width, content_h);

    let mut stitcher = ScrollStitcher::new();
    let mut scroll_y = content_h - dyn_h;
    let first = viewport_with_sticky_bars(&content_doc, scroll_y, viewport_h, header_h, footer_h);
    assert_eq!(
        stitcher.push_frame(first.clone()),
        ScrollFrameStatus::Initial
    );

    let step = 80u32;
    while scroll_y > 0 {
        let next_y = scroll_y.saturating_sub(step);
        let expected_dy = scroll_y - next_y;
        scroll_y = next_y;
        let frame =
            viewport_with_sticky_bars(&content_doc, scroll_y, viewport_h, header_h, footer_h);
        assert_eq!(
            stitcher.push_frame(frame),
            ScrollFrameStatus::Appended {
                delta_y: expected_dy
            },
            "sticky upward scroll failed at scroll_y={scroll_y}"
        );
    }

    let stitched = stitcher.finish().expect("stitched upward sticky image");
    let expected_h = header_h + content_h + footer_h;
    assert_eq!(stitched.width, width);
    assert_eq!(stitched.height, expected_h);

    // Ground truth: header once + full content + footer once.
    let rb = (width as usize) * 4;
    let mut expected_pixels = Vec::with_capacity((expected_h as usize) * rb);
    expected_pixels.extend_from_slice(&first.pixels[..(header_h as usize) * rb]);
    expected_pixels.extend_from_slice(&content_doc.pixels);
    let footer_start = ((viewport_h - footer_h) as usize) * rb;
    expected_pixels.extend_from_slice(&first.pixels[footer_start..]);
    let expected = RgbaImage::new(width, expected_h, expected_pixels).unwrap();

    let mad = image_mean_abs_diff(&stitched, &expected);
    assert!(
        mad < 1.0,
        "expected upward sticky-suppressed MAD < 1.0, got {mad}"
    );

    // Verify neither sticky header nor sticky footer leaked into the scrolling dynamic body.
    for y in header_h..(header_h + content_h) {
        let px = stitched.pixel_at(4, y).unwrap();
        assert_ne!(
            [px[0], px[1], px[2]],
            [32, 38, 52],
            "sticky header leaked into middle at row {y}"
        );
    }
}

#[test]
fn zero_overlap_jump_returns_lost_sync_and_recovers_cleanly() {
    let doc = synthesize_textured_document(360, 2000);
    let mut stitcher = ScrollStitcher::new();

    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 0, 400)),
        ScrollFrameStatus::Initial
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 90, 400)),
        ScrollFrameStatus::Appended { delta_y: 90 }
    );
    assert_eq!(stitcher.dimensions(), (360, 490));

    // Large jump with zero overlap (y = 1200..1600 vs previous y = 90..490).
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 1200, 400)),
        ScrollFrameStatus::LostSync
    );
    assert_eq!(stitcher.dimensions(), (360, 490));
    assert_eq!(stitcher.frames_stitched(), 2);

    // Subsequent overlapping frame resumes cleanly from the preserved anchor (y = 90).
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 175, 400)),
        ScrollFrameStatus::Appended { delta_y: 85 }
    );
    assert_eq!(stitcher.dimensions(), (360, 575));

    let stitched = stitcher.finish().unwrap();
    let expected = viewport_slice(&doc, 0, 575);
    assert!(image_mean_abs_diff(&stitched, &expected) < 1.0);
}

#[test]
fn blank_band_near_bottom_triggers_texture_fallback_and_matches() {
    let mut doc = synthesize_textured_document(360, 1200);
    let rb = (doc.width as usize) * 4;

    // Paint a flat solid white 110px blank band inside rows 290..400 (covers the entire default
    // bottom template strip of Frame 0!).
    for y in 290..400usize {
        let row = &mut doc.pixels[y * rb..(y + 1) * rb];
        row.fill(255);
    }

    let mut stitcher = ScrollStitcher::new();
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 0, 400)),
        ScrollFrameStatus::Initial
    );

    // Scroll by 70px: bottom of Frame 0 was completely blank, so fallback must slide upward into
    // textured content (rows 0..290) to match accurately.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 70, 400)),
        ScrollFrameStatus::Appended { delta_y: 70 }
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 160, 400)),
        ScrollFrameStatus::Appended { delta_y: 90 }
    );

    let stitched = stitcher.finish().unwrap();
    assert_eq!(stitched.height, 560);
    let expected = viewport_slice(&doc, 0, 560);
    assert!(image_mean_abs_diff(&stitched, &expected) < 1.0);
}

#[test]
fn enforces_max_scroll_height_cap() {
    // Use a narrow strip so generating >20,000 rows in memory stays very fast in offline tests.
    let width = 64u32;
    let viewport_h = 400u32;
    let step = 120u32;
    let doc = synthesize_textured_document(width, MAX_SCROLL_HEIGHT + 400);

    let mut stitcher = ScrollStitcher::new();
    let mut scroll_y = 0u32;
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
        ScrollFrameStatus::Initial
    );

    let mut hit_cap = false;
    while scroll_y + viewport_h + step <= doc.height {
        scroll_y += step;
        let status = stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h));
        if status == ScrollFrameStatus::MaxHeightReached {
            hit_cap = true;
            break;
        }
        assert_eq!(status, ScrollFrameStatus::Appended { delta_y: step });
    }

    assert!(hit_cap, "expected stitcher to hit MAX_SCROLL_HEIGHT cap");
    assert_eq!(stitcher.dimensions(), (width, MAX_SCROLL_HEIGHT));

    // Any further frame must continue returning MaxHeightReached without growing past the cap.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
        ScrollFrameStatus::MaxHeightReached
    );
    assert_eq!(stitcher.dimensions(), (width, MAX_SCROLL_HEIGHT));

    let final_img = stitcher.finish().unwrap();
    assert_eq!(final_img.width, width);
    assert_eq!(final_img.height, MAX_SCROLL_HEIGHT);
}

#[test]
fn render_tail_preview_downsamples_short_and_tall_stitches_without_panic() {
    let mut stitcher = ScrollStitcher::new();
    assert!(stitcher.render_tail_preview(180, 320).is_none());

    let doc = synthesize_textured_document(360, 2000);
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 0, 400)),
        ScrollFrameStatus::Initial
    );

    // Short stitch (360x400 -> 180x200 fits inside max_h = 320).
    let short_preview = stitcher.render_tail_preview(180, 320).unwrap();
    assert_eq!(short_preview.width, 180);
    assert_eq!(short_preview.height, 200);
    assert_eq!(short_preview.pixels.len(), 180 * 200 * 4);

    // Grow stitch to 1600px tall (at 180px wide, full height would be 800px > max_h 320 -> tail crop).
    for scroll_y in (100..=1200).step_by(100) {
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, scroll_y, 400)),
            ScrollFrameStatus::Appended { delta_y: 100 }
        );
    }
    assert_eq!(stitcher.dimensions(), (360, 1600));

    let tall_preview = stitcher.render_tail_preview(180, 320).unwrap();
    assert_eq!(tall_preview.width, 180);
    assert_eq!(tall_preview.height, 320);
    assert_eq!(tall_preview.pixels.len(), 180 * 320 * 4);

    // Zero bounds return None safely.
    assert!(stitcher.render_tail_preview(0, 320).is_none());
    assert!(stitcher.render_tail_preview(180, 0).is_none());
}

#[test]
fn ignores_mismatched_dimensions_and_handles_empty_or_wide_frames() {
    let empty = ScrollStitcher::new();
    assert_eq!(empty.dimensions(), (0, 0));
    assert_eq!(empty.frames_stitched(), 0);
    assert!(empty.finish().is_none());

    // Wide 1440px frame exercises x_step = 4 horizontal striding.
    let doc = synthesize_textured_document(1440, 700);
    let mut stitcher = ScrollStitcher::new();
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 0, 360)),
        ScrollFrameStatus::Initial
    );

    // Mismatched dimensions must be ignored safely without mutating state.
    let wrong_size = synthesize_textured_document(320, 360);
    assert_eq!(
        stitcher.push_frame(wrong_size),
        ScrollFrameStatus::NoMovement
    );
    assert_eq!(stitcher.dimensions(), (1440, 360));
    assert_eq!(stitcher.frames_stitched(), 1);

    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 95, 360)),
        ScrollFrameStatus::Appended { delta_y: 95 }
    );
    let stitched = stitcher.finish().unwrap();
    assert_eq!(stitched.width, 1440);
    assert_eq!(stitched.height, 455);
    assert!(image_mean_abs_diff(&stitched, &viewport_slice(&doc, 0, 455)) < 1.0);
}

/// Deterministic dark-theme chat UI document with alternating message bubbles and light text.
fn synthesize_dark_chat_document(width: u32, height: u32) -> RgbaImage {
    let w = width as usize;
    let h = height as usize;
    let mut pixels = vec![0u8; w * h * 4];

    for y in 0..h {
        let msg = y / 64;
        let ly = y % 64;
        let is_mine = msg % 3 == 1;
        let seed = (y as u32)
            .wrapping_mul(2_246_822_519)
            .wrapping_add((msg as u32).wrapping_mul(326_648_991));

        let bubble_left = if is_mine { w / 3 } else { 52 };
        let bubble_right = if is_mine {
            w.saturating_sub(36)
        } else {
            (w * 3 / 4).min(w.saturating_sub(40))
        };
        let bubble_bg = if is_mine {
            [32 + ((msg * 7) % 14) as u8, 56 + ((msg * 5) % 14) as u8, 82]
        } else {
            [
                36 + ((msg * 9) % 12) as u8,
                40 + ((msg * 11) % 12) as u8,
                50 + ((msg * 7) % 14) as u8,
            ]
        };
        let is_text_row =
            (14..19).contains(&ly) || (26..31).contains(&ly) || (38..43).contains(&ly);
        let text_len =
            40 + ((seed as usize) % (bubble_right.saturating_sub(bubble_left + 48).max(1)));

        for x in 0..w {
            let mut rgb = [22u8, 24, 30];

            if !is_mine && (16..42).contains(&x) && (10..36).contains(&ly) {
                rgb = [
                    (70 + (msg * 47) % 140) as u8,
                    (90 + (msg * 61) % 120) as u8,
                    (120 + (msg * 31) % 110) as u8,
                ];
            } else if (6..54).contains(&ly) && x >= bubble_left && x < bubble_right {
                rgb = bubble_bg;
                if is_text_row && x >= bubble_left + 12 && x < bubble_left + 12 + text_len {
                    let word_pos = (x + ((seed as usize) & 15)) % 19;
                    if word_pos < 14 && x % 4 != 3 {
                        rgb = [218, 224, 236];
                    }
                }
            }

            let off = (y * w + x) * 4;
            pixels[off] = rgb[0];
            pixels[off + 1] = rgb[1];
            pixels[off + 2] = rgb[2];
            pixels[off + 3] = 255;
        }
    }

    RgbaImage::new(width, height, pixels).unwrap()
}

/// Crop a viewport from `doc` and paint a bright right-edge scrollbar thumb moving downward
/// (opposite to content scrolling upward) as `scroll_y` increases.
fn viewport_with_opposite_scrollbar(doc: &RgbaImage, scroll_y: u32, viewport_h: u32) -> RgbaImage {
    let mut frame = viewport_slice(doc, scroll_y, viewport_h);
    let w = frame.width as usize;
    let h = frame.height as usize;
    let track_left = w.saturating_sub(14);
    let thumb_left = w.saturating_sub(12);
    let thumb_right = w.saturating_sub(2);
    let thumb_h = 56usize.min(h);
    let max_scroll = doc.height.saturating_sub(viewport_h).max(1);
    let thumb_top = ((u64::from(scroll_y) * (h.saturating_sub(thumb_h)) as u64)
        / u64::from(max_scroll)) as usize;

    for y in 0..h {
        let in_thumb = y >= thumb_top && y < thumb_top + thumb_h;
        for x in track_left..w {
            let rgb = if in_thumb && x >= thumb_left && x < thumb_right {
                [225, 232, 245]
            } else {
                [34, 38, 48]
            };
            let off = (y * w + x) * 4;
            frame.pixels[off] = rgb[0];
            frame.pixels[off + 1] = rgb[1];
            frame.pixels[off + 2] = rgb[2];
            frame.pixels[off + 3] = 255;
        }
    }

    frame
}

#[test]
fn fast_large_step_scroll_75_percent_viewport_stitches_accurately() {
    let doc = synthesize_textured_document(480, 2200);
    let viewport_h = 400u32;
    let step = 300u32; // 75% of viewport height per frame

    let mut stitcher = ScrollStitcher::new();
    let mut scroll_y = 0u32;
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
        ScrollFrameStatus::Initial
    );

    while scroll_y + viewport_h < doc.height {
        scroll_y = (scroll_y + step).min(doc.height - viewport_h);
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
            ScrollFrameStatus::Appended { delta_y: step },
            "75% step failed at scroll_y={scroll_y}"
        );
    }

    let stitched = stitcher.finish().expect("stitched 75% step image");
    assert_eq!(stitched.width, 480);
    assert_eq!(stitched.height, doc.height);
    let mad = image_mean_abs_diff(&stitched, &doc);
    assert!(mad < 1.0, "expected MAD < 1.0, got {mad}");
}

#[test]
fn dark_chat_ui_with_opposite_moving_scrollbar_stitches_without_lost_sync() {
    let width = 480u32;
    let viewport_h = 400u32;
    let doc = synthesize_dark_chat_document(width, 2400);
    let steps = [140u32, 200, 180, 240, 160, 220, 200, 180, 240, 240];
    assert_eq!(steps.iter().sum::<u32>(), doc.height - viewport_h);

    let mut stitcher = ScrollStitcher::new();
    let mut scroll_y = 0u32;
    assert_eq!(
        stitcher.push_frame(viewport_with_opposite_scrollbar(&doc, scroll_y, viewport_h)),
        ScrollFrameStatus::Initial
    );

    for step in steps {
        scroll_y += step;
        let frame = viewport_with_opposite_scrollbar(&doc, scroll_y, viewport_h);
        assert_eq!(
            stitcher.push_frame(frame),
            ScrollFrameStatus::Appended { delta_y: step },
            "dark chat scrollbar frame failed at scroll_y={scroll_y}"
        );
    }

    let stitched = stitcher.finish().expect("stitched dark chat image");
    assert_eq!(stitched.width, width);
    assert_eq!(stitched.height, doc.height);

    // Interior content (excluding the 14px scrollbar gutter) must match ground truth exactly.
    let w = width as usize;
    let interior_w = w - 16;
    let mut diff_sum: u64 = 0;
    for y in 0..doc.height as usize {
        for x in 0..interior_w {
            let off = (y * w + x) * 4;
            for c in 0..4 {
                diff_sum += u64::from(stitched.pixels[off + c].abs_diff(doc.pixels[off + c]));
            }
        }
    }
    let interior_mad = diff_sum as f32 / ((doc.height as usize) * interior_w * 4) as f32;
    assert!(
        interior_mad < 1.0,
        "expected interior MAD < 1.0, got {interior_mad}"
    );
}

#[test]
fn large_blank_gap_at_bottom_of_prev_with_large_step_matches_via_curr_top_fallback() {
    use super::matcher::{
        compute_luma_sampling, compute_sampled_luma, compute_strip_height, search_downward_match,
        select_downward_strip,
    };

    let width = 360u32;
    let viewport_h = 400u32;
    let mut doc = synthesize_textured_document(width, 1200);
    let w = width as usize;
    let rb = w * 4;

    // Rows 170..400: large blank gap with a single subtle 2px divider at rows 176..178 that does
    // not satisfy CLEAR_STRIP_VERT_GRAD during prev's upward climb (so primary strip climbs to
    // row 160 < delta1), while remaining uniquely matchable by curr-top fallback at delta1 = 170.
    for y in 170..400usize {
        let row = &mut doc.pixels[y * rb..(y + 1) * rb];
        for px in row.as_chunks_mut::<4>().0 {
            *px = [246, 246, 248, 255];
        }
    }
    for y in [176usize, 177] {
        for x in 28..(w - 36) {
            if (x % 17) < 11 {
                let off = (y * w + x) * 4;
                doc.pixels[off] = 200;
                doc.pixels[off + 1] = 202;
                doc.pixels[off + 2] = 208;
                doc.pixels[off + 3] = 255;
            }
        }
    }

    let f0 = viewport_slice(&doc, 0, viewport_h);
    let delta1 = 170u32;
    let f1 = viewport_slice(&doc, delta1, viewport_h);

    // Confirm primary prev-bottom anchor climbs above `delta1` and cannot match `f1` on its own.
    let sampling = compute_luma_sampling(width);
    let prev_luma = compute_sampled_luma(&f0, sampling);
    let curr_luma = compute_sampled_luma(&f1, sampling);
    let strip_h = compute_strip_height(viewport_h);
    let primary_strip_y =
        select_downward_strip(&prev_luma, sampling.sampled_w, 0, viewport_h, strip_h)
            .expect("prev should still have a textured strip");
    assert!(
        primary_strip_y < delta1,
        "expected primary strip ({primary_strip_y}) to climb above delta1 ({delta1})"
    );
    let primary = search_downward_match(
        &prev_luma,
        &curr_luma,
        sampling.sampled_w,
        0,
        viewport_h,
        primary_strip_y,
        strip_h,
    );
    assert!(
        primary.is_none_or(|m| m.delta_y != delta1),
        "expected primary anchor to miss delta1={delta1}, got {primary:?}"
    );

    // Symmetric curr-top fallback must recover the exact 166px displacement cleanly.
    let mut stitcher = ScrollStitcher::new();
    assert_eq!(stitcher.push_frame(f0), ScrollFrameStatus::Initial);
    assert_eq!(
        stitcher.push_frame(f1),
        ScrollFrameStatus::Appended { delta_y: delta1 }
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 320, viewport_h)),
        ScrollFrameStatus::Appended {
            delta_y: 320 - delta1
        }
    );

    let stitched = stitcher.finish().expect("stitched fallback image");
    assert_eq!(stitched.width, width);
    assert_eq!(stitched.height, 720);
    let mad = image_mean_abs_diff(&stitched, &viewport_slice(&doc, 0, 720));
    assert!(mad < 1.0, "expected fallback MAD < 1.0, got {mad}");
}

#[test]
fn local_hover_or_pointer_exit_repaint_returns_no_movement_not_lost_sync() {
    let width = 400;
    let viewport_h = 360;
    let doc = synthesize_textured_document(width, 900);
    let f0 = viewport_slice(&doc, 0, viewport_h);
    let mut f_hover = f0.clone();

    // Mutate a localized 56px bottom band (simulating a hover highlight / tooltip disappearing
    // when the cursor moves out of the selection toward the HUD) while >80% of rows stay static.
    let stride = width as usize * 4;
    for y in (viewport_h - 60) as usize..(viewport_h - 4) as usize {
        for x in 10..(width as usize - 10) {
            let off = y * stride + x * 4;
            f_hover.pixels[off] = f_hover.pixels[off].saturating_add(48);
            f_hover.pixels[off + 1] = f_hover.pixels[off + 1].saturating_add(48);
            f_hover.pixels[off + 2] = f_hover.pixels[off + 2].saturating_add(48);
        }
    }

    let mut stitcher = ScrollStitcher::new();
    assert_eq!(stitcher.push_frame(f0), ScrollFrameStatus::Initial);
    assert_eq!(
        stitcher.push_frame(f_hover),
        ScrollFrameStatus::NoMovement,
        "localized repaint with mostly static rows must not trigger LostSync"
    );
    assert_eq!(stitcher.dimensions(), (width, viewport_h));
}

#[test]
fn extreme_fast_scroll_92_percent_viewport_rescues_via_narrow_strip() {
    let width = 360;
    let viewport_h = 300;
    let doc = synthesize_textured_document(width, 1400);

    // 276px out of 300px = 92% viewport displacement per frame (only 24px overlap, narrower than
    // standard 48px strip height -> requires 16px narrow rescue pass).
    let step = 276;
    let mut stitcher = ScrollStitcher::new();
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 0, viewport_h)),
        ScrollFrameStatus::Initial
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, step, viewport_h)),
        ScrollFrameStatus::Appended { delta_y: step }
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, step * 2, viewport_h)),
        ScrollFrameStatus::Appended { delta_y: step }
    );
    let stitched = stitcher.finish().expect("stitched 92%-step image");
    assert_eq!(stitched.height, step * 2 + viewport_h);
    let mad = image_mean_abs_diff(&stitched, &viewport_slice(&doc, 0, stitched.height));
    assert!(mad < 1.0, "expected 92%-step rescue MAD < 1.0, got {mad}");
}

/// Deterministic strictly periodic pattern (repeating identical table/stripe rows every `period` px).
fn synthesize_periodic_pattern(width: u32, height: u32, period: u32) -> RgbaImage {
    let w = width as usize;
    let h = height as usize;
    let p = period.max(4) as usize;
    let mut pixels = vec![0u8; w * h * 4];

    for y in 0..h {
        let ly = y % p;
        for x in 0..w {
            let rgb = if ly == 0 {
                [175, 182, 195]
            } else if ly >= 4 && ly < p / 2 && x >= 24 && x < w.saturating_sub(24) && (x % 14) < 9 {
                [42, 48, 62]
            } else if (x % 72) == 0 {
                [200, 206, 218]
            } else if ly.is_multiple_of(2) {
                [244, 246, 250]
            } else {
                [238, 241, 246]
            };
            let off = (y * w + x) * 4;
            pixels[off] = rgb[0];
            pixels[off + 1] = rgb[1];
            pixels[off + 2] = rgb[2];
            pixels[off + 3] = 255;
        }
    }

    RgbaImage::new(width, height, pixels).unwrap()
}

/// Solid uniform color image for flat/blank viewport ambiguity testing.
fn synthesize_uniform_image(width: u32, height: u32, rgb: [u8; 3]) -> RgbaImage {
    let w = width as usize;
    let h = height as usize;
    let mut pixels = Vec::with_capacity(w * h * 4);
    for _ in 0..(w * h) {
        pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    RgbaImage::new(width, height, pixels).unwrap()
}

#[test]
fn canvas_sample_dynamic_luma_range_matches_materialized_canvas_across_all_bands() {
    use super::canvas::StitchedCanvas;
    use super::matcher::{compute_luma_sampling, compute_sampled_luma};

    let width = 360u32;
    let header_h = 32u32;
    let footer_h = 28u32;
    let doc = synthesize_textured_document(width, 900);
    let sampling = compute_luma_sampling(width);

    // Build a canvas with header, top_body_rev (200 rows), bottom_body (300 rows), and footer.
    let mut canvas = StitchedCanvas::new();
    let mid_frame = viewport_slice(&doc, 300, 300);
    canvas.reset_with_initial(width, mid_frame.pixels.clone());
    // Prepend rows 200..300 then 100..200 into top_body_rev (total top_body = 200 rows = doc[100..300]).
    canvas.prepend_dynamic_rows_from_frame(&doc, 200, 300);
    canvas.prepend_dynamic_rows_from_frame(&doc, 100, 200);
    // Append rows 600..700 into bottom_body (total bottom_body = 400 rows = doc[300..700]).
    canvas.append_dynamic_rows_from_frame(&doc, 600, 700);
    // Attach header and footer chrome so logical dynamic rows must stay independent of header/footer.
    let header_src = synthesize_uniform_image(width, header_h, [20, 24, 32]);
    let footer_src = synthesize_uniform_image(width, footer_h, [210, 214, 220]);
    canvas.set_header_from_frame(&header_src, header_h);
    canvas.set_footer_from_frame(&footer_src, footer_h);

    assert_eq!(canvas.top_body_rows(), 200);
    assert_eq!(canvas.bottom_body_rows(), 400);
    assert_eq!(canvas.dynamic_body_height(), 600);

    // Sample pure top_body_rev, boundary crossing (top -> bottom), pure bottom_body, and clamped tail.
    let sample_top = canvas.sample_dynamic_luma_range(15, 120, sampling);
    let sample_cross = canvas.sample_dynamic_luma_range(140, 140, sampling);
    let sample_bot = canvas.sample_dynamic_luma_range(260, 180, sampling);
    let sample_full = canvas.sample_dynamic_luma_range(0, 600, sampling);
    let sample_clamped = canvas.sample_dynamic_luma_range(550, 200, sampling);
    let sample_oob = canvas.sample_dynamic_luma_range(700, 50, sampling);

    // Materialize full canvas and compare dynamic slice luma bit-for-bit.
    let materialized = canvas.finish().expect("materialized canvas");
    assert_eq!(materialized.height, header_h + 600 + footer_h);
    let full_luma = compute_sampled_luma(&materialized, sampling);
    let sw = sampling.sampled_w;
    let dyn_luma_slice = |start: u32, count: u32| -> &[u8] {
        let r0 = (header_h + start) as usize;
        let r1 = (header_h + start + count) as usize;
        &full_luma[r0 * sw..r1 * sw]
    };

    assert_eq!(sample_top.as_slice(), dyn_luma_slice(15, 120));
    assert_eq!(sample_cross.as_slice(), dyn_luma_slice(140, 140));
    assert_eq!(sample_bot.as_slice(), dyn_luma_slice(260, 180));
    assert_eq!(sample_full.as_slice(), dyn_luma_slice(0, 600));
    assert_eq!(sample_clamped.as_slice(), dyn_luma_slice(550, 50));
    assert!(sample_oob.is_empty());
}

#[test]
fn periodic_repeating_rows_are_rejected_as_ambiguous_without_corrupting_canvas() {
    let width = 360u32;
    let viewport_h = 360u32;

    for period in [24u32, 32, 48] {
        let doc = synthesize_periodic_pattern(width, 1200, period);
        let mut stitcher = ScrollStitcher::new();
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, 0, viewport_h)),
            ScrollFrameStatus::Initial
        );

        // Shift by half a period (and other non-zero offsets): multiple periodic aliases match
        // with zero MAD, so ambiguity rejection must prevent bogus row growth.
        for shift in [period / 2, period + period / 3, period * 2 + 7] {
            let status = stitcher.push_frame(viewport_slice(&doc, shift, viewport_h));
            assert_eq!(
                status,
                ScrollFrameStatus::NoMovement,
                "expected periodic pattern (period={period}, shift={shift}) to be rejected"
            );
            assert_eq!(stitcher.dimensions(), (width, viewport_h));
            assert_eq!(stitcher.frames_stitched(), 1);
        }
    }
}

#[test]
fn uniform_blank_viewport_is_rejected_without_bogus_growth() {
    let width = 360u32;
    let viewport_h = 360u32;
    let mut stitcher = ScrollStitcher::new();

    let base = synthesize_uniform_image(width, viewport_h, [242, 244, 248]);
    assert_eq!(stitcher.push_frame(base), ScrollFrameStatus::Initial);

    // Subtle global brightness change across a completely flat viewport exceeds STATIC_MEAN_DIFF
    // but has zero vertical texture to disambiguate shift -> must return NoMovement, not grow.
    let shifted_flat = synthesize_uniform_image(width, viewport_h, [230, 232, 236]);
    assert_eq!(
        stitcher.push_frame(shifted_flat),
        ScrollFrameStatus::NoMovement
    );
    assert_eq!(stitcher.dimensions(), (width, viewport_h));
    assert_eq!(stitcher.frames_stitched(), 1);

    // Also verify transitioning from textured content into a completely flat blank region does not
    // append bogus rows or trigger false LostSync.
    let mut doc = synthesize_textured_document(width, 1000);
    let rb = (width as usize) * 4;
    for y in 260..1000usize {
        doc.pixels[y * rb..(y + 1) * rb].fill(248);
    }
    let mut s2 = ScrollStitcher::new();
    assert_eq!(
        s2.push_frame(viewport_slice(&doc, 0, viewport_h)),
        ScrollFrameStatus::Initial
    );
    assert_eq!(
        s2.push_frame(viewport_slice(&doc, 300, viewport_h)),
        ScrollFrameStatus::NoMovement
    );
    assert_eq!(s2.dimensions(), (width, viewport_h));
    assert_eq!(s2.frames_stitched(), 1);
}

#[test]
fn realistic_document_with_blank_paragraph_gaps_is_not_falsely_rejected() {
    let width = 360u32;
    let viewport_h = 400u32;
    let mut doc = synthesize_textured_document(width, 1400);
    let rb = (width as usize) * 4;

    // Insert realistic 44px blank paragraph gaps and a repeating left bullet margin.
    for gap_start in [120usize, 320, 560, 820, 1080] {
        for y in gap_start..(gap_start + 44) {
            for px in doc.pixels[y * rb..(y + 1) * rb].as_chunks_mut::<4>().0 {
                *px = [245, 246, 249, 255];
            }
        }
    }

    let mut stitcher = ScrollStitcher::new();
    let mut scroll_y = 0u32;
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
        ScrollFrameStatus::Initial
    );

    let step = 100u32;
    while scroll_y + viewport_h < doc.height {
        let next_y = (scroll_y + step).min(doc.height - viewport_h);
        let dy = next_y - scroll_y;
        scroll_y = next_y;
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
            ScrollFrameStatus::Appended { delta_y: dy },
            "realistic blank-gap document falsely rejected at scroll_y={scroll_y}"
        );
    }

    let stitched = stitcher.finish().expect("stitched paragraph-gap doc");
    assert_eq!(stitched.height, doc.height);
    assert!(image_mean_abs_diff(&stitched, &doc) < 1.0);
}

#[test]
fn canvas_window_relocates_inside_stitched_area_after_fast_jump_and_continues_cleanly() {
    let width = 360u32;
    let viewport_h = 360u32;
    let doc = synthesize_textured_document(width, 2800);
    let mut stitcher = ScrollStitcher::new();

    // Stitch rows 0..1360 incrementally so prev_luma is anchored at y=1000..1360.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 0, viewport_h)),
        ScrollFrameStatus::Initial
    );
    for scroll_y in (100..=1000).step_by(100) {
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
            ScrollFrameStatus::Appended { delta_y: 100 }
        );
    }
    assert_eq!(stitcher.dimensions(), (width, 1360));

    // Fast jump far beyond stitched territory (y=2200..2560): zero overlap -> LostSync.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 2200, viewport_h)),
        ScrollFrameStatus::LostSync
    );
    assert_eq!(stitcher.dimensions(), (width, 1360));

    // User jumps back into the top/middle of the already-stitched canvas at y=200..560
    // (ZERO overlap with prev_luma at y=1000..1360!). CanvasWindow must relocate viewport_y.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 200, viewport_h)),
        ScrollFrameStatus::Relocated
    );
    assert_eq!(stitcher.dimensions(), (width, 1360));

    // Subsequent normal scrolling from y=200 -> y=100 (contained) and y=0 (contained) and beyond
    // works seamlessly because prev_luma and viewport_y were re-anchored accurately.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 100, viewport_h)),
        ScrollFrameStatus::NoMovement
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 0, viewport_h)),
        ScrollFrameStatus::NoMovement
    );

    // Jump straight from y=0 back to bottom tail y=960 (contained via CanvasWindow) then extend!
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 960, viewport_h)),
        ScrollFrameStatus::Relocated
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 1100, viewport_h)),
        ScrollFrameStatus::Appended { delta_y: 100 }
    );
    assert_eq!(stitcher.dimensions(), (width, 1460));

    let stitched = stitcher.finish().expect("stitched relocated doc");
    assert_eq!(stitched.height, 1460);
    assert!(image_mean_abs_diff(&stitched, &viewport_slice(&doc, 0, 1460)) < 1.0);
}

#[test]
fn canvas_window_relocation_extends_bottom_edge_with_zero_duplication() {
    let width = 360u32;
    let viewport_h = 360u32;
    let doc = synthesize_textured_document(width, 2400);
    let mut stitcher = ScrollStitcher::new();

    // Stitch 0..1160 (last anchor at y=800), then backtrack to y=100 so prev_luma is y=100..460.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 0, viewport_h)),
        ScrollFrameStatus::Initial
    );
    for scroll_y in (100..=800).step_by(100) {
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
            ScrollFrameStatus::Appended { delta_y: 100 }
        );
    }
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 100, viewport_h)),
        ScrollFrameStatus::Relocated
    );
    assert_eq!(stitcher.dimensions(), (width, 1160));

    // Trigger LostSync far away (y=1915..2275).
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 1915, viewport_h)),
        ScrollFrameStatus::LostSync
    );

    // Arrive at y=920..1280: ZERO overlap with prev_luma (100..460), overlaps canvas bottom edge
    // (0..1160) by 240px and overhangs by exact 120 new rows (1160..1280).
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 920, viewport_h)),
        ScrollFrameStatus::Appended { delta_y: 120 }
    );
    assert_eq!(stitcher.dimensions(), (width, 1280));

    // Continue scrolling downward normally to verify cursor and prev_luma stayed exact.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 1020, viewport_h)),
        ScrollFrameStatus::Appended { delta_y: 100 }
    );
    assert_eq!(stitcher.dimensions(), (width, 1380));

    let stitched = stitcher.finish().expect("stitched bottom overhang doc");
    assert_eq!(stitched.height, 1380);
    assert!(image_mean_abs_diff(&stitched, &viewport_slice(&doc, 0, 1380)) < 1.0);
}

#[test]
fn canvas_window_relocation_extends_top_edge_with_zero_duplication() {
    let width = 360u32;
    let viewport_h = 360u32;
    let doc = synthesize_textured_document(width, 2400);
    let mut stitcher = ScrollStitcher::new();

    // Start in the middle at y=500 and stitch downward to cover doc[500..1660]
    // (prev_luma anchored at y=1300..1660).
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 500, viewport_h)),
        ScrollFrameStatus::Initial
    );
    for scroll_y in (600..=1300).step_by(100) {
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
            ScrollFrameStatus::Appended { delta_y: 100 }
        );
    }
    assert_eq!(stitcher.dimensions(), (width, 1160));

    // Trigger LostSync far away (y=2000..2360).
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 2000, viewport_h)),
        ScrollFrameStatus::LostSync
    );

    // Arrive at y=380..740: ZERO overlap with prev_luma (1300..1660), overlaps canvas top edge
    // (doc[500..1660]) by 240px and overhangs above row 0 by exact 120 new rows (doc[380..500]).
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 380, viewport_h)),
        ScrollFrameStatus::Appended { delta_y: 120 }
    );
    assert_eq!(stitcher.dimensions(), (width, 1280));

    // Continue scrolling upward normally from y=380 -> y=280 -> verify pixel accuracy.
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 280, viewport_h)),
        ScrollFrameStatus::Appended { delta_y: 100 }
    );
    assert_eq!(stitcher.dimensions(), (width, 1380));

    let stitched = stitcher.finish().expect("stitched top overhang doc");
    assert_eq!(stitched.height, 1380);
    assert!(image_mean_abs_diff(&stitched, &viewport_slice(&doc, 280, 1380)) < 1.0);
}

#[test]
fn canvas_window_relocation_rejects_periodic_and_duplicate_regions_safely() {
    let width = 360u32;
    let viewport_h = 360u32;
    let period = 32u32;
    let periodic = synthesize_periodic_pattern(width, 1200, period);

    // Build a canvas containing unique content followed by a periodic section stitched while
    // anchored on unique rows, then jump away and attempt to relocate onto pure periodic rows.
    let unique = synthesize_textured_document(width, 600);
    let rb = (width as usize) * 4;
    let mut hybrid_pixels = Vec::with_capacity((600 + 800) * rb);
    hybrid_pixels.extend_from_slice(&unique.pixels);
    hybrid_pixels.extend_from_slice(&periodic.pixels[..800 * rb]);
    let hybrid = RgbaImage::new(width, 1400, hybrid_pixels).unwrap();

    let mut stitcher = ScrollStitcher::new();
    assert_eq!(
        stitcher.push_frame(viewport_slice(&hybrid, 0, viewport_h)),
        ScrollFrameStatus::Initial
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&hybrid, 200, viewport_h)),
        ScrollFrameStatus::Appended { delta_y: 200 }
    );
    assert_eq!(
        stitcher.push_frame(viewport_slice(&hybrid, 420, viewport_h)),
        ScrollFrameStatus::Appended { delta_y: 220 }
    );
    assert_eq!(stitcher.dimensions(), (width, 780));

    // Jump to pure periodic region (y=700..1060): must NOT relocate or append bogus rows.
    let status = stitcher.push_frame(viewport_slice(&hybrid, 700, viewport_h));
    assert!(
        matches!(
            status,
            ScrollFrameStatus::NoMovement | ScrollFrameStatus::LostSync
        ),
        "expected periodic relocation to be rejected, got {status:?}"
    );
    assert_eq!(stitcher.dimensions(), (width, 780));
}

#[test]
fn engine_clears_too_fast_warning_immediately_upon_relocation_resync() {
    use super::ScrollHint;
    use super::engine::simulate_engine_outcomes;

    let history = simulate_engine_outcomes(&[
        (ScrollFrameStatus::Initial, 1),
        (ScrollFrameStatus::Appended { delta_y: 80 }, 2),
        // Two LostSync frames are debounced (below 3-frame threshold).
        (ScrollFrameStatus::LostSync, 2),
        (ScrollFrameStatus::LostSync, 2),
        // Third consecutive LostSync triggers TooFast warning.
        (ScrollFrameStatus::LostSync, 2),
        // An immediate unrelated NoMovement frame must NOT clear TooFast prematurely.
        (ScrollFrameStatus::NoMovement, 2),
        // Relocation resync clears TooFast and lost_sync_active immediately.
        (ScrollFrameStatus::Relocated, 2),
    ]);

    assert_eq!(history[0], (ScrollHint::Ready, false));
    assert_eq!(history[1], (ScrollHint::Scrolling, false));
    assert_eq!(history[2], (ScrollHint::Scrolling, false));
    assert_eq!(history[3], (ScrollHint::Scrolling, false));
    assert_eq!(history[4], (ScrollHint::TooFast, true));
    assert_eq!(history[5], (ScrollHint::TooFast, true));
    assert_eq!(history[6], (ScrollHint::Scrolling, false));
}

#[test]
fn canvas_window_relocation_preserves_sticky_header_and_footer_invariants() {
    let width = 360u32;
    let header_h = 48u32;
    let footer_h = 40u32;
    let viewport_h = 400u32;
    let dyn_h = viewport_h - header_h - footer_h;
    let content_h = 2200u32;
    let content_doc = synthesize_textured_document(width, content_h);

    let mut stitcher = ScrollStitcher::new();
    let first = viewport_with_sticky_bars(&content_doc, 0, viewport_h, header_h, footer_h);
    assert_eq!(stitcher.push_frame(first), ScrollFrameStatus::Initial);

    for scroll_y in (100..=700).step_by(100) {
        let frame =
            viewport_with_sticky_bars(&content_doc, scroll_y, viewport_h, header_h, footer_h);
        assert_eq!(
            stitcher.push_frame(frame),
            ScrollFrameStatus::Appended { delta_y: 100 }
        );
    }
    let expected_mid_h = header_h + 700 + dyn_h + footer_h;
    assert_eq!(stitcher.dimensions(), (width, expected_mid_h));

    // Jump far away -> LostSync.
    let far = viewport_with_sticky_bars(&content_doc, 1615, viewport_h, header_h, footer_h);
    assert_eq!(stitcher.push_frame(far), ScrollFrameStatus::LostSync);

    // Jump back into early stitched region (scroll_y=120, zero overlap with prev_luma at 700):
    // must relocate cleanly inside dynamic body without corrupting sticky header/footer.
    let back = viewport_with_sticky_bars(&content_doc, 120, viewport_h, header_h, footer_h);
    assert_eq!(stitcher.push_frame(back), ScrollFrameStatus::Relocated);
    assert_eq!(stitcher.dimensions(), (width, expected_mid_h));

    // Now jump to bottom overhang (scroll_y=820 -> overlaps 820..1012 and adds 120 new rows).
    let overhang = viewport_with_sticky_bars(&content_doc, 820, viewport_h, header_h, footer_h);
    assert_eq!(
        stitcher.push_frame(overhang),
        ScrollFrameStatus::Appended { delta_y: 120 }
    );

    let stitched = stitcher.finish().expect("stitched sticky relocated image");
    let expected_dyn_h = 820 + dyn_h;
    assert_eq!(stitched.height, header_h + expected_dyn_h + footer_h);

    // Dynamic body must match content_doc[0..expected_dyn_h] with zero header/footer leakage.
    let rb = (width as usize) * 4;
    let body_start = (header_h as usize) * rb;
    let body_end = ((header_h + expected_dyn_h) as usize) * rb;
    let body = RgbaImage::new(
        width,
        expected_dyn_h,
        stitched.pixels[body_start..body_end].to_vec(),
    )
    .unwrap();
    let expected_body = viewport_slice(&content_doc, 0, expected_dyn_h);
    assert!(
        image_mean_abs_diff(&body, &expected_body) < 1.0,
        "sticky relocation corrupted dynamic body"
    );
}

#[test]
fn canvas_window_relocation_rejects_duplicate_identical_sections() {
    let width = 360u32;
    let viewport_h = 360u32;
    let card_a = synthesize_textured_document(width, viewport_h);
    let bridge = viewport_slice(&synthesize_textured_document(width, 1600), 600, 300);
    let tail = viewport_slice(&synthesize_textured_document(width, 1600), 1000, 500);

    // Layout: [card_a (0..360)] + [bridge (360..660)] + [card_a duplicate (660..1020)] + [tail (1020..1520)]
    let rb = (width as usize) * 4;
    let mut pixels = Vec::with_capacity((360 + 300 + 360 + 500) * rb);
    pixels.extend_from_slice(&card_a.pixels);
    pixels.extend_from_slice(&bridge.pixels);
    pixels.extend_from_slice(&card_a.pixels);
    pixels.extend_from_slice(&tail.pixels);
    let doc = RgbaImage::new(width, 1520, pixels).unwrap();

    let mut stitcher = ScrollStitcher::new();
    assert_eq!(
        stitcher.push_frame(viewport_slice(&doc, 0, viewport_h)),
        ScrollFrameStatus::Initial
    );
    for scroll_y in (100..=1100).step_by(100) {
        assert_eq!(
            stitcher.push_frame(viewport_slice(&doc, scroll_y, viewport_h)),
            ScrollFrameStatus::Appended { delta_y: 100 }
        );
    }
    let total_h = stitcher.dimensions().1;
    assert_eq!(total_h, 1460);

    // Pushing card_a alone (which appears identically at both y=0 and y=660 in the canvas, and has
    // zero overlap with prev_luma at y=1100..1460) must be rejected by CanvasWindow ambiguity check.
    assert_eq!(
        stitcher.push_frame(card_a),
        ScrollFrameStatus::LostSync,
        "relocation must reject duplicate identical canvas sections instead of guessing position"
    );
    assert_eq!(stitcher.dimensions(), (width, total_h));
}
