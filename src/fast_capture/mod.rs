//! Zero-prompt static screenshot capture fast-path router.
//!
//! Priority order (when `[capture] backend = "auto"`):
//! 1. `ext_image_copy_capture_manager_v1` (official Wayland standard: COSMIC 1.0, newer Niri / Hyprland / wlroots / KWin)
//! 2. `zwlr_screencopy_manager_v1` (Sway / Labwc / Hyprland / Niri / wlroots)
//! 3. `org.kde.KWin.ScreenShot2` (KDE Plasma 6)
//! 4. Automatic fallback to the existing XDG Desktop Portal `ScreenCast` PipeWire session.
//!
//! Recording, scroll capture, and live mode remain on PipeWire (`CaptureSession`).

pub mod ext_image_copy;
pub mod formats;
pub mod kwin_screenshot2;
pub mod wlr_screencopy;

#[cfg(test)]
mod tests;

use std::time::Duration;

use skypath_core::DisplayInfo;
use thiserror::Error;

use crate::{config::CaptureBackendPreference, geometry::MonitorRect, image_io::RgbaImage};

/// Errors returned by fast static-capture backends and pixel converters.
#[derive(Debug, Error)]
pub enum FastCaptureError {
    /// Backend is unsupported or denied in the current compositor/session; safe to cache and fall back.
    #[error("fast capture backend unavailable: {0}")]
    Unavailable(String),
    #[error("invalid capture dimensions {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("invalid stride {stride} for width {width} ({bpp} bytes/pixel)")]
    InvalidStride { stride: u32, width: u32, bpp: u32 },
    #[error("buffer too small: expected at least {expected} bytes, got {actual}")]
    BufferTooSmall { expected: usize, actual: usize },
    #[error("unsupported pixel format: {0}")]
    UnsupportedFormat(String),
    #[error("capture timed out after {0:?}")]
    Timeout(Duration),
    #[error("capture failed: {0}")]
    Failed(String),
}

/// Active static screenshot capture backend selected by [`FastCaptureRouter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StaticCaptureBackend {
    /// Official Wayland `ext_image_copy_capture_manager_v1` SHM frame copy.
    ExtImageCopy,
    /// Legacy Wayland `zwlr_screencopy_manager_v1` SHM frame copy.
    WlrScreencopy,
    /// KDE Plasma 6 `org.kde.KWin.ScreenShot2` D-Bus screenshot interface.
    KwinScreenShot2,
    /// XDG Desktop Portal `ScreenCast` PipeWire fallback.
    ScreenCast,
}

impl StaticCaptureBackend {
    /// Human-readable backend label used in daemon diagnostics.
    pub fn label(self) -> &'static str {
        match self {
            Self::ExtImageCopy => "ext-image-copy-capture",
            Self::WlrScreencopy => "wlr-screencopy",
            Self::KwinScreenShot2 => "KWin ScreenShot2",
            Self::ScreenCast => "ScreenCast",
        }
    }
}

/// Target Wayland output metadata passed to fast static-capture backends.
#[derive(Debug, Clone, PartialEq)]
pub struct FastOutputTarget {
    /// Wayland output connector name (e.g., `"DP-1"`, `"HDMI-A-2"`), empty if unavailable.
    pub name: String,
    /// Logical monitor rectangle in global compositor space.
    pub rect: MonitorRect,
    /// Logical monitor width in compositor points.
    pub logical_w: u32,
    /// Logical monitor height in compositor points.
    pub logical_h: u32,
    /// Output scale factor (physical pixels / logical points).
    pub scale: f64,
}

/// Captured full-resolution RGBA8 frame for a single Wayland output.
#[derive(Debug, Clone)]
pub struct FastDisplayFrame {
    /// Index into the caller's `outputs` slice (`DaemonState::collect_output_descriptors()`).
    pub output_index: usize,
    /// Per-display geometry and scale metadata aligned with `skypath_core::DisplayInfo`.
    pub display: DisplayInfo,
    /// Captured straight-alpha RGBA8 pixels at native physical resolution.
    pub image: RgbaImage,
}

/// Stateful priority router for zero-prompt static screenshot capture.
///
/// Caches one-time `Unavailable` results per process lifetime so fallback to the next backend
/// (or to `ScreenCast`) incurs zero repeated probing overhead or D-Bus spam.
#[derive(Debug, Default)]
pub struct FastCaptureRouter {
    ext_unavailable: bool,
    wlr_unavailable: bool,
    kwin_unavailable: bool,
    ext_logged_unavailable: bool,
    wlr_logged_unavailable: bool,
    kwin_logged_unavailable: bool,
    last_backend: Option<StaticCaptureBackend>,
}

impl FastCaptureRouter {
    /// Create a fresh router with no cached backend availability state.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clear cached backend availability hints (e.g. on explicit `scene reauth`).
    pub fn reset_cache(&mut self) {
        self.ext_unavailable = false;
        self.wlr_unavailable = false;
        self.kwin_unavailable = false;
        self.ext_logged_unavailable = false;
        self.wlr_logged_unavailable = false;
        self.kwin_logged_unavailable = false;
        self.last_backend = None;
    }

    /// Most recently succeeded fast capture backend, if any.
    pub fn last_backend(&self) -> Option<StaticCaptureBackend> {
        self.last_backend
    }

