//! Wayland daemon main loop, SCTK protocol dispatch, Fcitx5 `zwp_text_input_v3` IME bridge,
//! in-memory history ring, and unified semantic action router.

pub mod editor;
pub mod overlay;
pub mod pin;
pub mod record_hud;
pub mod scroll_hud;
pub mod toolbar;
pub mod vision;

mod actions;
mod capture;
mod handlers;
mod ime_bridge;
mod keyboard;
mod live_mode;
mod multi_monitor;
mod pin_edit;
mod pins;
mod pointer;
mod pointer_pin;
mod recording;
mod rpc;
mod scroll_session;
mod wayland_dispatch;

#[cfg(test)]
mod tests;

pub use self::capture::is_low_res_combined_stream;
pub use self::multi_monitor::{
    OutputDescriptor, PreparedMonitorSlice, RecordingStreamTarget, assign_captures_to_outputs,
    prepare_display_slices, resolve_recording_stream_target,
};

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use calloop::{
    EventLoop, LoopHandle,
    channel::Event as ChannelEvent,
    timer::{TimeoutAction, Timer},
};
use calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::{
    compositor::CompositorState,
    data_device_manager::{DataDeviceManagerState, data_device::DataDevice},
    output::OutputState,
    registry::{RegistryState, SimpleGlobal},
    seat::{SeatState, keyboard::Modifiers},
    shell::wlr_layer::LayerShell,
    shm::Shm,
};
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_pointer, wl_surface},
};
use wayland_protocols::wp::{
    cursor_shape::v1::client::{
        wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
        wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    },
    fractional_scale::v1::client::wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    relative_pointer::zv1::client::{
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        zwp_relative_pointer_v1::ZwpRelativePointerV1,
    },
    text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3, zwp_text_input_v3::ZwpTextInputV3,
    },
    viewporter::client::wp_viewporter::WpViewporter,
};

use crate::{
    action::{Action, Keymap},
    annotate::{AnnotationDoc, AnnotationStyle, PersistedStyle},
    clipboard::WaylandClipboard,
    config::{AppConfig, ThemePreference},
    fast_capture::FastCaptureRouter,
    history::{HistoryKind, HistoryStore},
    image_io::RgbaImage,
    ime::CaretRectLogical,
    portal_theme,
    protocol::{self, DaemonStatus, IncomingRpc},
    record::{RecordCompletion, RecordError, RecorderHandle},
    session::CaptureSession,
    shortcuts,
    text::TextEngine,
    theme::{self, ThemeMode},
    tray::{TrayEvent, TrayHandle, TraySnapshot},
};

use self::{
    overlay::CaptureOverlay,
    pin::{ContextMenu, PinToolbarSurface, PinWindow},
    record_hud::RecordHud,
    scroll_session::ActiveScrollSession,
    vision::{VisionOcrCompletion, VisionWorker},
};

const CARET_TICK_INTERVAL: Duration = Duration::from_millis(150);

/// User-data tag identifying which surface receives a `wp_fractional_scale_v1` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleTarget {
    Overlay { session_id: u64, monitor_idx: usize },
    Pin(u64),
    PinToolbar(u64),
    Menu(u64),
    RecordHud(u64),
    ScrollHud(u64),
}

struct ActiveRecording {
    session_id: u64,
    recorder: RecorderHandle,
    hud: RecordHud,
    finalizing: bool,
    stop_serial: Option<u32>,
    last_synced_secs: u64,
    last_synced_paused: bool,
}

