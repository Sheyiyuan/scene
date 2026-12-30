//! Pure-Rust screen recording engine piping `skypath-core` frames directly to `ffmpeg`.
//!
//! Supports MP4 (`h264_nvenc` with automatic `libx264` fallback), high-quality 2-pass GIF
//! (`palettegen` + `paletteuse`), animated WebP (`libwebp_anim`), and WebM (`libvpx-vp9`),
//! with optional PipeWire-Pulse system/microphone audio, CFR frame pacing, and lossless
//! segment-concat pause/resume with zero `unsafe` code.

mod engine;
mod ffmpeg;
mod probe;
#[cfg(test)]
mod tests;

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use skypath_core::PixelFormat;
use thiserror::Error;

use crate::config::RecordConfig;
use crate::geometry::RectI;
use crate::image_io::{local_timestamp_parts, logical_rect_to_physical_bounds};

pub use engine::RecorderHandle;
pub(crate) use engine::crop_frame_to_rgba;
pub use ffmpeg::{
    build_concat_args, build_ffmpeg_args, build_gif_palette_args, crop_frame_into, ffmpeg_pix_fmt,
};
pub use probe::{
    is_nvenc_available, probe_h264_encoder, probe_pulse_sources, resolve_audio_inputs,
    select_mp4_encoder_for_region,
};

/// Callback invoked on the recorder worker thread when recording finishes or fails.
pub type CompletionCallback = Box<dyn FnOnce(Result<RecordCompletion, RecordError>) + Send>;

/// Supported output container/codec formats for screen recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordFormat {
    #[default]
    Mp4,
    Gif,
    Webp,
    Webm,
}

impl RecordFormat {
    /// Parse a format name case-insensitively (`"mp4"`, `"gif"`, `"webp"`, `"webm"`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mp4" => Some(Self::Mp4),
            "gif" => Some(Self::Gif),
            "webp" => Some(Self::Webp),
            "webm" => Some(Self::Webm),
            _ => None,
        }
    }

    /// Canonical lowercase identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mp4 => "mp4",
            Self::Gif => "gif",
            Self::Webp => "webp",
            Self::Webm => "webm",
        }
    }

    /// File extension without a leading dot.
    pub const fn extension(self) -> &'static str {
        self.as_str()
    }

    /// Canonical MIME type for this output format.
    pub const fn mime_type(self) -> &'static str {
        match self {
            Self::Mp4 => "video/mp4",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Webm => "video/webm",
        }
    }

    /// Recommended default frame rate for this format.
    pub const fn default_fps(self) -> u32 {
        match self {
            Self::Mp4 | Self::Webm => 60,
            Self::Gif => 15,
            Self::Webp => 24,
        }
    }

    /// Returns `true` for container formats that carry audio tracks (`Mp4`, `Webm`).
    pub const fn supports_audio(self) -> bool {
        matches!(self, Self::Mp4 | Self::Webm)
    }

    /// Returns `true` when the encoder pixel format (`yuv420p`) requires even width and height.
    pub const fn requires_even_dimensions(self) -> bool {
        matches!(self, Self::Mp4 | Self::Webm)
    }
}

impl FromStr for RecordFormat {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| {
            format!("unsupported record format '{s}' (expected mp4, gif, webp, or webm)")
        })
    }
}

/// Audio capture selection for screen recordings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioMode {
    #[default]
    None,
    System,
    Mic,
    Both,
}

impl AudioMode {
    /// Parse an audio mode string case-insensitively (`"none"`, `"system"`, `"mic"`, `"both"`).
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "none" | "off" => Some(Self::None),
            "system" | "desktop" => Some(Self::System),
            "mic" | "microphone" => Some(Self::Mic),
            "both" | "all" => Some(Self::Both),
            _ => None,
        }
    }

    /// Canonical lowercase identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::System => "system",
            Self::Mic => "mic",
            Self::Both => "both",
        }
    }

    /// Whether desktop/system loopback audio is enabled.
    pub const fn has_system(self) -> bool {
        matches!(self, Self::System | Self::Both)
    }

    /// Whether microphone input audio is enabled.
    pub const fn has_mic(self) -> bool {
        matches!(self, Self::Mic | Self::Both)
    }

    /// Construct an [`AudioMode`] from independent system and microphone toggle flags.
    pub const fn from_flags(system: bool, mic: bool) -> Self {
        match (system, mic) {
            (false, false) => Self::None,
            (true, false) => Self::System,
            (false, true) => Self::Mic,
            (true, true) => Self::Both,
        }
    }
}

