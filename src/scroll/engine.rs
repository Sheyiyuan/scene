//! Background PipeWire frame ingestion engine for vertical scroll capture.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use skypath_core::{Frame, FrameSubscription};

use crate::geometry::RectI;
use crate::image_io::RgbaImage;
use crate::record::{RecordRegion, crop_frame_to_rgba};

use super::stitcher::{ScrollFrameStatus, ScrollStitcher};

/// Target frame ingestion cadence (~20 fps).
const SAMPLE_INTERVAL: Duration = Duration::from_millis(50);

/// Minimum interval between real-time HUD preview thumbnail regenerations.
const PREVIEW_MIN_INTERVAL: Duration = Duration::from_millis(120);

/// Default HUD preview thumbnail width in physical pixels.
const PREVIEW_TARGET_W: u32 = 200;

/// Default HUD preview thumbnail max height in physical pixels.
const PREVIEW_MAX_H: u32 = 420;

/// High-level user guidance hint for the scroll capture HUD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollHint {
    /// Initialized and waiting for downward scrolling.
    Ready,
    /// Actively stitching downward scroll movement.
    Scrolling,
    /// Scroll speed exceeded overlap range; user should scroll more slowly or back up slightly.
    TooFast,
    /// Upward scroll detected; user should scroll downward.
    ScrolledUp,
    /// Maximum height or memory cap reached.
    MaxHeightReached,
}

/// Live snapshot of an active scroll capture session.
#[derive(Debug, Clone)]
pub struct ScrollStatus {
    pub width: u32,
    pub height: u32,
    pub frames_stitched: u32,
    pub hint: ScrollHint,
    pub lost_sync_active: bool,
    pub preview: Option<RgbaImage>,
}

struct ScrollShared {
    stop_requested: AtomicBool,
    cancel_requested: AtomicBool,
    status: Mutex<ScrollStatus>,
    wake_mu: Mutex<u64>,
    wake_cv: Condvar,
}

impl ScrollShared {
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