/// Marker user-data for `wl_display.sync()` barrier used by the fallback drag path.
#[derive(Debug, Clone, Copy)]
pub struct DragSyncCallback {
    pub pin_id: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTextTarget {
    OverlayFontSearch(usize),
    PinFontSearch(u64),
    RecordHudFontSearch,
    Overlay(usize),
    Pin(u64),
    RecordHud,
}

#[derive(Debug, Clone, Copy)]
enum LiveFreezeAction {
    ResumeEdit,
    Deliver(Action, Option<u32>),
}

/// Start the resident `scene` Wayland daemon and run until `Action::Quit` or fatal error.
pub fn run_daemon() -> Result<(), Box<dyn std::error::Error>> {
    let keymap = Keymap::load_default_path();
    let app_config = AppConfig::load_default_path();
    let initial_theme = portal_theme::init_theme_from_config(app_config.ui.theme);
    let text_engine = TextEngine::with_config(app_config.font.clone());

    let conn = Connection::connect_to_env()?;
    let (globals, mut event_queue) = registry_queue_init::<DaemonState>(&conn)?;
    let qh = event_queue.handle();

    let compositor_state = CompositorState::bind(&globals, &qh)?;
    let layer_shell = LayerShell::bind(&globals, &qh)?;
    let shm = Shm::bind(&globals, &qh)?;
    let data_device_mgr = DataDeviceManagerState::bind(&globals, &qh)?;

    let viewporter = SimpleGlobal::<WpViewporter, 1>::bind(&globals, &qh).ok();
    let fractional_scale_mgr =
        SimpleGlobal::<WpFractionalScaleManagerV1, 1>::bind(&globals, &qh).ok();
    let relative_pointer_mgr =
        SimpleGlobal::<ZwpRelativePointerManagerV1, 1>::bind(&globals, &qh).ok();
    let cursor_shape_mgr = SimpleGlobal::<WpCursorShapeManagerV1, 1>::bind(&globals, &qh).ok();
    let text_input_mgr = SimpleGlobal::<ZwpTextInputManagerV3, 2>::bind(&globals, &qh).ok();

    eprintln!(
        "scene: daemon started (theme={:?}, wp_cursor_shape_v1={}, zwp_text_input_v3={}, zwp_relative_pointer_v1={}, wp_fractional_scale_v1={})",
        initial_theme,
        cursor_shape_mgr.is_some(),
        text_input_mgr.is_some(),
        relative_pointer_mgr.is_some(),
        fractional_scale_mgr.is_some(),
    );

    let mut event_loop: EventLoop<DaemonState> = EventLoop::try_new()?;
    let loop_handle = event_loop.handle();

    // 1. Unix socket JSON-RPC server.
    let (rpc_tx, rpc_rx) = calloop::channel::channel::<IncomingRpc>();
    let _rpc_server = protocol::spawn_rpc_server(protocol::default_socket_path(), rpc_tx)?;

    // 2. KDE StatusNotifierItem system tray (best-effort, non-fatal if unavailable).
    let (tray_tx, tray_rx) = calloop::channel::channel::<TrayEvent>();
    let tray = match TrayHandle::spawn(tray_tx) {
        Ok(handle) => Some(handle),
        Err(err) => {
            eprintln!("scene: system tray unavailable ({err}); continuing without tray");
            None
        }
    };

    // 3. XDG GlobalShortcuts portal listener (best-effort, runs on background thread).
    let (shortcut_tx, shortcut_rx) = calloop::channel::channel::<Action>();
    shortcuts::spawn_global_shortcuts(keymap.clone(), shortcut_tx);

    // 4. Asynchronous screen recording completion channel (never blocks the Wayland loop).
    let (record_done_tx, record_done_rx) =
        calloop::channel::channel::<(u64, Result<RecordCompletion, RecordError>)>();

    // 5. XDG Desktop Portal `color-scheme` live theme watcher when `[ui] theme = "auto"`.
    let (theme_tx, theme_rx) = calloop::channel::channel::<ThemeMode>();
    if app_config.ui.theme == ThemePreference::Auto {
        portal_theme::spawn_portal_theme_watcher(theme_tx);
    }

    // 6. Dedicated background PaddleOCR worker channel (never blocks the Wayland loop).
    let (vision_done_tx, vision_done_rx) = calloop::channel::channel::<VisionOcrCompletion>();
    let vision_worker = VisionWorker::new(vision_done_tx);

    let initial_capture_cursor = app_config.capture.show_cursor;
    let mut state = DaemonState {
        conn: conn.clone(),
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor_state,
        layer_shell,
        shm,
        data_device_mgr,
        data_device: None,
        qh,
        loop_handle: loop_handle.clone(),

        viewporter,
        fractional_scale_mgr,
        relative_pointer_mgr,
        relative_pointer: None,
        cursor_shape_mgr,
        cursor_shape_device: None,
        pointer_enter_serial: None,
        current_cursor_shape: None,
        last_pointer_surface: None,
        text_input_mgr,
        text_input: None,
        ime_entered_surface: None,
        ime_enabled_surface: None,
        last_sent_cursor_rect: None,
        last_sent_surrounding: None,

        keyboard: None,
        pointer: None,
        modifiers: Modifiers::default(),

        keymap,
        app_config,
        fast_capture: FastCaptureRouter::new(),
        session: CaptureSession::new(),
        reauth_attempted_topology: None,
        low_res_stream_notified: false,
        initial_outputs_seen: false,
        clipboard: WaylandClipboard::new(),
        text_engine,
        history: HistoryStore::default(),
        history_logical_sizes: HashMap::new(),
        style_path: crate::annotate::default_style_path(),
        persisted_style: crate::annotate::load_persisted_style(
            &crate::annotate::default_style_path(),
        ),
        tray,

        overlay: None,
        next_overlay_session_id: 1,
        pending_close_overlay_on_pin: None,
        pending_delay_recapture_token: None,
        next_delay_recapture_token: 1,
        active_record_countdown: None,
        next_record_countdown_token: 1,
        active_scroll_countdown: None,
        next_scroll_countdown_token: 1,

        pins: Vec::new(),
        next_pin_id: 1,
        pins_hidden: false,
        focused_pin_id: None,
        active_pin_target: None,

        pin_toolbar: None,
        next_toolbar_id: 1,

        context_menu: None,
        next_menu_id: 1,

        capture_show_cursor: initial_capture_cursor,
        active_recording: None,
        next_record_session_id: 1,
        record_done_tx,
        scroll_session: None,
        next_scroll_session_id: 1,
        vision_worker,

        exit: false,
    };

    // Process initial wl_output / wl_seat advertisements before enabling hotplug resets.
    let _ = event_queue.roundtrip(&mut state);
    state.initial_outputs_seen = true;

    WaylandSource::new(conn, event_queue).insert(loop_handle.clone())?;

    loop_handle.insert_source(rpc_rx, |evt, _, app| {
        if let ChannelEvent::Msg(rpc) = evt {
            app.handle_rpc(rpc);
        }
    })?;

    loop_handle.insert_source(tray_rx, |evt, _, app| {
        if let ChannelEvent::Msg(tray_evt) = evt {
            match tray_evt {
                TrayEvent::Action(action) => app.dispatch_action(action, None),
                TrayEvent::StartScrollCapture => app.trigger_scroll_capture(None),
                TrayEvent::StartOcrCapture => app.trigger_ocr_capture_from_tray(None),
            }
        }
    })?;

    loop_handle.insert_source(shortcut_rx, |evt, _, app| {
        if let ChannelEvent::Msg(action) = evt {
            app.dispatch_action(action, None);
        }
    })?;

    loop_handle.insert_source(record_done_rx, |evt, _, app| {
        if let ChannelEvent::Msg((session_id, result)) = evt {
            app.on_recording_done(session_id, result);
        }
    })?;

    loop_handle.insert_source(theme_rx, |evt, _, app| {
        if let ChannelEvent::Msg(mode) = evt {
            app.apply_theme_mode(mode);
        }
    })?;

    loop_handle.insert_source(vision_done_rx, |evt, _, app| {
        if let ChannelEvent::Msg(done) = evt {
            app.on_vision_ocr_done(done);
        }
    })?;

    loop_handle.insert_source(Timer::from_duration(CARET_TICK_INTERVAL), |_, _, app| {
        app.on_caret_tick();
        TimeoutAction::ToDuration(CARET_TICK_INTERVAL)
    })?;

    state.sync_tray();

    while !state.exit {
        event_loop.dispatch(None, &mut state)?;
        state.flush_pin_drags();
        state.redraw_dirty_surfaces();
    }

    state.cleanup();
    Ok(())
}

/// Complete Wayland daemon state managed by `calloop`.
pub struct DaemonState {
    conn: Connection,
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor_state: CompositorState,
    layer_shell: LayerShell,
    shm: Shm,
    data_device_mgr: DataDeviceManagerState,
    data_device: Option<DataDevice>,
    qh: QueueHandle<Self>,
    loop_handle: LoopHandle<'static, Self>,

