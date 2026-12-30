use std::fs;

use crate::config::OcrConfig;
use crate::image_io::RgbaImage;

use super::ocr::{OcrModelPaths, resolve_existing_or_target_paths_with_env};
use super::qr::{classify_qr_kind, decode_qr_rgba};
use super::{OcrTextBlock, QrKind, VisionError, assemble_reading_order};

fn block(text: &str, confidence: f32, x0: i32, y0: i32, x1: i32, y1: i32) -> OcrTextBlock {
    OcrTextBlock {
        text: text.to_owned(),
        confidence,
        px_rect: [x0, y0, x1, y1],
    }
}

#[test]
fn assemble_reading_order_sorts_lines_and_handles_cjk_english_spacing() {
    // Unsorted multi-line input with slight vertical jitter on line 1,
    // low-confidence noise, and blank whitespace entries.
    let input = vec![
        block("World", 0.96, 120, 62, 190, 82),
        block("世界", 0.95, 72, 14, 118, 34),
        block("   ", 0.99, 10, 10, 20, 20),
        block("low-conf-noise", 0.30, 10, 10, 100, 30),
        block("Hello", 0.98, 20, 60, 100, 80),
        block("你好", 0.97, 20, 10, 68, 30),
        block("Rust", 0.91, 130, 12, 185, 32),
        block("测试", 0.92, 195, 13, 240, 33),
        block("。", 0.90, 242, 14, 255, 32),
    ];

    let res = assemble_reading_order(input);
    assert_eq!(res.text, "你好世界 Rust 测试。\nHello World");
    let texts: Vec<&str> = res.blocks.iter().map(|b| b.text.as_str()).collect();
    assert_eq!(
        texts,
        vec!["你好", "世界", "Rust", "测试", "。", "Hello", "World"]
    );
}

#[test]
fn assemble_reading_order_handles_empty_and_all_filtered() {
    let empty = assemble_reading_order(Vec::new());
    assert!(empty.blocks.is_empty());
    assert!(empty.text.is_empty());

    let filtered = assemble_reading_order(vec![
        block("", 0.99, 0, 0, 10, 10),
        block("   \t ", 0.99, 0, 0, 10, 10),
        block("noise", 0.44, 0, 0, 20, 20),
        block("nan", f32::NAN, 0, 0, 20, 20),
    ]);
    assert!(filtered.blocks.is_empty());
    assert!(filtered.text.is_empty());
}

#[test]
fn qr_kind_classification_handles_case_and_whitespace() {
    assert_eq!(classify_qr_kind("https://example.com/a"), QrKind::Url);
    assert_eq!(classify_qr_kind("  HTTP://EXAMPLE.ORG  "), QrKind::Url);
    assert_eq!(classify_qr_kind("WIFI:S:Home;T:WPA;P:pass;;"), QrKind::Wifi);
    assert_eq!(classify_qr_kind("wifi:S:Guest;T:nopass;;"), QrKind::Wifi);
    assert_eq!(classify_qr_kind("plain text payload"), QrKind::Text);
}

