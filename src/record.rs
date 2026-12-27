//! Pure-Rust screen recording engine piping `skypath-core` frames directly to `ffmpeg`.
//!
//! Supports MP4 (`h264_nvenc` with automatic `libx264` fallback), high-quality 2-pass GIF
//! (`palettegen` + `paletteuse`), animated WebP (`libwebp_anim`), and WebM (`libvpx-vp9`),
//! with optional PipeWire-Pulse system/microphone audio, CFR frame pacing, and lossless
//! segment-concat pause/resume with zero `unsafe` code.

use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::str::FromStr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use skypath_core::{Frame, FrameSubscription, PixelFormat, StreamRecvError};
use thiserror::Error;

use crate::config::RecordConfig;
use crate::geometry::RectI;
use crate::image_io::{local_timestamp_parts, logical_rect_to_physical_bounds};

/// Minimum width/height where `h264_nvenc` is reliably supported across NVIDIA GPU generations.
const NVENC_MIN_DIM: u32 = 256;

/// Timeout waiting for the first PipeWire frame when starting a recording.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(2);

/// Monotonic sequence counter for collision-free temporary segment/concat filenames.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Cached result of probing `h264_nvenc` availability on this machine.
static NVENC_PROBE_CACHE: OnceLock<bool> = OnceLock::new();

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

// ── Hardware Encoder & Audio Device Probing ──────────────────────────────────

/// Probe and select the H.264 encoder to use (`"h264_nvenc"` or `"libx264"`).
///
/// Explicit hints `"libx264"` and `"h264_nvenc"` are honored directly. For `"auto"` or `None`,
/// `h264_nvenc` is probed once with a fast 1-frame encode (cached in a process-wide [`OnceLock`]).
pub fn probe_h264_encoder(hint: Option<&str>) -> String {
    if let Some(raw) = hint.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = raw.to_ascii_lowercase();
        if lower == "libx264" {
            return "libx264".to_owned();
        }
        if lower == "h264_nvenc" {
            return "h264_nvenc".to_owned();
        }
    }

    if is_nvenc_available() {
        "h264_nvenc".to_owned()
    } else {
        "libx264".to_owned()
    }
}

/// Returns `true` if `ffmpeg` can initialize `h264_nvenc` on this host (cached once per process).
pub fn is_nvenc_available() -> bool {
    *NVENC_PROBE_CACHE.get_or_init(|| {
        // Use 256x256 because NVIDIA NVENC enforces minimum frame dimensions (commonly 145x49+ or 256x256).
        Command::new("ffmpeg")
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=256x256:d=0.04",
                "-c:v",
                "h264_nvenc",
                "-f",
                "null",
                "-",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

/// Adjust an MP4 encoder for small capture regions where NVENC hardware rejects frames below its
/// minimum supported dimensions.
pub fn select_mp4_encoder_for_region(probed_encoder: &str, region: RecordRegion) -> String {
    if probed_encoder == "h264_nvenc"
        && (region.width < NVENC_MIN_DIM || region.height < NVENC_MIN_DIM)
    {
        return "libx264".to_owned();
    }
    probed_encoder.to_owned()
}

/// Query PipeWire-Pulse default sink monitor and default microphone source via `pactl`.
pub fn probe_pulse_sources() -> PulseSources {
    let system_monitor = run_pactl_trim(&["get-default-sink"])
        .filter(|s| !s.eq_ignore_ascii_case("@DEFAULT_SINK@"))
        .map(|sink| format!("{sink}.monitor"));

    let mic_source = run_pactl_trim(&["get-default-source"])
        .filter(|s| !s.eq_ignore_ascii_case("@DEFAULT_SOURCE@"));

    PulseSources {
        system_monitor,
        mic_source,
    }
}

fn run_pactl_trim(args: &[&str]) -> Option<String> {
    let output = Command::new("pactl")
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!text.is_empty()).then_some(text)
}

/// Match requested [`AudioMode`] and container [`RecordFormat`] against discovered [`PulseSources`],
/// gracefully degrading to available inputs (or video-only) when a requested device is missing.
pub fn resolve_audio_inputs(
    requested: AudioMode,
    format: RecordFormat,
    sources: &PulseSources,
) -> ResolvedAudio {
    if !format.supports_audio() || requested == AudioMode::None {
        return ResolvedAudio::default();
    }

    let want_system = requested.has_system();
    let want_mic = requested.has_mic();

    let system_monitor = if want_system {
        if sources.system_monitor.is_none() {
            eprintln!("scene: system audio monitor unavailable via pactl; degrading gracefully");
        }
        sources.system_monitor.clone()
    } else {
        None
    };

    let mic_source = if want_mic {
        if sources.mic_source.is_none() {
            eprintln!("scene: microphone source unavailable via pactl; degrading gracefully");
        }
        sources.mic_source.clone()
    } else {
        None
    };

    let mode = AudioMode::from_flags(system_monitor.is_some(), mic_source.is_some());
    ResolvedAudio {
        mode,
        system_monitor,
        mic_source,
    }
}

// ── FFmpeg Command Builders (Pure & Unit-Tested) ─────────────────────────────

/// Map a `skypath-core` [`PixelFormat`] directly to its matching `ffmpeg` rawvideo `-pix_fmt`
/// without any CPU pixel swizzling.
pub const fn ffmpeg_pix_fmt(format: PixelFormat) -> &'static str {
    match format {
        PixelFormat::Bgrx => "bgr0",
        PixelFormat::Bgra => "bgra",
        PixelFormat::Rgba => "rgba",
        PixelFormat::Rgbx => "rgb0",
    }
}

/// Build the `ffmpeg` argument list for recording raw frames (and optional audio) according to `spec`.
///
/// For [`RecordFormat::Gif`], this builds Stage 1 (fast near-lossless intermediate `.mkv` capture);
/// use [`build_gif_palette_args`] on stop to produce the final high-quality 2-pass `.gif`.
pub fn build_ffmpeg_args(spec: &FfmpegJobSpec) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        ffmpeg_pix_fmt(spec.pixel_format).into(),
        "-s".into(),
        format!("{}x{}", spec.width, spec.height),
        "-r".into(),
        spec.fps.to_string(),
        "-i".into(),
        "pipe:0".into(),
    ];

    // Effective audio inputs (silent formats always ignore audio cleanly).
    let (sys_in, mic_in) = if spec.format.supports_audio() {
        (
            spec.audio
                .mode
                .has_system()
                .then_some(spec.audio.system_monitor.as_deref())
                .flatten(),
            spec.audio
                .mode
                .has_mic()
                .then_some(spec.audio.mic_source.as_deref())
                .flatten(),
        )
    } else {
        (None, None)
    };

    let mut has_audio = false;
    match (sys_in, mic_in) {
        (Some(sys), Some(mic)) => {
            has_audio = true;
            args.extend([
                "-thread_queue_size".into(),
                "512".into(),
                "-f".into(),
                "pulse".into(),
                "-i".into(),
                sys.to_owned(),
                "-thread_queue_size".into(),
                "512".into(),
                "-f".into(),
                "pulse".into(),
                "-i".into(),
                mic.to_owned(),
                "-filter_complex".into(),
                "[1:a][2:a]amix=inputs=2:duration=longest:dropout_transition=0[aout]".into(),
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "[aout]".into(),
                "-shortest".into(),
            ]);
        }
        (Some(single), None) | (None, Some(single)) => {
            has_audio = true;
            args.extend([
                "-thread_queue_size".into(),
                "512".into(),
                "-f".into(),
                "pulse".into(),
                "-i".into(),
                single.to_owned(),
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "1:a:0".into(),
                "-shortest".into(),
            ]);
        }
        (None, None) => {}
    }

    match spec.format {
        RecordFormat::Mp4 => {
            if spec.encoder == "h264_nvenc" {
                args.extend([
                    "-c:v".into(),
                    "h264_nvenc".into(),
                    "-preset".into(),
                    "p4".into(),
                    "-cq".into(),
                    "20".into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                ]);
            } else {
                args.extend([
                    "-c:v".into(),
                    "libx264".into(),
                    "-preset".into(),
                    "veryfast".into(),
                    "-crf".into(),
                    "20".into(),
                    "-pix_fmt".into(),
                    "yuv420p".into(),
                ]);
            }
            if has_audio {
                args.extend(["-c:a".into(), "aac".into(), "-b:a".into(), "160k".into()]);
            }
            args.extend(["-movflags".into(), "+faststart".into()]);
        }
        RecordFormat::Webm => {
            args.extend([
                "-c:v".into(),
                "libvpx-vp9".into(),
                "-crf".into(),
                "30".into(),
                "-b:v".into(),
                "0".into(),
                "-deadline".into(),
                "realtime".into(),
                "-cpu-used".into(),
                "6".into(),
                "-pix_fmt".into(),
                "yuv420p".into(),
            ]);
            if has_audio {
                args.extend([
                    "-c:a".into(),
                    "libopus".into(),
                    "-b:a".into(),
                    "128k".into(),
                ]);
            }
        }
        RecordFormat::Webp => {
            args.extend([
                "-c:v".into(),
                "libwebp_anim".into(),
                "-lossless".into(),
                "0".into(),
                "-compression_level".into(),
                "4".into(),
                "-q:v".into(),
                "75".into(),
                "-loop".into(),
                "0".into(),
            ]);
        }
        RecordFormat::Gif => {
            // Stage 1: fast near-lossless intermediate MKV (supports both even & odd dimensions).
            args.extend([
                "-c:v".into(),
                "libx264".into(),
                "-preset".into(),
                "ultrafast".into(),
                "-crf".into(),
                "10".into(),
                "-pix_fmt".into(),
                "yuv444p".into(),
                "-f".into(),
                "matroska".into(),
            ]);
        }
    }

    args.push(spec.output_path.to_string_lossy().into_owned());
    args
}