    viewporter: Option<SimpleGlobal<WpViewporter, 1>>,
    fractional_scale_mgr: Option<SimpleGlobal<WpFractionalScaleManagerV1, 1>>,
    relative_pointer_mgr: Option<SimpleGlobal<ZwpRelativePointerManagerV1, 1>>,
    relative_pointer: Option<ZwpRelativePointerV1>,
    cursor_shape_mgr: Option<SimpleGlobal<WpCursorShapeManagerV1, 1>>,
    cursor_shape_device: Option<WpCursorShapeDeviceV1>,
    pointer_enter_serial: Option<u32>,
    current_cursor_shape: Option<(wl_surface::WlSurface, Shape)>,
    last_pointer_surface: Option<(wl_surface::WlSurface, (f64, f64))>,
    text_input_mgr: Option<SimpleGlobal<ZwpTextInputManagerV3, 2>>,
    text_input: Option<ZwpTextInputV3>,
    ime_entered_surface: Option<wl_surface::WlSurface>,
    ime_enabled_surface: Option<wl_surface::WlSurface>,
    last_sent_cursor_rect: Option<CaretRectLogical>,
    last_sent_surrounding: Option<(String, i32, i32)>,

    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    modifiers: Modifiers,

    keymap: Keymap,
    app_config: AppConfig,
    fast_capture: FastCaptureRouter,
    session: CaptureSession,
    reauth_attempted_topology: Option<Vec<(i32, i32, i32, i32)>>,
    low_res_stream_notified: bool,
    initial_outputs_seen: bool,
    clipboard: WaylandClipboard,
    text_engine: TextEngine,
    history: HistoryStore,
    history_logical_sizes: HashMap<u64, (u32, u32)>,
    style_path: PathBuf,
    persisted_style: PersistedStyle,
    tray: Option<TrayHandle>,

