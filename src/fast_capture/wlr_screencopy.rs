//! Zero-prompt Wayland `zwlr_screencopy_manager_v1` static capture backend
//! (wlroots, Hyprland, Sway, Niri, River, Labwc).
//!
//! Uses a short-lived dedicated Wayland client connection so it never interferes with
//! `DaemonState`'s main calloop event queue and fails fast (< 2 ms) when the compositor does
//! not advertise `zwlr_screencopy_manager_v1`.

use std::time::{Duration, Instant};

use calloop::EventLoop;
use calloop_wayland_source::WaylandSource;
use skypath_core::{DisplayInfo, ScreenRect};
use smithay_client_toolkit::{
    delegate_output, delegate_registry, delegate_shm,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shm::{Shm, ShmHandler, raw::RawPool},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_buffer, wl_output, wl_shm},
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use crate::geometry::MonitorRect;

use super::{
    FastCaptureError, FastDisplayFrame, FastOutputTarget,
    formats::{apply_output_transform, wl_shm_buffer_to_rgba, wl_shm_format_priority},
};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_SHM_FRAME_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
struct ShmBufferDesc {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
}

pub(super) struct CapturedOutputMeta {
    pub(super) name: String,
    pub(super) rect: MonitorRect,
    pub(super) logical_w: u32,
    pub(super) logical_h: u32,
    pub(super) scale: Option<f64>,
    pub(super) transform: wl_output::Transform,
}

struct PendingFrame {
    meta: CapturedOutputMeta,
    frame: ZwlrScreencopyFrameV1,
    candidates: Vec<ShmBufferDesc>,
    buffer_done: bool,
    copy_sent: bool,
    chosen: Option<ShmBufferDesc>,
    pool: Option<RawPool>,
    buffer: Option<wl_buffer::WlBuffer>,
    y_invert: bool,
    ready: bool,
    failed: bool,
}

impl PendingFrame {
    fn is_finished(&self) -> bool {
        self.ready || self.failed
    }

    fn destroy_wayland_objects(&mut self) {
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
        self.pool = None;
        self.frame.destroy();
    }
}

struct WlrCaptureState {
    registry_state: RegistryState,
    output_state: OutputState,
    shm: Shm,
    manager_version: u32,
    frames: Vec<PendingFrame>,
}

impl ProvidesRegistryState for WlrCaptureState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

impl OutputHandler for WlrCaptureState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl ShmHandler for WlrCaptureState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(WlrCaptureState);
delegate_output!(WlrCaptureState);
delegate_shm!(WlrCaptureState);
delegate_noop!(WlrCaptureState: ignore wl_buffer::WlBuffer);
delegate_noop!(WlrCaptureState: ignore ZwlrScreencopyManagerV1);

impl Dispatch<ZwlrScreencopyFrameV1, usize> for WlrCaptureState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        frame_idx: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.frames.get_mut(*frame_idx) else {
            return;
        };
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                if let WEnum::Value(fmt) = format {
                    entry.candidates.push(ShmBufferDesc {
                        format: fmt,
                        width,
                        height,
                        stride,
                    });
                }
                if state.manager_version < 3 {
                    entry.buffer_done = true;
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                entry.buffer_done = true;
            }
            zwlr_screencopy_frame_v1::Event::Flags {
                flags: WEnum::Value(f),
            } => {
                entry.y_invert = f.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                entry.ready = true;
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                entry.failed = true;
            }
            _ => {}
        }
    }
}

fn choose_preferred_buffer(candidates: &[ShmBufferDesc]) -> Option<ShmBufferDesc> {
    candidates
        .iter()
        .filter_map(|&desc| wl_shm_format_priority(desc.format).map(|prio| (prio, desc)))
        .min_by_key(|(prio, _)| *prio)
        .map(|(_, desc)| desc)
}

