//! Background PipeWire frame ingestion engine for vertical scroll capture.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use skypath_core::{Frame, FrameSubscription, StreamRecvError};

use crate::geometry::RectI;
use crate::image_io::RgbaImage;
use crate::record::{RecordRegion, crop_frame_to_rgba};

use super::stitcher::{ScrollFrameStatus, ScrollStitcher};

/// Timeout for blocking frame reception so stop/cancel signals are honored promptly.
const RECV_TIMEOUT: Duration = Duration::from_millis(10);

/// Maximum number of queued PipeWire frames processed in a single burst before thinning.
const MAX_BACKLOG_FRAMES: usize = 24;

/// Minimum interval between real-time HUD preview thumbnail regenerations.
const PREVIEW_MIN_INTERVAL: Duration = Duration::from_millis(180);

/// Minimum consecutive lost-sync frames required before surfacing `ScrollHint::TooFast`,
/// filtering transient single-frame repaints (e.g. pointer leaving selection or scroll bounce).
const LOST_SYNC_DEBOUNCE_FRAMES: u32 = 3;

/// Idle duration after which transient `TooFast` / `ScrolledUp` warnings automatically clear
/// back to the normal stitched dimension readout once the viewport settles.
const WARNING_AUTO_CLEAR_AFTER: Duration = Duration::from_millis(800);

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
}

impl ScrollShared {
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
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ScrollHandle {
    fn drop(&mut self) {
        if let Some(handle) = self.worker.take() {
            self.shared.cancel_requested.store(true, Ordering::Release);
            let _ = handle.join();
        }
    }
}

fn frame_covers_region(frame: &Frame, region: RecordRegion) -> bool {
    region.x.saturating_add(region.width) <= frame.width()
        && region.y.saturating_add(region.height) <= frame.height()
}

/// Thin an oversized backlog evenly across its arrival span, preserving the oldest and newest
/// frames so fast-scroll overlap bridges remain intact without spiraling latency.
fn thin_frame_backlog(frames: Vec<Arc<Frame>>, max_frames: usize) -> Vec<Arc<Frame>> {
    if frames.len() <= max_frames || max_frames == 0 {
        return frames;
    }
    if max_frames == 1 {
        return frames.into_iter().last().into_iter().collect();
    }
    let len = frames.len();
    let mut thinned = Vec::with_capacity(max_frames);
    for i in 0..max_frames {
        let idx = (i * (len - 1)) / (max_frames - 1);
        thinned.push(Arc::clone(&frames[idx]));
    }
    thinned
}

struct ScrollEngineTracker {
    consecutive_lost_sync: u32,
    last_warning_at: Option<Instant>,
}

impl ScrollEngineTracker {
    fn new() -> Self {
        Self {
            consecutive_lost_sync: 0,
            last_warning_at: None,
        }
    }

    fn apply_outcome(
        &mut self,
        outcome: ScrollFrameStatus,
        status: &mut ScrollStatus,
        now: Instant,
    ) {
        match outcome {
            ScrollFrameStatus::Initial => {
                self.consecutive_lost_sync = 0;
                self.last_warning_at = None;
                status.hint = ScrollHint::Ready;
                status.lost_sync_active = false;
            }
            ScrollFrameStatus::Appended { .. } => {
                self.consecutive_lost_sync = 0;
                self.last_warning_at = None;
                status.hint = ScrollHint::Scrolling;
                status.lost_sync_active = false;
            }
            ScrollFrameStatus::Relocated => {
                self.consecutive_lost_sync = 0;
                self.last_warning_at = None;
                status.hint = if status.frames_stitched > 1 {
                    ScrollHint::Scrolling
                } else {
                    ScrollHint::Ready
                };
                status.lost_sync_active = false;
            }
            ScrollFrameStatus::NoMovement => {
                self.consecutive_lost_sync = 0;
                self.clear_stale_warning(status, now);
            }
            ScrollFrameStatus::LostSync => {
                self.consecutive_lost_sync = self.consecutive_lost_sync.saturating_add(1);
                if self.consecutive_lost_sync >= LOST_SYNC_DEBOUNCE_FRAMES {
                    self.last_warning_at = Some(now);
                    status.hint = ScrollHint::TooFast;
                    status.lost_sync_active = true;
                }
            }
            ScrollFrameStatus::MaxHeightReached => {
                self.consecutive_lost_sync = 0;
                self.last_warning_at = None;
                status.hint = ScrollHint::MaxHeightReached;
                status.lost_sync_active = false;
            }
        }
    }