/// Minimal standards-compliant Version 1-L (21x21) QR code encoder for byte payloads up to 17 bytes.
fn encode_qr_v1_l(payload: &[u8]) -> [[bool; 21]; 21] {
    assert!(
        payload.len() <= 17,
        "Version 1-L supports at most 17 byte-mode characters"
    );

    // 1. Build 19-byte data stream: mode 0100 + 8-bit length + payload + terminator + pad bytes.
    let mut bits: Vec<bool> = Vec::with_capacity(19 * 8);
    let push_bits = |buf: &mut Vec<bool>, val: u32, count: usize| {
        for i in (0..count).rev() {
            buf.push(((val >> i) & 1) != 0);
        }
    };
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, payload.len() as u32, 8);
    for &b in payload {
        push_bits(&mut bits, b as u32, 8);
    }
    let rem = (19usize * 8).saturating_sub(bits.len()).min(4);
    push_bits(&mut bits, 0, rem);
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let mut data = Vec::with_capacity(26);
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for &bit in chunk {
            byte = (byte << 1) | u8::from(bit);
        }
        data.push(byte);
    }
    let mut pad_idx = 0usize;
    while data.len() < 19 {
        data.push(if pad_idx.is_multiple_of(2) {
            0xEC
        } else {
            0x11
        });
        pad_idx += 1;
    }

    // 2. Compute 7 Reed-Solomon error correction bytes in GF(256) (poly 0x11D).
    let gf_mul = |mut a: u8, mut b: u8| -> u8 {
        let mut p = 0u8;
        for _ in 0..8 {
            if (b & 1) != 0 {
                p ^= a;
            }
            let hi = (a & 0x80) != 0;
            a <<= 1;
            if hi {
                a ^= 0x1D;
            }
            b >>= 1;
        }
        p
    };
    // Generator polynomial for 7 EC codewords: prod_{i=0..6} (x - alpha^i).
    let mut poly = vec![1u8];
    let mut root = 1u8;
    for _ in 0..7 {
        let mut next = vec![0u8; poly.len() + 1];
        for (i, &c) in poly.iter().enumerate() {
            next[i] ^= c;
            next[i + 1] ^= gf_mul(c, root);
        }
        poly = next;
        root = gf_mul(root, 2);
    }
    let mut ec = [0u8; 7];
    for &byte in &data {
        let factor = byte ^ ec[0];
        ec.copy_within(1..7, 0);
        ec[6] = 0;
        for i in 0..7 {
            ec[i] ^= gf_mul(poly[i + 1], factor);
        }
    }
    data.extend_from_slice(&ec);

    // 3. Place function patterns.
    let mut grid = [[false; 21]; 21];
    let mut is_func = [[false; 21]; 21];

    let mut set_func = |r: usize, c: usize, dark: bool| {
        grid[r][c] = dark;
        is_func[r][c] = true;
    };

    // Finder patterns + separators.
    for (fr, fc) in [(0isize, 0isize), (0, 14), (14, 0)] {
        for dr in -1..=7isize {
            for dc in -1..=7isize {
                let r = fr + dr;
                let c = fc + dc;
                if !(0..21).contains(&r) || !(0..21).contains(&c) {
                    continue;
                }
                let dark = (0..=6).contains(&dr)
                    && (0..=6).contains(&dc)
                    && (dr == 0
                        || dr == 6
                        || dc == 0
                        || dc == 6
                        || ((2..=4).contains(&dr) && (2..=4).contains(&dc)));
                set_func(r as usize, c as usize, dark);
            }
        }
    }

    // Timing patterns.
    for i in 8..13 {
        set_func(6, i, i % 2 == 0);
        set_func(i, 6, i % 2 == 0);
    }

    // Dark module.
    set_func(13, 8, true);

    // Format info for ECC level L (01) + Mask 0 (000) -> 0b111011111000100 (MSB = bit 14).
    let fmt_bits: u16 = 0b111011111000100;
    let fmt_bit = |idx: usize| -> bool { ((fmt_bits >> idx) & 1) != 0 };
    // Copy 1: around top-left finder.
    for i in 0..=5 {
        set_func(8, i, fmt_bit(14 - i));
    }
    set_func(8, 7, fmt_bit(8));
    set_func(8, 8, fmt_bit(7));
    set_func(7, 8, fmt_bit(6));
    for i in 0..=5 {
        set_func(5 - i, 8, fmt_bit(5 - i));
    }
    // Copy 2: bottom-left and top-right.
    for i in 0..=6 {
        set_func(20 - i, 8, fmt_bit(14 - i));
    }
    for i in 0..=7 {
        set_func(8, 13 + i, fmt_bit(7 - i));
    }

    // 4. Zigzag data + EC bit placement with Mask 0 ((r + c) % 2 == 0).
    let mut bit_idx = 0usize;
    let mut col = 20isize;
    let mut upward = true;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for step in 0..21 {
            let row = if upward { 20 - step } else { step };
            for dx in [0isize, -1isize] {
                let c = (col + dx) as usize;
                if is_func[row][c] {
                    continue;
                }
                let raw_bit = if bit_idx < data.len() * 8 {
                    ((data[bit_idx / 8] >> (7 - (bit_idx % 8))) & 1) != 0
                } else {
                    false
                };
                bit_idx += 1;
                let mask = (row + c).is_multiple_of(2);
                grid[row][c] = raw_bit ^ mask;
            }
        }
        col -= 2;
        upward = !upward;
    }

    grid
}

