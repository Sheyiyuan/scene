//! Zero-prompt Wayland `ext_image_copy_capture_manager_v1` static capture backend
//! (official Wayland standard: COSMIC 1.0, newer Niri / Hyprland / wlroots / KWin).
//!
//! Uses a short-lived dedicated Wayland client connection so it never interferes with
//! `DaemonState`'s main calloop event queue and fails fast (< 2 ms) when the compositor does
//! not advertise both `ext_output_image_capture_source_manager_v1` and
//! `ext_image_copy_capture_manager_v1`.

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
    Connection, Dispatch, QueueHandle, WEnum, delegate_noop,
    globals::registry_queue_init,
    protocol::{wl_buffer, wl_output, wl_shm},
};
use wayland_protocols::ext::{
    image_capture_source::v1::client::{
        ext_image_capture_source_v1::ExtImageCaptureSourceV1,
        ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1,
    },
    image_copy_capture::v1::client::{
        ext_image_copy_capture_frame_v1::{self, ExtImageCopyCaptureFrameV1},
        ext_image_copy_capture_manager_v1::{self, ExtImageCopyCaptureManagerV1},
        ext_image_copy_capture_session_v1::{self, ExtImageCopyCaptureSessionV1},
    },
};

use super::{
    FastCaptureError, FastDisplayFrame, FastOutputTarget,
    formats::{apply_output_transform, wl_shm_buffer_to_rgba, wl_shm_format_priority},
    wlr_screencopy::{CapturedOutputMeta, collect_captured_output_meta, match_output_target},
};

const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_SHM_FRAME_BYTES: usize = 256 * 1024 * 1024;
const MAX_BUFFER_CONSTRAINTS_RETRIES: u8 = 2;

#[derive(Debug, Clone, Copy)]
struct ChosenShmBuffer {
    format: wl_shm::Format,
    width: u32,
    height: u32,
    stride: u32,
}

#[derive(Debug)]
enum SessionFailure {
    NoSupportedFormat,
    Stopped,
    InvalidConstraints(String),
    AllocationFailed(String),
    FrameFailed(String),
}

struct PendingSession {
    meta: CapturedOutputMeta,
    source: ExtImageCaptureSourceV1,
    session: ExtImageCopyCaptureSessionV1,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    pending_size: Option<(u32, u32)>,
    pending_formats: Vec<wl_shm::Format>,
    active_size: Option<(u32, u32)>,
    active_formats: Vec<wl_shm::Format>,
    constraints_gen: u32,
    submitted_gen: u32,
    capture_sent: bool,
    retries: u8,
    chosen: Option<ChosenShmBuffer>,
    pool: Option<RawPool>,
    buffer: Option<wl_buffer::WlBuffer>,
    frame_transform: wl_output::Transform,
    ready: bool,
    stopped: bool,
    failure: Option<SessionFailure>,
}

impl PendingSession {
    fn is_finished(&self) -> bool {
        self.ready || self.failure.is_some()
    }

    fn destroy_frame_and_buffer(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        if let Some(buf) = self.buffer.take() {
            buf.destroy();
        }
        self.pool = None;
    }

    fn destroy_wayland_objects(&mut self) {
        self.destroy_frame_and_buffer();
        self.session.destroy();
        self.source.destroy();
    }
}

struct ExtCaptureState {
    registry_state: RegistryState,
    output_state: OutputState,
    shm: Shm,
    sessions: Vec<PendingSession>,
}

impl ProvidesRegistryState for ExtCaptureState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState];
}