    overlay: Option<CaptureOverlay>,
    next_overlay_session_id: u64,
    pending_close_overlay_on_pin: Option<u64>,
    pending_delay_recapture_token: Option<u64>,
    next_delay_recapture_token: u64,
    active_record_countdown: Option<(u64, u64)>,
    next_record_countdown_token: u64,
    active_scroll_countdown: Option<(u64, u64)>,
    next_scroll_countdown_token: u64,

    pins: Vec<PinWindow>,
    next_pin_id: u64,
    pins_hidden: bool,
    focused_pin_id: Option<u64>,
    active_pin_target: Option<u64>,

    pin_toolbar: Option<PinToolbarSurface>,
    next_toolbar_id: u64,

    context_menu: Option<ContextMenu>,
    next_menu_id: u64,

    capture_show_cursor: bool,
    active_recording: Option<ActiveRecording>,
    next_record_session_id: u64,
    record_done_tx: calloop::channel::Sender<(u64, Result<RecordCompletion, RecordError>)>,
    scroll_session: Option<ActiveScrollSession>,
    next_scroll_session_id: u64,
    vision_worker: VisionWorker,

    exit: bool,
}

impl DaemonState {
    /// Loaded application configuration (`config.toml`).
    pub fn app_config(&self) -> &AppConfig {
        &self.app_config
    }