    fn status(&self) -> ScrollStatus {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

/// Active scroll capture handle controlling the background `"scene-scroll"` ingestion thread.
pub struct ScrollHandle {
    shared: Arc<ScrollShared>,
    worker: Option<JoinHandle<Result<Option<RgbaImage>, String>>>,
}

impl ScrollHandle {
    /// Start background vertical scroll capture cropping PipeWire frames to `crop_phys`.
    ///
    /// If `initial_frame` is supplied (for example, the overlay's already-captured crop for the
    /// selection) and matches `crop_phys`, it is ingested immediately so [`Self::status`] starts
    /// with valid dimensions and an initial preview thumbnail.
    pub fn start(
        subscription: FrameSubscription,
        crop_phys: RectI,
        initial_frame: Option<RgbaImage>,
    ) -> Result<Self, String> {
        if crop_phys.x < 0 || crop_phys.y < 0 || crop_phys.is_empty() {
            return Err("invalid scroll capture region".into());
        }
        let region = RecordRegion {
            x: crop_phys.x as u32,
            y: crop_phys.y as u32,
            width: crop_phys.w,
            height: crop_phys.h,
        };

        let mut stitcher = ScrollStitcher::new();
        let mut initial_preview = None;
        if let Some(frame) = initial_frame
            && frame.width == region.width
            && frame.height == region.height
        {
            stitcher.push_frame(frame);
            initial_preview = stitcher.render_tail_preview(PREVIEW_TARGET_W, PREVIEW_MAX_H);
        }

        let (init_w, init_h) = stitcher.dimensions();
        let initial_status = ScrollStatus {
            width: init_w,
            height: init_h,
            frames_stitched: stitcher.frames_stitched(),
            hint: ScrollHint::Ready,
            lost_sync_active: false,
            preview: initial_preview,
        };

        let shared = Arc::new(ScrollShared {
            stop_requested: AtomicBool::new(false),
            cancel_requested: AtomicBool::new(false),
            status: Mutex::new(initial_status),
            wake_mu: Mutex::new(0),
            wake_cv: Condvar::new(),
        });

        let worker_shared = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("scene-scroll".into())
            .spawn(move || run_scroll_loop(worker_shared, subscription, region, stitcher))
            .map_err(|err| format!("failed to spawn scroll capture thread: {err}"))?;

        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }

    /// Return a cloned snapshot of the current scroll capture status and preview thumbnail.
    pub fn status(&self) -> ScrollStatus {
        self.shared.status()
    }

    /// Signal the background thread to stop, join it, and assemble the final stitched RGBA8 image.
    pub fn finish(mut self) -> Result<RgbaImage, String> {
        self.shared.stop_requested.store(true, Ordering::Release);
        self.shared.notify();
        match self.worker.take() {
            Some(handle) => match handle.join() {
                Ok(Ok(Some(img))) => Ok(img),
                Ok(Ok(None)) => Err("no frames captured for scroll screenshot".into()),
                Ok(Err(err)) => Err(err),
                Err(_) => Err("scroll capture thread panicked".into()),
            },
            None => Err("scroll capture already finalized".into()),
        }
    }

    /// Signal cancellation, join the background thread, and discard all stitched buffers.
    pub fn cancel(mut self) {
        self.shared.cancel_requested.store(true, Ordering::Release);
        self.shared.notify();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ScrollHandle {
    fn drop(&mut self) {
        if let Some(handle) = self.worker.take() {
            self.shared.cancel_requested.store(true, Ordering::Release);
            self.shared.notify();
            let _ = handle.join();
        }
    }
}

fn run_scroll_loop(
    shared: Arc<ScrollShared>,
    subscription: FrameSubscription,
    region: RecordRegion,
    mut stitcher: ScrollStitcher,
) -> Result<Option<RgbaImage>, String> {
    let mut last_preview_at = Instant::now();
    let mut preview_dirty = false;
    let mut next_tick = Instant::now();

    loop {
        if shared.cancel_requested.load(Ordering::Acquire) {
            return Ok(None);
        }
        if shared.stop_requested.load(Ordering::Acquire) {
            break;
        }

        let now = Instant::now();
        if now < next_tick {
            shared.wait_timeout(next_tick.saturating_duration_since(now));
            continue;
        }

        // Drain queued PipeWire frames without blocking, keeping the newest valid frame.
        let mut latest_frame: Option<Arc<Frame>> = None;
        while let Some(sf) = subscription.try_recv() {
            if region.x.saturating_add(region.width) <= sf.frame.width()
                && region.y.saturating_add(region.height) <= sf.frame.height()
            {
                latest_frame = Some(sf.frame);
            }
        }

        if let Some(frame) = latest_frame
            && let Some(cropped) = crop_frame_to_rgba(&frame, region, frame.format())
        {
            let prev_height = stitcher.dimensions().1;
            let outcome = stitcher.push_frame(cropped);
            let (width, height) = stitcher.dimensions();
            let frames_stitched = stitcher.frames_stitched();

            if height != prev_height {
                preview_dirty = true;
            }

            let mut status = shared.status.lock().unwrap_or_else(|e| e.into_inner());
            status.width = width;
            status.height = height;
            status.frames_stitched = frames_stitched;

            match outcome {
                ScrollFrameStatus::Initial => {
                    status.hint = ScrollHint::Ready;
                    status.lost_sync_active = false;
                    preview_dirty = true;
                }
                ScrollFrameStatus::Appended { .. } => {
                    status.hint = ScrollHint::Scrolling;
                    status.lost_sync_active = false;
                    preview_dirty = true;
                }
                ScrollFrameStatus::NoMovement => {}
                ScrollFrameStatus::ScrolledUp => {
                    status.hint = ScrollHint::ScrolledUp;
                    status.lost_sync_active = false;
                }
                ScrollFrameStatus::LostSync => {
                    status.hint = ScrollHint::TooFast;
                    status.lost_sync_active = true;
                }
                ScrollFrameStatus::MaxHeightReached => {
                    status.hint = ScrollHint::MaxHeightReached;
                    status.lost_sync_active = false;
                }
            }

            let should_refresh_preview = preview_dirty
                && (status.preview.is_none() || last_preview_at.elapsed() >= PREVIEW_MIN_INTERVAL);
            if should_refresh_preview {
                status.preview = stitcher.render_tail_preview(PREVIEW_TARGET_W, PREVIEW_MAX_H);
                last_preview_at = Instant::now();
                preview_dirty = false;
            }
        } else if preview_dirty && last_preview_at.elapsed() >= PREVIEW_MIN_INTERVAL {
            let preview = stitcher.render_tail_preview(PREVIEW_TARGET_W, PREVIEW_MAX_H);
            let mut status = shared.status.lock().unwrap_or_else(|e| e.into_inner());
            status.preview = preview;
            last_preview_at = Instant::now();
            preview_dirty = false;
        }

        if subscription.is_closed() {
            break;
        }

        next_tick += SAMPLE_INTERVAL;
        let after = Instant::now();
        if after > next_tick + SAMPLE_INTERVAL.saturating_mul(2) {
            next_tick = after + SAMPLE_INTERVAL;
        }
    }

    if shared.cancel_requested.load(Ordering::Acquire) {
        return Ok(None);
    }

    Ok(stitcher.finish())
}