    /// Attempt zero-prompt static screenshot capture according to `preference`.
    ///
    /// Returns `Some((backend, frames))` when a fast backend captures all outputs cleanly, or
    /// `None` when the caller should fall back to `CaptureSession` (`ScreenCast` + PipeWire).
    pub fn capture_static(
        &mut self,
        outputs: &[FastOutputTarget],
        show_cursor: bool,
        preference: CaptureBackendPreference,
    ) -> Option<(StaticCaptureBackend, Vec<FastDisplayFrame>)> {
        self.capture_static_with(
            outputs,
            show_cursor,
            preference,
            ext_image_copy::capture_outputs,
            wlr_screencopy::capture_outputs,
            kwin_screenshot2::capture_outputs,
        )
    }

    /// Internal testable router accepting injectable backend capture callbacks.
    pub(crate) fn capture_static_with<FExt, FWlr, FKwin>(
        &mut self,
        outputs: &[FastOutputTarget],
        show_cursor: bool,
        preference: CaptureBackendPreference,
        try_ext: FExt,
        try_wlr: FWlr,
        try_kwin: FKwin,
    ) -> Option<(StaticCaptureBackend, Vec<FastDisplayFrame>)>
    where
        FExt: FnOnce(&[FastOutputTarget], bool) -> Result<Vec<FastDisplayFrame>, FastCaptureError>,
        FWlr: FnOnce(&[FastOutputTarget], bool) -> Result<Vec<FastDisplayFrame>, FastCaptureError>,
        FKwin: FnOnce(&[FastOutputTarget], bool) -> Result<Vec<FastDisplayFrame>, FastCaptureError>,
    {
        if preference == CaptureBackendPreference::Portal {
            return None;
        }

        let allow_ext = matches!(
            preference,
            CaptureBackendPreference::Auto | CaptureBackendPreference::Ext
        );
        let allow_wlr = matches!(
            preference,
            CaptureBackendPreference::Auto | CaptureBackendPreference::Wlr
        );
        let allow_kwin = matches!(
            preference,
            CaptureBackendPreference::Auto | CaptureBackendPreference::Kwin
        );

        if allow_ext && !self.ext_unavailable {
            match try_ext(outputs, show_cursor) {
                Ok(frames) if !frames.is_empty() => {
                    self.record_success(
                        StaticCaptureBackend::ExtImageCopy,
                        frames.len(),
                        show_cursor,
                    );
                    return Some((StaticCaptureBackend::ExtImageCopy, frames));
                }
                Ok(_) => {
                    eprintln!("scene: ext-image-copy-capture returned 0 frames, falling back");
                }
                Err(FastCaptureError::Unavailable(reason)) => {
                    self.ext_unavailable = true;
                    if !self.ext_logged_unavailable {
                        self.ext_logged_unavailable = true;
                        let next = if allow_wlr && !self.wlr_unavailable {
                            "trying wlr-screencopy"
                        } else if allow_kwin && !self.kwin_unavailable {
                            "trying KWin ScreenShot2"
                        } else {
                            "falling back to ScreenCast"
                        };
                        eprintln!("scene: ext-image-copy-capture unavailable ({reason}), {next}");
                    }
                }
                Err(err) => {
                    eprintln!("scene: ext-image-copy-capture failed ({err}), falling back");
                }
            }
        }

        if allow_wlr && !self.wlr_unavailable {
            match try_wlr(outputs, show_cursor) {
                Ok(frames) if !frames.is_empty() => {
                    self.record_success(
                        StaticCaptureBackend::WlrScreencopy,
                        frames.len(),
                        show_cursor,
                    );
                    return Some((StaticCaptureBackend::WlrScreencopy, frames));
                }
                Ok(_) => {
                    eprintln!("scene: wlr-screencopy returned 0 frames, falling back");
                }
                Err(FastCaptureError::Unavailable(reason)) => {
                    self.wlr_unavailable = true;
                    if !self.wlr_logged_unavailable {
                        self.wlr_logged_unavailable = true;
                        let next = if allow_kwin && !self.kwin_unavailable {
                            "trying KWin ScreenShot2"
                        } else {
                            "falling back to ScreenCast"
                        };
                        eprintln!("scene: wlr-screencopy unavailable ({reason}), {next}");
                    }
                }
                Err(err) => {
                    eprintln!("scene: wlr-screencopy failed ({err}), falling back");
                }
            }
        }

        if allow_kwin && !self.kwin_unavailable {
            match try_kwin(outputs, show_cursor) {
                Ok(frames) if !frames.is_empty() => {
                    self.record_success(
                        StaticCaptureBackend::KwinScreenShot2,
                        frames.len(),
                        show_cursor,
                    );
                    return Some((StaticCaptureBackend::KwinScreenShot2, frames));
                }
                Ok(_) => {
                    eprintln!(
                        "scene: KWin ScreenShot2 returned 0 frames, falling back to ScreenCast"
                    );
                }
                Err(FastCaptureError::Unavailable(reason)) => {
                    self.kwin_unavailable = true;
                    if !self.kwin_logged_unavailable {
                        self.kwin_logged_unavailable = true;
                        eprintln!(
                            "scene: KWin ScreenShot2 unavailable ({reason}), falling back to ScreenCast"
                        );
                    }
                }
                Err(err) => {
                    eprintln!("scene: KWin ScreenShot2 failed ({err}), falling back to ScreenCast");
                }
            }
        }

        None
    }

    fn record_success(
        &mut self,
        backend: StaticCaptureBackend,
        output_count: usize,
        show_cursor: bool,
    ) {
        if self.last_backend != Some(backend) {
            eprintln!(
                "scene: static capture via {} ({output_count} output(s), cursor={show_cursor})",
                backend.label()
            );
            self.last_backend = Some(backend);
        }
    }
}