    /// Apply a live [`ThemeMode`] change and mark all active surfaces dirty for immediate redraw.
    fn apply_theme_mode(&mut self, mode: ThemeMode) {
        if theme::theme_mode() == mode {
            return;
        }
        theme::set_theme_mode(mode);
        if let Some(ov) = &mut self.overlay {
            for mon in &mut ov.monitors {
                mon.needs_redraw = true;
            }
        }
        for pin in &mut self.pins {
            if let Some(surf) = &mut pin.surface {
                surf.needs_redraw = true;
            }
        }
        if let Some(tb) = &mut self.pin_toolbar {
            tb.needs_redraw = true;
        }
        if let Some(menu) = &mut self.context_menu {
            menu.needs_redraw = true;
        }
        if let Some(rec) = &mut self.active_recording {
            rec.hud.needs_redraw = true;
        }
        if let Some(sess) = &mut self.scroll_session {
            sess.hud.needs_redraw = true;
        }
        self.redraw_dirty_surfaces();
        let _ = self.conn.flush();
    }

    fn persist_style_if_changed(&mut self, style: AnnotationStyle, recent_fonts: Vec<String>) {
        let next = PersistedStyle {
            style,
            recent_fonts,
        }
        .sanitized();
        if self.persisted_style != next {
            self.persisted_style = next;
            if let Err(err) =
                crate::annotate::save_persisted_style(&self.style_path, &self.persisted_style)
            {
                eprintln!("scene: failed to persist annotation style: {err}");
            }
        }
    }

    fn viewporter_proxy(&self) -> Option<&WpViewporter> {
        self.viewporter.as_ref().and_then(|g| g.get().ok())
    }

    fn fractional_scale_proxy(&self) -> Option<&WpFractionalScaleManagerV1> {
        self.fractional_scale_mgr
            .as_ref()
            .and_then(|g| g.get().ok())
    }

    fn cleanup(&mut self) {
        self.disable_ime();
        self.close_context_menu();
        self.close_pin_toolbar();
        self.close_overlay();
        self.cancel_scroll_session();
        if let Some(mut rec) = self.active_recording.take() {
            rec.hud.destroy();
            rec.recorder.cancel();
        }
        for pin in &mut self.pins {
            pin.destroy();
        }
        self.pins.clear();
        if let Some(ti) = self.text_input.take() {
            ti.destroy();
        }
        if let Some(csd) = self.cursor_shape_device.take() {
            csd.destroy();
        }
        if let Some(rp) = self.relative_pointer.take() {
            rp.destroy();
        }
        if let Some(kbd) = self.keyboard.take() {
            kbd.release();
        }
        if let Some(ptr) = self.pointer.take() {
            ptr.release();
        }
        if let Some(tray) = self.tray.as_mut() {
            tray.shutdown();
        }
    }

    fn sync_tray(&self) {
        if let Some(tray) = &self.tray {
            let ghost_count = self.pins.iter().filter(|p| p.transform.ghost).count();
            let (recording, recording_paused, recording_elapsed_secs) =
                if let Some(rec) = &self.active_recording {
                    let st = rec.recorder.status();
                    (true, st.paused, st.elapsed.as_secs())
                } else {
                    (false, false, 0)
                };
            tray.update(TraySnapshot {
                pin_count: self.pins.len(),
                ghost_count,
                pins_hidden: self.pins_hidden,
                history_count: self.history.len(),
                recording,
                recording_paused,
                recording_elapsed_secs,
                capture_show_cursor: self.capture_show_cursor,
                scrolling: self.scroll_session.is_some(),
            });
        }
    }

    fn status(&self) -> DaemonStatus {
        let (recording, recording_paused, recording_elapsed_secs) =
            if let Some(rec) = &self.active_recording {
                let st = rec.recorder.status();
                (true, st.paused, st.elapsed.as_secs())
            } else {
                (false, false, 0)
            };
        DaemonStatus {
            running: true,
            pid: std::process::id(),
            pin_count: self.pins.len(),
            ghost_count: self.pins.iter().filter(|p| p.transform.ghost).count(),
            hidden: self.pins_hidden,
            overlay_active: self.overlay.is_some(),
            history_count: self.history.len(),
            recording,
            recording_paused,
            recording_elapsed_secs,
            capture_show_cursor: self.capture_show_cursor,
            scrolling: self.scroll_session.is_some(),
        }
    }

