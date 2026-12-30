//! Pure-Rust offline QR code decoding via `rqrr`.

use std::collections::HashSet;

use crate::image_io::RgbaImage;

use super::{QrHit, QrKind};

/// Decode all QR codes present in a straight-alpha RGBA8 image.
///
/// Alpha is composited onto a white background before grayscale conversion.
/// Both normal (dark-on-light) and inverted (light-on-dark) luminance passes are
/// executed and merged with content deduplication so mixed-polarity scenes decode
/// every QR code reliably.
pub fn decode_qr_rgba(img: &RgbaImage) -> Vec<QrHit> {
    let w = img.width as usize;
    let h = img.height as usize;
    let expected = w.saturating_mul(h).saturating_mul(4);
    if w == 0 || h == 0 || img.pixels.len() < expected {
        return Vec::new();
    }

    let luma = rgba_to_luma_on_white(&img.pixels[..expected], w * h);
    let mut seen = HashSet::new();
    let mut hits = Vec::new();
    decode_luma_pass(&luma, w, h, false, &mut seen, &mut hits);
    decode_luma_pass(&luma, w, h, true, &mut seen, &mut hits);
    hits
}

/// Classify a decoded QR payload into URL, Wi-Fi, or plain text.
pub fn classify_qr_kind(content: &str) -> QrKind {
    let trimmed = content.trim();
    if starts_with_ignore_ascii_case(trimmed, "http://")
        || starts_with_ignore_ascii_case(trimmed, "https://")
    {
        QrKind::Url
    } else if starts_with_ignore_ascii_case(trimmed, "wifi:") {
        QrKind::Wifi
    } else {
        QrKind::Text
    }
}

fn starts_with_ignore_ascii_case(s: &str, prefix: &str) -> bool {
    s.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn rgba_to_luma_on_white(rgba: &[u8], pixel_count: usize) -> Vec<u8> {
    let mut luma = Vec::with_capacity(pixel_count);
    for px in rgba.as_chunks::<4>().0 {
        let [r, g, b, a] = *px;
        let (cr, cg, cb) = if a == 255 {
            (r as u32, g as u32, b as u32)
        } else {
            let alpha = a as u32;
            let inv = 255 - alpha;
            (
                (r as u32 * alpha + 255 * inv + 127) / 255,
                (g as u32 * alpha + 255 * inv + 127) / 255,
                (b as u32 * alpha + 255 * inv + 127) / 255,
            )
        };
        let y = (77 * cr + 150 * cg + 29 * cb + 128) >> 8;
        luma.push(y as u8);
    }
    luma
}

fn decode_luma_pass(
    luma: &[u8],
    width: usize,
    height: usize,
    invert: bool,
    seen: &mut HashSet<String>,
    hits: &mut Vec<QrHit>,
) {
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| {
        let v = luma[y * width + x];
        if invert { 255 - v } else { v }
    });

    let grids = prepared.detect_grids();
    for grid in grids {
        let Ok((_meta, content)) = grid.decode() else {
            continue;
        };
        if !seen.insert(content.clone()) {
            continue;
        }
        let mut min_x = i32::MAX;
        let mut min_y = i32::MAX;
        let mut max_x = i32::MIN;
        let mut max_y = i32::MIN;
        for pt in &grid.bounds {
            min_x = min_x.min(pt.x);
            min_y = min_y.min(pt.y);
            max_x = max_x.max(pt.x);
            max_y = max_y.max(pt.y);
        }
        let kind = classify_qr_kind(&content);
        hits.push(QrHit {
            content,
            kind,
            px_rect: [min_x, min_y, max_x, max_y],
        });
    }
}