/// Build the Stage 2 `ffmpeg` argument list converting an intermediate `.mkv` into an optimized
/// 2-pass palette GIF (`palettegen=stats_mode=diff` + `paletteuse=dither=bayer:bayer_scale=3`).
pub fn build_gif_palette_args(stage1_mkv: &Path, output_gif: &Path) -> Vec<String> {
    vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-i".into(),
        stage1_mkv.to_string_lossy().into_owned(),
        "-vf".into(),
        "split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=3"
            .into(),
        output_gif.to_string_lossy().into_owned(),
    ]
}

/// Build the `ffmpeg` concat demuxer argument list used to stitch pause/resume segments losslessly
/// with `-c copy`.
pub fn build_concat_args(
    list_file: &Path,
    output_path: &Path,
    format: RecordFormat,
) -> Vec<String> {
    let mut args = vec![
        "-y".into(),
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-f".into(),
        "concat".into(),
        "-safe".into(),
        "0".into(),
        "-i".into(),
        list_file.to_string_lossy().into_owned(),
        "-c".into(),
        "copy".into(),
    ];
    if format == RecordFormat::Mp4 {
        args.extend(["-movflags".into(), "+faststart".into()]);
    }
    args.push(output_path.to_string_lossy().into_owned());
    args
}

/// Copy the physical crop `region` of `frame` into `dst` (reusing allocation, zero pixel swizzle).
///
/// Returns `false` if `region` exceeds `frame` bounds or the underlying buffer is truncated.
pub fn crop_frame_into(frame: &Frame, region: RecordRegion, dst: &mut Vec<u8>) -> bool {
    let end_x = match region.x.checked_add(region.width) {
        Some(v) if v <= frame.width() => v,
        _ => return false,
    };
    let end_y = match region.y.checked_add(region.height) {
        Some(v) if v <= frame.height() => v,
        _ => return false,
    };
    let _ = end_x;

    let src = frame.pixels();
    let src_stride = frame.stride();
    let row_bytes = region.width as usize * 4;
    let x_byte = region.x as usize * 4;
    let needed_src_end = (end_y as usize).saturating_sub(1) * src_stride + x_byte + row_bytes;
    if src.len() < needed_src_end {
        return false;
    }

    dst.clear();
    let total = region.frame_byte_len();
    if dst.capacity() < total {
        dst.reserve(total - dst.capacity());
    }

    for row in region.y as usize..end_y as usize {
        let start = row * src_stride + x_byte;
        dst.extend_from_slice(&src[start..start + row_bytes]);
    }
    true
}

// ── FFmpeg Process Segment Wrapper ───────────────────────────────────────────

struct FfmpegSegment {
    child: Child,
    stdin: Option<ChildStdin>,
    stderr_thread: Option<JoinHandle<String>>,
    path: PathBuf,
    frames_written: u64,
}