impl FromStr for AudioMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| {
            format!("unsupported audio mode '{s}' (expected none, system, mic, or both)")
        })
    }
}

/// User-facing options controlling a recording session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordOptions {
    pub format: RecordFormat,
    pub fps: u32,
    pub audio: AudioMode,
    pub show_cursor: bool,
    pub out_path: Option<PathBuf>,
    pub encoder: Option<String>,
}

impl Default for RecordOptions {
    fn default() -> Self {
        Self {
            format: RecordFormat::Mp4,
            fps: RecordConfig::DEFAULT_FPS,
            audio: AudioMode::None,
            show_cursor: true,
            out_path: None,
            encoder: None,
        }
    }
}

impl RecordOptions {
    /// Build [`RecordOptions`] from [`RecordConfig`], applying format-appropriate defaults.
    pub fn from_config(cfg: &RecordConfig) -> Self {
        let format = cfg
            .format_str()
            .and_then(RecordFormat::parse)
            .unwrap_or_default();
        let fps = cfg
            .clamped_fps()
            .unwrap_or_else(|| format.default_fps())
            .clamp(RecordConfig::MIN_FPS, RecordConfig::MAX_FPS);
        let audio = cfg
            .audio_str()
            .and_then(AudioMode::parse)
            .unwrap_or(AudioMode::None);
        let show_cursor = cfg.show_cursor_or_default();
        let encoder = cfg.encoder_str().map(str::to_owned);
        Self {
            format,
            fps,
            audio,
            show_cursor,
            out_path: None,
            encoder,
        }
    }
}

/// Physical pixel crop rectangle inside a captured display frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl RecordRegion {
    /// Map a logical rectangle relative to `(logical_w, logical_h)` onto physical frame bounds
    /// within `(frame_w, frame_h)`.
    ///
    /// When `align_even` is `true`, `width` and `height` are aligned down to even integers `>= 2`
    /// as required by `yuv420p` video encoders (H.264 / VP9).
    pub fn from_logical_rect(
        frame_w: u32,
        frame_h: u32,
        logical_w: u32,
        logical_h: u32,
        rect: RectI,
        align_even: bool,
    ) -> Option<Self> {
        let (x0, y0, x1, y1) =
            logical_rect_to_physical_bounds(frame_w, frame_h, logical_w, logical_h, rect)?;
        let mut width = x1.saturating_sub(x0);
        let mut height = y1.saturating_sub(y0);

        if align_even {
            width &= !1;
            height &= !1;
            if width < 2 || height < 2 {
                return None;
            }
        } else if width == 0 || height == 0 {
            return None;
        }

        Some(Self {
            x: x0,
            y: y0,
            width,
            height,
        })
    }

    /// Total byte length of a single tightly packed 4-bpp cropped frame.
    pub const fn frame_byte_len(self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4)
    }
}

/// Live snapshot of an active recording session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordStatus {
    pub elapsed: Duration,
    pub paused: bool,
    pub frames_written: u64,
    pub dropped_frames: u64,
    pub format: RecordFormat,
    pub audio: AudioMode,
    pub output_path: PathBuf,
    pub encoder: String,
}

/// Final summary produced after a recording completes and is flushed to disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordCompletion {
    pub path: PathBuf,
    pub duration: Duration,
    pub frames: u64,
    pub size_bytes: u64,
    pub format: RecordFormat,
}