impl OutputHandler for ExtCaptureState {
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

impl ShmHandler for ExtCaptureState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(ExtCaptureState);
delegate_output!(ExtCaptureState);
delegate_shm!(ExtCaptureState);
delegate_noop!(ExtCaptureState: ignore wl_buffer::WlBuffer);
delegate_noop!(ExtCaptureState: ignore ExtOutputImageCaptureSourceManagerV1);
delegate_noop!(ExtCaptureState: ignore ExtImageCaptureSourceV1);
delegate_noop!(ExtCaptureState: ignore ExtImageCopyCaptureManagerV1);

impl Dispatch<ExtImageCopyCaptureSessionV1, usize> for ExtCaptureState {
    fn event(
        state: &mut Self,
        _proxy: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        session_idx: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.sessions.get_mut(*session_idx) else {
            return;
        };
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                entry.pending_size = Some((width, height));
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat {
                format: WEnum::Value(fmt),
            } => {
                entry.pending_formats.push(fmt);
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                if let Some(size) = entry.pending_size.take() {
                    entry.active_size = Some(size);
                }
                entry.active_formats = std::mem::take(&mut entry.pending_formats);
                entry.constraints_gen = entry.constraints_gen.wrapping_add(1);
            }
            ext_image_copy_capture_session_v1::Event::Stopped => {
                entry.stopped = true;
                if !entry.ready && entry.failure.is_none() {
                    entry.failure = Some(SessionFailure::Stopped);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, usize> for ExtCaptureState {
    fn event(
        state: &mut Self,
        proxy: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        session_idx: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.sessions.get_mut(*session_idx) else {
            return;
        };
        if entry.frame.as_ref() != Some(proxy) {
            return;
        }
        match event {
            ext_image_copy_capture_frame_v1::Event::Transform {
                transform: WEnum::Value(t),
            } => {
                entry.frame_transform = t;
            }
            ext_image_copy_capture_frame_v1::Event::Ready => {
                entry.ready = true;
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                entry.destroy_frame_and_buffer();
                match reason {
                    WEnum::Value(
                        ext_image_copy_capture_frame_v1::FailureReason::BufferConstraints,
                    ) if !entry.stopped && entry.retries < MAX_BUFFER_CONSTRAINTS_RETRIES => {
                        entry.retries += 1;
                        entry.capture_sent = false;
                        entry.chosen = None;
                        entry.frame_transform = wl_output::Transform::Normal;
                    }
                    WEnum::Value(ext_image_copy_capture_frame_v1::FailureReason::Stopped) => {
                        entry.stopped = true;
                        entry.failure = Some(SessionFailure::Stopped);
                    }
                    WEnum::Value(
                        ext_image_copy_capture_frame_v1::FailureReason::BufferConstraints,
                    ) => {
                        entry.failure = Some(SessionFailure::FrameFailed(
                            "buffer constraints retry limit exceeded".to_owned(),
                        ));
                    }
                    WEnum::Value(ext_image_copy_capture_frame_v1::FailureReason::Unknown) => {
                        entry.failure = Some(SessionFailure::FrameFailed(
                            "compositor reported unknown capture failure".to_owned(),
                        ));
                    }
                    WEnum::Unknown(code) => {
                        entry.failure = Some(SessionFailure::FrameFailed(format!(
                            "compositor reported unknown failure reason ({code})"
                        )));
                    }
                    _ => {
                        entry.failure = Some(SessionFailure::FrameFailed(
                            "compositor reported capture failure".to_owned(),
                        ));
                    }
                }
            }
            _ => {}
        }
    }
}

/// Choose the highest-priority supported `wl_shm::Format` advertised by the capture session.
pub(crate) fn choose_preferred_shm_format(formats: &[wl_shm::Format]) -> Option<wl_shm::Format> {
    formats
        .iter()
        .copied()
        .filter_map(|fmt| wl_shm_format_priority(fmt).map(|prio| (prio, fmt)))
        .min_by_key(|(prio, _)| *prio)
        .map(|(_, fmt)| fmt)
}

fn submit_capture_frame(
    idx: usize,
    entry: &mut PendingSession,
    shm: &Shm,
    qh: &QueueHandle<ExtCaptureState>,
) {
    let Some((width, height)) = entry.active_size else {
        entry.failure = Some(SessionFailure::InvalidConstraints(
            "session sent done without buffer_size".to_owned(),
        ));
        return;
    };
    if width == 0 || height == 0 || i32::try_from(width).is_err() || i32::try_from(height).is_err()
    {
        entry.failure = Some(SessionFailure::InvalidConstraints(format!(
            "invalid buffer dimensions {width}x{height}"
        )));
        return;
    }

    let Some(format) = choose_preferred_shm_format(&entry.active_formats) else {
        entry.failure = Some(SessionFailure::NoSupportedFormat);
        return;
    };

    let Some(stride) = width.checked_mul(4).filter(|&s| i32::try_from(s).is_ok()) else {
        entry.failure = Some(SessionFailure::InvalidConstraints(format!(
            "stride overflow for width {width}"
        )));
        return;
    };
    let Some(byte_len) = (stride as usize).checked_mul(height as usize) else {
        entry.failure = Some(SessionFailure::InvalidConstraints(format!(
            "buffer size overflow for {width}x{height}"
        )));
        return;
    };
    if byte_len == 0 || byte_len > MAX_SHM_FRAME_BYTES {
        entry.failure = Some(SessionFailure::InvalidConstraints(format!(
            "buffer byte size {byte_len} exceeds safety limit"
        )));
        return;
    }

    entry.destroy_frame_and_buffer();

    let mut pool = match RawPool::new(byte_len, shm) {
        Ok(pool) => pool,
        Err(err) => {
            entry.failure = Some(SessionFailure::AllocationFailed(format!(
                "shm pool allocation failed: {err}"
            )));
            return;
        }
    };
    let wl_buf = pool.create_buffer(
        0,
        width as i32,
        height as i32,
        stride as i32,
        format,
        (),
        qh,
    );
    let frame = entry.session.create_frame(qh, idx);
    frame.attach_buffer(&wl_buf);
    frame.damage_buffer(0, 0, width as i32, height as i32);
    frame.capture();

    entry.frame = Some(frame);
    entry.chosen = Some(ChosenShmBuffer {
        format,
        width,
        height,
        stride,
    });
    entry.pool = Some(pool);
    entry.buffer = Some(wl_buf);
    entry.frame_transform = wl_output::Transform::Normal;
    entry.submitted_gen = entry.constraints_gen;
    entry.capture_sent = true;
}

fn summarize_session_failure(sessions: &[PendingSession]) -> FastCaptureError {
    if sessions
        .iter()
        .any(|s| matches!(s.failure, Some(SessionFailure::NoSupportedFormat)))
    {
        return FastCaptureError::Unavailable(
            "ext-image-copy-capture advertised no supported wl_shm format".to_owned(),
        );
    }
    for session in sessions {
        if let Some(failure) = &session.failure {
            return match failure {
                SessionFailure::NoSupportedFormat => FastCaptureError::Unavailable(
                    "ext-image-copy-capture advertised no supported wl_shm format".to_owned(),
                ),
                SessionFailure::Stopped => {
                    FastCaptureError::Failed("ext-image-copy-capture session stopped".to_owned())
                }
                SessionFailure::InvalidConstraints(msg)
                | SessionFailure::AllocationFailed(msg)
                | SessionFailure::FrameFailed(msg) => FastCaptureError::Failed(msg.clone()),
            };
        }
    }
    FastCaptureError::Failed("ext-image-copy-capture failed without ready frame".to_owned())
}

fn cleanup_all(
    sessions: &mut [PendingSession],
    copy_mgr: &ExtImageCopyCaptureManagerV1,
    source_mgr: &ExtOutputImageCaptureSourceManagerV1,
    conn: &Connection,
) {
    for entry in sessions {
        entry.destroy_wayland_objects();
    }
    copy_mgr.destroy();
    source_mgr.destroy();
    let _ = conn.flush();
}

/// Capture all active Wayland outputs using `ext_image_copy_capture_manager_v1`.
pub fn capture_outputs(
    targets: &[FastOutputTarget],
    show_cursor: bool,
) -> Result<Vec<FastDisplayFrame>, FastCaptureError> {
    let conn = Connection::connect_to_env()
        .map_err(|e| FastCaptureError::Unavailable(format!("Wayland connection failed: {e}")))?;
    let (globals, mut event_queue) = registry_queue_init::<ExtCaptureState>(&conn)
        .map_err(|e| FastCaptureError::Unavailable(format!("Wayland registry init failed: {e}")))?;
    let qh = event_queue.handle();

    let source_mgr: ExtOutputImageCaptureSourceManagerV1 =
        globals.bind(&qh, 1..=1, ()).map_err(|_| {
            FastCaptureError::Unavailable(
                "ext_output_image_capture_source_manager_v1 not advertised".to_owned(),
            )
        })?;
    let copy_mgr: ExtImageCopyCaptureManagerV1 = match globals.bind(&qh, 1..=1, ()) {
        Ok(mgr) => mgr,
        Err(_) => {
            source_mgr.destroy();
            let _ = conn.flush();
            return Err(FastCaptureError::Unavailable(
                "ext_image_copy_capture_manager_v1 not advertised".to_owned(),
            ));
        }
    };
    let shm = match Shm::bind(&globals, &qh) {
        Ok(shm) => shm,
        Err(e) => {
            copy_mgr.destroy();
            source_mgr.destroy();
            let _ = conn.flush();
            return Err(FastCaptureError::Unavailable(format!(
                "wl_shm unavailable: {e}"
            )));
        }
    };

    let mut state = ExtCaptureState {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        shm,
        sessions: Vec::new(),
    };

    // Two roundtrips: first binds wl_output and requests xdg_output, second receives logical geometry & name.
    if let Err(e) = event_queue.roundtrip(&mut state) {
        cleanup_all(&mut state.sessions, &copy_mgr, &source_mgr, &conn);
        return Err(FastCaptureError::Failed(format!(
            "initial Wayland roundtrip failed: {e}"
        )));
    }
    if let Err(e) = event_queue.roundtrip(&mut state) {
        cleanup_all(&mut state.sessions, &copy_mgr, &source_mgr, &conn);
        return Err(FastCaptureError::Failed(format!(
            "xdg_output Wayland roundtrip failed: {e}"
        )));
    }

    let wl_outputs = state.output_state.outputs().collect::<Vec<_>>();
    if wl_outputs.is_empty() {
        cleanup_all(&mut state.sessions, &copy_mgr, &source_mgr, &conn);
        return Err(FastCaptureError::Unavailable(
            "no wl_output globals advertised".to_owned(),
        ));
    }

    let options = if show_cursor {
        ext_image_copy_capture_manager_v1::Options::PaintCursors
    } else {
        ext_image_copy_capture_manager_v1::Options::empty()
    };

    for wl_out in wl_outputs {
        let Some(info) = state.output_state.info(&wl_out) else {
            continue;
        };
        let session_idx = state.sessions.len();
        let source = source_mgr.create_source(&wl_out, &qh, ());
        let session = copy_mgr.create_session(&source, options, &qh, session_idx);
        state.sessions.push(PendingSession {
            meta: collect_captured_output_meta(&info),
            source,
            session,
            frame: None,
            pending_size: None,
            pending_formats: Vec::new(),
            active_size: None,
            active_formats: Vec::new(),
            constraints_gen: 0,
            submitted_gen: 0,
            capture_sent: false,
            retries: 0,
            chosen: None,
            pool: None,
            buffer: None,
            frame_transform: wl_output::Transform::Normal,
            ready: false,
            stopped: false,
            failure: None,
        });
    }

    if state.sessions.is_empty() {
        cleanup_all(&mut state.sessions, &copy_mgr, &source_mgr, &conn);
        return Err(FastCaptureError::Unavailable(
            "no usable wl_output metadata available".to_owned(),
        ));
    }

    let mut event_loop: EventLoop<ExtCaptureState> = match EventLoop::try_new() {
        Ok(el) => el,
        Err(e) => {
            cleanup_all(&mut state.sessions, &copy_mgr, &source_mgr, &conn);
            return Err(FastCaptureError::Failed(format!(
                "calloop init failed: {e}"
            )));
        }
    };
    if let Err(e) = WaylandSource::new(conn.clone(), event_queue).insert(event_loop.handle()) {
        cleanup_all(&mut state.sessions, &copy_mgr, &source_mgr, &conn);
        return Err(FastCaptureError::Failed(format!(
            "WaylandSource insert failed: {e}"
        )));
    }

    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    let mut loop_error: Option<FastCaptureError> = None;

    while !state.sessions.iter().all(PendingSession::is_finished) {
        let shm = &state.shm;
        for (idx, entry) in state.sessions.iter_mut().enumerate() {
            if !entry.is_finished()
                && !entry.capture_sent
                && entry.constraints_gen > entry.submitted_gen
            {
                submit_capture_frame(idx, entry, shm, &qh);
            }
        }

        if let Err(err) = conn.flush() {
            loop_error = Some(FastCaptureError::Failed(format!(
                "Wayland flush failed: {err}"
            )));
            break;
        }

        if state.sessions.iter().all(PendingSession::is_finished) {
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
        cleanup_all(&mut state.sessions, &copy_mgr, &source_mgr, &conn);
        return Err(err);
    }

    if state
        .sessions
        .iter()
        .any(|s| !s.ready || s.failure.is_some())
    {
        let err = summarize_session_failure(&state.sessions);
        cleanup_all(&mut state.sessions, &copy_mgr, &source_mgr, &conn);
        return Err(err);
    }

    if !targets.is_empty() && state.sessions.len() < targets.len() {
        let captured = state.sessions.len();
        cleanup_all(&mut state.sessions, &copy_mgr, &source_mgr, &conn);
        return Err(FastCaptureError::Failed(format!(
            "captured {captured}/{} outputs via ext-image-copy-capture",
            targets.len()
        )));
    }

    let mut used = vec![false; targets.len()];
    let mut results = Vec::with_capacity(state.sessions.len());
    let mut decode_err: Option<FastCaptureError> = None;

    for (idx, entry) in state.sessions.iter_mut().enumerate() {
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
                let img = wl_shm_buffer_to_rgba(
                    raw,
                    chosen.width,
                    chosen.height,
                    chosen.stride,
                    u32::from(chosen.format),
                    false,
                )?;
                let img = apply_output_transform(img, entry.frame_transform);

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

    copy_mgr.destroy();
    source_mgr.destroy();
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