impl FfmpegSegment {
    fn spawn(spec: &FfmpegJobSpec) -> Result<Self, RecordError> {
        let args = build_ffmpeg_args(spec);
        let mut child = Command::new("ffmpeg")
            .args(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(RecordError::FfmpegSpawn)?;

        let stdin = child.stdin.take();
        let stderr_thread = child.stderr.take().map(|mut stderr| {
            thread::Builder::new()
                .name("scene-ffmpeg-stderr".into())
                .spawn(move || {
                    let mut buf = String::new();
                    let _ = stderr.read_to_string(&mut buf);
                    buf
                })
                .ok()
        });

        Ok(Self {
            child,
            stdin,
            stderr_thread: stderr_thread.flatten(),
            path: spec.output_path.clone(),
            frames_written: 0,
        })
    }

    fn write_frame(&mut self, bytes: &[u8]) -> Result<(), RecordError> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(RecordError::FfmpegFailed("ffmpeg stdin closed".into()));
        };
        if let Err(err) = stdin.write_all(bytes) {
            // Collect stderr so callers get the real ffmpeg error rather than only BrokenPipe.
            let _ = self.stdin.take();
            let status = self.child.wait().ok();
            let diag = self
                .stderr_thread
                .take()
                .and_then(|h| h.join().ok())
                .unwrap_or_default();
            let trimmed = diag.trim();
            if !trimmed.is_empty() {
                return Err(RecordError::FfmpegFailed(trimmed.to_owned()));
            }
            if let Some(st) = status {
                return Err(RecordError::FfmpegFailed(format!(
                    "stdin write failed ({err}); exit {st}"
                )));
            }
            return Err(RecordError::Io(err));
        }
        self.frames_written += 1;
        Ok(())
    }

    fn finish(mut self) -> Result<PathBuf, RecordError> {
        drop(self.stdin.take());
        let status = self.child.wait()?;
        let stderr = self
            .stderr_thread
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default();

        if !status.success() {
            let _ = fs::remove_file(&self.path);
            let msg = stderr.trim();
            return Err(RecordError::FfmpegFailed(if msg.is_empty() {
                format!("exit status {status}")
            } else {
                msg.to_owned()
            }));
        }
        Ok(self.path)
    }

    fn abort(mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(h) = self.stderr_thread.take() {
            let _ = h.join();
        }
        let _ = fs::remove_file(&self.path);
    }
}

fn run_ffmpeg_oneshot(args: &[String]) -> Result<(), RecordError> {
    let output = Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(RecordError::FfmpegSpawn)?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let msg = stderr.trim();
        return Err(RecordError::FfmpegFailed(if msg.is_empty() {
            format!("exit status {}", output.status)
        } else {
            msg.to_owned()
        }));
    }
    Ok(())
}

// ── RecorderHandle & CFR Pacing Worker ───────────────────────────────────────

struct RecorderShared {
    stop_requested: AtomicBool,
    cancel_requested: AtomicBool,
    paused: AtomicBool,
    frames_written: AtomicU64,
    dropped_frames: AtomicU64,
    elapsed_ms: AtomicU64,
    format: RecordFormat,
    audio: AudioMode,
    output_path: PathBuf,
    encoder: String,
    wake_mu: Mutex<u64>,
    wake_cv: Condvar,
}

impl RecorderShared {
    fn notify(&self) {
        let mut seq = self.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
        *seq = seq.wrapping_add(1);
        self.wake_cv.notify_all();
    }

    fn wait_timeout(&self, dur: Duration) {
        if dur.is_zero() {
            return;
        }
        let guard = self.wake_mu.lock().unwrap_or_else(|e| e.into_inner());
        let _ = self.wake_cv.wait_timeout(guard, dur);
    }

    fn status(&self) -> RecordStatus {
        RecordStatus {
            elapsed: Duration::from_millis(self.elapsed_ms.load(Ordering::Relaxed)),
            paused: self.paused.load(Ordering::Acquire),
            frames_written: self.frames_written.load(Ordering::Relaxed),
            dropped_frames: self.dropped_frames.load(Ordering::Relaxed),
            format: self.format,
            audio: self.audio,
            output_path: self.output_path.clone(),
            encoder: self.encoder.clone(),
        }
    }
}

/// Active screen recording handle controlling a background CFR pacing & `ffmpeg` encoding worker.
pub struct RecorderHandle {
    shared: Arc<RecorderShared>,
    worker: Option<JoinHandle<Result<RecordCompletion, RecordError>>>,
}

impl RecorderHandle {
    /// Start recording `region_logical` from `subscription` using `options`.
    ///
    /// Waits up to 2 seconds for the first video frame so physical frame dimensions and pixel
    /// format are known before spawning `ffmpeg`. When recording ends (via [`request_stop`],
    /// [`request_cancel`], [`stop`], or stream end), `on_done` is invoked on the worker thread
    /// so UI event loops never block during GIF palette generation or MP4 faststart finalization.
    pub fn start(
        subscription: FrameSubscription,
        region_logical: RectI,
        logical_size: (u32, u32),
        options: RecordOptions,
        on_done: Option<CompletionCallback>,
    ) -> Result<Self, RecordError> {
        let first = match subscription.recv_timeout(FIRST_FRAME_TIMEOUT) {
            Ok(sf) => sf,
            Err(StreamRecvError::Timeout) => return Err(RecordError::FirstFrameTimeout),
            Err(StreamRecvError::Closed) => return Err(RecordError::StreamClosed),
        };

        let frame_w = first.frame.width();
        let frame_h = first.frame.height();
        let pixel_format = first.frame.format();
        let region = RecordRegion::from_logical_rect(
            frame_w,
            frame_h,
            logical_size.0,
            logical_size.1,
            region_logical,
            options.format.requires_even_dimensions(),
        )
        .ok_or(RecordError::InvalidRegion)?;

        let fps = if options.fps == 0 {
            options.format.default_fps()
        } else {
            options.fps
        }
        .clamp(RecordConfig::MIN_FPS, RecordConfig::MAX_FPS);

        let output_path = resolve_output_path(options.format, options.out_path.as_deref(), None);
        if let Some(parent) = output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let resolved_audio = if options.format.supports_audio() && options.audio != AudioMode::None
        {
            let sources = probe_pulse_sources();
            resolve_audio_inputs(options.audio, options.format, &sources)
        } else {
            ResolvedAudio::default()
        };

        let encoder = match options.format {
            RecordFormat::Mp4 => {
                let probed = probe_h264_encoder(options.encoder.as_deref());
                select_mp4_encoder_for_region(&probed, region)
            }
            RecordFormat::Webm => "libvpx-vp9".to_owned(),
            RecordFormat::Webp => "libwebp_anim".to_owned(),
            RecordFormat::Gif => "libx264+palettegen".to_owned(),
        };

        let base_temp_dir = output_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let session_id = format!(
            "{}_{}",
            std::process::id(),
            TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
        );

        let needs_segment_files =
            options.format == RecordFormat::Gif || resolved_audio.mode != AudioMode::None;

        let make_segment_path = |seg_idx: usize| -> PathBuf {
            if !needs_segment_files {
                return output_path.clone();
            }
            let ext = if options.format == RecordFormat::Gif {
                "mkv"
            } else {
                options.format.extension()
            };
            base_temp_dir.join(format!(".scene_rec_{session_id}_seg{seg_idx}.{ext}"))
        };

        let first_spec = FfmpegJobSpec {
            format: options.format,
            width: region.width,
            height: region.height,
            fps,
            pixel_format,
            encoder: encoder.clone(),
            audio: resolved_audio.clone(),
            output_path: make_segment_path(0),
        };
        let initial_segment = FfmpegSegment::spawn(&first_spec)?;

        let shared = Arc::new(RecorderShared {
            stop_requested: AtomicBool::new(false),
            cancel_requested: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            frames_written: AtomicU64::new(0),
            dropped_frames: AtomicU64::new(first.dropped_before),
            elapsed_ms: AtomicU64::new(0),
            format: options.format,
            audio: resolved_audio.mode,
            output_path: output_path.clone(),
            encoder: encoder.clone(),
            wake_mu: Mutex::new(0),
            wake_cv: Condvar::new(),
        });

        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("scene-recorder".into())
            .spawn(move || {
                let res = run_recorder_loop(
                    worker_shared,
                    subscription,
                    first.frame,
                    region,
                    pixel_format,
                    fps,
                    options.format,
                    encoder,
                    resolved_audio,
                    output_path,
                    base_temp_dir,
                    session_id,
                    needs_segment_files,
                    initial_segment,
                );
                if let Some(cb) = on_done {
                    let cb_res = match &res {
                        Ok(done) => Ok(done.clone()),
                        Err(err) => Err(clone_record_error(err)),
                    };
                    cb(cb_res);
                }
                res
            })
            .map_err(RecordError::Io)?;

        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }

    /// Return a lock-free snapshot of the current recording status.
    pub fn status(&self) -> RecordStatus {
        self.shared.status()
    }

    /// Return `true` while recording is paused.
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Acquire)
    }

    /// Pause or resume recording.
    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
        self.shared.notify();
    }

    /// Toggle pause state and return the new `paused` boolean.
    pub fn toggle_pause(&self) -> bool {
        let prev = self.shared.paused.fetch_xor(true, Ordering::AcqRel);
        self.shared.notify();
        !prev
    }

    /// Request a graceful non-blocking stop.
    ///
    /// Finalization (MP4 faststart / GIF palettegen / segment concat) completes on the background
    /// worker thread and delivers its result via the `on_done` callback passed to [`Self::start`].
    pub fn request_stop(&self) {
        self.shared.stop_requested.store(true, Ordering::Release);
        self.shared.notify();
    }

    /// Request a non-blocking cancel, terminating `ffmpeg` and removing temporary/partial files.
    pub fn request_cancel(&self) {
        self.shared.cancel_requested.store(true, Ordering::Release);
        self.shared.notify();
    }

    /// Stop recording and block until the output file is completely finalized on disk.
    pub fn stop(mut self) -> Result<RecordCompletion, RecordError> {
        self.request_stop();
        match self.worker.take() {
            Some(handle) => handle.join().unwrap_or_else(|_| {
                Err(RecordError::FfmpegFailed("recorder thread panicked".into()))
            }),
            None => Err(RecordError::Cancelled),
        }
    }

    /// Cancel recording and block until cleanup is finished.
    pub fn cancel(mut self) {
        self.request_cancel();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RecorderHandle {
    fn drop(&mut self) {
        // If dropped without an explicit stop/cancel request, stop cleanly in the background
        // rather than leaking an infinite recording thread.
        if !self.shared.stop_requested.load(Ordering::Acquire)
            && !self.shared.cancel_requested.load(Ordering::Acquire)
        {
            self.request_stop();
        }
    }
}

fn clone_record_error(err: &RecordError) -> RecordError {
    match err {
        RecordError::FfmpegSpawn(e) => {
            RecordError::FfmpegSpawn(io::Error::new(e.kind(), e.to_string()))
        }
        RecordError::FfmpegFailed(msg) => RecordError::FfmpegFailed(msg.clone()),
        RecordError::InvalidRegion => RecordError::InvalidRegion,
        RecordError::FirstFrameTimeout => RecordError::FirstFrameTimeout,
        RecordError::StreamClosed => RecordError::StreamClosed,
        RecordError::Cancelled => RecordError::Cancelled,
        RecordError::Io(e) => RecordError::Io(io::Error::new(e.kind(), e.to_string())),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_recorder_loop(
    shared: Arc<RecorderShared>,
    subscription: FrameSubscription,
    initial_frame: Arc<Frame>,
    region: RecordRegion,
    pixel_format: PixelFormat,
    fps: u32,
    format: RecordFormat,
    encoder: String,
    resolved_audio: ResolvedAudio,
    output_path: PathBuf,
    base_temp_dir: PathBuf,
    session_id: String,
    needs_segment_files: bool,
    initial_segment: FfmpegSegment,
) -> Result<RecordCompletion, RecordError> {
    let split_on_pause = resolved_audio.mode != AudioMode::None;
    let tick = Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1)));

    let make_segment_path = |seg_idx: usize| -> PathBuf {
        if !needs_segment_files {
            return output_path.clone();
        }
        let ext = if format == RecordFormat::Gif {
            "mkv"
        } else {
            format.extension()
        };
        base_temp_dir.join(format!(".scene_rec_{session_id}_seg{seg_idx}.{ext}"))
    };

    let mut cropped_buf = Vec::with_capacity(region.frame_byte_len());
    if !crop_frame_into(&initial_frame, region, &mut cropped_buf) {
        initial_segment.abort();
        return Err(RecordError::InvalidRegion);
    }

    let mut latest_frame = initial_frame;
    let mut dirty = false;
    let mut current_segment: Option<FfmpegSegment> = Some(initial_segment);
    let mut finished_segments: Vec<PathBuf> = Vec::new();
    let mut next_seg_idx: usize = 1;

    let mut accumulated_elapsed = Duration::ZERO;
    let mut run_started_at = Instant::now();
    let mut next_tick = run_started_at;
    let mut was_paused = false;

    let cleanup_all = |current: Option<FfmpegSegment>, finished: &[PathBuf]| {
        if let Some(seg) = current {
            seg.abort();
        }
        for path in finished {
            let _ = fs::remove_file(path);
        }
        if !needs_segment_files {
            let _ = fs::remove_file(&output_path);
        }
    };

    // Helper closure to drain queued PipeWire frames without blocking, keeping the newest valid frame.
    let drain_latest = |latest: &mut Arc<Frame>, dirty_flag: &mut bool| -> u64 {
        let mut extra_drops = 0u64;
        let mut received_any = false;
        while let Some(sf) = subscription.try_recv() {
            extra_drops = extra_drops.saturating_add(sf.dropped_before);
            if received_any {
                extra_drops = extra_drops.saturating_add(1);
            }
            if sf.frame.format() == pixel_format
                && region.x + region.width <= sf.frame.width()
                && region.y + region.height <= sf.frame.height()
            {
                *latest = sf.frame;
                *dirty_flag = true;
            }
            received_any = true;
        }
        extra_drops
    };

    loop {
        if shared.cancel_requested.load(Ordering::Acquire) {
            cleanup_all(current_segment.take(), &finished_segments);
            return Err(RecordError::Cancelled);
        }

        if shared.stop_requested.load(Ordering::Acquire) {
            break;
        }

        let paused = shared.paused.load(Ordering::Acquire);
        if paused {
            if !was_paused {
                accumulated_elapsed = accumulated_elapsed.saturating_add(run_started_at.elapsed());
                shared
                    .elapsed_ms
                    .store(accumulated_elapsed.as_millis() as u64, Ordering::Relaxed);
                was_paused = true;

                // When live PulseAudio is active, close the current segment cleanly so no audio
                // drifts during pause; resume will open a fresh segment and concat losslessly.
                if split_on_pause && let Some(seg) = current_segment.take() {
                    if seg.frames_written > 0 {
                        match seg.finish() {
                            Ok(path) => finished_segments.push(path),
                            Err(err) => {
                                cleanup_all(None, &finished_segments);
                                return Err(err);
                            }
                        }
                    } else {
                        seg.abort();
                    }
                }
            }

            let dropped = drain_latest(&mut latest_frame, &mut dirty);
            if dropped > 0 {
                shared.dropped_frames.fetch_add(dropped, Ordering::Relaxed);
            }
            if subscription.is_closed() {
                break;
            }
            shared.wait_timeout(Duration::from_millis(25));
            continue;
        }

        if was_paused {
            was_paused = false;
            run_started_at = Instant::now();
            next_tick = run_started_at;

            if current_segment.is_none() {
                let spec = FfmpegJobSpec {
                    format,
                    width: region.width,
                    height: region.height,
                    fps,
                    pixel_format,
                    encoder: encoder.clone(),
                    audio: resolved_audio.clone(),
                    output_path: make_segment_path(next_seg_idx),
                };
                next_seg_idx += 1;
                match FfmpegSegment::spawn(&spec) {
                    Ok(seg) => current_segment = Some(seg),
                    Err(err) => {
                        cleanup_all(None, &finished_segments);
                        return Err(err);
                    }
                }
            }
        }

        let now = Instant::now();
        if now < next_tick {
            shared.wait_timeout(next_tick.saturating_duration_since(now));
            continue;
        }

        let dropped = drain_latest(&mut latest_frame, &mut dirty);
        if dropped > 0 {
            shared.dropped_frames.fetch_add(dropped, Ordering::Relaxed);
        }

        if dirty {
            let _ = crop_frame_into(&latest_frame, region, &mut cropped_buf);
            dirty = false;
        }

        if let Some(seg) = current_segment.as_mut() {
            if let Err(err) = seg.write_frame(&cropped_buf) {
                cleanup_all(current_segment.take(), &finished_segments);
                return Err(err);
            }
            shared.frames_written.fetch_add(1, Ordering::Relaxed);
        }

        let total_elapsed = accumulated_elapsed.saturating_add(run_started_at.elapsed());
        shared
            .elapsed_ms
            .store(total_elapsed.as_millis() as u64, Ordering::Relaxed);

        next_tick += tick;
        let after = Instant::now();
        if after > next_tick + tick.saturating_mul(4) {
            next_tick = after + tick;
        }

        if subscription.is_closed() {
            break;
        }
    }

    if shared.cancel_requested.load(Ordering::Acquire) {
        cleanup_all(current_segment.take(), &finished_segments);
        return Err(RecordError::Cancelled);
    }

    if !was_paused {
        accumulated_elapsed = accumulated_elapsed.saturating_add(run_started_at.elapsed());
        shared
            .elapsed_ms
            .store(accumulated_elapsed.as_millis() as u64, Ordering::Relaxed);
    }

    if let Some(seg) = current_segment.take() {
        if seg.frames_written > 0 || finished_segments.is_empty() {
            match seg.finish() {
                Ok(path) => finished_segments.push(path),
                Err(err) => {
                    cleanup_all(None, &finished_segments);
                    return Err(err);
                }
            }
        } else {
            seg.abort();
        }
    }

    if finished_segments.is_empty() {
        return Err(RecordError::FfmpegFailed(
            "no video frames were recorded".into(),
        ));
    }

    finalize_segments(
        format,
        &finished_segments,
        &output_path,
        &base_temp_dir,
        &session_id,
    )?;

    let size_bytes = fs::metadata(&output_path)?.len();
    let frames = shared.frames_written.load(Ordering::Relaxed);
    let duration = Duration::from_millis(shared.elapsed_ms.load(Ordering::Relaxed));

    Ok(RecordCompletion {
        path: output_path,
        duration,
        frames,
        size_bytes,
        format,
    })
}

