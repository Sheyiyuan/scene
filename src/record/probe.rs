//! Hardware H.264 (`h264_nvenc`) encoder probing and PipeWire-Pulse (`pactl`) audio source
//! discovery and graceful fallback resolution.

use std::process::{Command, Stdio};
use std::sync::OnceLock;

use super::{AudioMode, PulseSources, RecordFormat, RecordRegion, ResolvedAudio};

/// Minimum width/height where `h264_nvenc` is reliably supported across NVIDIA GPU generations.
const NVENC_MIN_DIM: u32 = 256;

/// Cached result of probing `h264_nvenc` availability on this machine.
static NVENC_PROBE_CACHE: OnceLock<bool> = OnceLock::new();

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
