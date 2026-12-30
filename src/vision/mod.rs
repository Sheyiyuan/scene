//! Offline OCR (PP-OCRv5 ONNX) and pure-Rust QR code recognition.

pub mod ocr;
pub mod qr;
#[cfg(test)]
mod tests;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Whether offline PaddleOCR support (`--features ocr`) was compiled into this binary.
pub const OCR_COMPILED_IN: bool = cfg!(feature = "ocr");

/// Minimum OCR confidence score retained during reading-order assembly.
pub const MIN_OCR_CONFIDENCE: f32 = 0.45;

/// Single recognized text block with pixel bounding box `[min_x, min_y, max_x, max_y]`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrTextBlock {
    pub text: String,
    pub confidence: f32,
    pub px_rect: [i32; 4],
}

/// Ordered OCR result containing both individual text blocks and joined reading-order text.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrResult {
    pub blocks: Vec<OcrTextBlock>,
    pub text: String,
}

/// High-level semantic category of a decoded QR code payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QrKind {
    Url,
    Wifi,
    Text,
}

/// Single decoded QR code with its semantic kind and pixel bounding box `[min_x, min_y, max_x, max_y]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrHit {
    pub content: String,
    pub kind: QrKind,
    pub px_rect: [i32; 4],
}

/// Errors produced by offline OCR model management or inference.
#[derive(Debug, Error)]
pub enum VisionError {
    #[error("OCR support is disabled at compile time (enable the `ocr` feature)")]
    FeatureDisabled,
    #[error("OCR models are missing in {0} and automatic download is disabled")]
    ModelsMissing(PathBuf),
    #[error("unable to locate OCR model directory: {0}")]
    ModelDirUnavailable(String),
    #[error(
        "neither `curl` nor `wget` was found in PATH; install `curl` or `wget`, or place the PP-OCRv5 ONNX models manually in [ocr].model_dir"
    )]
    DownloaderUnavailable,
    #[error("OCR model download failed: {0}")]
    Download(String),
    #[error("SHA256 mismatch for {file}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        file: String,
        expected: String,
        actual: String,
    },
    #[error("failed to initialize OCR engine: {0}")]
    EngineInit(String),
    #[error("OCR inference failed: {0}")]
    Inference(String),
    #[error("invalid input image: {0}")]
    InvalidImage(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

struct LineGroup {
    blocks: Vec<OcrTextBlock>,
    sum_y0: f32,
    sum_y1: f32,
}

impl LineGroup {
    fn new(block: OcrTextBlock) -> Self {
        let y0 = block.px_rect[1] as f32;
        let y1 = block.px_rect[3].max(block.px_rect[1] + 1) as f32;
        Self {
            blocks: vec![block],
            sum_y0: y0,
            sum_y1: y1,
        }
    }

    fn avg_y0(&self) -> f32 {
        self.sum_y0 / self.blocks.len() as f32
    }

    fn avg_y1(&self) -> f32 {
        self.sum_y1 / self.blocks.len() as f32
    }

    fn avg_cy(&self) -> f32 {
        0.5 * (self.avg_y0() + self.avg_y1())
    }

    fn avg_height(&self) -> f32 {
        (self.avg_y1() - self.avg_y0()).max(1.0)
    }

    fn push(&mut self, block: OcrTextBlock) {
        let y0 = block.px_rect[1] as f32;
        let y1 = block.px_rect[3].max(block.px_rect[1] + 1) as f32;
        self.sum_y0 += y0;
        self.sum_y1 += y1;
        self.blocks.push(block);
    }
}

/// Filter, group into visual lines, sort in top-to-bottom / left-to-right reading order,
/// and assemble joined text with CJK-aware spacing.
pub fn assemble_reading_order(blocks: Vec<OcrTextBlock>) -> OcrResult {
    let mut kept: Vec<OcrTextBlock> = blocks
        .into_iter()
        .filter_map(|mut b| {
            if !b.confidence.is_finite() || b.confidence < MIN_OCR_CONFIDENCE {
                return None;
            }
            let trimmed = b.text.trim();
            if trimmed.is_empty() {
                return None;
            }
            b.text = trimmed.to_owned();
            Some(b)
        })
        .collect();

    if kept.is_empty() {
        return OcrResult {
            blocks: Vec::new(),
            text: String::new(),
        };
    }

    let mut heights: Vec<f32> = kept
        .iter()
        .map(|b| (b.px_rect[3] - b.px_rect[1]).max(1) as f32)
        .collect();
    heights.sort_by(f32::total_cmp);
    let median_height = if heights.len() % 2 == 1 {
        heights[heights.len() / 2]
    } else {
        let mid = heights.len() / 2;
        0.5 * (heights[mid - 1] + heights[mid])
    };

    // Deterministic top-to-bottom, left-to-right initial scan order.
    kept.sort_by(|a, b| {
        let cy_a = 0.5 * (a.px_rect[1] + a.px_rect[3]) as f32;
        let cy_b = 0.5 * (b.px_rect[1] + b.px_rect[3]) as f32;
        cy_a.total_cmp(&cy_b)
            .then_with(|| a.px_rect[0].cmp(&b.px_rect[0]))
    });

    let mut lines: Vec<LineGroup> = Vec::new();
    for block in kept {
        let b_y0 = block.px_rect[1] as f32;
        let b_y1 = block.px_rect[3].max(block.px_rect[1] + 1) as f32;
        let b_h = (b_y1 - b_y0).max(1.0);
        let b_cy = 0.5 * (b_y0 + b_y1);

        let mut best_idx: Option<usize> = None;
        let mut best_delta = f32::INFINITY;

        for (idx, line) in lines.iter().enumerate() {
            let l_y0 = line.avg_y0();
            let l_y1 = line.avg_y1();
            let l_h = line.avg_height();
            let l_cy = line.avg_cy();

            let overlap = (b_y1.min(l_y1) - b_y0.max(l_y0)).max(0.0);
            let min_h = b_h.min(l_h).max(1.0);
            let overlap_ratio = overlap / min_h;
            let cy_delta = (b_cy - l_cy).abs();

            if (overlap_ratio >= 0.45 || cy_delta <= 0.5 * median_height) && cy_delta < best_delta {
                best_delta = cy_delta;
                best_idx = Some(idx);
            }
        }

        if let Some(idx) = best_idx {
            lines[idx].push(block);
        } else {
            lines.push(LineGroup::new(block));
        }
    }

    for line in &mut lines {
        line.blocks.sort_by(|a, b| {
            a.px_rect[0]
                .cmp(&b.px_rect[0])
                .then_with(|| a.px_rect[1].cmp(&b.px_rect[1]))
        });
    }

    lines.sort_by(|a, b| {
        a.avg_cy().total_cmp(&b.avg_cy()).then_with(|| {
            let ax = a.blocks.first().map_or(0, |blk| blk.px_rect[0]);
            let bx = b.blocks.first().map_or(0, |blk| blk.px_rect[0]);
            ax.cmp(&bx)
        })
    });

    let mut ordered_blocks = Vec::new();
    let mut rendered_lines = Vec::with_capacity(lines.len());
    for line in lines {
        let mut line_text = String::new();
        for blk in line.blocks {
            append_line_token(&mut line_text, &blk.text);
            ordered_blocks.push(blk);
        }
        rendered_lines.push(line_text);
    }

    OcrResult {
        blocks: ordered_blocks,
        text: rendered_lines.join("\n"),
    }
}

fn append_line_token(dest: &mut String, token: &str) {
    if dest.is_empty() {
        dest.push_str(token);
        return;
    }
    let Some(prev_ch) = dest.chars().last() else {
        dest.push_str(token);
        return;
    };
    let Some(next_ch) = token.chars().next() else {
        return;
    };

    if needs_space_between(prev_ch, next_ch) {
        dest.push(' ');
    }
    dest.push_str(token);
}

fn needs_space_between(prev: char, next: char) -> bool {
    if prev.is_whitespace() || next.is_whitespace() {
        return false;
    }
    if is_cjk_or_fullwidth_punct(prev) || is_cjk_or_fullwidth_punct(next) {
        return false;
    }
    if is_cjk_script(prev) && is_cjk_script(next) {
        return false;
    }
    true
}

fn is_cjk_script(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF   // CJK Unified Ideographs Extension A
        | 0x4E00..=0x9FFF // CJK Unified Ideographs
        | 0xF900..=0xFAFF // CJK Compatibility Ideographs
        | 0x3040..=0x309F // Hiragana
        | 0x30A0..=0x30FF // Katakana
        | 0xAC00..=0xD7AF // Hangul Syllables
        | 0x20000..=0x2A6DF // CJK Extension B
    )
}

fn is_cjk_or_fullwidth_punct(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3000..=0x303F   // CJK Symbols and Punctuation
        | 0xFF00..=0xFFEF // Halfwidth and Fullwidth Forms
    )
}