pub(super) fn collect_captured_output_meta(
    info: &smithay_client_toolkit::output::OutputInfo,
) -> CapturedOutputMeta {
    let (x, y) = info.logical_position.unwrap_or(info.location);
    let rotated = matches!(
        info.transform,
        wl_output::Transform::_90
            | wl_output::Transform::_270
            | wl_output::Transform::Flipped90
            | wl_output::Transform::Flipped270
    );
    let mode_size = info.modes.iter().find(|m| m.current).map(|m| {
        if rotated {
            (m.dimensions.1, m.dimensions.0)
        } else {
            m.dimensions
        }
    });
    let (w, h) = info
        .logical_size
        .filter(|&(lw, lh)| lw > 0 && lh > 0)
        .unwrap_or_else(|| {
            mode_size
                .map(|(mw, mh)| {
                    let s = info.scale_factor.max(1);
                    (mw / s, mh / s)
                })
                .unwrap_or((1920, 1080))
        });
    let scale = mode_size.and_then(|(mw, _)| (w > 0).then(|| f64::from(mw) / f64::from(w)));
    CapturedOutputMeta {
        name: info.name.clone().unwrap_or_default(),
        rect: MonitorRect::new(x, y, w, h),
        logical_w: w.max(1) as u32,
        logical_h: h.max(1) as u32,
        scale,
        transform: info.transform,
    }
}

fn should_apply_transform(
    img_w: u32,
    img_h: u32,
    logical_w: u32,
    logical_h: u32,
    transform: wl_output::Transform,
) -> bool {
    let swaps_axes = matches!(
        transform,
        wl_output::Transform::_90
            | wl_output::Transform::_270
            | wl_output::Transform::Flipped90
            | wl_output::Transform::Flipped270
    );
    if swaps_axes && logical_w != logical_h && img_w != img_h {
        let img_landscape = img_w > img_h;
        let logical_landscape = logical_w > logical_h;
        if img_landscape == logical_landscape {
            return false;
        }
    }
    true
}

pub(super) fn match_output_target(
    meta: &CapturedOutputMeta,
    targets: &[FastOutputTarget],
    used: &mut [bool],
    fallback_idx: usize,
) -> usize {
    if !meta.name.is_empty()
        && let Some(idx) = targets
            .iter()
            .enumerate()
            .position(|(i, t)| !used[i] && !t.name.is_empty() && t.name == meta.name)
    {
        used[idx] = true;
        return idx;
    }
    if let Some(idx) = targets
        .iter()
        .enumerate()
        .position(|(i, t)| !used[i] && t.rect == meta.rect)
    {
        used[idx] = true;
        return idx;
    }
    if let Some(idx) = targets.iter().enumerate().position(|(i, _)| !used[i]) {
        used[idx] = true;
        return idx;
    }
    fallback_idx
}