fn render_qr_rgba(matrix: &[[bool; 21]; 21], scale: u32, quiet: u32, invert: bool) -> RgbaImage {
    let modules = 21 + 2 * quiet;
    let width = modules * scale;
    let height = modules * scale;
    let fg: [u8; 4] = if invert {
        [255, 255, 255, 255]
    } else {
        [0, 0, 0, 255]
    };
    let bg: [u8; 4] = if invert {
        [16, 16, 20, 255]
    } else {
        [255, 255, 255, 255]
    };

    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        let my = y / scale;
        for x in 0..width {
            let mx = x / scale;
            let dark = if mx >= quiet && mx < quiet + 21 && my >= quiet && my < quiet + 21 {
                matrix[(my - quiet) as usize][(mx - quiet) as usize]
            } else {
                false
            };
            pixels.extend_from_slice(if dark { &fg } else { &bg });
        }
    }
    RgbaImage::new(width, height, pixels).unwrap()
}

#[test]
fn decode_qr_rgba_decodes_normal_and_inverted_url_and_wifi() {
    let url_matrix = encode_qr_v1_l(b"https://a.co");

    // Normal dark-on-white QR code.
    let normal_img = render_qr_rgba(&url_matrix, 6, 4, false);
    let hits = decode_qr_rgba(&normal_img);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].content, "https://a.co");
    assert_eq!(hits[0].kind, QrKind::Url);
    assert!(hits[0].px_rect[0] < hits[0].px_rect[2]);
    assert!(hits[0].px_rect[1] < hits[0].px_rect[3]);

    // Inverted white-on-dark QR code.
    let inverted_img = render_qr_rgba(&url_matrix, 6, 4, true);
    let inv_hits = decode_qr_rgba(&inverted_img);
    assert_eq!(inv_hits.len(), 1);
    assert_eq!(inv_hits[0].content, "https://a.co");
    assert_eq!(inv_hits[0].kind, QrKind::Url);

    // Wi-Fi QR payload.
    let wifi_matrix = encode_qr_v1_l(b"WIFI:S:A;P:1;;");
    let wifi_img = render_qr_rgba(&wifi_matrix, 6, 4, false);
    let wifi_hits = decode_qr_rgba(&wifi_img);
    assert_eq!(wifi_hits.len(), 1);
    assert_eq!(wifi_hits[0].content, "WIFI:S:A;P:1;;");
    assert_eq!(wifi_hits[0].kind, QrKind::Wifi);
}

#[test]
fn decode_qr_rgba_decodes_mixed_normal_and_inverted_in_same_image() {
    let normal_qr = render_qr_rgba(&encode_qr_v1_l(b"https://a.co"), 6, 4, false);
    let inverted_qr = render_qr_rgba(&encode_qr_v1_l(b"WIFI:S:A;P:1;;"), 6, 4, true);
    let gap = 32u32;
    let width = normal_qr.width + gap + inverted_qr.width;
    let height = normal_qr.height.max(inverted_qr.height);
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    for px in pixels.as_chunks_mut::<4>().0 {
        *px = [120, 124, 132, 255];
    }
    let blit = |dst: &mut [u8], src: &RgbaImage, ox: u32, oy: u32| {
        for y in 0..src.height {
            let src_row = (y * src.width * 4) as usize;
            let dst_row = (((oy + y) * width + ox) * 4) as usize;
            let len = (src.width * 4) as usize;
            dst[dst_row..dst_row + len].copy_from_slice(&src.pixels[src_row..src_row + len]);
        }
    };
    blit(&mut pixels, &normal_qr, 0, 0);
    blit(&mut pixels, &inverted_qr, normal_qr.width + gap, 0);

    let mixed = RgbaImage::new(width, height, pixels).unwrap();
    let hits = decode_qr_rgba(&mixed);
    assert_eq!(hits.len(), 2, "expected both normal and inverted QR hits");

    let url_hit = hits.iter().find(|h| h.content == "https://a.co").unwrap();
    let wifi_hit = hits.iter().find(|h| h.content == "WIFI:S:A;P:1;;").unwrap();
    assert_eq!(url_hit.kind, QrKind::Url);
    assert_eq!(wifi_hit.kind, QrKind::Wifi);
    assert!(url_hit.px_rect[2] <= normal_qr.width as i32);
    assert!(wifi_hit.px_rect[0] >= (normal_qr.width + gap) as i32);
}

#[test]
fn decode_qr_rgba_returns_empty_for_blank_and_noise_images() {
    let blank = RgbaImage::new(64, 64, vec![255u8; 64 * 64 * 4]).unwrap();
    assert!(decode_qr_rgba(&blank).is_empty());

    let mut noise = Vec::with_capacity(64 * 64 * 4);
    let mut state = 0x1234_5678u32;
    for _ in 0..(64 * 64) {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let v = (state >> 24) as u8;
        noise.extend_from_slice(&[v, v, v, 255]);
    }
    let noise_img = RgbaImage::new(64, 64, noise).unwrap();
    assert!(decode_qr_rgba(&noise_img).is_empty());
}