    fn push_history(
        &mut self,
        kind: HistoryKind,
        label: impl Into<String>,
        image: RgbaImage,
        doc: &AnnotationDoc,
        logical_size: (u32, u32),
    ) {
        let annotations_json = if doc.is_empty() {
            None
        } else {
            doc.to_json().ok()
        };
        let id = self.history.push(kind, label, image, annotations_json);
        self.history_logical_sizes.insert(id, logical_size);
        // Prune evicted IDs to keep the logical-size side-map bounded.
        self.history_logical_sizes
            .retain(|&k, _| self.history.get(k).is_some());
        self.sync_tray();
    }

    fn close_overlay(&mut self) {
        if self
            .overlay
            .as_ref()
            .is_some_and(|ov| ov.editor.is_text_editing() || ov.editor.is_font_picker_open())
        {
            self.disable_ime();
        }
        self.pending_close_overlay_on_pin = None;
        self.active_record_countdown = None;
        self.active_scroll_countdown = None;
        if let Some(mut ov) = self.overlay.take() {
            ov.destroy();
            let _ = self.conn.flush();
        }
    }

    fn close_context_menu(&mut self) {
        if let Some(mut menu) = self.context_menu.take() {
            menu.destroy();
            let _ = self.conn.flush();
        }
    }

    fn close_pin_toolbar(&mut self) {
        if let Some(mut tb) = self.pin_toolbar.take() {
            tb.destroy();
            let _ = self.conn.flush();
        }
    }

    // ── Cursor shape (`wp_cursor_shape_v1`) ──────────────────────────────────

    fn set_cursor_shape(&mut self, surface: &wl_surface::WlSurface, shape: Shape) {
        if self
            .current_cursor_shape
            .as_ref()
            .is_some_and(|(s, sh)| s == surface && *sh == shape)
        {
            return;
        }
        let (Some(serial), Some(dev)) =
            (self.pointer_enter_serial, self.cursor_shape_device.as_ref())
        else {
            return;
        };
        dev.set_shape(serial, shape);
        self.current_cursor_shape = Some((surface.clone(), shape));
        let _ = self.conn.flush();
    }

    fn compute_cursor_shape(&self, surface: &wl_surface::WlSurface, pos: (f64, f64)) -> Shape {
        if let Some(sess) = &self.scroll_session
            && sess.hud.wl_surface() == surface
        {
            return sess.hud.cursor_shape_at(pos);
        }
        if let Some(rec) = &self.active_recording
            && rec.hud.wl_surface() == surface
        {
            return rec.hud.cursor_shape_at(pos);
        }
        if let Some(ov) = &self.overlay
            && let Some(mon_idx) = ov.monitor_index_for_surface(surface)
        {
            return ov.cursor_shape_at(mon_idx, pos);
        }
        if let Some(tb) = &self.pin_toolbar
            && tb.wl_surface() == surface
        {
            if let Some(pin) = self.pins.iter().find(|p| p.id == tb.pin_id) {
                let st = pin.editor.toolbar_state();
                return tb.cursor_shape_at(&st, pin.editor.toolbar_drag, pos);
            }
            return Shape::Default;
        }
        if let Some(menu) = &self.context_menu
            && menu.wl_surface() == surface
        {
            return if menu.hit_test(pos).is_some() {
                Shape::Pointer
            } else {
                Shape::Default
            };
        }
        if let Some(pin) = self.pins.iter().find(|p| p.matches_surface(surface)) {
            return pin.cursor_shape_at(pos);
        }
        Shape::Default
    }

    fn refresh_cursor_shape_for(&mut self, surface: &wl_surface::WlSurface, pos: (f64, f64)) {
        let shape = self.compute_cursor_shape(surface, pos);
        self.set_cursor_shape(surface, shape);
    }

    fn refresh_cursor_at_last_pointer(&mut self) {
        if let Some((surface, pos)) = self.last_pointer_surface.clone() {
            self.refresh_cursor_shape_for(&surface, pos);
        }
    }
}