/// Capture all active Wayland outputs in one roundtrip using `zwlr_screencopy_manager_v1`.
pub fn capture_outputs(
    targets: &[FastOutputTarget],
    show_cursor: bool,
) -> Result<Vec<FastDisplayFrame>, FastCaptureError> {
    let conn = Connection::connect_to_env()
        .map_err(|e| FastCaptureError::Unavailable(format!("Wayland connection failed: {e}")))?;
    let (globals, mut event_queue) = registry_queue_init::<WlrCaptureState>(&conn)
        .map_err(|e| FastCaptureError::Unavailable(format!("Wayland registry init failed: {e}")))?;
    let qh = event_queue.handle();

    let manager: ZwlrScreencopyManagerV1 = globals.bind(&qh, 1..=3, ()).map_err(|_| {
        FastCaptureError::Unavailable("zwlr_screencopy_manager_v1 not advertised".to_owned())
    })?;
    let shm = Shm::bind(&globals, &qh)
        .map_err(|e| FastCaptureError::Unavailable(format!("wl_shm unavailable: {e}")))?;

    let mut state = WlrCaptureState {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        shm,
        manager_version: manager.version(),
        frames: Vec::new(),
    };

    // Two roundtrips: first binds wl_output and requests xdg_output, second receives logical geometry & name.
    event_queue
        .roundtrip(&mut state)
        .map_err(|e| FastCaptureError::Failed(format!("initial Wayland roundtrip failed: {e}")))?;
    event_queue.roundtrip(&mut state).map_err(|e| {
        FastCaptureError::Failed(format!("xdg_output Wayland roundtrip failed: {e}"))
    })?;

    let wl_outputs = state.output_state.outputs().collect::<Vec<_>>();
    if wl_outputs.is_empty() {
        manager.destroy();
        return Err(FastCaptureError::Unavailable(
            "no wl_output globals advertised".to_owned(),
        ));
    }

    let overlay_cursor = i32::from(show_cursor);
    for wl_out in wl_outputs {
        let Some(info) = state.output_state.info(&wl_out) else {
            continue;
        };
        let frame_idx = state.frames.len();
        let frame = manager.capture_output(overlay_cursor, &wl_out, &qh, frame_idx);
        state.frames.push(PendingFrame {
            meta: collect_captured_output_meta(&info),
            frame,
            candidates: Vec::new(),
            buffer_done: false,
            copy_sent: false,
            chosen: None,
            pool: None,
            buffer: None,
            y_invert: false,
            ready: false,
            failed: false,
        });
    }

    if state.frames.is_empty() {
        manager.destroy();
        return Err(FastCaptureError::Unavailable(
            "no usable wl_output metadata available".to_owned(),
        ));
    }

    let mut event_loop: EventLoop<WlrCaptureState> = EventLoop::try_new()
        .map_err(|e| FastCaptureError::Failed(format!("calloop init failed: {e}")))?;
    WaylandSource::new(conn.clone(), event_queue)
        .insert(event_loop.handle())
        .map_err(|e| FastCaptureError::Failed(format!("WaylandSource insert failed: {e}")))?;

    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    let mut loop_error: Option<FastCaptureError> = None;

    while !state.frames.iter().all(PendingFrame::is_finished) {
        // Submit copy requests for any frame whose buffer list is complete.
        for entry in &mut state.frames {
            if entry.buffer_done && !entry.copy_sent && !entry.failed {
                let Some(chosen) = choose_preferred_buffer(&entry.candidates) else {
                    entry.failed = true;
                    continue;
                };
                let Some(byte_len) = (chosen.stride as usize).checked_mul(chosen.height as usize)
                else {
                    entry.failed = true;
                    continue;
                };
                if byte_len == 0 || byte_len > MAX_SHM_FRAME_BYTES {
                    entry.failed = true;
                    continue;
                }
                match RawPool::new(byte_len, &state.shm) {
                    Ok(mut pool) => {
                        let wl_buf = pool.create_buffer(
                            0,
                            chosen.width as i32,
                            chosen.height as i32,
                            chosen.stride as i32,
                            chosen.format,
                            (),
                            &qh,
                        );
                        entry.frame.copy(&wl_buf);
                        entry.chosen = Some(chosen);
                        entry.pool = Some(pool);
                        entry.buffer = Some(wl_buf);
                        entry.copy_sent = true;
                    }
                    Err(_) => {
                        entry.failed = true;
                    }
                }
            }
        }

        if let Err(err) = conn.flush() {
            loop_error = Some(FastCaptureError::Failed(format!(
                "Wayland flush failed: {err}"
            )));
            break;
        }

        if state.frames.iter().all(PendingFrame::is_finished) {
            break;
        }

        let now = Instant::now();
        if now >= deadline {
            loop_error = Some(FastCaptureError::Timeout(CAPTURE_TIMEOUT));
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        if let Err(err) = event_loop.dispatch(Some(remaining), &mut state) {
            loop_error = Some(FastCaptureError::Failed(format!(
                "Wayland event loop dispatch failed: {err}"
            )));
            break;
        }
    }

    if let Some(err) = loop_error {
        for entry in &mut state.frames {
            entry.destroy_wayland_objects();
        }
        manager.destroy();
        let _ = conn.flush();
        return Err(err);
    }

    if state.frames.iter().any(|f| f.failed || !f.ready) {
        for entry in &mut state.frames {
            entry.destroy_wayland_objects();
        }
        manager.destroy();
        let _ = conn.flush();
        return Err(FastCaptureError::Failed(
            "compositor reported screencopy failure".to_owned(),
        ));
    }

    if !targets.is_empty() && state.frames.len() < targets.len() {
        for entry in &mut state.frames {
            entry.destroy_wayland_objects();
        }
        manager.destroy();
        let _ = conn.flush();
        return Err(FastCaptureError::Failed(format!(
            "captured {}/{} outputs via wlr-screencopy",
            state.frames.len(),
            targets.len()
        )));
    }

    let mut used = vec![false; targets.len()];
    let mut results = Vec::with_capacity(state.frames.len());
    let mut decode_err: Option<FastCaptureError> = None;

    for (idx, entry) in state.frames.iter_mut().enumerate() {
        if decode_err.is_none() {
            let decoded = (|| -> Result<FastDisplayFrame, FastCaptureError> {
                let chosen = entry.chosen.ok_or_else(|| {
                    FastCaptureError::Failed("missing chosen shm buffer descriptor".to_owned())
                })?;
                let pool = entry.pool.as_mut().ok_or_else(|| {
                    FastCaptureError::Failed("missing shm pool for ready frame".to_owned())
                })?;
                let byte_len = (chosen.stride as usize) * (chosen.height as usize);
                let raw = &pool.mmap()[..byte_len];
                let mut img = wl_shm_buffer_to_rgba(
                    raw,
                    chosen.width,
                    chosen.height,
                    chosen.stride,
                    u32::from(chosen.format),
                    entry.y_invert,
                )?;
                if should_apply_transform(
                    img.width,
                    img.height,
                    entry.meta.logical_w,
                    entry.meta.logical_h,
                    entry.meta.transform,
                ) {
                    img = apply_output_transform(img, entry.meta.transform);
                }

                let output_index = if targets.is_empty() {
                    idx
                } else {
                    match_output_target(&entry.meta, targets, &mut used, idx)
                };
                let (rect, logical_w, logical_h, target_scale) = targets
                    .get(output_index)
                    .map(|t| (t.rect, t.logical_w, t.logical_h, Some(t.scale)))
                    .unwrap_or((
                        entry.meta.rect,
                        entry.meta.logical_w,
                        entry.meta.logical_h,
                        entry.meta.scale,
                    ));
                let scale = target_scale
                    .filter(|s| s.is_finite() && *s > 0.1)
                    .or_else(|| entry.meta.scale.filter(|s| s.is_finite() && *s > 0.1))
                    .unwrap_or_else(|| f64::from(img.width) / f64::from(logical_w.max(1)));

                let display = DisplayInfo {
                    index: output_index as u32,
                    primary: rect.contains(0, 0),
                    rect: ScreenRect {
                        x: rect.x,
                        y: rect.y,
                        width: logical_w,
                        height: logical_h,
                    },
                    pixel_width: img.width,
                    pixel_height: img.height,
                    scale,
                };
                Ok(FastDisplayFrame {
                    output_index,
                    display,
                    image: img,
                })
            })();
            match decoded {
                Ok(frame) => results.push(frame),
                Err(err) => decode_err = Some(err),
            }
        }
        entry.destroy_wayland_objects();
    }

    manager.destroy();
    let _ = conn.flush();

    if let Some(err) = decode_err {
        return Err(err);
    }

    results.sort_by_key(|f| f.output_index);
    if !results.iter().any(|f| f.display.primary)
        && let Some(first) = results.first_mut()
    {
        first.display.primary = true;
    }

    Ok(results)
}