fn create_dummy_models(dir: &std::path::Path) -> OcrModelPaths {
    fs::create_dir_all(dir).unwrap();
    let paths = OcrModelPaths::in_dir(dir);
    fs::write(&paths.det, b"det-dummy").unwrap();
    fs::write(&paths.cls, b"cls-dummy").unwrap();
    fs::write(&paths.rec, b"rec-dummy").unwrap();
    paths
}

#[test]
fn model_path_resolution_priority_and_auto_download_false() {
    let root = std::env::temp_dir().join(format!("scene-vision-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let xdg_data = root.join("xdg_data");
    let custom_dir = root.join("custom_models");
    let scene_dir = xdg_data.join("scene/models/ocr");
    let skypath_dir = xdg_data.join("skypath/models/ocr");

    // 1. Nothing exists -> targets scene/models/ocr with ready = false.
    let cfg = OcrConfig::default();
    let (paths, ready) =
        resolve_existing_or_target_paths_with_env(&cfg, Some(&xdg_data), None).unwrap();
    assert!(!ready);
    assert_eq!(paths, OcrModelPaths::in_dir(&scene_dir));

    // 2. Shared skypath models exist -> reused directly.
    let skypath_models = create_dummy_models(&skypath_dir);
    let (paths, ready) =
        resolve_existing_or_target_paths_with_env(&cfg, Some(&xdg_data), None).unwrap();
    assert!(ready);
    assert_eq!(paths, skypath_models);

    // 3. Scene-local models take precedence over skypath models.
    let scene_models = create_dummy_models(&scene_dir);
    let (paths, ready) =
        resolve_existing_or_target_paths_with_env(&cfg, Some(&xdg_data), None).unwrap();
    assert!(ready);
    assert_eq!(paths, scene_models);

    // 4. Explicit config.model_dir takes top priority when populated.
    let custom_models = create_dummy_models(&custom_dir);
    let custom_cfg = OcrConfig {
        model_dir: Some(custom_dir.to_string_lossy().into_owned()),
        auto_download: false,
        auto_detect_qr: true,
    };
    let (paths, ready) =
        resolve_existing_or_target_paths_with_env(&custom_cfg, Some(&xdg_data), None).unwrap();
    assert!(ready);
    assert_eq!(paths, custom_models);

    // 5. Missing env vars without model_dir returns ModelDirUnavailable.
    let err =
        resolve_existing_or_target_paths_with_env(&OcrConfig::default(), None, None).unwrap_err();
    assert!(matches!(err, VisionError::ModelDirUnavailable(_)));

    // 6. Missing models with auto_download = false returns ModelsMissing (when ocr feature is enabled).
    #[cfg(feature = "ocr")]
    {
        let empty_dir = root.join("empty_custom");
        fs::create_dir_all(&empty_dir).unwrap();
        let no_dl_cfg = OcrConfig {
            model_dir: Some(empty_dir.to_string_lossy().into_owned()),
            auto_download: false,
            auto_detect_qr: true,
        };
        let (target, ready) =
            resolve_existing_or_target_paths_with_env(&no_dl_cfg, Some(&root.join("no_xdg")), None)
                .unwrap();
        assert!(!ready);
        assert_eq!(
            target.dir(),
            Some(root.join("no_xdg/scene/models/ocr").as_path())
        );
    }

    let _ = fs::remove_dir_all(&root);
}

#[test]
#[cfg(not(feature = "ocr"))]
fn ocr_stubs_return_feature_disabled_without_ocr_feature() {
    const { assert!(!super::OCR_COMPILED_IN) };
    let img = RgbaImage::new(4, 4, vec![255u8; 4 * 4 * 4]).unwrap();
    let cfg = OcrConfig::default();
    assert!(!super::ocr::models_ready(&cfg));
    assert!(matches!(
        super::ocr::download_models(&cfg),
        Err(VisionError::FeatureDisabled)
    ));
    assert!(matches!(
        super::ocr::recognize_rgba_blocking(&img, &cfg),
        Err(VisionError::FeatureDisabled)
    ));
}

#[test]
#[cfg(feature = "ocr")]
fn ocr_compiled_in_flag_is_true_with_ocr_feature() {
    const { assert!(super::OCR_COMPILED_IN) };
}