fn finalize_segments(
    format: RecordFormat,
    segments: &[PathBuf],
    output_path: &Path,
    temp_dir: &Path,
    session_id: &str,
) -> Result<(), RecordError> {
    if format == RecordFormat::Gif {
        let stage1 = &segments[0];
        let args = build_gif_palette_args(stage1, output_path);
        let res = run_ffmpeg_oneshot(&args);
        for seg in segments {
            let _ = fs::remove_file(seg);
        }
        return res;
    }

    if segments.len() == 1 {
        let only = &segments[0];
        if only != output_path
            && let Err(rename_err) = fs::rename(only, output_path)
        {
            // Fall back to copy + remove across filesystems.
            fs::copy(only, output_path).map_err(|_| RecordError::Io(rename_err))?;
            let _ = fs::remove_file(only);
        }
        return Ok(());
    }

    // Multiple pause/resume segments: stitch losslessly via ffmpeg concat demuxer.
    let list_path = temp_dir.join(format!(".scene_rec_{session_id}_concat.txt"));
    let mut list_content = String::new();
    for seg in segments {
        let abs = if seg.is_absolute() {
            seg.clone()
        } else {
            env::current_dir()
                .map(|cwd| cwd.join(seg))
                .unwrap_or_else(|_| seg.clone())
        };
        let escaped = abs.to_string_lossy().replace('\'', "'\\''");
        list_content.push_str(&format!("file '{escaped}'\n"));
    }
    fs::write(&list_path, list_content)?;

    let concat_args = build_concat_args(&list_path, output_path, format);
    let res = run_ffmpeg_oneshot(&concat_args);
    let _ = fs::remove_file(&list_path);
    for seg in segments {
        let _ = fs::remove_file(seg);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_format_and_audio_mode_parsing_and_properties() {
        assert_eq!(RecordFormat::parse("MP4"), Some(RecordFormat::Mp4));
        assert_eq!(RecordFormat::parse(" gif "), Some(RecordFormat::Gif));
        assert_eq!(RecordFormat::parse("WebP"), Some(RecordFormat::Webp));
        assert_eq!(RecordFormat::parse("webm"), Some(RecordFormat::Webm));
        assert_eq!(RecordFormat::parse("avi"), None);
        assert!("avi".parse::<RecordFormat>().is_err());

        assert_eq!(RecordFormat::Mp4.default_fps(), 60);
        assert_eq!(RecordFormat::Webm.default_fps(), 60);
        assert_eq!(RecordFormat::Gif.default_fps(), 15);
        assert_eq!(RecordFormat::Webp.default_fps(), 24);
        assert_eq!(RecordFormat::Mp4.mime_type(), "video/mp4");
        assert_eq!(RecordFormat::Gif.mime_type(), "image/gif");
        assert_eq!(RecordFormat::Webp.mime_type(), "image/webp");
        assert_eq!(RecordFormat::Webm.mime_type(), "video/webm");
        assert!(RecordFormat::Mp4.supports_audio());
        assert!(RecordFormat::Webm.supports_audio());
        assert!(!RecordFormat::Gif.supports_audio());
        assert!(!RecordFormat::Webp.supports_audio());

        assert_eq!(AudioMode::parse("none"), Some(AudioMode::None));
        assert_eq!(AudioMode::parse("SYSTEM"), Some(AudioMode::System));
        assert_eq!(AudioMode::parse("mic"), Some(AudioMode::Mic));
        assert_eq!(AudioMode::parse("both"), Some(AudioMode::Both));
        assert_eq!(AudioMode::from_flags(false, false), AudioMode::None);
        assert_eq!(AudioMode::from_flags(true, false), AudioMode::System);
        assert_eq!(AudioMode::from_flags(false, true), AudioMode::Mic);
        assert_eq!(AudioMode::from_flags(true, true), AudioMode::Both);
        assert!(AudioMode::Both.has_system());
        assert!(AudioMode::Both.has_mic());
        assert!(AudioMode::System.has_system());
        assert!(!AudioMode::System.has_mic());
        assert!(!AudioMode::Mic.has_system());
        assert!(AudioMode::Mic.has_mic());
    }

    #[test]
    fn record_region_from_logical_rect_handles_even_alignment_hidpi_and_edge_cases() {
        // 1:1 scale with odd dimensions -> aligned down to even when align_even == true.
        let r_even = RecordRegion::from_logical_rect(
            1920,
            1080,
            1920,
            1080,
            RectI::new(10, 20, 101, 51),
            true,
        )
        .unwrap();
        assert_eq!(
            r_even,
            RecordRegion {
                x: 10,
                y: 20,
                width: 100,
                height: 50,
            }
        );

        // Unaligned preserves odd dimensions (e.g., GIF / WebP).
        let r_odd = RecordRegion::from_logical_rect(
            1920,
            1080,
            1920,
            1080,
            RectI::new(10, 20, 101, 51),
            false,
        )
        .unwrap();
        assert_eq!(
            r_odd,
            RecordRegion {
                x: 10,
                y: 20,
                width: 101,
                height: 51,
            }
        );

        // 1.5x fractional HiDPI: logical 2560x1440 -> physical 3840x2160.
        let r_hidpi = RecordRegion::from_logical_rect(
            3840,
            2160,
            2560,
            1440,
            RectI::new(100, 100, 201, 101),
            true,
        )
        .unwrap();
        assert_eq!(r_hidpi.x, 150);
        assert_eq!(r_hidpi.y, 150);
        assert_eq!(r_hidpi.width % 2, 0);
        assert_eq!(r_hidpi.height % 2, 0);
        assert!(r_hidpi.width >= 300);
        assert!(r_hidpi.height >= 150);

        // Selection partially out of bounds clamps cleanly.
        let r_clamped = RecordRegion::from_logical_rect(
            1920,
            1080,
            1920,
            1080,
            RectI::new(-50, 1000, 200, 200),
            true,
        )
        .unwrap();
        assert_eq!(
            r_clamped,
            RecordRegion {
                x: 0,
                y: 1000,
                width: 150,
                height: 80,
            }
        );

        // 1px wide selection cannot satisfy align_even >= 2.
        assert_eq!(
            RecordRegion::from_logical_rect(
                1920,
                1080,
                1920,
                1080,
                RectI::new(10, 10, 1, 50),
                true
            ),
            None
        );
        // Empty or completely out-of-bounds returns None.
        assert_eq!(
            RecordRegion::from_logical_rect(1920, 1080, 1920, 1080, RectI::new(0, 0, 0, 50), false),
            None
        );
        assert_eq!(
            RecordRegion::from_logical_rect(
                1920,
                1080,
                1920,
                1080,
                RectI::new(2000, 0, 100, 100),
                true
            ),
            None
        );
    }

    #[test]
    fn build_ffmpeg_args_covers_all_formats_and_audio_modes() {
        let sources = PulseSources {
            system_monitor: Some("alsa_out.monitor".into()),
            mic_source: Some("alsa_in.mic".into()),
        };

        // 1. MP4 with h264_nvenc + AudioMode::None
        let mp4_nvenc = build_ffmpeg_args(&FfmpegJobSpec {
            format: RecordFormat::Mp4,
            width: 1280,
            height: 720,
            fps: 60,
            pixel_format: PixelFormat::Bgrx,
            encoder: "h264_nvenc".into(),
            audio: resolve_audio_inputs(AudioMode::None, RecordFormat::Mp4, &sources),
            output_path: PathBuf::from("/tmp/out.mp4"),
        });
        assert!(mp4_nvenc.windows(2).any(|w| w == ["-pix_fmt", "bgr0"]));
        assert!(mp4_nvenc.windows(2).any(|w| w == ["-c:v", "h264_nvenc"]));
        assert!(mp4_nvenc.windows(2).any(|w| w == ["-preset", "p4"]));
        assert!(mp4_nvenc.windows(2).any(|w| w == ["-cq", "20"]));
        assert!(
            mp4_nvenc
                .windows(2)
                .any(|w| w == ["-movflags", "+faststart"])
        );
        assert!(!mp4_nvenc.iter().any(|a| a == "pulse"));

        // 2. MP4 with libx264 + AudioMode::Both
        let mp4_both = build_ffmpeg_args(&FfmpegJobSpec {
            format: RecordFormat::Mp4,
            width: 640,
            height: 480,
            fps: 30,
            pixel_format: PixelFormat::Rgba,
            encoder: "libx264".into(),
            audio: resolve_audio_inputs(AudioMode::Both, RecordFormat::Mp4, &sources),
            output_path: PathBuf::from("/tmp/both.mp4"),
        });
        assert!(mp4_both.windows(2).any(|w| w == ["-pix_fmt", "rgba"]));
        assert!(mp4_both.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(mp4_both.windows(2).any(|w| w == ["-preset", "veryfast"]));
        assert!(mp4_both.windows(2).any(|w| w == ["-c:a", "aac"]));
        assert!(mp4_both.iter().any(|a| a == "alsa_out.monitor"));
        assert!(mp4_both.iter().any(|a| a == "alsa_in.mic"));
        assert!(
            mp4_both
                .iter()
                .any(|a| a.contains("amix=inputs=2:duration=longest:dropout_transition=0"))
        );

        // 3. WebM with AudioMode::System
        let webm_sys = build_ffmpeg_args(&FfmpegJobSpec {
            format: RecordFormat::Webm,
            width: 800,
            height: 600,
            fps: 60,
            pixel_format: PixelFormat::Bgra,
            encoder: "libvpx-vp9".into(),
            audio: resolve_audio_inputs(AudioMode::System, RecordFormat::Webm, &sources),
            output_path: PathBuf::from("/tmp/out.webm"),
        });
        assert!(webm_sys.windows(2).any(|w| w == ["-pix_fmt", "bgra"]));
        assert!(webm_sys.windows(2).any(|w| w == ["-c:v", "libvpx-vp9"]));
        assert!(webm_sys.windows(2).any(|w| w == ["-c:a", "libopus"]));
        assert!(webm_sys.iter().any(|a| a == "alsa_out.monitor"));
        assert!(!webm_sys.iter().any(|a| a == "alsa_in.mic"));

        // 4. WebM with AudioMode::Mic
        let webm_mic = build_ffmpeg_args(&FfmpegJobSpec {
            format: RecordFormat::Webm,
            width: 800,
            height: 600,
            fps: 30,
            pixel_format: PixelFormat::Rgbx,
            encoder: "libvpx-vp9".into(),
            audio: resolve_audio_inputs(AudioMode::Mic, RecordFormat::Webm, &sources),
            output_path: PathBuf::from("/tmp/mic.webm"),
        });
        assert!(webm_mic.windows(2).any(|w| w == ["-pix_fmt", "rgb0"]));
        assert!(webm_mic.iter().any(|a| a == "alsa_in.mic"));
        assert!(!webm_mic.iter().any(|a| a == "alsa_out.monitor"));

        // 5. WebP ignores audio even if requested
        let webp_args = build_ffmpeg_args(&FfmpegJobSpec {
            format: RecordFormat::Webp,
            width: 320,
            height: 240,
            fps: 24,
            pixel_format: PixelFormat::Bgrx,
            encoder: "libwebp_anim".into(),
            audio: resolve_audio_inputs(AudioMode::Both, RecordFormat::Webp, &sources),
            output_path: PathBuf::from("/tmp/out.webp"),
        });
        assert!(webp_args.windows(2).any(|w| w == ["-c:v", "libwebp_anim"]));
        assert!(!webp_args.iter().any(|a| a == "pulse"));

        // 6. GIF Stage 1 + Stage 2
        let gif_s1 = build_ffmpeg_args(&FfmpegJobSpec {
            format: RecordFormat::Gif,
            width: 320,
            height: 240,
            fps: 15,
            pixel_format: PixelFormat::Bgrx,
            encoder: "libx264+palettegen".into(),
            audio: resolve_audio_inputs(AudioMode::Both, RecordFormat::Gif, &sources),
            output_path: PathBuf::from("/tmp/stage1.mkv"),
        });
        assert!(gif_s1.windows(2).any(|w| w == ["-c:v", "libx264"]));
        assert!(gif_s1.windows(2).any(|w| w == ["-f", "matroska"]));
        assert!(!gif_s1.iter().any(|a| a == "pulse"));

        let gif_s2 =
            build_gif_palette_args(Path::new("/tmp/stage1.mkv"), Path::new("/tmp/out.gif"));
        assert!(
            gif_s2
                .iter()
                .any(|a| a.contains("palettegen=stats_mode=diff")
                    && a.contains("paletteuse=dither=bayer:bayer_scale=3"))
        );
    }

    #[test]
    fn audio_resolution_degrades_gracefully_when_sources_missing() {
        let only_sys = PulseSources {
            system_monitor: Some("sink.monitor".into()),
            mic_source: None,
        };
        let resolved = resolve_audio_inputs(AudioMode::Both, RecordFormat::Mp4, &only_sys);
        assert_eq!(resolved.mode, AudioMode::System);
        assert_eq!(resolved.system_monitor.as_deref(), Some("sink.monitor"));
        assert_eq!(resolved.mic_source, None);

        let none = PulseSources::default();
        let degraded = resolve_audio_inputs(AudioMode::Mic, RecordFormat::Webm, &none);
        assert_eq!(degraded.mode, AudioMode::None);
    }

    #[test]
    fn parse_xdg_user_dir_and_output_path_resolution() {
        let sample = r#"
            # Comment line
            XDG_DESKTOP_DIR="$HOME/Desktop"
            XDG_VIDEOS_DIR="$HOME/My Videos"
        "#;
        let home = Path::new("/home/tester");
        assert_eq!(
            parse_xdg_user_dir(sample, "XDG_VIDEOS_DIR", Some(home)),
            Some(PathBuf::from("/home/tester/My Videos"))
        );

        let explicit = PathBuf::from("/tmp/custom_video.mp4");
        assert_eq!(
            resolve_output_path(RecordFormat::Mp4, Some(&explicit), None),
            explicit
        );

        let tmp_dir = env::temp_dir().join(format!("scene-record-path-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();
        let p0 = unique_record_path_in_dir(&tmp_dir, "20261227_120000", "mp4");
        assert_eq!(p0, tmp_dir.join("scene_20261227_120000.mp4"));
        fs::write(&p0, b"stub").unwrap();
        let p1 = unique_record_path_in_dir(&tmp_dir, "20261227_120000", "mp4");
        assert_eq!(p1, tmp_dir.join("scene_20261227_120000_1.mp4"));
        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn select_mp4_encoder_falls_back_from_nvenc_for_small_regions() {
        let tiny = RecordRegion {
            x: 0,
            y: 0,
            width: 120,
            height: 120,
        };
        assert_eq!(select_mp4_encoder_for_region("h264_nvenc", tiny), "libx264");

        let large = RecordRegion {
            x: 0,
            y: 0,
            width: 640,
            height: 480,
        };
        assert_eq!(
            select_mp4_encoder_for_region("h264_nvenc", large),
            "h264_nvenc"
        );
        assert_eq!(probe_h264_encoder(Some("libx264")), "libx264");
        assert_eq!(probe_h264_encoder(Some("h264_nvenc")), "h264_nvenc");
    }

    #[test]
    fn synthetic_end_to_end_mp4_and_gif_encoding_with_real_ffmpeg() {
        let tmp_dir = env::temp_dir().join(format!("scene-record-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp_dir);
        fs::create_dir_all(&tmp_dir).unwrap();

        let width = 64u32;
        let height = 48u32;
        let region = RecordRegion {
            x: 8,
            y: 4,
            width: 48,
            height: 40,
        };
        let mut cropped = Vec::with_capacity(region.frame_byte_len());

        // 1. Real MP4 encode via libx264 piping 10 synthetic Bgrx frames.
        let mp4_path = tmp_dir.join("synthetic.mp4");
        let mp4_spec = FfmpegJobSpec {
            format: RecordFormat::Mp4,
            width: region.width,
            height: region.height,
            fps: 15,
            pixel_format: PixelFormat::Bgrx,
            encoder: "libx264".into(),
            audio: ResolvedAudio::default(),
            output_path: mp4_path.clone(),
        };
        let mut mp4_seg = FfmpegSegment::spawn(&mp4_spec).expect("spawn ffmpeg for MP4");
        for i in 0..10u8 {
            let mut raw = vec![0u8; (width * height * 4) as usize];
            for px in raw.as_chunks_mut::<4>().0 {
                px[0] = i.wrapping_mul(25); // B
                px[1] = 120; // G
                px[2] = 255u8.saturating_sub(i.wrapping_mul(20)); // R
                px[3] = 255; // X
            }
            let frame =
                Frame::copy(width, height, PixelFormat::Bgrx, (width * 4) as i32, &raw).unwrap();
            assert!(crop_frame_into(&frame, region, &mut cropped));
            mp4_seg.write_frame(&cropped).expect("write MP4 frame");
        }
        let produced_mp4 = mp4_seg.finish().expect("finish MP4");
        assert_eq!(produced_mp4, mp4_path);
        assert!(fs::metadata(&mp4_path).unwrap().len() > 0);

        // 2. Real 2-stage GIF encode (Stage 1 MKV -> Stage 2 palettegen/paletteuse GIF).
        let stage1_path = tmp_dir.join("synthetic_stage1.mkv");
        let gif_path = tmp_dir.join("synthetic.gif");
        let gif_spec = FfmpegJobSpec {
            format: RecordFormat::Gif,
            width: region.width,
            height: region.height,
            fps: 15,
            pixel_format: PixelFormat::Bgrx,
            encoder: "libx264+palettegen".into(),
            audio: ResolvedAudio::default(),
            output_path: stage1_path.clone(),
        };
        let mut gif_seg = FfmpegSegment::spawn(&gif_spec).expect("spawn ffmpeg for GIF stage 1");
        for i in 0..10u8 {
            let mut raw = vec![0u8; (width * height * 4) as usize];
            for px in raw.as_chunks_mut::<4>().0 {
                px[0] = 40;
                px[1] = i.wrapping_mul(25);
                px[2] = 200;
                px[3] = 255;
            }
            let frame =
                Frame::copy(width, height, PixelFormat::Bgrx, (width * 4) as i32, &raw).unwrap();
            assert!(crop_frame_into(&frame, region, &mut cropped));
            gif_seg.write_frame(&cropped).expect("write GIF frame");
        }
        let finished_stage1 = gif_seg.finish().expect("finish GIF stage 1");
        finalize_segments(
            RecordFormat::Gif,
            &[finished_stage1],
            &gif_path,
            &tmp_dir,
            "e2e",
        )
        .expect("finalize 2-pass GIF");

        assert!(!stage1_path.exists(), "temp stage1 mkv must be cleaned up");
        let gif_bytes = fs::read(&gif_path).unwrap();
        assert!(!gif_bytes.is_empty());
        assert!(
            gif_bytes.starts_with(b"GIF89a") || gif_bytes.starts_with(b"GIF87a"),
            "output must be a valid GIF file"
        );

        // 3. Multi-segment MP4 concat (simulating pause/resume with active audio).
        let seg0_path = tmp_dir.join("seg0.mp4");
        let seg1_path = tmp_dir.join("seg1.mp4");
        let merged_path = tmp_dir.join("merged.mp4");
        for (idx, seg_path) in [&seg0_path, &seg1_path].into_iter().enumerate() {
            let spec = FfmpegJobSpec {
                format: RecordFormat::Mp4,
                width: region.width,
                height: region.height,
                fps: 15,
                pixel_format: PixelFormat::Bgrx,
                encoder: "libx264".into(),
                audio: ResolvedAudio::default(),
                output_path: seg_path.clone(),
            };
            let mut seg = FfmpegSegment::spawn(&spec).expect("spawn ffmpeg segment");
            let mut raw = vec![0u8; (width * height * 4) as usize];
            for px in raw.as_chunks_mut::<4>().0 {
                px[0] = if idx == 0 { 220 } else { 30 };
                px[1] = 100;
                px[2] = if idx == 0 { 30 } else { 220 };
                px[3] = 255;
            }
            let frame =
                Frame::copy(width, height, PixelFormat::Bgrx, (width * 4) as i32, &raw).unwrap();
            assert!(crop_frame_into(&frame, region, &mut cropped));
            for _ in 0..4 {
                seg.write_frame(&cropped).expect("write segment frame");
            }
            seg.finish().expect("finish segment");
        }
        finalize_segments(
            RecordFormat::Mp4,
            &[seg0_path.clone(), seg1_path.clone()],
            &merged_path,
            &tmp_dir,
            "concat",
        )
        .expect("concat pause/resume MP4 segments");
        assert!(!seg0_path.exists());
        assert!(!seg1_path.exists());
        assert!(fs::metadata(&merged_path).unwrap().len() > 0);

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