    fn clear_stale_warning(&mut self, status: &mut ScrollStatus, now: Instant) {
        if let Some(warn_at) = self.last_warning_at
            && now.saturating_duration_since(warn_at) >= WARNING_AUTO_CLEAR_AFTER
        {
            if matches!(status.hint, ScrollHint::TooFast | ScrollHint::ScrolledUp) {
                status.hint = if status.frames_stitched > 1 {
                    ScrollHint::Scrolling
                } else {
                    ScrollHint::Ready
                };
                status.lost_sync_active = false;
            }
            self.consecutive_lost_sync = 0;
            self.last_warning_at = None;
        }
    }
}

#[cfg(test)]
pub(super) fn simulate_engine_outcomes(
    outcomes: &[(ScrollFrameStatus, u32)],
) -> Vec<(ScrollHint, bool)> {
    let mut tracker = ScrollEngineTracker::new();
    let mut status = ScrollStatus {
        width: 360,
        height: 400,
        frames_stitched: 0,
        hint: ScrollHint::Ready,
        lost_sync_active: false,
        preview: None,
    };
    let now = Instant::now();
    let mut history = Vec::with_capacity(outcomes.len());
    for &(outcome, frames_stitched) in outcomes {
        status.frames_stitched = frames_stitched;
        tracker.apply_outcome(outcome, &mut status, now);
        history.push((status.hint, status.lost_sync_active));
    }
    history
}

fn run_scroll_loop(
    shared: Arc<ScrollShared>,
    subscription: FrameSubscription,
    region: RecordRegion,
    mut stitcher: ScrollStitcher,
) -> Result<Option<RgbaImage>, String> {
    let mut last_preview_at = Instant::now();
    let mut preview_dirty = false;
    let mut has_preview = shared.status().preview.is_some();
    let mut tracker = ScrollEngineTracker::new();

    'ingest: loop {
        if shared.cancel_requested.load(Ordering::Acquire) {
            return Ok(None);
        }
        if shared.stop_requested.load(Ordering::Acquire) {
            break;
        }

        let mut pending: Vec<Arc<Frame>> = Vec::new();
        match subscription.recv_timeout(RECV_TIMEOUT) {
            Ok(first_sf) => {
                if frame_covers_region(&first_sf.frame, region) {
                    pending.push(first_sf.frame);
                }
                while let Some(sf) = subscription.try_recv() {
                    if frame_covers_region(&sf.frame, region) {
                        pending.push(sf.frame);
                    }
                }
            }
            Err(StreamRecvError::Timeout) => {
                let now = Instant::now();
                if tracker.last_warning_at.is_some() {
                    let mut status = shared.status.lock().unwrap_or_else(|e| e.into_inner());
                    tracker.clear_stale_warning(&mut status, now);
                }
                if preview_dirty && last_preview_at.elapsed() >= PREVIEW_MIN_INTERVAL {
                    let preview = stitcher.render_tail_preview(PREVIEW_TARGET_W, PREVIEW_MAX_H);
                    let mut status = shared.status.lock().unwrap_or_else(|e| e.into_inner());
                    has_preview = preview.is_some();
                    status.preview = preview;
                    last_preview_at = Instant::now();
                    preview_dirty = false;
                }
                continue;
            }
            Err(StreamRecvError::Closed) => break,
        }

        if pending.len() > MAX_BACKLOG_FRAMES {
            pending = thin_frame_backlog(pending, MAX_BACKLOG_FRAMES);
        }

        for frame in pending {
            if shared.cancel_requested.load(Ordering::Acquire) {
                return Ok(None);
            }
            if shared.stop_requested.load(Ordering::Acquire) {
                break 'ingest;
            }

            let Some(cropped) = crop_frame_to_rgba(&frame, region, frame.format()) else {
                continue;
            };
            let prev_height = stitcher.dimensions().1;
            let outcome = stitcher.push_frame(cropped);
            let (width, height) = stitcher.dimensions();
            let frames_stitched = stitcher.frames_stitched();

            if height != prev_height
                || matches!(
                    outcome,
                    ScrollFrameStatus::Initial | ScrollFrameStatus::Appended { .. }
                )
            {
                preview_dirty = true;
            }

            let new_preview = if preview_dirty
                && (!has_preview || last_preview_at.elapsed() >= PREVIEW_MIN_INTERVAL)
            {
                last_preview_at = Instant::now();
                preview_dirty = false;
                let preview = stitcher.render_tail_preview(PREVIEW_TARGET_W, PREVIEW_MAX_H);
                has_preview = preview.is_some();
                Some(preview)
            } else {
                None
            };

            let mut status = shared.status.lock().unwrap_or_else(|e| e.into_inner());
            status.width = width;
            status.height = height;
            status.frames_stitched = frames_stitched;

            tracker.apply_outcome(outcome, &mut status, Instant::now());

            if let Some(preview) = new_preview {
                status.preview = preview;
            }
        }

        if preview_dirty && last_preview_at.elapsed() >= PREVIEW_MIN_INTERVAL {
            let preview = stitcher.render_tail_preview(PREVIEW_TARGET_W, PREVIEW_MAX_H);
            let mut status = shared.status.lock().unwrap_or_else(|e| e.into_inner());
            has_preview = preview.is_some();
            status.preview = preview;
            last_preview_at = Instant::now();
            preview_dirty = false;
        }

        if subscription.is_closed() {
            break;
        }
    }

    if shared.cancel_requested.load(Ordering::Acquire) {
        return Ok(None);
    }

    Ok(stitcher.finish())
}
