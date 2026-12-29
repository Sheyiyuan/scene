//! `RecorderHandle` lifecycle management and background CFR frame-pacing worker loop.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use skypath_core::{Frame, FrameSubscription, PixelFormat, StreamRecvError};

use crate::config::RecordConfig;
use crate::geometry::RectI;

use super::ffmpeg::{FfmpegSegment, crop_frame_into, finalize_segments};
use super::probe::{
    probe_h264_encoder, probe_pulse_sources, resolve_audio_inputs, select_mp4_encoder_for_region,
};
use super::{
    AudioMode, CompletionCallback, FfmpegJobSpec, RecordCompletion, RecordError, RecordFormat,
    RecordOptions, RecordRegion, RecordStatus, ResolvedAudio, resolve_output_path,
};

/// Timeout waiting for the first PipeWire frame when starting a recording.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(2);

/// Monotonic sequence counter for collision-free temporary segment/concat filenames.
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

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
    region: RecordRegion,
    pixel_format: PixelFormat,
    latest_frame: Mutex<Arc<Frame>>,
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
            region,
            pixel_format,
            latest_frame: Mutex::new(Arc::clone(&first.frame)),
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

    /// Capture the latest received video frame cropped to the recording region as straight RGBA8.
    ///
    /// Acquires the latest-frame mutex only long enough to clone an [`Arc<Frame>`] so the
    /// background encoding loop is never stalled by cropping or pixel conversion.
    pub fn snapshot_rgba(&self) -> Option<crate::image_io::RgbaImage> {
        let frame = Arc::clone(
            &self
                .shared
                .latest_frame
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        );
        crop_frame_to_rgba(&frame, self.shared.region, self.shared.pixel_format)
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
                *shared
                    .latest_frame
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Arc::clone(&sf.frame);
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

/// Crop `region` out of `frame` and convert from `pixel_format` to straight RGBA8.
pub(crate) fn crop_frame_to_rgba(
    frame: &Frame,
    region: RecordRegion,
    pixel_format: PixelFormat,
) -> Option<crate::image_io::RgbaImage> {
    let mut buf = Vec::with_capacity(region.frame_byte_len());
    if !crop_frame_into(frame, region, &mut buf) {
        return None;
    }
    match pixel_format {
        PixelFormat::Rgba => {}
        PixelFormat::Rgbx => {
            for px in buf.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        }
        PixelFormat::Bgra => {
            for px in buf.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
        }
        PixelFormat::Bgrx => {
            for px in buf.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
                px[3] = 255;
            }
        }
    }
    crate::image_io::RgbaImage::new(region.width, region.height, buf).ok()
}
