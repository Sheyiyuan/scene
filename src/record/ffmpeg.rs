//! FFmpeg command-line builders (MP4, 2-pass GIF, animated WebP, WebM), frame cropping,
//! process segment piping, and lossless concat segment finalization.

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::thread::{self, JoinHandle};

use skypath_core::{Frame, PixelFormat};

use super::{FfmpegJobSpec, RecordError, RecordFormat, RecordRegion};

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

pub(super) struct FfmpegSegment {
    child: Child,
    stdin: Option<ChildStdin>,
    stderr_thread: Option<JoinHandle<String>>,
    path: PathBuf,
    pub(super) frames_written: u64,
}

impl FfmpegSegment {
    pub(super) fn spawn(spec: &FfmpegJobSpec) -> Result<Self, RecordError> {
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

    pub(super) fn write_frame(&mut self, bytes: &[u8]) -> Result<(), RecordError> {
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

    pub(super) fn finish(mut self) -> Result<PathBuf, RecordError> {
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

    pub(super) fn abort(mut self) {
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

pub(super) fn finalize_segments(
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
