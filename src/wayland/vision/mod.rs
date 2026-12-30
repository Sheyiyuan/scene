//! Wayland OCR & QR UI chrome, background worker bridge, and daemon orchestration.

mod daemon_bridge;
pub mod pin_ocr;
pub mod qr_pill;
pub mod worker;

#[cfg(test)]
mod tests;

use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;

use crate::{
    text::TextEngine,
    theme::{self, PANEL_RADIUS, rgba_tuple},
    vision::VisionError,
};

pub use pin_ocr::PinOcrOverlay;
pub use qr_pill::{
    QR_PILL_H, QrPillHit, QrPillLayout, compute_qr_pill_layout, compute_qr_pill_layout_for_crop,
    compute_qr_pill_layout_multi, draw_qr_focus_bracket, qr_hit_logical_rect,
};
pub use worker::{VisionOcrCompletion, VisionTarget, VisionWorker};

/// Transient status or loading pill displayed on the capture overlay or a floating pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransientStatus {
    pub message: String,
    pub expires_at: Option<Instant>,
    pub is_loading: bool,
}

impl TransientStatus {
    /// Create a persistent loading indicator pill (cleared when the background job completes).
    pub fn loading(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            expires_at: None,
            is_loading: true,
        }
    }

    /// Create an auto-dismissing transient status pill.
    pub fn timed(message: impl Into<String>, duration: Duration) -> Self {
        Self {
            message: message.into(),
            expires_at: Some(Instant::now() + duration),
            is_loading: false,
        }
    }

    /// Return `true` once a timed status pill has passed its expiration timestamp.
    pub fn is_expired(&self, now: Instant) -> bool {
        self.expires_at.is_some_and(|exp| now >= exp)
    }
}

/// Map a [`VisionError`] to a concise Chinese UI status label (zero parentheses).
pub fn ocr_error_message(err: &VisionError) -> &'static str {
    match err {
        VisionError::FeatureDisabled => "当前构建未启用文字识别",
        VisionError::ModelsMissing(_) => "请先下载 OCR 模型",
        _ => "文字识别失败",
    }
}

/// Validate that `raw` is a safe `http://` or `https://` URL suitable for passing to `xdg-open`.
///
/// Rejects `javascript:`, `file://`, `data:`, control characters, embedded whitespace, and empty
/// authorities so untrusted QR payloads cannot launch arbitrary schemes or local files.
pub fn is_safe_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return false;
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let rest = if let Some(head) = trimmed.get(..7)
        && head.eq_ignore_ascii_case("http://")
    {
        &trimmed[7..]
    } else if let Some(head) = trimmed.get(..8)
        && head.eq_ignore_ascii_case("https://")
    {
        &trimmed[8..]
    } else {
        return false;
    };

    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.starts_with('.') || authority.starts_with('-') {
        return false;
    }
    authority
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']' | '_' | '%'))
}

/// Spawn `xdg-open` detached on a background thread for a validated `http://` / `https://` URL.
pub fn open_url_detached(raw: &str) -> Result<(), String> {
    let url = raw.trim();
    if !is_safe_http_url(url) {
        return Err("unsupported or unsafe URL scheme".to_owned());
    }
    let url_owned = url.to_owned();
    thread::Builder::new()
        .name("scene-open-url".into())
        .spawn(move || {
            // `url_owned` is already validated to start with `http://` or `https://` (never `-`).
            // Note: `xdg-open` rejects `--` as an unknown option (`-*) exit_failure_syntax`).
            match Command::new("xdg-open")
                .arg(&url_owned)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .output()
            {
                Ok(out) if out.status.success() => {}
                Ok(out) => {
                    let stderr = String::from_utf8_lossy(&out.stderr);
                    eprintln!(
                        "scene: xdg-open exited with {} for {url_owned}: {}",
                        out.status,
                        stderr.trim()
                    );
                }
                Err(err) => {
                    eprintln!("scene: failed to execute xdg-open for {url_owned}: {err}");
                }
            }
        })
        .map_err(|e| format!("failed to spawn xdg-open helper: {e}"))?;
    Ok(())
}

/// Render a flat-minimal dual-theme status pill centered horizontally inside `anchor_rect`,
/// clamped strictly within `(bounds_w, bounds_h)`.
pub fn draw_status_pill(
    pixmap: &mut Pixmap,
    message: &str,
    anchor_rect: (f32, f32, f32, f32),
    bounds_w: f32,
    bounds_h: f32,
    text: &mut TextEngine,
    scale: f32,
) {
    let pal = theme::palette();
    let font_size = 11.5_f32;
    let pad_x = 12.0_f32;
    let pill_h = 26.0_f32;
    let (tw, _) = text.measure_label(message, font_size, false);
    let pill_w = (tw + pad_x * 2.0)
        .max(76.0)
        .min((bounds_w - 12.0).max(40.0));

    let (ax, ay, aw, ah) = anchor_rect;
    let margin = 6.0_f32;
    let max_x = (bounds_w - pill_w - margin).max(margin);
    let max_y = (bounds_h - pill_h - margin).max(margin);
    let px = (ax + (aw - pill_w) * 0.5).clamp(margin, max_x);
    let py = if ah >= pill_h + 16.0 {
        (ay + ah - pill_h - 10.0).clamp(margin, max_y)
    } else {
        (ay + (ah - pill_h) * 0.5).clamp(margin, max_y)
    };

    theme::draw_capsule(pixmap, px, py, pill_w, pill_h, PANEL_RADIUS, true, scale);
    text.draw_label_centered(
        pixmap,
        message,
        px + pad_x * 0.5,
        py,
        pill_w - pad_x,
        pill_h,
        font_size,
        false,
        rgba_tuple(pal.text_primary),
        scale,
    );
}