/// Errors produced while starting, running, or finalizing a screen recording.
#[derive(Debug, Error)]
pub enum RecordError {
    #[error("failed to spawn ffmpeg: {0}")]
    FfmpegSpawn(#[source] io::Error),
    #[error("ffmpeg failed: {0}")]
    FfmpegFailed(String),
    #[error("invalid or too-small recording region")]
    InvalidRegion,
    #[error("timed out waiting for first screen frame")]
    FirstFrameTimeout,
    #[error("screen frame stream closed unexpectedly")]
    StreamClosed,
    #[error("recording cancelled")]
    Cancelled,
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Discovered default PipeWire-Pulse audio source names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PulseSources {
    pub system_monitor: Option<String>,
    pub mic_source: Option<String>,
}

/// Resolved audio configuration after matching requested [`AudioMode`] against available devices
/// and container format support.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedAudio {
    pub mode: AudioMode,
    pub system_monitor: Option<String>,
    pub mic_source: Option<String>,
}

/// Complete, pure specification used to construct `ffmpeg` command-line arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegJobSpec {
    pub format: RecordFormat,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub pixel_format: PixelFormat,
    pub encoder: String,
    pub audio: ResolvedAudio,
    pub output_path: PathBuf,
}

// ── Output Path Resolution ───────────────────────────────────────────────────

/// Resolve the destination file path for a recording.
///
/// - If `explicit` is provided, it is returned directly.
/// - Otherwise, if `config_dir` is non-empty, it is used as the target directory (expanding `~/`).
/// - Otherwise, defaults to `${XDG_VIDEOS_DIR:-$HOME/Videos}/Scene` (honoring both the
///   `XDG_VIDEOS_DIR` environment variable and `~/.config/user-dirs.dirs`).
/// - Filenames follow `scene_YYYYMMDD_HHMMSS.<ext>` with `_1`, `_2`, ... collision suffixes.
pub fn resolve_output_path(
    format: RecordFormat,
    explicit: Option<&Path>,
    config_dir: Option<&str>,
) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }

    let dir = resolve_record_dir(config_dir);
    let stamp = record_timestamp_compact();
    unique_record_path_in_dir(&dir, &stamp, format.extension())
}

fn resolve_record_dir(config_dir: Option<&str>) -> PathBuf {
    let home = env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);

    if let Some(raw) = config_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return expand_tilde(raw, home.as_deref());
    }

    if let Some(xdg_videos) = env::var_os("XDG_VIDEOS_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg_videos).join("Scene");
    }

    if let Some(user_dirs_path) = xdg_user_dirs_file(home.as_deref())
        && let Ok(contents) = fs::read_to_string(&user_dirs_path)
        && let Some(videos_dir) = parse_xdg_user_dir(&contents, "XDG_VIDEOS_DIR", home.as_deref())
    {
        return videos_dir.join("Scene");
    }

    if let Some(h) = home {
        h.join("Videos").join("Scene")
    } else {
        PathBuf::from("Videos").join("Scene")
    }
}

fn xdg_user_dirs_file(home: Option<&Path>) -> Option<PathBuf> {
    if let Some(xdg_cfg) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg_cfg).join("user-dirs.dirs"));
    }
    home.map(|h| h.join(".config").join("user-dirs.dirs"))
}

fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf {
    if raw == "~"
        && let Some(h) = home
    {
        return h.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(h) = home
    {
        return h.join(rest);
    }
    PathBuf::from(raw)
}

/// Parse an XDG `user-dirs.dirs` assignment such as `XDG_VIDEOS_DIR="$HOME/Videos"`.
pub fn parse_xdg_user_dir(contents: &str, key: &str, home: Option<&Path>) -> Option<PathBuf> {
    let prefix = format!("{key}=");
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(rest) = line.strip_prefix(&prefix) else {
            continue;
        };
        let mut val = rest.trim();
        if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
            || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
        {
            val = &val[1..val.len() - 1];
        }
        if val.is_empty() {
            continue;
        }
        if let Some(after_home) = val.strip_prefix("$HOME/") {
            return home.map(|h| h.join(after_home));
        }
        if val == "$HOME" {
            return home.map(Path::to_path_buf);
        }
        return Some(expand_tilde(val, home));
    }
    None
}

fn record_timestamp_compact() -> String {
    if let Some((y, mo, d, h, mi, s)) = local_timestamp_parts() {
        format!("{y:04}{mo:02}{d:02}_{h:02}{mi:02}{s:02}")
    } else {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format!("{secs}")
    }
}

fn unique_record_path_in_dir(dir: &Path, stamp: &str, ext: &str) -> PathBuf {
    let base = dir.join(format!("scene_{stamp}.{ext}"));
    if !base.exists() {
        return base;
    }
    for n in 1u32.. {
        let candidate = dir.join(format!("scene_{stamp}_{n}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    base
}
