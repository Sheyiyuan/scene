//! Wayland daemon main loop, SCTK protocol dispatch, Fcitx5 `zwp_text_input_v3` IME bridge,
//! in-memory history ring, and unified semantic action router.

pub mod editor;
pub mod overlay;
pub mod pin;
pub mod record_hud;
pub mod toolbar;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use calloop::{
    EventLoop, LoopHandle,
    channel::Event as ChannelEvent,
    timer::{TimeoutAction, Timer},
};
use calloop_wayland_source::WaylandSource;
use serde_json::json;
use skypath_core::{DisplayInfo, ScreenRect};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    data_device_manager::{
        DataDeviceManagerState, WritePipe,
        data_device::{DataDevice, DataDeviceHandler},
        data_offer::DataOfferHandler,
        data_source::DataSourceHandler,
    },
    delegate_compositor, delegate_data_device, delegate_keyboard, delegate_layer, delegate_output,
    delegate_pointer, delegate_registry, delegate_seat, delegate_shm, delegate_simple,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState, SimpleGlobal},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{
            BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind, PointerHandler,
        },
    },
    shell::{
        WaylandSurface,
        wlr_layer::{
            KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
            LayerSurfaceConfigure, SurfaceKind,
        },
    },
    shm::{Shm, ShmHandler},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::registry_queue_init,
    protocol::{
        wl_callback, wl_data_device_manager::DndAction, wl_data_source::WlDataSource, wl_keyboard,
        wl_output, wl_pointer, wl_seat, wl_surface,
    },
};
use wayland_protocols::wp::{
    cursor_shape::v1::client::{
        wp_cursor_shape_device_v1::{self, Shape, WpCursorShapeDeviceV1},
        wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
    },
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    relative_pointer::zv1::client::{
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
    },
    text_input::zv3::client::{
        zwp_text_input_manager_v3::ZwpTextInputManagerV3,
        zwp_text_input_v3::{self, ChangeCause, ContentHint, ContentPurpose, ZwpTextInputV3},
    },
    viewporter::client::{
        wp_viewport::{self, WpViewport},
        wp_viewporter::WpViewporter,
    },
};

use crate::{
    action::{Action, ActionScope, KeyStroke, Keymap},
    annotate::{self, AnnotationDoc, AnnotationStyle, AnnotationTool, PersistedStyle},
    clipboard::{self, ClipboardContent, WaylandClipboard},
    config::{AppConfig, RecordConfig},
    geometry::{LayerDragTarget, MonitorRect, RectI, resolve_layer_drag},
    history::{HistoryKind, HistoryStore},
    image_io::{self, RgbaImage},
    ime::{CaretRectLogical, TextInputState},
    protocol::{
        self, AnnotateSource, CaptureCommand, CaptureDelivery, CaptureMode, DaemonRequest,
        DaemonStatus, ERR_INTERNAL_ERROR, IncomingRpc, PinSource, PinSummary, RecordCommand,
        RpcResult, base64_decode,
    },
    record::{self, RecordCompletion, RecordError, RecordOptions, RecorderHandle},
    session::{CaptureSession, captures_cover_monitors, detect_combined_workspace},
    shortcuts,
    text::TextEngine,
    tray::{TrayHandle, TraySnapshot},
};

use self::{
    editor::{EditorPointerEvent, FontKeyOutcome, TextKeyOutcome},
    overlay::{CaptureOverlay, OverlayMonitor, OverlayPointerOutcome},
    pin::{ContextMenu, PIN_SHADOW_PAD, PinToolbarSurface, PinWindow, scroll_steps},
    record_hud::{RecordHud, RecordHudAction},
    toolbar::{ToolbarAction, ToolbarHit},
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
    Overlay(usize),
    Pin(u64),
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
        "scene: daemon started (wp_cursor_shape_v1={}, zwp_text_input_v3={}, zwp_relative_pointer_v1={}, wp_fractional_scale_v1={})",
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
    let (tray_tx, tray_rx) = calloop::channel::channel::<Action>();
    let tray = match TrayHandle::spawn(tray_tx) {
        Ok(handle) => Some(handle),
        Err(err) => {
            eprintln!("scene: system tray unavailable ({err}); continuing without tray");
            None
        }
    };

    // 3. XDG GlobalShortcuts portal listener (best-effort, runs on background thread).
    let (shortcut_tx, shortcut_rx) = calloop::channel::channel::<Action>();
    shortcuts::spawn_global_shortcuts(shortcut_tx);

    // 4. Asynchronous screen recording completion channel (never blocks the Wayland loop).
    let (record_done_tx, record_done_rx) =
        calloop::channel::channel::<(u64, Result<RecordCompletion, RecordError>)>();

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
        session: CaptureSession::new(),
        reauth_attempted_topology: None,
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
        if let ChannelEvent::Msg(action) = evt {
            app.dispatch_action(action, None);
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
    session: CaptureSession,
    reauth_attempted_topology: Option<Vec<(i32, i32, i32, i32)>>,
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

    exit: bool,
}

impl DaemonState {
    /// Loaded application configuration (`config.toml`).
    pub fn app_config(&self) -> &AppConfig {
        &self.app_config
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

    // ── Fcitx5 `zwp_text_input_v3` IME lifecycle ─────────────────────────────

    fn active_text_target(&self) -> Option<ActiveTextTarget> {
        if let Some(ov) = &self.overlay
            && let Some(mon_idx) = ov.selected_monitor_idx()
        {
            if ov.editor.is_font_picker_open() {
                return Some(ActiveTextTarget::OverlayFontSearch(mon_idx));
            }
            if ov.editor.is_text_editing() {
                return Some(ActiveTextTarget::Overlay(mon_idx));
            }
        }
        for pin in &self.pins {
            if !pin.annotating {
                continue;
            }
            if pin.editor.is_font_picker_open() {
                return Some(ActiveTextTarget::PinFontSearch(pin.id));
            }
            if pin.editor.is_text_editing() {
                return Some(ActiveTextTarget::Pin(pin.id));
            }
        }
        None
    }

    fn surface_for_text_target(&self, target: ActiveTextTarget) -> Option<wl_surface::WlSurface> {
        match target {
            ActiveTextTarget::OverlayFontSearch(idx) | ActiveTextTarget::Overlay(idx) => self
                .overlay
                .as_ref()
                .and_then(|ov| ov.monitors.get(idx))
                .map(|m| m.wl_surface().clone()),
            ActiveTextTarget::PinFontSearch(pin_id) => self
                .pin_toolbar
                .as_ref()
                .filter(|tb| tb.pin_id == pin_id)
                .map(|tb| tb.wl_surface().clone()),
            ActiveTextTarget::Pin(pin_id) => self
                .pins
                .iter()
                .find(|p| p.id == pin_id)
                .and_then(|p| p.wl_surface().cloned()),
        }
    }

    fn active_text_input(&self) -> Option<&TextInputState> {
        match self.active_text_target()? {
            ActiveTextTarget::OverlayFontSearch(_) => self
                .overlay
                .as_ref()
                .map(|ov| &ov.editor.font_picker.search),
            ActiveTextTarget::PinFontSearch(pin_id) => self
                .pins
                .iter()
                .find(|p| p.id == pin_id)
                .map(|p| &p.editor.font_picker.search),
            ActiveTextTarget::Overlay(_) => self
                .overlay
                .as_ref()
                .and_then(|ov| ov.editor.text_session.as_ref().map(|ts| &ts.ime)),
            ActiveTextTarget::Pin(pin_id) => self
                .pins
                .iter()
                .find(|p| p.id == pin_id)
                .and_then(|p| p.editor.text_session.as_ref().map(|ts| &ts.ime)),
        }
    }

    fn active_text_input_mut(&mut self) -> Option<&mut TextInputState> {
        match self.active_text_target()? {
            ActiveTextTarget::OverlayFontSearch(_) => self
                .overlay
                .as_mut()
                .map(|ov| &mut ov.editor.font_picker.search),
            ActiveTextTarget::PinFontSearch(pin_id) => self
                .pins
                .iter_mut()
                .find(|p| p.id == pin_id)
                .map(|p| &mut p.editor.font_picker.search),
            ActiveTextTarget::Overlay(_) => self
                .overlay
                .as_mut()
                .and_then(|ov| ov.editor.text_session.as_mut().map(|ts| &mut ts.ime)),
            ActiveTextTarget::Pin(pin_id) => self
                .pins
                .iter_mut()
                .find(|p| p.id == pin_id)
                .and_then(|p| p.editor.text_session.as_mut().map(|ts| &mut ts.ime)),
        }
    }

    fn current_caret_rect_fallback(&self, target: ActiveTextTarget) -> CaretRectLogical {
        match target {
            ActiveTextTarget::OverlayFontSearch(idx) => {
                if let Some(ov) = &self.overlay {
                    if let Some(rect) = ov.editor.font_picker.last_caret_rect {
                        return rect;
                    }
                    if let Some((sel_idx, sel_rect)) = ov.active_selection()
                        && sel_idx == idx
                        && let Some((sx, sy, _, sh)) =
                            ov.toolbar_layout(idx, sel_rect).font_search_rect()
                    {
                        return CaretRectLogical::new(
                            (sx + 24.0).round() as i32,
                            sy.round() as i32,
                            2,
                            sh.round().max(18.0) as i32,
                        );
                    }
                }
            }
            ActiveTextTarget::PinFontSearch(pin_id) => {
                if let Some(pin) = self.pins.iter().find(|p| p.id == pin_id) {
                    if let Some(rect) = pin.editor.font_picker.last_caret_rect {
                        return rect;
                    }
                    if let Some(tb) = &self.pin_toolbar
                        && tb.pin_id == pin_id
                    {
                        let st = pin.editor.toolbar_state();
                        if let Some((sx, sy, _, sh)) = tb.layout(&st).font_search_rect() {
                            return CaretRectLogical::new(
                                (sx + 24.0).round() as i32,
                                sy.round() as i32,
                                2,
                                sh.round().max(18.0) as i32,
                            );
                        }
                    }
                }
            }
            ActiveTextTarget::Overlay(_) => {
                if let Some(ov) = &self.overlay
                    && let Some(ts) = &ov.editor.text_session
                {
                    if let Some(rect) = ts.last_caret_rect {
                        return rect;
                    }
                    if let Some((_, rect)) = ov.active_selection() {
                        let h = (ts.style.font_size * 1.35).round().max(16.0) as i32;
                        return CaretRectLogical::new(
                            rect.x + ts.canvas_x.round() as i32,
                            rect.y + ts.canvas_y.round() as i32,
                            2,
                            h,
                        );
                    }
                }
            }
            ActiveTextTarget::Pin(pin_id) => {
                if let Some(pin) = self.pins.iter().find(|p| p.id == pin_id)
                    && let Some(ts) = &pin.editor.text_session
                {
                    if let Some(rect) = ts.last_caret_rect {
                        return rect;
                    }
                    let pad = pin.transform.shadow_pad as f32;
                    let zoom = pin.transform.zoom;
                    let h = (ts.style.font_size * 1.35 * zoom).round().max(16.0) as i32;
                    return CaretRectLogical::new(
                        (pad + ts.canvas_x * zoom).round() as i32,
                        (pad + ts.canvas_y * zoom).round() as i32,
                        2,
                        h,
                    );
                }
            }
        }
        CaretRectLogical::new(16, 16, 2, 22)
    }

    fn enable_ime_for_active_editor(&mut self) {
        let Some(target) = self.active_text_target() else {
            return;
        };
        let Some(target_surface) = self.surface_for_text_target(target) else {
            return;
        };
        if self.ime_entered_surface.as_ref() != Some(&target_surface) {
            return;
        }
        let Some(ti) = self.text_input.clone() else {
            return;
        };

        let caret = self.current_caret_rect_fallback(target);
        let surrounding = match self.active_text_input_mut() {
            Some(ime) => {
                ime.ime_entered = true;
                ime.ime_enabled = true;
                ime.surrounding_text_window()
            }
            None => return,
        };

        ti.enable();
        ti.set_content_type(ContentHint::None, ContentPurpose::Normal);
        ti.set_surrounding_text(surrounding.0.clone(), surrounding.1, surrounding.2);
        ti.set_cursor_rectangle(caret.x, caret.y, caret.w, caret.h);
        ti.commit();

        if let Some(ime) = self.active_text_input_mut() {
            ime.record_client_commit();
        }
        self.ime_enabled_surface = Some(target_surface.clone());
        self.last_sent_surrounding = Some(surrounding);
        self.last_sent_cursor_rect = Some(caret);

        // Required by text-input-v3 v2 so committed cursor_rectangle applies on the surface.
        target_surface.commit();
        let _ = self.conn.flush();
    }

    fn disable_ime(&mut self) {
        if let Some(ov) = &mut self.overlay {
            let _ = ov.editor.font_picker.search.on_disable();
            if let Some(ts) = &mut ov.editor.text_session {
                let _ = ts.ime.on_disable();
            }
        }
        for pin in &mut self.pins {
            let _ = pin.editor.font_picker.search.on_disable();
            if let Some(ts) = &mut pin.editor.text_session {
                let _ = ts.ime.on_disable();
            }
        }
        self.last_sent_cursor_rect = None;
        self.last_sent_surrounding = None;

        if let Some(prev_surface) = self.ime_enabled_surface.take() {
            if let Some(ti) = &self.text_input {
                ti.disable();
                ti.commit();
                if let Some(ime) = self.active_text_input_mut() {
                    ime.record_client_commit();
                }
            }
            prev_surface.commit();
            let _ = self.conn.flush();
        }
    }

    /// Cleanly disable IME on the previous target and re-enable it on the newly active target
    /// (font search input when font picker opens, or active [`TextEditSession`] when it closes).
    fn retarget_ime_after_font_picker_toggle(&mut self) {
        self.disable_ime();
        if let Some(target) = self.active_text_target() {
            self.redraw_active_text_surface_now(target);
            self.enable_ime_for_active_editor();
        }
    }

    fn sync_ime_state(&mut self, change_cause: Option<ChangeCause>, force_surface_commit: bool) {
        let Some(target) = self.active_text_target() else {
            return;
        };
        let Some(target_surface) = self.surface_for_text_target(target) else {
            return;
        };
        if self.ime_entered_surface.as_ref() != Some(&target_surface)
            || self.ime_enabled_surface.as_ref() != Some(&target_surface)
        {
            return;
        }
        let Some(ti) = self.text_input.clone() else {
            return;
        };

        let caret = self.current_caret_rect_fallback(target);
        let surrounding = match self.active_text_input() {
            Some(ime) if ime.ime_enabled => ime.surrounding_text_window(),
            _ => return,
        };

        let surrounding_changed = self.last_sent_surrounding.as_ref() != Some(&surrounding);
        let caret_changed = self.last_sent_cursor_rect != Some(caret);
        if !surrounding_changed && !caret_changed && change_cause.is_none() {
            return;
        }

        if surrounding_changed {
            ti.set_surrounding_text(surrounding.0.clone(), surrounding.1, surrounding.2);
            self.last_sent_surrounding = Some(surrounding);
        }
        if let Some(cause) = change_cause {
            ti.set_text_change_cause(cause);
        }
        if caret_changed {
            ti.set_cursor_rectangle(caret.x, caret.y, caret.w, caret.h);
            self.last_sent_cursor_rect = Some(caret);
        }
        ti.commit();
        if let Some(ime) = self.active_text_input_mut() {
            ime.record_client_commit();
        }
        if force_surface_commit {
            target_surface.commit();
            let _ = self.conn.flush();
        }
    }

    fn on_caret_tick(&mut self) {
        if let Some(ov) = &mut self.overlay {
            let mut dirty = false;
            if let Some(ts) = &mut ov.editor.text_session {
                let vis = ts.caret_visible_now();
                if vis != ts.last_caret_visible {
                    ts.last_caret_visible = vis;
                    dirty = true;
                }
            }
            if ov.editor.font_picker.open {
                let vis = ov.editor.font_picker.caret_visible_now();
                if vis != ov.editor.font_picker.last_caret_visible {
                    ov.editor.font_picker.last_caret_visible = vis;
                    dirty = true;
                }
            }
            if dirty && let Some(idx) = ov.selected_monitor_idx() {
                ov.mark_dirty(idx);
            }
        }
        let mut dirty_toolbar_pin: Option<u64> = None;
        for pin in &mut self.pins {
            if !pin.annotating {
                continue;
            }
            if let Some(ts) = &mut pin.editor.text_session {
                let vis = ts.caret_visible_now();
                if vis != ts.last_caret_visible {
                    ts.last_caret_visible = vis;
                    pin.mark_dirty();
                }
            }
            if pin.editor.font_picker.open {
                let vis = pin.editor.font_picker.caret_visible_now();
                if vis != pin.editor.font_picker.last_caret_visible {
                    pin.editor.font_picker.last_caret_visible = vis;
                    dirty_toolbar_pin = Some(pin.id);
                }
            }
        }
        if let Some(pid) = dirty_toolbar_pin
            && let Some(tb) = &mut self.pin_toolbar
            && tb.pin_id == pid
        {
            tb.needs_redraw = true;
        }
        let mut need_tray_sync = false;
        if let Some(rec) = &mut self.active_recording {
            let status = rec.recorder.status();
            rec.hud
                .update_status(status.elapsed, status.paused, rec.finalizing);
            let secs = status.elapsed.as_secs();
            if secs != rec.last_synced_secs || status.paused != rec.last_synced_paused {
                rec.last_synced_secs = secs;
                rec.last_synced_paused = status.paused;
                need_tray_sync = true;
            }
        }
        if need_tray_sync {
            self.sync_tray();
        }
    }

    fn redraw_active_text_surface_now(&mut self, target: ActiveTextTarget) {
        match target {
            ActiveTextTarget::OverlayFontSearch(idx) | ActiveTextTarget::Overlay(idx) => {
                if let Some(ov) = &mut self.overlay
                    && let Some(mon) = ov.monitors.get_mut(idx)
                {
                    mon.needs_redraw = true;
                    if mon.configured && !mon.frame_pending {
                        ov.draw_monitor(idx, &self.keymap, &mut self.text_engine, &self.qh);
                    }
                }
            }
            ActiveTextTarget::PinFontSearch(pin_id) => {
                if let Some(tb) = &mut self.pin_toolbar
                    && tb.pin_id == pin_id
                {
                    tb.needs_redraw = true;
                    if tb.configured
                        && !tb.frame_pending
                        && let Some(pin_idx) = self.pins.iter().position(|p| p.id == pin_id)
                    {
                        let st = self.pins[pin_idx].editor.toolbar_state();
                        let caret = tb.draw(&st, &self.keymap, &mut self.text_engine, &self.qh);
                        if let Some(rect) = caret {
                            self.pins[pin_idx].editor.font_picker.last_caret_rect = Some(rect);
                        }
                    }
                }
            }
            ActiveTextTarget::Pin(pin_id) => {
                if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                    pin.mark_dirty();
                    let can_draw = pin
                        .surface
                        .as_ref()
                        .is_some_and(|s| s.configured && !s.frame_pending);
                    if can_draw {
                        pin.draw(&self.keymap, &mut self.text_engine, &self.qh);
                    }
                }
            }
        }
    }

    // ── Clipboard & File I/O ─────────────────────────────────────────────────

    fn write_clipboard(&mut self, content: ClipboardContent, serial: Option<u32>) {
        if let (Some(serial), Some(data_device)) = (serial, self.data_device.as_ref()) {
            self.clipboard.offer_selection(
                &self.data_device_mgr,
                data_device,
                &self.qh,
                serial,
                content,
            );
            let _ = self.conn.flush();
        } else if let Err(err) = clipboard::write_external(&content) {
            eprintln!("scene: external clipboard write failed: {err}");
        }
    }

    fn copy_image_to_clipboard(&mut self, image: &RgbaImage, serial: Option<u32>) {
        match image.encode_png() {
            Ok(bytes) => self.write_clipboard(ClipboardContent::Png(bytes), serial),
            Err(err) => eprintln!("scene: failed to encode PNG for clipboard: {err}"),
        }
    }

    fn copy_file_uri_to_clipboard(&mut self, path: &Path, serial: Option<u32>) {
        if let (Some(serial), Some(data_device)) = (serial, self.data_device.as_ref()) {
            self.clipboard
                .set_file_uri(&self.data_device_mgr, data_device, &self.qh, serial, path);
            let _ = self.conn.flush();
        } else if let Err(err) = clipboard::copy_file_uri(path) {
            eprintln!("scene: external file URI clipboard write failed: {err}");
        }
    }

    fn save_image_silent(
        &self,
        image: &RgbaImage,
        explicit_path: Option<PathBuf>,
    ) -> Result<PathBuf, String> {
        let path = explicit_path.unwrap_or_else(image_io::default_save_path);
        image_io::save_png(&path, image).map_err(|e| format!("failed to save PNG: {e}"))
    }

    fn save_image_as(&self, image: &RgbaImage) {
        match image.encode_png() {
            Ok(bytes) => {
                let suggested = image_io::suggested_save_filename();
                image_io::save_as_dialog(&suggested, bytes);
            }
            Err(err) => eprintln!("scene: failed to encode PNG for save-as: {err}"),
        }
    }

    // ── Unified semantic action router ───────────────────────────────────────

    /// Unified semantic action router shared across tray, global shortcuts, CLI, overlay, and pins.
    pub fn dispatch_action(&mut self, action: Action, serial: Option<u32>) {
        match action {
            // ── Global actions ───────────────────────────────────────────────
            Action::CaptureRegion => {
                let _ = self.start_capture(
                    CaptureCommand {
                        mode: CaptureMode::Region,
                        delay_secs: 0,
                        delivery: CaptureDelivery::Interactive,
                        show_cursor: None,
                    },
                    serial,
                );
            }
            Action::CaptureWindow => {
                let _ = self.start_capture(
                    CaptureCommand {
                        mode: CaptureMode::Window,
                        delay_secs: 0,
                        delivery: CaptureDelivery::Interactive,
                        show_cursor: None,
                    },
                    serial,
                );
            }
            Action::CaptureScreen => {
                let _ = self.start_capture(
                    CaptureCommand {
                        mode: CaptureMode::Screen,
                        delay_secs: 0,
                        delivery: CaptureDelivery::Interactive,
                        show_cursor: None,
                    },
                    serial,
                );
            }
            Action::CaptureDelay3s => {
                let _ = self.start_capture(
                    CaptureCommand {
                        mode: CaptureMode::Region,
                        delay_secs: 3,
                        delivery: CaptureDelivery::Interactive,
                        show_cursor: None,
                    },
                    serial,
                );
            }
            Action::CaptureCursorToggle => {
                self.capture_show_cursor = !self.capture_show_cursor;
                eprintln!(
                    "scene: screenshot cursor capture {}",
                    if self.capture_show_cursor {
                        "enabled"
                    } else {
                        "disabled"
                    }
                );
                self.sync_tray();
            }
            Action::RecordRegion => {
                if let Err(err) = self.start_record_command(RecordCommand {
                    mode: CaptureMode::Region,
                    ..RecordCommand::default()
                }) {
                    eprintln!("scene: {err}");
                }
            }
            Action::RecordScreen => {
                if let Err(err) = self.start_record_command(RecordCommand {
                    mode: CaptureMode::Screen,
                    ..RecordCommand::default()
                }) {
                    eprintln!("scene: {err}");
                }
            }
            Action::RecordStop => {
                if let Err(err) = self.stop_recording(serial) {
                    eprintln!("scene: {err}");
                }
            }
            Action::RecordPauseToggle => {
                if let Err(err) = self.toggle_pause_recording() {
                    eprintln!("scene: {err}");
                }
            }
            Action::RecordCancel => {
                if let Err(err) = self.cancel_recording() {
                    eprintln!("scene: {err}");
                }
            }
            Action::PinClipboard => {
                if let Err(err) = self.pin_from_source(PinSource::Clipboard) {
                    eprintln!("scene: pin clipboard failed: {err}");
                }
            }
            Action::PinReopenLast => {
                if let Err(err) = self.pin_from_source(PinSource::Last) {
                    eprintln!("scene: reopen last failed: {err}");
                }
            }
            Action::PinsToggle => {
                if self.pins_hidden {
                    self.show_all_pins();
                } else {
                    self.hide_all_pins();
                }
            }
            Action::PinsHide => self.hide_all_pins(),
            Action::PinsShow => self.show_all_pins(),
            Action::PinsUnghost => self.unghost_all_pins(),
            Action::PinsClear => self.clear_all_pins(),
            Action::ReauthDisplays => {
                if let Err(err) = self.reauthorize_displays() {
                    eprintln!("scene: {err}");
                }
            }
            Action::Quit => {
                self.exit = true;
            }

            // ── Overlay actions ──────────────────────────────────────────────
            Action::OverlayCopy => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::Deliver(Action::OverlayCopy, serial));
                    return;
                }
                let selection = self
                    .overlay
                    .as_mut()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let rendered = annotate::render_onto_rgba(
                        &sel.image,
                        sel.logical_rect.w as f32,
                        sel.logical_rect.h as f32,
                        &sel.doc,
                        &mut self.text_engine,
                    );
                    self.copy_image_to_clipboard(&rendered, serial);
                    self.push_history(
                        HistoryKind::Capture,
                        sel.label,
                        sel.image,
                        &sel.doc,
                        (sel.logical_rect.w, sel.logical_rect.h),
                    );
                    self.close_overlay();
                }
            }
            Action::OverlayPin => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::Deliver(Action::OverlayPin, serial));
                    return;
                }
                let selection = self
                    .overlay
                    .as_mut()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let scale = if sel.display.scale.is_finite() && sel.display.scale > 0.1 {
                        Some(sel.display.scale)
                    } else {
                        None
                    };
                    match self.spawn_pin_exact(
                        sel.label,
                        sel.image,
                        sel.doc,
                        (sel.logical_rect.x - PIN_SHADOW_PAD) as f64,
                        (sel.logical_rect.y - PIN_SHADOW_PAD) as f64,
                        sel.logical_rect.w,
                        sel.logical_rect.h,
                        1.0,
                        sel.output,
                        scale,
                    ) {
                        Ok(pin_id) => {
                            self.pending_close_overlay_on_pin = Some(pin_id);
                        }
                        Err(err) => {
                            eprintln!("scene: failed to create pin from overlay: {err}");
                            self.close_overlay();
                        }
                    }
                }
            }
            Action::OverlaySave => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::Deliver(Action::OverlaySave, serial));
                    return;
                }
                let explicit_path = self.overlay.as_ref().and_then(|ov| match &ov.delivery {
                    CaptureDelivery::Save(p) => Some(p.clone()),
                    _ => None,
                });
                let selection = self
                    .overlay
                    .as_mut()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let rendered = annotate::render_onto_rgba(
                        &sel.image,
                        sel.logical_rect.w as f32,
                        sel.logical_rect.h as f32,
                        &sel.doc,
                        &mut self.text_engine,
                    );
                    if let Err(err) = self.save_image_silent(&rendered, explicit_path) {
                        eprintln!("scene: {err}");
                    }
                    self.push_history(
                        HistoryKind::Capture,
                        sel.label,
                        sel.image,
                        &sel.doc,
                        (sel.logical_rect.w, sel.logical_rect.h),
                    );
                    self.close_overlay();
                }
            }
            Action::OverlaySaveAs => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::Deliver(
                        Action::OverlaySaveAs,
                        serial,
                    ));
                    return;
                }
                let selection = self
                    .overlay
                    .as_mut()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let rendered = annotate::render_onto_rgba(
                        &sel.image,
                        sel.logical_rect.w as f32,
                        sel.logical_rect.h as f32,
                        &sel.doc,
                        &mut self.text_engine,
                    );
                    self.save_image_as(&rendered);
                    self.push_history(
                        HistoryKind::Capture,
                        sel.label,
                        sel.image,
                        &sel.doc,
                        (sel.logical_rect.w, sel.logical_rect.h),
                    );
                    self.close_overlay();
                }
            }
            Action::OverlayColorCopy => {
                let color = self
                    .overlay
                    .as_ref()
                    .and_then(CaptureOverlay::current_color_string);
                if let Some(color_str) = color {
                    self.write_clipboard(ClipboardContent::Text(color_str), serial);
                    self.close_overlay();
                }
            }
            Action::OverlayColorFormatToggle => {
                if let Some(ov) = &mut self.overlay {
                    ov.toggle_color_format();
                }
            }
            Action::OverlayCancel => {
                if let Some(ov) = &mut self.overlay
                    && ov.close_record_popover()
                {
                    ov.mark_all_dirty();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                if let Some(ov) = &mut self.overlay
                    && ov.editor.close_font_picker()
                {
                    ov.mark_all_dirty();
                    self.retarget_ime_after_font_picker_toggle();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                if let Some(ov) = &mut self.overlay
                    && ov.editor.cancel_eyedropper()
                {
                    ov.mark_all_dirty();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
                self.close_overlay();
            }
            Action::OverlayNudgeUp => {
                if let Some(ov) = &mut self.overlay {
                    ov.nudge(0, -1, false);
                }
            }
            Action::OverlayNudgeDown => {
                if let Some(ov) = &mut self.overlay {
                    ov.nudge(0, 1, false);
                }
            }
            Action::OverlayNudgeLeft => {
                if let Some(ov) = &mut self.overlay {
                    ov.nudge(-1, 0, false);
                }
            }
            Action::OverlayNudgeRight => {
                if let Some(ov) = &mut self.overlay {
                    ov.nudge(1, 0, false);
                }
            }

            // ── Pin actions ──────────────────────────────────────────────────
            Action::PinCopy => {
                if let Some(pin_id) = self.target_pin_id() {
                    let committed =
                        self.pins
                            .iter_mut()
                            .find(|p| p.id == pin_id)
                            .is_some_and(|pin| {
                                let c = pin.editor.commit_text_session();
                                if c {
                                    pin.mark_dirty();
                                }
                                c
                            });
                    if committed {
                        self.disable_ime();
                    }
                    if let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) {
                        let img = self.pins[idx].export_image(&mut self.text_engine);
                        self.copy_image_to_clipboard(&img, serial);
                    }
                }
            }
            Action::PinSave => {
                if let Some(pin_id) = self.target_pin_id() {
                    let committed =
                        self.pins
                            .iter_mut()
                            .find(|p| p.id == pin_id)
                            .is_some_and(|pin| {
                                let c = pin.editor.commit_text_session();
                                if c {
                                    pin.mark_dirty();
                                }
                                c
                            });
                    if committed {
                        self.disable_ime();
                    }
                    if let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) {
                        let img = self.pins[idx].export_image(&mut self.text_engine);
                        if let Err(err) = self.save_image_silent(&img, None) {
                            eprintln!("scene: {err}");
                        }
                    }
                }
            }
            Action::PinSaveAs => {
                if let Some(pin_id) = self.target_pin_id() {
                    let committed =
                        self.pins
                            .iter_mut()
                            .find(|p| p.id == pin_id)
                            .is_some_and(|pin| {
                                let c = pin.editor.commit_text_session();
                                if c {
                                    pin.mark_dirty();
                                }
                                c
                            });
                    if committed {
                        self.disable_ime();
                    }
                    if let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) {
                        let img = self.pins[idx].export_image(&mut self.text_engine);
                        self.save_image_as(&img);
                    }
                }
            }
            Action::PinAnnotateToggle => {
                if let Some(pin_id) = self.target_pin_id() {
                    self.toggle_pin_annotate(pin_id);
                }
            }
            Action::PinGhostToggle => {
                if let Some(pin_id) = self.target_pin_id() {
                    let is_ann = self
                        .pins
                        .iter()
                        .find(|p| p.id == pin_id)
                        .is_some_and(|p| p.annotating);
                    if is_ann {
                        self.exit_pin_annotate(pin_id);
                    }
                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                        let next = !pin.transform.ghost;
                        pin.set_ghost(next, &self.compositor_state);
                    }
                    self.sync_tray();
                }
            }
            Action::PinResetZoom => {
                if let Some(pin_id) = self.target_pin_id() {
                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                        pin.reset_zoom(&self.compositor_state);
                    }
                    self.sync_pin_toolbar_if_active(pin_id);
                }
            }
            Action::PinFlipH => {
                if let Some(pin_id) = self.target_pin_id()
                    && let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id)
                {
                    pin.toggle_flip_h();
                }
            }
            Action::PinCollapseToggle => {
                if let Some(pin_id) = self.target_pin_id() {
                    let is_ann = self
                        .pins
                        .iter()
                        .find(|p| p.id == pin_id)
                        .is_some_and(|p| p.annotating);
                    if is_ann {
                        self.exit_pin_annotate(pin_id);
                    }
                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                        pin.toggle_collapse(&self.compositor_state);
                    }
                }
            }
            Action::PinClose => {
                if let Some(pin_id) = self.target_pin_id() {
                    let closed_font_picker = self
                        .pins
                        .iter_mut()
                        .find(|p| p.id == pin_id && p.annotating)
                        .is_some_and(|p| p.editor.close_font_picker());
                    if closed_font_picker {
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                        return;
                    }
                    let cancelled_eyedropper = self
                        .pins
                        .iter_mut()
                        .find(|p| p.id == pin_id && p.annotating)
                        .is_some_and(|p| {
                            let c = p.editor.cancel_eyedropper();
                            if c {
                                p.mark_dirty();
                            }
                            c
                        });
                    if cancelled_eyedropper {
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.refresh_cursor_at_last_pointer();
                        return;
                    }
                    self.remove_pin(pin_id);
                }
            }

            // ── Shared Annotate actions ──────────────────────────────────────
            Action::AnnotateToolSelect => self.dispatch_annotate_tool(AnnotationTool::Select),
            Action::AnnotateToolRect => self.dispatch_annotate_tool(AnnotationTool::Rect),
            Action::AnnotateToolEllipse => self.dispatch_annotate_tool(AnnotationTool::Ellipse),
            Action::AnnotateToolLine => self.dispatch_annotate_tool(AnnotationTool::Line),
            Action::AnnotateToolArrow => self.dispatch_annotate_tool(AnnotationTool::Arrow),
            Action::AnnotateToolPen => self.dispatch_annotate_tool(AnnotationTool::Freehand),
            Action::AnnotateToolHighlighter => {
                self.dispatch_annotate_tool(AnnotationTool::Highlighter)
            }
            Action::AnnotateToolStep => self.dispatch_annotate_tool(AnnotationTool::StepBadge),
            Action::AnnotateToolMosaic => self.dispatch_annotate_tool(AnnotationTool::Mosaic),
            Action::AnnotateToolLoupe => self.dispatch_annotate_tool(AnnotationTool::Loupe),
            Action::AnnotateToolText => self.dispatch_annotate_tool(AnnotationTool::Text),
            Action::AnnotateUndo => self.dispatch_annotate_undo(),
            Action::AnnotateRedo => self.dispatch_annotate_redo(),
            Action::AnnotateDelete => self.dispatch_annotate_delete(),

            // Reserved for M3 scrolling capture.
            Action::ScrollFinish | Action::ScrollCancel => {}
        }
    }

    fn dispatch_annotate_tool(&mut self, tool: AnnotationTool) {
        if let Some(ov) = &mut self.overlay {
            if ov.select_tool(tool) {
                self.disable_ime();
            }
            self.refresh_cursor_at_last_pointer();
            return;
        }
        if let Some(pin_id) = self.annotating_pin_id() {
            let mut ended = false;
            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                let was_font_open = pin.editor.is_font_picker_open();
                ended = pin.editor.select_tool(tool, false) || was_font_open;
                pin.mark_dirty();
            }
            if ended {
                self.disable_ime();
            }
            self.sync_pin_toolbar_if_active(pin_id);
            self.refresh_cursor_at_last_pointer();
        }
    }

    fn dispatch_annotate_undo(&mut self) {
        if let Some(ov) = &mut self.overlay {
            let was_font_open = ov.editor.close_font_picker();
            let ended = ov.editor.commit_text_session();
            if ov.editor.undo()
                && let Some(idx) = ov.selected_monitor_idx()
            {
                ov.mark_dirty(idx);
            }
            if ended || was_font_open {
                self.disable_ime();
            }
            return;
        }
        if let Some(pin_id) = self.annotating_pin_id() {
            let mut ended = false;
            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                let was_font_open = pin.editor.close_font_picker();
                ended = pin.editor.commit_text_session() || was_font_open;
                if pin.editor.undo() {
                    pin.mark_dirty();
                }
            }
            if ended {
                self.disable_ime();
            }
            self.sync_pin_toolbar_if_active(pin_id);
        }
    }

    fn dispatch_annotate_redo(&mut self) {
        if let Some(ov) = &mut self.overlay {
            let was_font_open = ov.editor.close_font_picker();
            let ended = ov.editor.commit_text_session();
            if ov.editor.redo()
                && let Some(idx) = ov.selected_monitor_idx()
            {
                ov.mark_dirty(idx);
            }
            if ended || was_font_open {
                self.disable_ime();
            }
            return;
        }
        if let Some(pin_id) = self.annotating_pin_id() {
            let mut ended = false;
            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                let was_font_open = pin.editor.close_font_picker();
                ended = pin.editor.commit_text_session() || was_font_open;
                if pin.editor.redo() {
                    pin.mark_dirty();
                }
            }
            if ended {
                self.disable_ime();
            }
            self.sync_pin_toolbar_if_active(pin_id);
        }
    }

    fn dispatch_annotate_delete(&mut self) {
        if let Some(ov) = &mut self.overlay {
            if ov.editor.delete_selected()
                && let Some(idx) = ov.selected_monitor_idx()
            {
                ov.mark_dirty(idx);
            }
            return;
        }
        if let Some(pin_id) = self.annotating_pin_id() {
            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id)
                && pin.editor.delete_selected()
            {
                pin.mark_dirty();
            }
            self.sync_pin_toolbar_if_active(pin_id);
        }
    }

    fn annotating_pin_id(&self) -> Option<u64> {
        self.pins.iter().find(|p| p.annotating).map(|p| p.id)
    }

    fn toggle_pin_annotate(&mut self, pin_id: u64) {
        let already = self
            .pins
            .iter()
            .find(|p| p.id == pin_id)
            .is_some_and(|p| p.annotating);
        if already {
            self.exit_pin_annotate(pin_id);
        } else {
            self.enter_pin_annotate(pin_id);
        }
    }

    fn enter_pin_annotate(&mut self, pin_id: u64) {
        self.close_context_menu();
        if let Some(prev_id) = self.annotating_pin_id() {
            if prev_id == pin_id {
                return;
            }
            self.exit_pin_annotate(prev_id);
        }

        let Some(pin_idx) = self.pins.iter().position(|p| p.id == pin_id) else {
            return;
        };
        {
            let pin = &mut self.pins[pin_idx];
            if pin.transform.ghost {
                pin.set_ghost(false, &self.compositor_state);
            }
            if pin.transform.collapsed {
                pin.toggle_collapse(&self.compositor_state);
            }
            pin.stop_drag();
            pin.annotating = true;
            pin.editor.set_default_style_and_recent(
                self.persisted_style.style.clone(),
                self.persisted_style.recent_fonts.clone(),
            );
            if pin.editor.active_tool.is_none() {
                pin.editor.active_tool = Some(AnnotationTool::Arrow);
            }
            pin.mark_dirty();
        }
        self.focused_pin_id = Some(pin_id);

        let mon_bounds = self.monitor_for_output(self.pins[pin_idx].output.as_ref());
        let tb_id = self.next_toolbar_id;
        self.next_toolbar_id += 1;
        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        match PinToolbarSurface::open_for_pin(
            tb_id,
            &self.pins[pin_idx],
            mon_bounds,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        ) {
            Ok(tb) => {
                self.pin_toolbar = Some(tb);
                let _ = self.conn.flush();
            }
            Err(err) => eprintln!("scene: failed to open pin annotation toolbar: {err}"),
        }
        self.sync_tray();
        self.refresh_cursor_at_last_pointer();
    }

    fn exit_pin_annotate(&mut self, pin_id: u64) {
        let mut ended_ime = false;
        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
            let closed_font = pin.editor.close_font_picker();
            let ended_text = pin.editor.commit_text_session();
            ended_ime = closed_font || ended_text;
            pin.annotating = false;
            pin.editor.draft = None;
            pin.editor.selected_item = None;
            pin.mark_dirty();
        }
        if ended_ime {
            self.disable_ime();
        }
        if self
            .pin_toolbar
            .as_ref()
            .is_some_and(|tb| tb.pin_id == pin_id)
        {
            self.close_pin_toolbar();
        }
        self.refresh_cursor_at_last_pointer();
    }

    fn sync_pin_toolbar_if_active(&mut self, pin_id: u64) {
        if !self
            .pin_toolbar
            .as_ref()
            .is_some_and(|tb| tb.pin_id == pin_id)
        {
            return;
        }
        let Some(pin_idx) = self.pins.iter().position(|p| p.id == pin_id) else {
            self.close_pin_toolbar();
            return;
        };
        let mon_bounds = self.monitor_for_output(self.pins[pin_idx].output.as_ref());
        if let Some(tb) = &mut self.pin_toolbar {
            tb.sync_geometry(&self.pins[pin_idx], mon_bounds, &self.compositor_state);
            let _ = self.conn.flush();
        }
    }

    fn target_pin_id(&self) -> Option<u64> {
        self.active_pin_target
            .or(self.focused_pin_id)
            .or_else(|| self.pins.last().map(|p| p.id))
    }

    // ── Capture & Standalone Annotate workflows ──────────────────────────────

    fn reauthorize_displays(&mut self) -> Result<usize, String> {
        self.close_overlay();
        self.reauth_attempted_topology = None;
        self.session.reset_all(true);
        match self.session.reauthorize() {
            Ok(displays) => {
                let count = displays.len();
                eprintln!("scene: re-authorized ScreenCast session ({count} display stream(s))");
                Ok(count)
            }
            Err(err) => {
                self.session.reset_all(false);
                Err(format!("re-authorization failed: {err}"))
            }
        }
    }

    fn start_capture(
        &mut self,
        cmd: CaptureCommand,
        serial: Option<u32>,
    ) -> Result<serde_json::Value, String> {
        if cmd.delay_secs > 0 {
            let delay = cmd.delay_secs;
            let delayed_cmd = CaptureCommand {
                delay_secs: 0,
                ..cmd
            };
            let _ = self.loop_handle.insert_source(
                Timer::from_duration(Duration::from_secs(delay)),
                move |_, _, state| {
                    if let Err(err) = state.execute_capture(delayed_cmd.clone(), None) {
                        eprintln!("scene: delayed capture failed: {err}");
                    }
                    TimeoutAction::Drop
                },
            );
            return Ok(json!({ "scheduled": true, "delay_secs": delay }));
        }
        self.execute_capture(cmd, serial)
    }

    fn execute_capture(
        &mut self,
        cmd: CaptureCommand,
        serial: Option<u32>,
    ) -> Result<serde_json::Value, String> {
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.close_overlay();

        self.initial_outputs_seen = true;
        let output_entries = self.collect_output_descriptors();
        let output_descs: Vec<OutputDescriptor> = output_entries.iter().map(|(_, d)| *d).collect();
        let monitor_rects: Vec<MonitorRect> = output_descs.iter().map(|d| d.rect).collect();
        let topology_key = monitor_topology_key(&monitor_rects);
        let allow_reauth = self.reauth_attempted_topology.as_ref() != Some(&topology_key);

        let show_cursor = cmd.show_cursor.unwrap_or(self.capture_show_cursor);
        let (captures, reauthed) = self
            .session
            .capture_all_displays_with_cursor(&monitor_rects, allow_reauth, show_cursor)
            .map_err(|e| format!("screen capture failed: {e}"))?;
        if reauthed {
            self.reauth_attempted_topology = Some(topology_key);
        }

        let raw_displays: Vec<(DisplayInfo, RgbaImage)> = captures
            .into_iter()
            .map(|cap| {
                let img = RgbaImage::from_raw_frame(&cap.frame);
                (cap.display, img)
            })
            .collect();
        let (slices, was_sliced) = prepare_display_slices(raw_displays, &output_descs);
        let prepared: Vec<PreparedDisplay> = slices
            .into_iter()
            .map(|slice| PreparedDisplay {
                display: slice.display,
                output: slice
                    .output_index
                    .and_then(|i| output_entries.get(i).map(|(o, _)| o.clone())),
                image: slice.image,
            })
            .collect();

        let visible_windows = self.session.list_windows();
        let window_rects: Vec<ScreenRect> =
            visible_windows.iter().filter_map(|w| w.bounds).collect();

        if !matches!(
            cmd.delivery,
            CaptureDelivery::Interactive | CaptureDelivery::Record(_)
        ) && cmd.mode != CaptureMode::Region
        {
            return match cmd.mode {
                CaptureMode::Screen => {
                    let cap = prepared
                        .iter()
                        .find(|c| c.display.primary)
                        .or_else(|| prepared.first())
                        .ok_or_else(|| "no displays captured".to_owned())?;
                    let rect = RectI::new(0, 0, cap.display.rect.width, cap.display.rect.height);
                    self.deliver_direct(
                        cap.image.clone(),
                        rect,
                        cap.output.clone(),
                        &cap.display,
                        cmd.delivery,
                        serial,
                    )
                }
                CaptureMode::Window => {
                    let target_win = visible_windows
                        .iter()
                        .find(|w| w.focused && w.bounds.is_some())
                        .or_else(|| visible_windows.iter().find(|w| w.bounds.is_some()));

                    if let Some(win) = target_win
                        && let Some(bounds) = win.bounds
                        && let Some((_, cap, local_rect)) = best_display_for_rect(&prepared, bounds)
                    {
                        let cropped = cap
                            .image
                            .crop_logical(
                                cap.display.rect.width,
                                cap.display.rect.height,
                                local_rect,
                            )
                            .unwrap_or_else(|| cap.image.clone());
                        return self.deliver_direct(
                            cropped,
                            local_rect,
                            cap.output.clone(),
                            &cap.display,
                            cmd.delivery,
                            serial,
                        );
                    }
                    let cap = prepared
                        .iter()
                        .find(|c| c.display.primary)
                        .or_else(|| prepared.first())
                        .ok_or_else(|| "no displays captured".to_owned())?;
                    let rect = RectI::new(0, 0, cap.display.rect.width, cap.display.rect.height);
                    self.deliver_direct(
                        cap.image.clone(),
                        rect,
                        cap.output.clone(),
                        &cap.display,
                        cmd.delivery,
                        serial,
                    )
                }
                CaptureMode::Region => unreachable!(),
            };
        }

        let session_id = self.next_overlay_session_id;
        self.next_overlay_session_id += 1;

        let initial_selection = match cmd.mode {
            CaptureMode::Screen => {
                let primary_idx = prepared.iter().position(|c| c.display.primary).unwrap_or(0);
                prepared.get(primary_idx).map(|c| {
                    (
                        primary_idx,
                        RectI::new(0, 0, c.display.rect.width, c.display.rect.height),
                    )
                })
            }
            CaptureMode::Window => visible_windows
                .iter()
                .find(|w| w.focused && w.bounds.is_some())
                .or_else(|| visible_windows.iter().find(|w| w.bounds.is_some()))
                .and_then(|w| w.bounds)
                .and_then(|bounds| best_display_for_rect(&prepared, bounds))
                .map(|(idx, _, rect)| (idx, rect)),
            CaptureMode::Region => None,
        };

        let active_monitor_idx = initial_selection
            .map(|(idx, _)| idx)
            .unwrap_or(0)
            .min(prepared.len().saturating_sub(1));

        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();

        let total_outputs = output_entries.len();
        let mut summary_parts = Vec::with_capacity(prepared.len());
        let mut monitors = Vec::with_capacity(prepared.len());
        for (idx, cap) in prepared.into_iter().enumerate() {
            summary_parts.push(format!(
                "{}x{}@{},{}",
                cap.display.rect.width,
                cap.display.rect.height,
                cap.display.rect.x,
                cap.display.rect.y
            ));
            let interactivity = if idx == active_monitor_idx {
                KeyboardInteractivity::Exclusive
            } else {
                KeyboardInteractivity::OnDemand
            };
            let mon = OverlayMonitor::new(
                session_id,
                idx,
                cap.display,
                cap.output,
                cap.image,
                false,
                interactivity,
                &self.compositor_state,
                &self.layer_shell,
                &self.shm,
                viewporter.as_ref(),
                frac_mgr.as_ref(),
                &self.qh,
            )?;
            monitors.push(mon);
        }

        if total_outputs > 1 {
            if monitors.len() < total_outputs {
                eprintln!(
                    "scene: warning: overlay opened across {}/{} displays [{}] (run `scene reauth` or tray \"重新选择截屏显示器\" to include all displays)",
                    monitors.len(),
                    total_outputs,
                    summary_parts.join(", "),
                );
            } else {
                let mode_note = if was_sliced {
                    " (sliced from combined workspace stream)"
                } else {
                    ""
                };
                eprintln!(
                    "scene: overlay opened across {}/{} displays [{}]{mode_note}",
                    monitors.len(),
                    total_outputs,
                    summary_parts.join(", "),
                );
            }
        }

        self.overlay = Some(CaptureOverlay::new(
            session_id,
            cmd.delivery,
            monitors,
            window_rects,
            initial_selection,
            self.persisted_style.style.clone(),
            self.persisted_style.recent_fonts.clone(),
            &self.app_config.record,
            show_cursor,
        ));
        let _ = self.conn.flush();
        Ok(json!({ "overlay_active": true }))
    }

    fn start_annotate(
        &mut self,
        source: AnnotateSource,
        delivery: CaptureDelivery,
    ) -> Result<serde_json::Value, String> {
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.close_overlay();

        let (image, initial_doc, preferred_logical, label) = match source {
            AnnotateSource::File(path) => {
                let bytes = fs::read(&path)
                    .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
                let img = RgbaImage::decode_png(&bytes)
                    .map_err(|e| format!("failed to decode PNG {}: {e}", path.display()))?;
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("image.png");
                (img, AnnotationDoc::new(), None, format!("Annotate {name}"))
            }
            AnnotateSource::PngBase64(b64) => {
                let bytes =
                    base64_decode(&b64).map_err(|e| format!("invalid base64 PNG payload: {e}"))?;
                let img = RgbaImage::decode_png(&bytes)
                    .map_err(|e| format!("failed to decode piped PNG: {e}"))?;
                (img, AnnotationDoc::new(), None, "Annotate stdin".to_owned())
            }
            AnnotateSource::History(id) => {
                let entry = self
                    .history
                    .get(id)
                    .ok_or_else(|| format!("history entry #{id} not found"))?;
                let doc = entry
                    .annotations_json
                    .as_deref()
                    .and_then(|s| AnnotationDoc::from_json(s).ok())
                    .unwrap_or_default();
                let logical = self.history_logical_sizes.get(&id).copied();
                (entry.image.clone(), doc, logical, entry.label.clone())
            }
        };

        let monitors = self.collect_monitors();
        let (output, mon_rect, mon_scale) = monitors
            .first()
            .map(|(o, r, s)| (Some(o.clone()), *r, *s))
            .unwrap_or((None, MonitorRect::new(0, 0, 1920, 1080), Some(1.0)));

        let mon_w = mon_rect.width.max(320) as u32;
        let mon_h = mon_rect.height.max(240) as u32;
        let max_w = ((mon_w as f32) * 0.84).max(240.0);
        let max_h = (((mon_h as f32) - 140.0).max(180.0) * 0.88).max(180.0);

        let (disp_w, disp_h) = if let Some((lw, lh)) = preferred_logical
            && !initial_doc.is_empty()
            && (lw as f32) <= max_w
            && (lh as f32) <= max_h
        {
            (lw.max(1), lh.max(1))
        } else {
            let base_w = preferred_logical.map_or(image.width, |(w, _)| w).max(1) as f32;
            let base_h = preferred_logical.map_or(image.height, |(_, h)| h).max(1) as f32;
            let fit = (max_w / base_w).min(max_h / base_h).min(1.0);
            (
                (base_w * fit).round().max(1.0) as u32,
                (base_h * fit).round().max(1.0) as u32,
            )
        };

        let cx = ((mon_w as i32 - disp_w as i32) / 2).max(16);
        let cy = (((mon_h as i32 - 96) - disp_h as i32) / 2).max(36);
        let canvas_rect = RectI::new(cx, cy, disp_w, disp_h);

        let eff_scale = mon_scale.unwrap_or(1.0);
        let display = DisplayInfo {
            index: 0,
            rect: ScreenRect {
                x: mon_rect.x,
                y: mon_rect.y,
                width: mon_w,
                height: mon_h,
            },
            pixel_width: ((mon_w as f64) * eff_scale).round().max(1.0) as u32,
            pixel_height: ((mon_h as f64) * eff_scale).round().max(1.0) as u32,
            scale: eff_scale,
            primary: true,
        };

        let session_id = self.next_overlay_session_id;
        self.next_overlay_session_id += 1;

        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        let mon = OverlayMonitor::new(
            session_id,
            0,
            display,
            output,
            image,
            true,
            KeyboardInteractivity::Exclusive,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        )?;

        self.overlay = Some(CaptureOverlay::new_standalone(
            session_id,
            delivery,
            mon,
            canvas_rect,
            initial_doc,
            self.persisted_style.style.clone(),
            self.persisted_style.recent_fonts.clone(),
            label,
        ));
        let _ = self.conn.flush();
        Ok(json!({ "overlay_active": true, "mode": "annotate" }))
    }

    fn deliver_direct(
        &mut self,
        image: RgbaImage,
        logical_rect: RectI,
        output: Option<wl_output::WlOutput>,
        display: &DisplayInfo,
        delivery: CaptureDelivery,
        serial: Option<u32>,
    ) -> Result<serde_json::Value, String> {
        let label = format!("Capture {}×{}", image.width, image.height);
        let empty_doc = AnnotationDoc::new();
        match delivery {
            CaptureDelivery::Copy => {
                self.copy_image_to_clipboard(&image, serial);
                let (w, h) = (image.width, image.height);
                self.push_history(
                    HistoryKind::Capture,
                    label,
                    image,
                    &empty_doc,
                    (logical_rect.w, logical_rect.h),
                );
                Ok(json!({ "delivered": "copy", "width": w, "height": h }))
            }
            CaptureDelivery::Pin => {
                let scale = if display.scale.is_finite() && display.scale > 0.1 {
                    Some(display.scale)
                } else {
                    None
                };
                let pin_id = self.spawn_pin_exact(
                    label,
                    image,
                    empty_doc,
                    (logical_rect.x - PIN_SHADOW_PAD) as f64,
                    (logical_rect.y - PIN_SHADOW_PAD) as f64,
                    logical_rect.w,
                    logical_rect.h,
                    1.0,
                    output,
                    scale,
                )?;
                Ok(json!({ "delivered": "pin", "pin_id": pin_id }))
            }
            CaptureDelivery::Save(path) => {
                let saved = self.save_image_silent(&image, Some(path))?;
                self.push_history(
                    HistoryKind::Capture,
                    label,
                    image,
                    &empty_doc,
                    (logical_rect.w, logical_rect.h),
                );
                Ok(json!({ "delivered": "save", "path": saved }))
            }
            CaptureDelivery::Interactive | CaptureDelivery::Record(_) => Ok(json!({ "ok": true })),
        }
    }

    fn deliver_overlay_selection(&mut self, serial: Option<u32>) {
        if let Some(opts) = self.overlay.as_ref().and_then(|ov| {
            (ov.is_record_popover_open() || matches!(ov.delivery, CaptureDelivery::Record(_)))
                .then(|| ov.current_record_options())
        }) {
            if let Err(err) = self.start_recording_from_overlay(opts) {
                eprintln!("scene: {err}");
            }
            return;
        }
        let Some(delivery) = self.overlay.as_ref().map(|ov| ov.delivery.clone()) else {
            return;
        };
        match delivery {
            CaptureDelivery::Interactive | CaptureDelivery::Copy => {
                self.dispatch_action(Action::OverlayCopy, serial);
            }
            CaptureDelivery::Pin => {
                self.dispatch_action(Action::OverlayPin, serial);
            }
            CaptureDelivery::Record(opts) => {
                if let Err(err) = self.start_recording_from_overlay(opts) {
                    eprintln!("scene: {err}");
                }
            }
            CaptureDelivery::Save(path) => {
                let selection = self
                    .overlay
                    .as_mut()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let rendered = annotate::render_onto_rgba(
                        &sel.image,
                        sel.logical_rect.w as f32,
                        sel.logical_rect.h as f32,
                        &sel.doc,
                        &mut self.text_engine,
                    );
                    if let Err(err) = self.save_image_silent(&rendered, Some(path)) {
                        eprintln!("scene: {err}");
                    }
                    self.push_history(
                        HistoryKind::Capture,
                        sel.label,
                        sel.image,
                        &sel.doc,
                        (sel.logical_rect.w, sel.logical_rect.h),
                    );
                    self.close_overlay();
                }
            }
        }
    }

    // ── Pin creation & management ────────────────────────────────────────────

    fn pin_from_source(&mut self, source: PinSource) -> Result<u64, String> {
        let (label, image, logical_size, initial_doc) = match source {
            PinSource::Clipboard => {
                let content = clipboard::read_external_or_local(Some(&self.clipboard))
                    .map_err(|e| format!("failed to read clipboard: {e}"))?
                    .ok_or_else(|| "clipboard is empty or has no PNG/text content".to_owned())?;
                match content {
                    ClipboardContent::Png(bytes) => {
                        let img = RgbaImage::decode_png(&bytes)
                            .map_err(|e| format!("failed to decode clipboard PNG: {e}"))?;
                        let dims = (img.width, img.height);
                        (
                            format!("Clipboard {}×{}", img.width, img.height),
                            img,
                            dims,
                            AnnotationDoc::new(),
                        )
                    }
                    ClipboardContent::Text(text)
                    | ClipboardContent::FileUri {
                        path_text: text, ..
                    } => {
                        let (w, h, pixels) = self.text_engine.render_text_pin_card(&text, 520);
                        let img = RgbaImage::new(w, h, pixels)
                            .map_err(|e| format!("failed to build text card image: {e}"))?;
                        (
                            "Clipboard text".to_owned(),
                            img,
                            (w, h),
                            AnnotationDoc::new(),
                        )
                    }
                }
            }
            PinSource::File(path) => {
                let bytes = fs::read(&path)
                    .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
                let img = RgbaImage::decode_png(&bytes)
                    .map_err(|e| format!("failed to decode PNG {}: {e}", path.display()))?;
                let dims = (img.width, img.height);
                let name = path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("image.png");
                (name.to_owned(), img, dims, AnnotationDoc::new())
            }
            PinSource::Text(text) => {
                let (w, h, pixels) = self.text_engine.render_text_pin_card(&text, 520);
                let img = RgbaImage::new(w, h, pixels)
                    .map_err(|e| format!("failed to build text card image: {e}"))?;
                ("Text pin".to_owned(), img, (w, h), AnnotationDoc::new())
            }
            PinSource::Last => {
                let entry = self
                    .history
                    .latest()
                    .ok_or_else(|| "history is empty".to_owned())?;
                let doc = entry
                    .annotations_json
                    .as_deref()
                    .and_then(|s| AnnotationDoc::from_json(s).ok())
                    .unwrap_or_default();
                let dims = self
                    .history_logical_sizes
                    .get(&entry.id)
                    .copied()
                    .unwrap_or((entry.image.width, entry.image.height));
                (entry.label.clone(), entry.image.clone(), dims, doc)
            }
            PinSource::History(id) => {
                let entry = self
                    .history
                    .get(id)
                    .ok_or_else(|| format!("history entry #{id} not found"))?;
                let doc = entry
                    .annotations_json
                    .as_deref()
                    .and_then(|s| AnnotationDoc::from_json(s).ok())
                    .unwrap_or_default();
                let dims = self
                    .history_logical_sizes
                    .get(&id)
                    .copied()
                    .unwrap_or((entry.image.width, entry.image.height));
                (entry.label.clone(), entry.image.clone(), dims, doc)
            }
        };

        let monitors = self.collect_monitors();
        let (output, mon_rect, mon_scale) = monitors
            .first()
            .map(|(o, r, s)| (Some(o.clone()), *r, *s))
            .unwrap_or((None, MonitorRect::new(0, 0, 1920, 1080), None));

        let max_w = (mon_rect.width as f32 * 0.75).max(160.0);
        let max_h = (mon_rect.height as f32 * 0.75).max(120.0);
        let fit_zoom = (max_w / logical_size.0.max(1) as f32)
            .min(max_h / logical_size.1.max(1) as f32)
            .min(1.0)
            .clamp(0.2, 1.0);

        let disp_w = (logical_size.0 as f32 * fit_zoom).round() as i32;
        let disp_h = (logical_size.1 as f32 * fit_zoom).round() as i32;
        let cascade = ((self.pins.len() % 6) as i32) * 24;
        let x = ((mon_rect.width - disp_w) / 2 + cascade).max(20) - PIN_SHADOW_PAD;
        let y = ((mon_rect.height - disp_h) / 2 + cascade).max(20) - PIN_SHADOW_PAD;

        self.spawn_pin_exact(
            label,
            image,
            initial_doc,
            x as f64,
            y as f64,
            logical_size.0,
            logical_size.1,
            fit_zoom,
            output,
            mon_scale,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_pin_exact(
        &mut self,
        label: String,
        image: RgbaImage,
        initial_doc: AnnotationDoc,
        margin_x: f64,
        margin_y: f64,
        base_w: u32,
        base_h: u32,
        initial_zoom: f32,
        output: Option<wl_output::WlOutput>,
        initial_scale: Option<f64>,
    ) -> Result<u64, String> {
        if self.pins_hidden {
            self.show_all_pins();
        }
        let pin_id = self.next_pin_id;
        self.next_pin_id += 1;

        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        let pin = PinWindow::new(
            pin_id,
            label,
            image,
            initial_doc,
            self.persisted_style.style.clone(),
            self.persisted_style.recent_fonts.clone(),
            margin_x,
            margin_y,
            base_w,
            base_h,
            initial_zoom,
            output,
            initial_scale,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        )?;
        self.pins.push(pin);
        self.focused_pin_id = Some(pin_id);
        self.sync_tray();
        let _ = self.conn.flush();
        Ok(pin_id)
    }

    fn remove_pin(&mut self, pin_id: u64) {
        if self
            .context_menu
            .as_ref()
            .is_some_and(|m| m.pin_id == pin_id)
        {
            self.close_context_menu();
        }
        if self
            .pin_toolbar
            .as_ref()
            .is_some_and(|tb| tb.pin_id == pin_id)
        {
            self.exit_pin_annotate(pin_id);
        }
        if let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) {
            let mut pin = self.pins.remove(idx);
            let _ = pin.editor.commit_text_session();
            let logical = (pin.transform.base_w, pin.transform.base_h);
            pin.destroy();
            self.push_history(
                HistoryKind::ClosedPin,
                pin.label,
                pin.image,
                &pin.editor.doc,
                logical,
            );
        }
        if self.focused_pin_id == Some(pin_id) {
            self.focused_pin_id = self.pins.last().map(|p| p.id);
        }
        if self.active_pin_target == Some(pin_id) {
            self.active_pin_target = None;
        }
        self.sync_tray();
        let _ = self.conn.flush();
    }

    fn hide_all_pins(&mut self) {
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.pins_hidden = true;
        for pin in &mut self.pins {
            pin.visible = false;
            pin.stop_drag();
            pin.unmap_surface();
        }
        self.sync_tray();
        let _ = self.conn.flush();
    }

    fn show_all_pins(&mut self) {
        self.pins_hidden = false;
        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        for pin in &mut self.pins {
            pin.visible = true;
            if pin.surface.is_none()
                && let Err(err) = pin.create_surface(
                    None,
                    &self.compositor_state,
                    &self.layer_shell,
                    &self.shm,
                    viewporter.as_ref(),
                    frac_mgr.as_ref(),
                    &self.qh,
                )
            {
                eprintln!("scene: failed to re-map pin {}: {err}", pin.id);
            }
        }
        self.sync_tray();
        let _ = self.conn.flush();
    }

    fn unghost_all_pins(&mut self) {
        for pin in &mut self.pins {
            if pin.transform.ghost {
                pin.set_ghost(false, &self.compositor_state);
            }
        }
        self.sync_tray();
        let _ = self.conn.flush();
    }

    fn clear_all_pins(&mut self) {
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        let drained: Vec<PinWindow> = std::mem::take(&mut self.pins);
        for mut pin in drained {
            let _ = pin.editor.commit_text_session();
            let logical = (pin.transform.base_w, pin.transform.base_h);
            pin.destroy();
            self.push_history(
                HistoryKind::ClosedPin,
                pin.label,
                pin.image,
                &pin.editor.doc,
                logical,
            );
        }
        self.pins_hidden = false;
        self.focused_pin_id = None;
        self.active_pin_target = None;
        self.sync_tray();
        let _ = self.conn.flush();
    }

    fn handle_rpc(&mut self, rpc: IncomingRpc) {
        let result = match rpc.request.clone() {
            DaemonRequest::Status => RpcResult::ok(self.status()),
            DaemonRequest::ListActions => {
                let items: Vec<serde_json::Value> = Action::all()
                    .iter()
                    .map(|&a| {
                        let shortcuts: Vec<String> = self
                            .keymap
                            .shortcuts_for(a)
                            .iter()
                            .map(KeyStroke::to_label)
                            .collect();
                        json!({
                            "id": a.id(),
                            "scope": a.scope(),
                            "description": a.description(),
                            "shortcuts": shortcuts,
                        })
                    })
                    .collect();
                RpcResult::ok(items)
            }
            DaemonRequest::Trigger(action) => {
                self.dispatch_action(action, None);
                RpcResult::ok(json!({ "triggered": action.id() }))
            }
            DaemonRequest::Capture(cmd) => match self.start_capture(cmd, None) {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::RecordStart(cmd) => match self.start_record_command(cmd) {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::RecordStop => match self.stop_recording(None) {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::RecordPauseToggle => match self.toggle_pause_recording() {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::RecordCancel => match self.cancel_recording() {
                Ok(v) => RpcResult::ok(v),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::Pin(src) => match self.pin_from_source(src) {
                Ok(pin_id) => RpcResult::ok(json!({ "pin_id": pin_id })),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::Annotate { source, delivery } => {
                match self.start_annotate(source, delivery) {
                    Ok(v) => RpcResult::ok(v),
                    Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
                }
            }
            DaemonRequest::HistoryList => RpcResult::ok(self.history.list_summaries()),
            DaemonRequest::PinsList => {
                let list: Vec<PinSummary> = self.pins.iter().map(PinWindow::summary).collect();
                RpcResult::ok(list)
            }
            DaemonRequest::PinsHide => {
                self.hide_all_pins();
                RpcResult::ok(self.status())
            }
            DaemonRequest::PinsShow => {
                self.show_all_pins();
                RpcResult::ok(self.status())
            }
            DaemonRequest::PinsToggle => {
                if self.pins_hidden {
                    self.show_all_pins();
                } else {
                    self.hide_all_pins();
                }
                RpcResult::ok(self.status())
            }
            DaemonRequest::PinsClear => {
                self.clear_all_pins();
                RpcResult::ok(self.status())
            }
            DaemonRequest::PinsUnghost => {
                self.unghost_all_pins();
                RpcResult::ok(self.status())
            }
            DaemonRequest::Reauth => match self.reauthorize_displays() {
                Ok(count) => RpcResult::ok(json!({ "reauthorized": true, "displays": count })),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
            DaemonRequest::Quit => {
                self.exit = true;
                RpcResult::ok(json!({ "quitting": true }))
            }
        };
        rpc.respond(result);
    }

    fn collect_output_descriptors(&self) -> Vec<(wl_output::WlOutput, OutputDescriptor)> {
        let mut out = Vec::new();
        for output in self.output_state.outputs() {
            if let Some(info) = self.output_state.info(&output) {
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
                    .filter(|&(w, h)| w > 0 && h > 0)
                    .unwrap_or_else(|| {
                        mode_size
                            .map(|(mw, mh)| {
                                let s = info.scale_factor.max(1);
                                (mw / s, mh / s)
                            })
                            .unwrap_or((1920, 1080))
                    });
                let scale = mode_size.and_then(|(mw, _)| {
                    if w > 0 {
                        Some(mw as f64 / w as f64)
                    } else {
                        None
                    }
                });
                let desc = OutputDescriptor {
                    rect: MonitorRect::new(x, y, w, h),
                    location: info.location,
                    logical_position: info.logical_position,
                    logical_size: info.logical_size.filter(|&(lw, lh)| lw > 0 && lh > 0),
                    mode_size,
                    scale,
                };
                out.push((output, desc));
            }
        }
        out
    }

    fn collect_monitors(&self) -> Vec<(wl_output::WlOutput, MonitorRect, Option<f64>)> {
        self.collect_output_descriptors()
            .into_iter()
            .map(|(output, desc)| (output, desc.rect, desc.scale))
            .collect()
    }

    fn monitor_for_output(&self, output: Option<&wl_output::WlOutput>) -> Option<MonitorRect> {
        let monitors = self.collect_monitors();
        if let Some(out) = output
            && let Some((_, rect, _)) = monitors.iter().find(|(o, _, _)| o == out)
        {
            return Some(*rect);
        }
        monitors.first().map(|(_, rect, _)| *rect)
    }

    /// Primary drag path (`zwp_relative_pointer_v1`): batch accumulated deltas into a single
    /// `set_margin + commit` (zero redraw during drag), switching `wl_output` when crossing edges.
    fn flush_pin_drags(&mut self) {
        if let Some(tb) = &mut self.pin_toolbar
            && tb.dragging
        {
            let dx = std::mem::take(&mut tb.pending_drag_dx);
            let dy = std::mem::take(&mut tb.pending_drag_dy);
            if dx != 0.0 || dy != 0.0 {
                let pin_id = tb.pin_id;
                let mon_bounds = self
                    .pins
                    .iter()
                    .find(|p| p.id == pin_id)
                    .and_then(|p| self.monitor_for_output(p.output.as_ref()));
                if let (Some(pin), Some(tb)) = (
                    self.pins.iter().find(|p| p.id == pin_id),
                    &mut self.pin_toolbar,
                ) && tb.apply_drag_step(pin, mon_bounds, dx, dy)
                {
                    let _ = self.conn.flush();
                }
            }
        }

        let Some(pin_idx) = self.pins.iter().position(|p| p.dragging) else {
            return;
        };

        let dx = std::mem::take(&mut self.pins[pin_idx].pending_drag_dx);
        let dy = std::mem::take(&mut self.pins[pin_idx].pending_drag_dy);
        if dx == 0.0 && dy == 0.0 {
            return;
        }

        self.apply_pin_drag_step(pin_idx, dx, dy, false);
    }

    fn apply_pin_drag_step(&mut self, pin_idx: usize, dx: f64, dy: f64, send_sync: bool) {
        let monitors = self.collect_monitors();
        let monitor_rects: Vec<MonitorRect> = monitors.iter().map(|(_, r, _)| *r).collect();

        let pin = &mut self.pins[pin_idx];
        let old_mx = pin.transform.margin_x.round() as i32;
        let old_my = pin.transform.margin_y.round() as i32;
        pin.transform.margin_x += dx;
        pin.transform.margin_y += dy;
        let target_mx = pin.transform.margin_x.round() as i32;
        let target_my = pin.transform.margin_y.round() as i32;

        if target_mx == old_mx && target_my == old_my {
            return;
        }

        let step = (target_mx - old_mx, target_my - old_my);
        let (sw, sh) = pin.transform.surface_size();
        let cur_mon_idx = pin
            .output
            .as_ref()
            .and_then(|o| monitors.iter().position(|(mo, _, _)| mo == o))
            .unwrap_or(0);

        match resolve_layer_drag(
            &monitor_rects,
            cur_mon_idx,
            (old_mx, old_my),
            step,
            (sw as i32, sh as i32),
            40,
        ) {
            LayerDragTarget::SameMonitor(nx, ny) => {
                if let Some(surf) = &pin.surface {
                    surf.layer.set_margin(ny, 0, 0, nx);
                    surf.layer.commit();
                    if send_sync {
                        let pin_id = pin.id;
                        self.conn
                            .display()
                            .sync(&self.qh, DragSyncCallback { pin_id });
                        pin.fallback_sync_pending = true;
                    }
                    let _ = self.conn.flush();
                    pin.drag_moved_since_draw = true;
                }
            }
            LayerDragTarget::SwitchMonitor { index, x, y } => {
                if let Some((new_out, _, new_scale)) = monitors.get(index) {
                    let frac_x = pin.transform.margin_x - target_mx as f64;
                    let frac_y = pin.transform.margin_y - target_my as f64;
                    pin.output = Some(new_out.clone());
                    pin.transform.margin_x = x as f64 + frac_x;
                    pin.transform.margin_y = y as f64 + frac_y;
                    pin.drag_moved_since_draw = true;

                    let viewporter = self.viewporter.as_ref().and_then(|g| g.get().ok()).cloned();
                    let frac_mgr = self
                        .fractional_scale_mgr
                        .as_ref()
                        .and_then(|g| g.get().ok())
                        .cloned();
                    if let Err(err) = pin.create_surface(
                        *new_scale,
                        &self.compositor_state,
                        &self.layer_shell,
                        &self.shm,
                        viewporter.as_ref(),
                        frac_mgr.as_ref(),
                        &self.qh,
                    ) {
                        eprintln!("scene: cross-monitor pin switch failed: {err}");
                    }
                    let _ = self.conn.flush();
                }
            }
        }
    }

    fn redraw_dirty_surfaces(&mut self) {
        let mut drew_active_text = false;
        let active_text = self.active_text_target();

        if let Some(ov) = &mut self.overlay {
            for idx in 0..ov.monitors.len() {
                if ov.monitors[idx].configured
                    && ov.monitors[idx].needs_redraw
                    && !ov.monitors[idx].frame_pending
                {
                    ov.draw_monitor(idx, &self.keymap, &mut self.text_engine, &self.qh);
                    if active_text == Some(ActiveTextTarget::Overlay(idx))
                        || active_text == Some(ActiveTextTarget::OverlayFontSearch(idx))
                    {
                        drew_active_text = true;
                    }
                }
            }
        }

        for pin in &mut self.pins {
            let should_draw = pin
                .surface
                .as_ref()
                .is_some_and(|s| s.configured && s.needs_redraw && !s.frame_pending);
            if should_draw {
                pin.draw(&self.keymap, &mut self.text_engine, &self.qh);
                if active_text == Some(ActiveTextTarget::Pin(pin.id)) {
                    drew_active_text = true;
                }
            }
        }

        if let Some(tb) = &mut self.pin_toolbar
            && tb.configured
            && tb.needs_redraw
            && !tb.frame_pending
            && let Some(pin_idx) = self.pins.iter().position(|p| p.id == tb.pin_id)
        {
            let tb_state = self.pins[pin_idx].editor.toolbar_state();
            let caret = tb.draw(&tb_state, &self.keymap, &mut self.text_engine, &self.qh);
            if let Some(rect) = caret {
                self.pins[pin_idx].editor.font_picker.last_caret_rect = Some(rect);
            }
            if active_text == Some(ActiveTextTarget::PinFontSearch(tb.pin_id)) {
                drew_active_text = true;
            }
        }

        if let Some(menu) = &mut self.context_menu
            && menu.configured
            && menu.needs_redraw
            && !menu.frame_pending
        {
            menu.draw(&mut self.text_engine, &self.qh);
        }

        if let Some(rec) = &mut self.active_recording
            && rec.hud.configured
            && rec.hud.needs_redraw
            && !rec.hud.frame_pending
        {
            rec.hud.draw(&mut self.text_engine, &self.qh);
        }

        if drew_active_text {
            self.sync_ime_state(None, true);
        }
    }

    fn handle_key_press(&mut self, event: &KeyEvent, serial: u32) {
        // 1. If context menu is open, Escape dismisses it immediately.
        if self.context_menu.is_some() {
            if event.keysym == Keysym::Escape {
                self.close_context_menu();
            }
            return;
        }

        // 2. Active capture overlay / standalone annotate window handles keyboard input.
        if self.overlay.is_some() {
            if self
                .overlay
                .as_ref()
                .is_some_and(|ov| ov.live_mode || ov.capturing_live_frame)
            {
                return;
            }
            let font_picker_open = self
                .overlay
                .as_ref()
                .is_some_and(|ov| ov.editor.is_font_picker_open());
            if font_picker_open {
                let outcome = self.overlay.as_mut().map_or(FontKeyOutcome::Ignored, |ov| {
                    ov.editor
                        .handle_font_picker_key(event, &self.modifiers, &self.text_engine)
                });
                match outcome {
                    FontKeyOutcome::Updated { query_changed } => {
                        if let Some(idx) =
                            self.overlay.as_ref().and_then(|o| o.selected_monitor_idx())
                        {
                            self.redraw_active_text_surface_now(
                                ActiveTextTarget::OverlayFontSearch(idx),
                            );
                            self.sync_ime_state(query_changed.then_some(ChangeCause::Other), true);
                        }
                    }
                    FontKeyOutcome::Applied => {
                        if let Some((style, recents)) = self
                            .overlay
                            .as_ref()
                            .map(|ov| (ov.editor.style.clone(), ov.editor.recent_fonts.clone()))
                        {
                            self.persist_style_if_changed(style, recents);
                        }
                        if let Some(ov) = &mut self.overlay {
                            ov.mark_all_dirty();
                        }
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Closed => {
                        if let Some(ov) = &mut self.overlay {
                            ov.mark_all_dirty();
                        }
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Ignored => {}
                }
                return;
            }

            let text_editing = self
                .overlay
                .as_ref()
                .is_some_and(|ov| ov.editor.is_text_editing());
            if text_editing {
                let outcome = self.overlay.as_mut().map_or(TextKeyOutcome::Ignored, |ov| {
                    ov.editor.handle_text_key(event, &self.modifiers)
                });
                match outcome {
                    TextKeyOutcome::Edited => {
                        if let Some(idx) =
                            self.overlay.as_ref().and_then(|o| o.selected_monitor_idx())
                        {
                            self.redraw_active_text_surface_now(ActiveTextTarget::Overlay(idx));
                            self.sync_ime_state(Some(ChangeCause::Other), true);
                        }
                    }
                    TextKeyOutcome::Committed | TextKeyOutcome::Cancelled => {
                        self.disable_ime();
                        if let Some(ov) = &mut self.overlay {
                            ov.mark_all_dirty();
                        }
                    }
                    TextKeyOutcome::Ignored => {}
                }
                return;
            }

            let standalone = self.overlay.as_ref().is_some_and(|ov| ov.standalone);
            let in_selected = self
                .overlay
                .as_ref()
                .is_some_and(|ov| ov.selected_monitor_idx().is_some());

            // Standalone Shift press toggles HEX/RGB readout on the magnifier card (capture mode).
            if !standalone && matches!(event.keysym, Keysym::Shift_L | Keysym::Shift_R) {
                if let Some(ov) = &mut self.overlay {
                    ov.toggle_color_format();
                }
                return;
            }

            // Shift + Arrow keys resize selection by 1px in capture mode.
            if !standalone
                && self.modifiers.shift
                && !self.modifiers.ctrl
                && !self.modifiers.alt
                && !self.modifiers.logo
            {
                let resize_delta = match event.keysym {
                    Keysym::Up => Some((0, -1)),
                    Keysym::Down => Some((0, 1)),
                    Keysym::Left => Some((-1, 0)),
                    Keysym::Right => Some((1, 0)),
                    _ => None,
                };
                if let Some((dx, dy)) = resize_delta {
                    if let Some(ov) = &mut self.overlay {
                        ov.nudge(dx, dy, true);
                    }
                    return;
                }
            }

            if let Some(stroke) = key_event_to_stroke(event, &self.modifiers) {
                if in_selected
                    && let Some(action) = self.keymap.resolve(ActionScope::Annotate, &stroke, false)
                {
                    self.dispatch_action(action, Some(serial));
                    return;
                }
                if let Some(action) = self.keymap.resolve(ActionScope::Overlay, &stroke, false) {
                    if action == Action::OverlayCopy
                        && matches!(event.keysym, Keysym::Return | Keysym::KP_Enter)
                    {
                        self.deliver_overlay_selection(Some(serial));
                    } else {
                        self.dispatch_action(action, Some(serial));
                    }
                }
            }
            return;
        }

        // 3. Focused pin window (or active pin toolbar font picker) routes keyboard input.
        let active_pin_id = self.focused_pin_id.or_else(|| self.annotating_pin_id());
        if let Some(pin_id) = active_pin_id {
            let (annotating, font_picker_open, text_editing) = self
                .pins
                .iter()
                .find(|p| p.id == pin_id)
                .map_or((false, false, false), |p| {
                    (
                        p.annotating,
                        p.editor.is_font_picker_open(),
                        p.editor.is_text_editing(),
                    )
                });

            if annotating && font_picker_open {
                let outcome = self.pins.iter_mut().find(|p| p.id == pin_id).map_or(
                    FontKeyOutcome::Ignored,
                    |p| {
                        p.editor
                            .handle_font_picker_key(event, &self.modifiers, &self.text_engine)
                    },
                );
                match outcome {
                    FontKeyOutcome::Updated { query_changed } => {
                        self.redraw_active_text_surface_now(ActiveTextTarget::PinFontSearch(
                            pin_id,
                        ));
                        self.sync_ime_state(query_changed.then_some(ChangeCause::Other), true);
                    }
                    FontKeyOutcome::Applied => {
                        let persisted = self.pins.iter_mut().find(|p| p.id == pin_id).map(|p| {
                            p.mark_dirty();
                            (p.editor.style.clone(), p.editor.recent_fonts.clone())
                        });
                        if let Some((style, recents)) = persisted {
                            self.persist_style_if_changed(style, recents);
                        }
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Closed => {
                        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                            pin.mark_dirty();
                        }
                        self.sync_pin_toolbar_if_active(pin_id);
                        self.retarget_ime_after_font_picker_toggle();
                        self.refresh_cursor_at_last_pointer();
                    }
                    FontKeyOutcome::Ignored => {}
                }
                return;
            }

            if annotating && text_editing {
                let outcome = self
                    .pins
                    .iter_mut()
                    .find(|p| p.id == pin_id)
                    .map_or(TextKeyOutcome::Ignored, |p| {
                        p.editor.handle_text_key(event, &self.modifiers)
                    });
                match outcome {
                    TextKeyOutcome::Edited => {
                        self.redraw_active_text_surface_now(ActiveTextTarget::Pin(pin_id));
                        self.sync_ime_state(Some(ChangeCause::Other), true);
                    }
                    TextKeyOutcome::Committed | TextKeyOutcome::Cancelled => {
                        self.disable_ime();
                        if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                            pin.mark_dirty();
                        }
                        self.sync_pin_toolbar_if_active(pin_id);
                    }
                    TextKeyOutcome::Ignored => {}
                }
                return;
            }

            if let Some(stroke) = key_event_to_stroke(event, &self.modifiers) {
                if annotating {
                    if event.keysym == Keysym::Escape {
                        self.exit_pin_annotate(pin_id);
                        return;
                    }
                    if let Some(action) = self.keymap.resolve(ActionScope::Annotate, &stroke, false)
                    {
                        self.dispatch_action(action, Some(serial));
                        return;
                    }
                }
                if let Some(action) = self.keymap.resolve(ActionScope::Pin, &stroke, false) {
                    self.active_pin_target = Some(pin_id);
                    self.dispatch_action(action, Some(serial));
                    self.active_pin_target = None;
                }
            }
        }
    }
}

// ── SCTK & Wayland Protocol Handlers ─────────────────────────────────────────

impl CompositorHandler for DaemonState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let scale = new_factor.max(1);
        if let Some(ov) = &mut self.overlay
            && let Some(idx) = ov.monitor_index_for_surface(surface)
        {
            ov.monitors[idx].integer_scale = scale;
            ov.monitors[idx].needs_redraw = true;
            return;
        }
        for pin in &mut self.pins {
            if pin.matches_surface(surface)
                && let Some(surf) = &mut pin.surface
            {
                surf.integer_scale = scale;
                surf.needs_redraw = true;
                return;
            }
        }
        if let Some(tb) = &mut self.pin_toolbar
            && tb.wl_surface() == surface
        {
            tb.integer_scale = scale;
            tb.needs_redraw = true;
            return;
        }
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.integer_scale = scale;
            menu.needs_redraw = true;
            return;
        }
        if let Some(rec) = &mut self.active_recording
            && rec.hud.wl_surface() == surface
        {
            rec.hud.integer_scale = scale;
            rec.hud.needs_redraw = true;
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
        if let Some(ov) = &mut self.overlay
            && let Some(idx) = ov.monitor_index_for_surface(surface)
        {
            ov.monitors[idx].frame_pending = false;
            if ov.monitors[idx].configured && ov.monitors[idx].needs_redraw {
                ov.draw_monitor(idx, &self.keymap, &mut self.text_engine, &self.qh);
            }
            return;
        }
        for pin in &mut self.pins {
            if pin.matches_surface(surface) {
                if let Some(surf) = &mut pin.surface {
                    surf.frame_pending = false;
                    if surf.configured && surf.needs_redraw {
                        pin.draw(&self.keymap, &mut self.text_engine, &self.qh);
                    }
                }
                return;
            }
        }
        if let Some(tb) = &mut self.pin_toolbar
            && tb.wl_surface() == surface
        {
            tb.frame_pending = false;
            if tb.configured
                && tb.needs_redraw
                && let Some(pin_idx) = self.pins.iter().position(|p| p.id == tb.pin_id)
            {
                let st = self.pins[pin_idx].editor.toolbar_state();
                if let Some(rect) = tb.draw(&st, &self.keymap, &mut self.text_engine, &self.qh) {
                    self.pins[pin_idx].editor.font_picker.last_caret_rect = Some(rect);
                }
            }
            return;
        }
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.frame_pending = false;
            if menu.configured && menu.needs_redraw {
                menu.draw(&mut self.text_engine, &self.qh);
            }
            return;
        }
        if let Some(rec) = &mut self.active_recording
            && rec.hud.wl_surface() == surface
        {
            rec.hud.frame_pending = false;
            if rec.hud.configured && rec.hud.needs_redraw {
                rec.hud.draw(&mut self.text_engine, &self.qh);
            }
        }
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        output: &wl_output::WlOutput,
    ) {
        for pin in &mut self.pins {
            if pin.matches_surface(surface) && pin.output.is_none() {
                pin.output = Some(output.clone());
                break;
            }
        }
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for DaemonState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
        if self.initial_outputs_seen {
            eprintln!("scene: display added; resetting cached ScreenCast streams");
            self.session.reset_all(false);
            self.reauth_attempted_topology = None;
        }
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
        output: wl_output::WlOutput,
    ) {
        for pin in &mut self.pins {
            if pin.output.as_ref() == Some(&output) {
                pin.output = None;
            }
        }
        if self.initial_outputs_seen {
            eprintln!("scene: display removed; resetting cached ScreenCast streams");
            self.session.reset_all(false);
            self.reauth_attempted_topology = None;
        }
    }
}

impl LayerShellHandler for DaemonState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let surface = layer.wl_surface();
        if self
            .active_recording
            .as_ref()
            .is_some_and(|rec| rec.hud.wl_surface() == surface)
        {
            eprintln!("scene: compositor closed recording HUD surface");
            let _ = self.stop_recording(None);
            return;
        }
        if self
            .overlay
            .as_ref()
            .is_some_and(|ov| ov.monitor_index_for_surface(surface).is_some())
        {
            eprintln!("scene: compositor closed overlay surface");
            self.close_overlay();
            return;
        }
        if self
            .pin_toolbar
            .as_ref()
            .is_some_and(|tb| tb.wl_surface() == surface)
        {
            if let Some(pin_id) = self.pin_toolbar.as_ref().map(|tb| tb.pin_id) {
                self.exit_pin_annotate(pin_id);
            } else {
                self.close_pin_toolbar();
            }
            return;
        }
        if self
            .context_menu
            .as_ref()
            .is_some_and(|m| m.wl_surface() == surface)
        {
            self.close_context_menu();
            return;
        }
        if let Some(pin_id) = self
            .pins
            .iter()
            .find(|p| p.matches_surface(surface))
            .map(|p| p.id)
        {
            self.remove_pin(pin_id);
        }
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        layer: &LayerSurface,
        configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        let surface = layer.wl_surface();

        // 0. Recording HUD configure.
        if let Some(rec) = &mut self.active_recording
            && rec.hud.wl_surface() == surface
        {
            let first_configure = !rec.hud.configured;
            if configure.new_size.0 > 0 && configure.new_size.1 > 0 {
                rec.hud.logical_w = configure.new_size.0;
                rec.hud.logical_h = configure.new_size.1;
            }
            rec.hud.configured = true;
            rec.hud.needs_redraw = true;
            if first_configure {
                rec.hud.apply_input_region(&self.compositor_state);
            }
            if !rec.hud.frame_pending {
                rec.hud.draw(&mut self.text_engine, &self.qh);
            }
            return;
        }

        // 1. Overlay monitor configure.
        if let Some(ov) = &mut self.overlay
            && let Some(idx) = ov.monitor_index_for_surface(surface)
        {
            let mon = &mut ov.monitors[idx];
            if configure.new_size.0 > 0 && configure.new_size.1 > 0 {
                mon.logical_w = configure.new_size.0;
                mon.logical_h = configure.new_size.1;
            }
            mon.configured = true;
            mon.needs_redraw = true;
            if !mon.frame_pending {
                ov.draw_monitor(idx, &self.keymap, &mut self.text_engine, &self.qh);
            }
            return;
        }

        // 2. Pin floating annotation toolbar configure.
        if let Some(tb) = &mut self.pin_toolbar
            && tb.wl_surface() == surface
        {
            let first_configure = !tb.configured;
            tb.configured = true;
            tb.needs_redraw = true;
            if let Some(pin_idx) = self.pins.iter().position(|p| p.id == tb.pin_id) {
                let st = self.pins[pin_idx].editor.toolbar_state();
                if first_configure {
                    tb.apply_input_region(&st, &self.compositor_state);
                }
                if !tb.frame_pending
                    && let Some(rect) = tb.draw(&st, &self.keymap, &mut self.text_engine, &self.qh)
                {
                    self.pins[pin_idx].editor.font_picker.last_caret_rect = Some(rect);
                }
            }
            return;
        }

        // 3. Context menu configure.
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.configured = true;
            menu.needs_redraw = true;
            if !menu.frame_pending {
                menu.draw(&mut self.text_engine, &self.qh);
            }
            return;
        }

        // 4. Pin window configure.
        let mut handoff_done = false;
        for pin in &mut self.pins {
            if pin.matches_surface(surface) {
                let first_configure = pin.surface.as_ref().is_some_and(|s| !s.configured);
                if let Some(surf) = &mut pin.surface {
                    surf.configured = true;
                    surf.needs_redraw = true;
                }
                if first_configure {
                    pin.apply_input_region(&self.compositor_state);
                }
                let can_draw = pin.surface.as_ref().is_some_and(|s| !s.frame_pending);
                if can_draw {
                    pin.draw(&self.keymap, &mut self.text_engine, &self.qh);
                }
                if self.pending_close_overlay_on_pin == Some(pin.id) {
                    handoff_done = true;
                }
                break;
            }
        }
        if handoff_done {
            self.close_overlay();
        }
    }
}

impl SeatHandler for DaemonState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _conn: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat) {
        if self.data_device.is_none() {
            self.data_device = Some(self.data_device_mgr.get_data_device(qh, &seat));
        }
        if self.text_input.is_none()
            && let Some(mgr) = self.text_input_mgr.as_ref().and_then(|g| g.get().ok())
        {
            self.text_input = Some(mgr.get_text_input(&seat, qh, ()));
        }
    }

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if self.data_device.is_none() {
            self.data_device = Some(self.data_device_mgr.get_data_device(qh, &seat));
        }

        if capability == Capability::Keyboard && self.keyboard.is_none() {
            match self.seat_state.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|state, _wl_kbd, event| {
                    state.handle_key_press(&event, 0);
                }),
            ) {
                Ok(kbd) => self.keyboard = Some(kbd),
                Err(err) => eprintln!("scene: failed to create wl_keyboard: {err}"),
            }
        }

        if capability == Capability::Pointer && self.pointer.is_none() {
            match self.seat_state.get_pointer(qh, &seat) {
                Ok(pointer) => {
                    if let Some(mgr) = self
                        .relative_pointer_mgr
                        .as_ref()
                        .and_then(|g| g.get().ok())
                    {
                        self.relative_pointer = Some(mgr.get_relative_pointer(&pointer, qh, ()));
                    }
                    if let Some(mgr) = self.cursor_shape_mgr.as_ref().and_then(|g| g.get().ok()) {
                        self.cursor_shape_device = Some(mgr.get_pointer(&pointer, qh, ()));
                    }
                    self.pointer = Some(pointer);
                }
                Err(err) => eprintln!("scene: failed to create wl_pointer: {err}"),
            }
        }

        if self.text_input.is_none()
            && let Some(mgr) = self.text_input_mgr.as_ref().and_then(|g| g.get().ok())
        {
            self.text_input = Some(mgr.get_text_input(&seat, qh, ()));
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Keyboard
            && let Some(kbd) = self.keyboard.take()
        {
            kbd.release();
        }
        if capability == Capability::Pointer {
            if let Some(csd) = self.cursor_shape_device.take() {
                csd.destroy();
            }
            self.pointer_enter_serial = None;
            self.current_cursor_shape = None;
            self.last_pointer_surface = None;
            if let Some(rp) = self.relative_pointer.take() {
                rp.destroy();
            }
            if let Some(ptr) = self.pointer.take() {
                ptr.release();
            }
        }
    }

    fn remove_seat(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _seat: wl_seat::WlSeat) {
    }
}

impl KeyboardHandler for DaemonState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
        _raw: &[u32],
        _keysyms: &[Keysym],
    ) {
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.keyboard_focused = true;
            return;
        }
        if let Some(tb) = &self.pin_toolbar
            && tb.wl_surface() == surface
        {
            self.focused_pin_id = Some(tb.pin_id);
            return;
        }
        if let Some(pin) = self.pins.iter().find(|p| p.matches_surface(surface)) {
            self.focused_pin_id = Some(pin.id);
        }
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        surface: &wl_surface::WlSurface,
        _serial: u32,
    ) {
        if let Some(menu) = &self.context_menu
            && menu.wl_surface() == surface
        {
            self.close_context_menu();
            return;
        }
        if let Some(tb_pin_id) = self
            .pin_toolbar
            .as_ref()
            .filter(|tb| tb.wl_surface() == surface)
            .map(|tb| tb.pin_id)
        {
            let closed = self
                .pins
                .iter_mut()
                .find(|p| p.id == tb_pin_id)
                .is_some_and(|p| p.editor.close_font_picker());
            if closed {
                self.sync_pin_toolbar_if_active(tb_pin_id);
                self.retarget_ime_after_font_picker_toggle();
            }
            return;
        }
        if let Some(pin_id) = self
            .pins
            .iter()
            .find(|p| p.matches_surface(surface))
            .map(|p| p.id)
        {
            if self.focused_pin_id == Some(pin_id) {
                self.focused_pin_id = None;
            }
            if let Some(menu_id) = self
                .context_menu
                .as_ref()
                .filter(|m| m.pin_id == pin_id && !m.keyboard_focused)
                .map(|m| m.id)
            {
                // Wayland sends `wl_keyboard::leave(pin)` immediately before
                // `wl_keyboard::enter(context_menu)` during focus handoff to the newly
                // mapped menu. Defer dismissal briefly so that handoff does not kill the
                // menu right as it appears, while still closing if focus moved elsewhere.
                let _ = self.loop_handle.insert_source(
                    Timer::from_duration(Duration::from_millis(60)),
                    move |_, _, state| {
                        if state
                            .context_menu
                            .as_ref()
                            .is_some_and(|m| m.id == menu_id && !m.keyboard_focused)
                        {
                            state.close_context_menu();
                        }
                        TimeoutAction::Drop
                    },
                );
            }
        }
    }

    fn press_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.handle_key_press(&event, serial);
    }

    fn repeat_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        serial: u32,
        event: KeyEvent,
    ) {
        self.handle_key_press(&event, serial);
    }

    fn release_key(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        _event: KeyEvent,
    ) {
    }

    fn update_modifiers(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _keyboard: &wl_keyboard::WlKeyboard,
        _serial: u32,
        modifiers: Modifiers,
        _raw_modifiers: RawModifiers,
        _layout: u32,
    ) {
        self.modifiers = modifiers;
        let shift = modifiers.shift;
        if let Some(ov) = &mut self.overlay {
            ov.on_shift_changed(shift);
        } else if let Some(pin_id) = self.annotating_pin_id()
            && let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id)
            && pin.editor.update_shift_modifier(shift)
        {
            pin.mark_dirty();
        }
    }
}

impl PointerHandler for DaemonState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        let mut fallback_motion_pin: Option<usize> = None;

        for event in events {
            let surface = &event.surface;
            let is_leave = matches!(event.kind, PointerEventKind::Leave { .. });

            match event.kind {
                PointerEventKind::Enter { serial, .. } => {
                    self.pointer_enter_serial = Some(serial);
                    // Force a fresh `set_shape` so we never inherit the previous client's cursor.
                    self.current_cursor_shape = None;
                    self.last_pointer_surface = Some((surface.clone(), event.position));
                }
                PointerEventKind::Motion { .. } => {
                    self.last_pointer_surface = Some((surface.clone(), event.position));
                }
                PointerEventKind::Leave { .. } => {
                    if self
                        .current_cursor_shape
                        .as_ref()
                        .is_some_and(|(s, _)| s == surface)
                    {
                        self.current_cursor_shape = None;
                    }
                    if self
                        .last_pointer_surface
                        .as_ref()
                        .is_some_and(|(s, _)| s == surface)
                    {
                        self.last_pointer_surface = None;
                    }
                }
                _ => {}
            }

            // Always stop any active cross-monitor pin or pin-toolbar drag when BTN_LEFT is released,
            // even if the release lands outside the surface.
            if matches!(event.kind, PointerEventKind::Release { button, .. } if button == BTN_LEFT)
            {
                if self.pin_toolbar.as_ref().is_some_and(|tb| tb.dragging) {
                    self.flush_pin_drags();
                    if let Some(tb) = &mut self.pin_toolbar {
                        tb.stop_drag();
                        tb.needs_redraw = true;
                    }
                }
                if self.pins.iter().any(|p| p.dragging) {
                    self.flush_pin_drags();
                    for pin in &mut self.pins {
                        if pin.dragging {
                            pin.stop_drag();
                        }
                    }
                }
                if self
                    .active_recording
                    .as_ref()
                    .is_some_and(|rec| rec.hud.is_dragging())
                {
                    if let Some(rec) = &mut self.active_recording {
                        let _ = rec.hud.on_left_release(event.position);
                        rec.hud.apply_input_region(&self.compositor_state);
                    }
                    let _ = self.conn.flush();
                }
            }

            // 0. Active screen recording HUD pointer handling.
            if self
                .active_recording
                .as_ref()
                .is_some_and(|rec| rec.hud.wl_surface() == surface)
            {
                let mut hud_action = RecordHudAction::None;
                let mut hud_serial = None;
                if let Some(rec) = &mut self.active_recording {
                    match event.kind {
                        PointerEventKind::Enter { .. } => rec.hud.on_pointer_enter(event.position),
                        PointerEventKind::Leave { .. } => rec.hud.on_pointer_leave(),
                        PointerEventKind::Motion { .. } => {
                            rec.hud.on_pointer_motion(event.position)
                        }
                        PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                            hud_action = rec.hud.on_left_press(event.position);
                            hud_serial = Some(serial);
                        }
                        PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                            hud_action = rec.hud.on_left_release(event.position);
                        }
                        _ => {}
                    }
                }
                match hud_action {
                    RecordHudAction::None => {}
                    RecordHudAction::TogglePause => {
                        let _ = self.toggle_pause_recording();
                    }
                    RecordHudAction::Stop => {
                        let _ = self.stop_recording(hud_serial);
                    }
                    RecordHudAction::Cancel => {
                        let _ = self.cancel_recording();
                    }
                    RecordHudAction::SyncInputRegion => {
                        if let Some(rec) = &self.active_recording {
                            rec.hud.apply_input_region(&self.compositor_state);
                            let _ = self.conn.flush();
                        }
                    }
                }
                if !is_leave {
                    self.refresh_cursor_shape_for(surface, event.position);
                }
                continue;
            }

            // 1. Capture overlay / standalone annotate pointer handling.
            if let Some(mon_idx) = self
                .overlay
                .as_ref()
                .and_then(|ov| ov.monitor_index_for_surface(surface))
            {
                match event.kind {
                    PointerEventKind::Enter { .. } => {
                        let keep_ime_on_other_monitor = self.overlay.as_ref().is_some_and(|ov| {
                            ov.selected_monitor_idx().is_some_and(|sel| sel != mon_idx)
                                && (ov.editor.is_text_editing() || ov.editor.is_font_picker_open())
                        });
                        if !keep_ime_on_other_monitor
                            && self
                                .overlay
                                .as_mut()
                                .is_some_and(|ov| ov.focus_monitor(mon_idx))
                        {
                            let _ = self.conn.flush();
                        }
                        if let Some(ov) = &mut self.overlay {
                            ov.on_pointer_enter(mon_idx, event.position);
                        }
                    }
                    PointerEventKind::Leave { .. } => {
                        if let Some(ov) = &mut self.overlay {
                            ov.on_pointer_leave(mon_idx);
                        }
                    }
                    PointerEventKind::Motion { .. } => {
                        let shift = self.modifiers.shift;
                        if let Some(ov) = &mut self.overlay {
                            ov.on_pointer_motion(mon_idx, event.position, shift);
                        }
                    }
                    PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                        let had_other_monitor_ime = self.overlay.as_ref().is_some_and(|ov| {
                            ov.selected_monitor_idx().is_some_and(|sel| sel != mon_idx)
                                && (ov.editor.is_text_editing() || ov.editor.is_font_picker_open())
                        });
                        if !had_other_monitor_ime
                            && self
                                .overlay
                                .as_mut()
                                .is_some_and(|ov| ov.focus_monitor(mon_idx))
                        {
                            let _ = self.conn.flush();
                        }
                        let outcome = self
                            .overlay
                            .as_mut()
                            .map_or(OverlayPointerOutcome::None, |ov| {
                                ov.on_left_press(mon_idx, event.position, &self.text_engine)
                            });
                        if let Some((style, recents)) = self
                            .overlay
                            .as_ref()
                            .map(|ov| (ov.editor.style.clone(), ov.editor.recent_fonts.clone()))
                        {
                            self.persist_style_if_changed(style, recents);
                        }
                        self.handle_overlay_pointer_outcome(outcome, Some(serial));
                        if had_other_monitor_ime
                            && self
                                .overlay
                                .as_mut()
                                .is_some_and(|ov| ov.focus_monitor(mon_idx))
                        {
                            let _ = self.conn.flush();
                        }
                    }
                    PointerEventKind::Release { button, serial, .. } if button == BTN_LEFT => {
                        let outcome = self
                            .overlay
                            .as_mut()
                            .map_or(OverlayPointerOutcome::None, |ov| {
                                ov.on_left_release(mon_idx, event.position)
                            });
                        if let Some((style, recents)) = self
                            .overlay
                            .as_ref()
                            .map(|ov| (ov.editor.style.clone(), ov.editor.recent_fonts.clone()))
                        {
                            self.persist_style_if_changed(style, recents);
                        }
                        self.handle_overlay_pointer_outcome(outcome, Some(serial));
                    }
                    PointerEventKind::Press { button, serial, .. } if button == BTN_RIGHT => {
                        let outcome = self
                            .overlay
                            .as_mut()
                            .map_or(OverlayPointerOutcome::None, CaptureOverlay::on_right_press);
                        self.handle_overlay_pointer_outcome(outcome, Some(serial));
                        if self
                            .overlay
                            .as_mut()
                            .is_some_and(|ov| ov.focus_monitor(mon_idx))
                        {
                            let _ = self.conn.flush();
                        }
                    }
                    PointerEventKind::Axis { vertical, .. } => {
                        if let Some(steps) =
                            scroll_steps(vertical.value120, vertical.discrete, vertical.absolute)
                            && let Some(ov) = &mut self.overlay
                        {
                            let _ = ov.on_pointer_axis(mon_idx, event.position, steps);
                        }
                    }
                    _ => {}
                }
                if !is_leave {
                    self.refresh_cursor_shape_for(surface, event.position);
                }
                continue;
            }

            // 2. Pin floating annotation toolbar pointer handling.
            if self
                .pin_toolbar
                .as_ref()
                .is_some_and(|tb| tb.wl_surface() == surface)
            {
                let pin_id = self.pin_toolbar.as_ref().map(|tb| tb.pin_id);
                let tb_state = pin_id.and_then(|id| {
                    self.pins
                        .iter()
                        .find(|p| p.id == id)
                        .map(|p| p.editor.toolbar_state())
                });
                match event.kind {
                    PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                        if let Some(tb) = &mut self.pin_toolbar {
                            tb.latest_pointer_pos = event.position;
                        }
                        if self.pin_toolbar.as_ref().is_some_and(|tb| tb.dragging) {
                            if self.relative_pointer.is_none()
                                && let Some(id) = pin_id
                                && let Some(grab) = self
                                    .pin_toolbar
                                    .as_ref()
                                    .and_then(|tb| tb.fallback_grab_local)
                            {
                                let dx = event.position.0 - grab.0;
                                let dy = event.position.1 - grab.1;
                                if dx.abs() >= 0.5 || dy.abs() >= 0.5 {
                                    let mon_bounds =
                                        self.pins.iter().find(|p| p.id == id).and_then(|p| {
                                            self.monitor_for_output(p.output.as_ref())
                                        });
                                    if let (Some(pin), Some(tb)) = (
                                        self.pins.iter().find(|p| p.id == id),
                                        &mut self.pin_toolbar,
                                    ) && tb.apply_drag_step(pin, mon_bounds, dx, dy)
                                    {
                                        let _ = self.conn.flush();
                                    }
                                }
                            }
                        } else {
                            let is_tb_dragging = pin_id.is_some_and(|id| {
                                self.pins
                                    .iter()
                                    .find(|p| p.id == id)
                                    .is_some_and(|p| p.editor.is_toolbar_dragging())
                            });
                            if is_tb_dragging {
                                if let (Some(id), Some(st), Some(tb)) =
                                    (pin_id, tb_state.as_ref(), &mut self.pin_toolbar)
                                {
                                    let layout = tb.layout(st);
                                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == id)
                                        && pin.editor.update_toolbar_drag(&layout, event.position)
                                    {
                                        pin.mark_dirty();
                                        tb.needs_redraw = true;
                                    }
                                }
                            } else if let (Some(tb), Some(st)) =
                                (&mut self.pin_toolbar, tb_state.as_ref())
                            {
                                let hit = tb.hit_test(st, event.position);
                                if tb.hovered != hit {
                                    tb.hovered = hit;
                                    tb.needs_redraw = true;
                                }
                            }
                        }
                    }
                    PointerEventKind::Leave { .. } => {
                        if let Some(tb) = &mut self.pin_toolbar
                            && !tb.dragging
                            && tb.hovered.is_some()
                        {
                            tb.hovered = None;
                            tb.needs_redraw = true;
                        }
                    }
                    PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                        self.close_context_menu();
                        if let (Some(id), Some(st)) = (pin_id, tb_state.as_ref())
                            && let Some(layout) = self.pin_toolbar.as_ref().map(|tb| tb.layout(st))
                        {
                            let hit = layout.hit_test(event.position.0, event.position.1);
                            let is_drag_zone = hit == Some(ToolbarHit::DragHandle)
                                || (hit.is_none()
                                    && layout.contains_primary_capsule(
                                        event.position.0,
                                        event.position.1,
                                    ));
                            if is_drag_zone {
                                let did_reset = self
                                    .pin_toolbar
                                    .as_mut()
                                    .is_some_and(|tb| tb.register_grip_click(event.position));
                                if did_reset {
                                    self.sync_pin_toolbar_if_active(id);
                                } else if let Some(tb) = &mut self.pin_toolbar {
                                    tb.start_drag(event.position);
                                }
                            } else if let Some(hit) = hit {
                                if let Some(tb) = &mut self.pin_toolbar {
                                    tb.clear_grip_double_click();
                                }
                                if matches!(
                                    hit,
                                    ToolbarHit::Slider(_)
                                        | ToolbarHit::PickerSv
                                        | ToolbarHit::PickerHue
                                ) {
                                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == id)
                                        && pin.editor.begin_toolbar_drag(
                                            &layout,
                                            hit,
                                            event.position,
                                        )
                                    {
                                        pin.mark_dirty();
                                    }
                                    if let Some(tb) = &mut self.pin_toolbar {
                                        tb.needs_redraw = true;
                                    }
                                } else {
                                    self.handle_pin_toolbar_hit(id, hit, Some(serial));
                                }
                            }
                        }
                    }
                    PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                        let mut ended_style = None;
                        if let Some(id) = pin_id
                            && let Some(pin) = self.pins.iter_mut().find(|p| p.id == id)
                            && pin.editor.end_toolbar_drag()
                        {
                            ended_style =
                                Some((pin.editor.style.clone(), pin.editor.recent_fonts.clone()));
                            if let Some(tb) = &mut self.pin_toolbar {
                                tb.needs_redraw = true;
                            }
                        }
                        if let Some((style, recents)) = ended_style {
                            self.persist_style_if_changed(style, recents);
                        }
                    }
                    PointerEventKind::Axis { vertical, .. } => {
                        if let (Some(id), Some(st)) = (pin_id, tb_state.as_ref())
                            && let Some(steps) = scroll_steps(
                                vertical.value120,
                                vertical.discrete,
                                vertical.absolute,
                            )
                            && let Some(layout) = self.pin_toolbar.as_ref().map(|tb| tb.layout(st))
                            && layout.font_picker_rect.is_some_and(|(x, y, w, h)| {
                                let px = event.position.0 as f32;
                                let py = event.position.1 as f32;
                                px >= x && px <= x + w && py >= y && py <= y + h
                            })
                        {
                            let mut scrolled = false;
                            let mut next_st = None;
                            if let Some(pin) = self.pins.iter_mut().find(|p| p.id == id)
                                && pin.editor.scroll_font_picker(steps)
                            {
                                scrolled = true;
                                next_st = Some(pin.editor.toolbar_state());
                            }
                            if scrolled
                                && let (Some(tb), Some(nst)) =
                                    (&mut self.pin_toolbar, next_st.as_ref())
                            {
                                tb.hovered = tb.hit_test(nst, event.position);
                                tb.needs_redraw = true;
                            }
                        }
                    }
                    _ => {}
                }
                if !is_leave {
                    self.refresh_cursor_shape_for(surface, event.position);
                }
                continue;
            }

            // 3. Context menu pointer handling.
            if self
                .context_menu
                .as_ref()
                .is_some_and(|m| m.wl_surface() == surface)
            {
                match event.kind {
                    PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => {
                        if let Some(menu) = &mut self.context_menu {
                            let hit = menu.hit_test(event.position);
                            if menu.hovered_index != hit {
                                menu.hovered_index = hit;
                                menu.needs_redraw = true;
                            }
                        }
                    }
                    PointerEventKind::Leave { .. } => {
                        if let Some(menu) = &mut self.context_menu
                            && menu.hovered_index.is_some()
                        {
                            menu.hovered_index = None;
                            menu.needs_redraw = true;
                        }
                    }
                    PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                        let clicked = self.context_menu.as_ref().and_then(|menu| {
                            menu.hit_test(event.position)
                                .map(|idx| (menu.pin_id, menu.entries[idx].action))
                        });
                        self.close_context_menu();
                        if let Some((pin_id, action)) = clicked {
                            self.active_pin_target = Some(pin_id);
                            self.dispatch_action(action, Some(serial));
                            self.active_pin_target = None;
                        }
                    }
                    PointerEventKind::Press { button, .. } if button == BTN_RIGHT => {
                        self.close_context_menu();
                    }
                    _ => {}
                }
                if !is_leave {
                    self.refresh_cursor_shape_for(surface, event.position);
                }
                continue;
            }

            // 4. Pin window pointer handling.
            if let Some(pin_idx) = self.pins.iter().position(|p| p.matches_surface(surface)) {
                let pin_id = self.pins[pin_idx].id;
                let annotating = self.pins[pin_idx].annotating;

                if annotating {
                    match event.kind {
                        PointerEventKind::Enter { .. } => {
                            let pin = &mut self.pins[pin_idx];
                            pin.latest_pointer_pos = event.position;
                            if !pin.hovered {
                                pin.hovered = true;
                                pin.mark_dirty();
                            }
                        }
                        PointerEventKind::Leave { .. } => {
                            let pin = &mut self.pins[pin_idx];
                            if pin.hovered {
                                pin.hovered = false;
                                pin.mark_dirty();
                            }
                        }
                        PointerEventKind::Motion { .. } => {
                            let shift = self.modifiers.shift;
                            let pin = &mut self.pins[pin_idx];
                            pin.latest_pointer_pos = event.position;
                            if pin.editor.is_dragging() {
                                let (cx, cy) = pin.surface_to_canvas(event.position);
                                if pin.editor.on_motion(cx, cy, shift) {
                                    pin.mark_dirty();
                                }
                            }
                        }
                        PointerEventKind::Press { button, .. } if button == BTN_LEFT => {
                            self.close_context_menu();
                            self.focused_pin_id = Some(pin_id);
                            if self.pins[pin_idx].editor.close_font_picker() {
                                self.pins[pin_idx].mark_dirty();
                                self.sync_pin_toolbar_if_active(pin_id);
                                self.retarget_ime_after_font_picker_toggle();
                            } else if self.pins[pin_idx].editor.eyedropper_active {
                                let sampled = self.pins[pin_idx].sample_pixel_at(event.position);
                                if let Some([r, g, b, _]) = sampled {
                                    self.pins[pin_idx].editor.apply_eyedropper_rgb(r, g, b);
                                } else {
                                    let _ = self.pins[pin_idx].editor.cancel_eyedropper();
                                }
                                let style = self.pins[pin_idx].editor.style.clone();
                                let recents = self.pins[pin_idx].editor.recent_fonts.clone();
                                self.pins[pin_idx].mark_dirty();
                                self.persist_style_if_changed(style, recents);
                                self.sync_pin_toolbar_if_active(pin_id);
                            } else {
                                let (cx, cy) = self.pins[pin_idx].surface_to_canvas(event.position);
                                let bw = self.pins[pin_idx].transform.base_w as f32;
                                let bh = self.pins[pin_idx].transform.base_h as f32;
                                let evt = self.pins[pin_idx].editor.on_press(cx, cy, bw, bh);
                                self.pins[pin_idx].mark_dirty();
                                match evt {
                                    EditorPointerEvent::StartedTextEdit => {
                                        self.redraw_active_text_surface_now(ActiveTextTarget::Pin(
                                            pin_id,
                                        ));
                                        self.enable_ime_for_active_editor();
                                    }
                                    EditorPointerEvent::EndedTextEdit => {
                                        self.disable_ime();
                                    }
                                    _ => {}
                                }
                                self.sync_pin_toolbar_if_active(pin_id);
                            }
                        }
                        PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                            if self.pins[pin_idx].editor.is_dragging()
                                && self.pins[pin_idx].editor.on_release()
                            {
                                self.pins[pin_idx].mark_dirty();
                                self.sync_pin_toolbar_if_active(pin_id);
                            }
                        }
                        PointerEventKind::Press { button, .. } if button == BTN_RIGHT => {
                            self.focused_pin_id = Some(pin_id);
                            if self.pins[pin_idx].editor.close_font_picker() {
                                self.pins[pin_idx].mark_dirty();
                                self.sync_pin_toolbar_if_active(pin_id);
                                self.retarget_ime_after_font_picker_toggle();
                            } else if self.pins[pin_idx].editor.cancel_eyedropper() {
                                self.pins[pin_idx].mark_dirty();
                                self.sync_pin_toolbar_if_active(pin_id);
                            } else if self.pins[pin_idx].editor.cancel_text_session() {
                                self.disable_ime();
                                self.pins[pin_idx].mark_dirty();
                            } else {
                                self.open_pin_context_menu(pin_idx, event.position);
                            }
                        }
                        PointerEventKind::Axis { vertical, .. } => {
                            if let Some(steps) = scroll_steps(
                                vertical.value120,
                                vertical.discrete,
                                vertical.absolute,
                            ) {
                                if self.modifiers.ctrl {
                                    self.pins[pin_idx].adjust_alpha(steps * 0.08);
                                } else {
                                    let factor = 1.10_f32.powf(steps);
                                    if self.pins[pin_idx]
                                        .apply_center_zoom(factor, &self.compositor_state)
                                    {
                                        self.sync_pin_toolbar_if_active(pin_id);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                    if !is_leave {
                        self.refresh_cursor_shape_for(surface, event.position);
                    }
                    continue;
                }

                // Non-annotating normal pin mode (preserves smooth zwp_relative_pointer_v1 drag).
                match event.kind {
                    PointerEventKind::Enter { .. } => {
                        let pin = &mut self.pins[pin_idx];
                        pin.latest_pointer_pos = event.position;
                        if !pin.dragging {
                            let close_hit = pin.hit_close_badge(event.position);
                            if !pin.hovered || pin.close_hovered != close_hit {
                                pin.hovered = true;
                                pin.close_hovered = close_hit;
                                pin.mark_dirty();
                            }
                        }
                    }
                    PointerEventKind::Leave { .. } => {
                        let pin = &mut self.pins[pin_idx];
                        if !pin.dragging && (pin.hovered || pin.close_hovered) {
                            pin.hovered = false;
                            pin.close_hovered = false;
                            pin.mark_dirty();
                        }
                    }
                    PointerEventKind::Motion { .. } => {
                        let pin = &mut self.pins[pin_idx];
                        pin.latest_pointer_pos = event.position;
                        if pin.dragging {
                            fallback_motion_pin = Some(pin_idx);
                        } else {
                            let close_hit = pin.hit_close_badge(event.position);
                            if !pin.hovered || pin.close_hovered != close_hit {
                                pin.hovered = true;
                                pin.close_hovered = close_hit;
                                pin.mark_dirty();
                            }
                        }
                    }
                    PointerEventKind::Press { button, .. } if button == BTN_LEFT => {
                        self.close_context_menu();
                        self.focused_pin_id = Some(pin_id);
                        if self.pins[pin_idx].hit_close_badge(event.position) {
                            self.remove_pin(pin_id);
                            continue;
                        }
                        if self.pins[pin_idx].register_left_click(event.position) {
                            self.pins[pin_idx].toggle_collapse(&self.compositor_state);
                            self.refresh_cursor_shape_for(surface, event.position);
                            continue;
                        }
                        self.pins[pin_idx].start_drag(event.position);
                    }
                    PointerEventKind::Release { button, .. } if button == BTN_LEFT => {
                        self.flush_pin_drags();
                        for pin in &mut self.pins {
                            if pin.dragging {
                                pin.stop_drag();
                            }
                        }
                    }
                    PointerEventKind::Press { button, .. } if button == BTN_MIDDLE => {
                        self.close_context_menu();
                        self.remove_pin(pin_id);
                        continue;
                    }
                    PointerEventKind::Press { button, .. } if button == BTN_RIGHT => {
                        self.focused_pin_id = Some(pin_id);
                        self.open_pin_context_menu(pin_idx, event.position);
                    }
                    PointerEventKind::Axis { vertical, .. } => {
                        if let Some(steps) =
                            scroll_steps(vertical.value120, vertical.discrete, vertical.absolute)
                        {
                            if self.modifiers.ctrl {
                                self.pins[pin_idx].adjust_alpha(steps * 0.08);
                            } else {
                                let factor = 1.10_f32.powf(steps);
                                self.pins[pin_idx]
                                    .apply_center_zoom(factor, &self.compositor_state);
                            }
                        }
                    }
                    _ => {}
                }
                if !is_leave {
                    self.refresh_cursor_shape_for(surface, event.position);
                }
            }
        }

        // Fallback surface-local drag when zwp_relative_pointer_v1 is unavailable.
        if let Some(pin_idx) = fallback_motion_pin
            && self.relative_pointer.is_none()
            && pin_idx < self.pins.len()
        {
            let pin = &self.pins[pin_idx];
            if pin.dragging
                && !pin.fallback_sync_pending
                && let Some((gx, gy)) = pin.fallback_grab_local
            {
                let dx = pin.latest_pointer_pos.0 - gx;
                let dy = pin.latest_pointer_pos.1 - gy;
                if dx.abs() >= 0.5 || dy.abs() >= 0.5 {
                    self.apply_pin_drag_step(pin_idx, dx, dy, true);
                }
            }
        }
    }
}

/// Update a layer surface's `zwlr_layer_shell_v1` layer when the bound global supports v2+.
fn set_layer_if_supported(layer_surf: &LayerSurface, target: Layer) {
    match layer_surf.kind() {
        SurfaceKind::Wlr(wlr) if wlr.version() >= 2 => {
            layer_surf.set_layer(target);
        }
        _ => {}
    }
}

impl DaemonState {
    // ── Live Playback Mode (Scheme A: Play / Pause) ──────────────────────────

    fn sync_overlay_live_input_regions(&mut self) {
        let Some(ov) = &mut self.overlay else {
            return;
        };
        if ov.live_mode {
            let sel = ov.active_selection();
            let dragging_toolbar = ov.is_toolbar_dragging();
            for (idx, mon) in ov.monitors.iter().enumerate() {
                // Live Mode has no text input / IME, so elevate to Layer::Overlay to stay above
                // fullscreen and keep-above windows when focus moves to underlying applications.
                set_layer_if_supported(&mon.layer, Layer::Overlay);
                mon.layer
                    .set_keyboard_interactivity(KeyboardInteractivity::None);
                let wl_surf = mon.layer.wl_surface();
                match sel {
                    Some((sel_mon, rect)) if idx == sel_mon => {
                        if dragging_toolbar {
                            // Full-surface input while actively dragging so fast pointer motion
                            // never leaves the capsule and drops the drag.
                            wl_surf.set_input_region(None);
                        } else if let Ok(region) = Region::new(&self.compositor_state) {
                            let layout = ov.toolbar_layout(idx, rect);
                            let (px, py, pw, ph) = layout.primary_rect();
                            let pad = 4.0_f32;
                            let rx = (px - pad).floor().max(0.0) as i32;
                            let ry = (py - pad).floor().max(0.0) as i32;
                            let rw = (pw + pad * 2.0).ceil().max(1.0) as i32;
                            let rh = (ph + pad * 2.0).ceil().max(1.0) as i32;
                            region.add(rx, ry, rw, rh);
                            wl_surf.set_input_region(Some(region.wl_region()));
                        }
                    }
                    _ => {
                        // Empty input region on sibling monitors -> 100% click-through.
                        if let Ok(region) = Region::new(&self.compositor_state) {
                            wl_surf.set_input_region(Some(region.wl_region()));
                        }
                    }
                }
                mon.layer.commit();
            }
        } else {
            let sel_mon = ov
                .selected_monitor_idx()
                .or(ov.focused_monitor)
                .unwrap_or(0)
                .min(ov.monitors.len().saturating_sub(1));
            for (idx, mon) in ov.monitors.iter().enumerate() {
                // Return to Layer::Top in frozen edit mode so Fcitx5 IME popups stay on top.
                set_layer_if_supported(&mon.layer, Layer::Top);
                let interactivity = if idx == sel_mon {
                    KeyboardInteractivity::Exclusive
                } else {
                    KeyboardInteractivity::OnDemand
                };
                mon.layer.set_keyboard_interactivity(interactivity);
                mon.layer.wl_surface().set_input_region(None);
                mon.layer.commit();
            }
            ov.focused_monitor = Some(sel_mon);
        }
        let _ = self.conn.flush();
    }

    fn enter_overlay_live_mode(&mut self) {
        let can_enter = self.overlay.as_ref().is_some_and(|ov| {
            !ov.standalone
                && !ov.live_mode
                && !ov.capturing_live_frame
                && ov.selected_monitor_idx().is_some()
        });
        if !can_enter {
            return;
        }
        if let Some(ov) = &mut self.overlay {
            let _ = ov.editor.commit_text_session();
            let _ = ov.editor.close_font_picker();
            ov.editor.color_picker_open = false;
            let _ = ov.editor.cancel_eyedropper();
            ov.editor.draft = None;
            ov.live_mode = true;
            ov.hovered_toolbar = None;
        }
        self.disable_ime();
        self.sync_overlay_live_input_regions();
        if let Some(ov) = &mut self.overlay {
            ov.mark_all_dirty();
        }
        self.refresh_cursor_at_last_pointer();
    }

    fn begin_live_freeze(&mut self, next: LiveFreezeAction) {
        let Some(session_id) = self
            .overlay
            .as_ref()
            .and_then(|ov| (ov.live_mode && !ov.capturing_live_frame).then_some(ov.session_id))
        else {
            return;
        };
        if let Some(ov) = &mut self.overlay {
            ov.capturing_live_frame = true;
            ov.hovered_toolbar = None;
            ov.force_draw_transparent_all(&self.qh);
        }
        let _ = self.conn.flush();

        let _ = self.loop_handle.insert_source(
            Timer::from_duration(Duration::from_millis(65)),
            move |_, _, state| {
                state.finish_live_freeze(session_id, next);
                TimeoutAction::Drop
            },
        );
    }

    fn finish_live_freeze(&mut self, expected_session_id: u64, next: LiveFreezeAction) {
        let still_waiting = self
            .overlay
            .as_ref()
            .is_some_and(|ov| ov.session_id == expected_session_id && ov.capturing_live_frame);
        if !still_waiting {
            return;
        }

        let output_entries = self.collect_output_descriptors();
        let output_descs: Vec<OutputDescriptor> = output_entries.iter().map(|(_, d)| *d).collect();
        let monitor_rects: Vec<MonitorRect> = output_descs.iter().map(|d| d.rect).collect();

        let show_cursor = self
            .overlay
            .as_ref()
            .map_or(self.capture_show_cursor, |ov| ov.capture_show_cursor);
        let captures =
            match self
                .session
                .capture_all_displays_with_cursor(&monitor_rects, false, show_cursor)
            {
                Ok((caps, _)) => caps,
                Err(err) => {
                    eprintln!("scene: live frame capture failed: {err}");
                    if let Some(ov) = &mut self.overlay
                        && ov.session_id == expected_session_id
                    {
                        ov.capturing_live_frame = false;
                        ov.live_mode = false;
                        ov.mark_all_dirty();
                    }
                    self.sync_overlay_live_input_regions();
                    self.refresh_cursor_at_last_pointer();
                    return;
                }
            };

        let raw_displays: Vec<(DisplayInfo, RgbaImage)> = captures
            .into_iter()
            .map(|cap| {
                let img = RgbaImage::from_raw_frame(&cap.frame);
                (cap.display, img)
            })
            .collect();
        let (slices, _) = prepare_display_slices(raw_displays, &output_descs);

        if let Some(ov) = &mut self.overlay
            && ov.session_id == expected_session_id
        {
            let mut updated = vec![false; ov.monitors.len()];
            for (slice_idx, slice) in slices.into_iter().enumerate() {
                let target_output = slice
                    .output_index
                    .and_then(|i| output_entries.get(i).map(|(o, _)| o));
                let target_idx = target_output
                    .and_then(|out| {
                        ov.monitors
                            .iter()
                            .enumerate()
                            .position(|(i, m)| !updated[i] && m.output.as_ref() == Some(out))
                    })
                    .or_else(|| {
                        ov.monitors
                            .iter()
                            .enumerate()
                            .position(|(i, m)| !updated[i] && m.display.rect == slice.display.rect)
                    })
                    .or_else(|| {
                        (slice_idx < ov.monitors.len() && !updated[slice_idx]).then_some(slice_idx)
                    });
                if let Some(idx) = target_idx {
                    ov.replace_monitor_image(idx, slice.image);
                    updated[idx] = true;
                }
            }
            ov.live_mode = false;
            ov.capturing_live_frame = false;
        } else {
            return;
        }

        match next {
            LiveFreezeAction::ResumeEdit => {
                if let Some(ov) = &mut self.overlay {
                    ov.mark_all_dirty();
                }
                self.sync_overlay_live_input_regions();
                self.refresh_cursor_at_last_pointer();
            }
            LiveFreezeAction::Deliver(action, serial) => {
                self.dispatch_action(action, serial);
            }
        }
    }

    fn handle_overlay_pointer_outcome(
        &mut self,
        outcome: OverlayPointerOutcome,
        serial: Option<u32>,
    ) {
        match outcome {
            OverlayPointerOutcome::None => {}
            OverlayPointerOutcome::TriggerAction(action) => {
                self.dispatch_action(action, serial);
            }
            OverlayPointerOutcome::AutoDeliver => {
                self.deliver_overlay_selection(serial);
            }
            OverlayPointerOutcome::ImeEnable(mon_idx) => {
                self.redraw_active_text_surface_now(ActiveTextTarget::Overlay(mon_idx));
                self.enable_ime_for_active_editor();
            }
            OverlayPointerOutcome::ImeDisable => {
                self.disable_ime();
            }
            OverlayPointerOutcome::ImeRetarget => {
                self.retarget_ime_after_font_picker_toggle();
            }
            OverlayPointerOutcome::ImeSyncSearch => {
                if let Some(idx) = self.overlay.as_ref().and_then(|o| o.selected_monitor_idx()) {
                    self.redraw_active_text_surface_now(ActiveTextTarget::OverlayFontSearch(idx));
                }
                self.sync_ime_state(Some(ChangeCause::Other), true);
            }
            OverlayPointerOutcome::ToggleLiveMode => {
                if self.overlay.as_ref().is_some_and(|ov| ov.live_mode) {
                    self.begin_live_freeze(LiveFreezeAction::ResumeEdit);
                } else {
                    self.enter_overlay_live_mode();
                }
            }
            OverlayPointerOutcome::SyncLiveInputRegion => {
                self.sync_overlay_live_input_regions();
            }
            OverlayPointerOutcome::StartRecording(options) => {
                if let Err(err) = self.start_recording_from_overlay(options) {
                    eprintln!("scene: {err}");
                }
            }
        }
    }

    // ── Screen Recording Lifecycle ───────────────────────────────────────────

    fn start_record_command(&mut self, cmd: RecordCommand) -> Result<serde_json::Value, String> {
        if self.active_recording.is_some() {
            return Err("a screen recording is already in progress".to_owned());
        }

        let cfg_opts = RecordOptions::from_config(&self.app_config.record);
        let format = cmd.format.unwrap_or(cfg_opts.format);
        let fps = cmd
            .fps
            .or_else(|| {
                if cmd.format.is_some() {
                    Some(format.default_fps())
                } else {
                    self.app_config.record.clamped_fps()
                }
            })
            .unwrap_or_else(|| format.default_fps())
            .clamp(RecordConfig::MIN_FPS, RecordConfig::MAX_FPS);
        let audio = cmd.audio.unwrap_or(cfg_opts.audio);
        let show_cursor = cmd.show_cursor.unwrap_or(cfg_opts.show_cursor);
        let options = RecordOptions {
            format,
            fps,
            audio,
            show_cursor,
            out_path: cmd.out,
            encoder: cfg_opts.encoder,
        };

        match cmd.mode {
            CaptureMode::Screen => {
                let output_entries = self.collect_output_descriptors();
                let (output, mon_rect, mon_scale) = output_entries
                    .iter()
                    .find(|(_, d)| d.rect.contains(0, 0))
                    .or_else(|| output_entries.first())
                    .map(|(o, d)| (Some(o.clone()), d.rect, d.scale))
                    .unwrap_or((None, MonitorRect::new(0, 0, 1920, 1080), Some(1.0)));
                let rect = RectI::new(
                    0,
                    0,
                    mon_rect.width.max(1) as u32,
                    mon_rect.height.max(1) as u32,
                );
                let out_path =
                    self.start_recording_for_rect(rect, output, mon_rect, mon_scale, options)?;
                Ok(json!({ "recording": true, "path": out_path }))
            }
            CaptureMode::Region | CaptureMode::Window => self.execute_capture(
                CaptureCommand {
                    mode: cmd.mode,
                    delay_secs: 0,
                    delivery: CaptureDelivery::Record(options),
                    show_cursor: None,
                },
                None,
            ),
        }
    }

    fn start_recording_from_overlay(&mut self, options: RecordOptions) -> Result<PathBuf, String> {
        let Some((rect, output, mon_rect, mon_scale)) = self.overlay.as_ref().and_then(|ov| {
            let (mon_idx, rect) = ov.active_selection()?;
            let mon = ov.monitors.get(mon_idx)?;
            let mon_rect = MonitorRect::new(
                mon.display.rect.x,
                mon.display.rect.y,
                mon.logical_w as i32,
                mon.logical_h as i32,
            );
            Some((
                rect,
                mon.output.clone(),
                mon_rect,
                Some(mon.effective_scale()),
            ))
        }) else {
            return Err("no active selection to record".to_owned());
        };
        self.start_recording_for_rect(rect, output, mon_rect, mon_scale, options)
    }

    fn start_recording_for_rect(
        &mut self,
        rect_logical: RectI,
        target_output: Option<wl_output::WlOutput>,
        target_monitor_rect: MonitorRect,
        target_scale: Option<f64>,
        mut options: RecordOptions,
    ) -> Result<PathBuf, String> {
        if self.active_recording.is_some() {
            return Err("a screen recording is already in progress".to_owned());
        }
        if rect_logical.is_empty() {
            return Err("recording region is empty".to_owned());
        }

        // Dismiss overlay / menus cleanly BEFORE starting PipeWire frame recording.
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.close_overlay();
        let _ = self.conn.flush();

        if options.out_path.is_none() {
            options.out_path = Some(record::resolve_output_path(
                options.format,
                None,
                self.app_config.record.save_dir_str(),
            ));
        }
        if options.encoder.is_none() {
            options.encoder = self.app_config.record.encoder_str().map(str::to_owned);
        }

        let output_entries = self.collect_output_descriptors();
        let output_descs: Vec<OutputDescriptor> = output_entries.iter().map(|(_, d)| *d).collect();
        let monitor_rects: Vec<MonitorRect> = output_descs.iter().map(|d| d.rect).collect();
        let topology_key = monitor_topology_key(&monitor_rects);

        let had_token = self.session.has_restore_token_cursor(options.show_cursor);
        let backend = self
            .session
            .ensure_connected_cursor(options.show_cursor)
            .map_err(|e| format!("recording ScreenCast connect failed: {e}"))?;
        let mut displays = backend
            .list_displays()
            .map_err(|e| format!("failed to list recording displays: {e}"))?;
        let display_rects: Vec<ScreenRect> = displays.iter().map(|d| d.rect).collect();
        let allow_reauth = self.reauth_attempted_topology.as_ref() != Some(&topology_key);
        if allow_reauth
            && monitor_rects.len() > 1
            && had_token
            && !captures_cover_monitors(&display_rects, &monitor_rects)
        {
            self.reauth_attempted_topology = Some(topology_key);
            displays = self
                .session
                .reauthorize_cursor(options.show_cursor)
                .map_err(|e| format!("recording display re-authorization failed: {e}"))?;
        }
        if displays.is_empty() {
            return Err("no displays available for recording".to_owned());
        }

        let target_output_idx = target_output
            .as_ref()
            .and_then(|out| output_entries.iter().position(|(o, _)| o == out));
        let target = resolve_recording_stream_target(
            &displays,
            &output_descs,
            target_output_idx,
            target_monitor_rect,
            rect_logical,
        )
        .ok_or_else(|| "failed to map recording region onto PipeWire display stream".to_owned())?;

        let effective_fps = if options.fps == 0 {
            options.format.default_fps()
        } else {
            options.fps
        }
        .clamp(RecordConfig::MIN_FPS, RecordConfig::MAX_FPS);

        let sub = self
            .session
            .subscribe_frames(target.display_index, effective_fps, options.show_cursor)
            .map_err(|e| format!("failed to subscribe to screen frames: {e}"))?;

        let session_id = self.next_record_session_id;
        self.next_record_session_id += 1;
        let done_tx = self.record_done_tx.clone();
        let format = options.format;

        let recorder = RecorderHandle::start(
            sub,
            target.stream_rect,
            target.stream_logical_size,
            options,
            Some(Box::new(move |res| {
                let _ = done_tx.send((session_id, res));
            })),
        )
        .map_err(|e| format!("failed to start recorder: {e}"))?;

        let out_path = recorder.status().output_path;
        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        let hud = match RecordHud::new(
            session_id,
            rect_logical,
            target_monitor_rect,
            target_output,
            target_scale,
            format,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        ) {
            Ok(hud) => hud,
            Err(err) => {
                recorder.cancel();
                return Err(err);
            }
        };

        self.active_recording = Some(ActiveRecording {
            session_id,
            recorder,
            hud,
            finalizing: false,
            stop_serial: None,
            last_synced_secs: 0,
            last_synced_paused: false,
        });
        self.sync_tray();
        let _ = self.conn.flush();
        eprintln!("scene: started recording -> {}", out_path.display());
        Ok(out_path)
    }

    fn stop_recording(&mut self, serial: Option<u32>) -> Result<serde_json::Value, String> {
        let Some(rec) = &mut self.active_recording else {
            return Err("no active screen recording".to_owned());
        };
        if !rec.finalizing {
            rec.finalizing = true;
            if serial.is_some() {
                rec.stop_serial = serial;
            }
            rec.hud.set_finalizing(true);
            rec.recorder.request_stop();
            let _ = self.conn.flush();
        }
        Ok(json!({ "stopping": true }))
    }

    fn toggle_pause_recording(&mut self) -> Result<serde_json::Value, String> {
        let Some(rec) = &mut self.active_recording else {
            return Err("no active screen recording".to_owned());
        };
        if rec.finalizing {
            return Ok(json!({ "finalizing": true }));
        }
        let paused = rec.recorder.toggle_pause();
        rec.hud.set_paused(paused);
        rec.last_synced_paused = paused;
        self.sync_tray();
        let _ = self.conn.flush();
        Ok(json!({ "paused": paused }))
    }

    fn cancel_recording(&mut self) -> Result<serde_json::Value, String> {
        let Some(mut rec) = self.active_recording.take() else {
            return Err("no active screen recording".to_owned());
        };
        rec.hud.destroy();
        rec.recorder.request_cancel();
        self.sync_tray();
        let _ = self.conn.flush();
        Ok(json!({ "cancelled": true }))
    }

    fn on_recording_done(
        &mut self,
        session_id: u64,
        result: Result<RecordCompletion, RecordError>,
    ) {
        let stop_serial = self
            .active_recording
            .as_ref()
            .filter(|rec| rec.session_id == session_id)
            .and_then(|rec| rec.stop_serial);

        if let Ok(completion) = &result {
            // Offer file URI while our HUD surface/connection is still live (falling back to wl-copy).
            self.copy_file_uri_to_clipboard(&completion.path, stop_serial);
        }

        if self
            .active_recording
            .as_ref()
            .is_some_and(|rec| rec.session_id == session_id)
            && let Some(mut rec) = self.active_recording.take()
        {
            rec.hud.destroy();
            let _ = self.conn.flush();
            self.sync_tray();
        }

        match result {
            Ok(completion) => {
                eprintln!(
                    "scene: saved recording {} ({:.1}s, {} frames, {} KiB)",
                    completion.path.display(),
                    completion.duration.as_secs_f64(),
                    completion.frames,
                    completion.size_bytes.div_ceil(1024),
                );
                notify_recording_saved(&completion.path);
            }
            Err(RecordError::Cancelled) => {
                eprintln!("scene: recording cancelled");
            }
            Err(err) => {
                eprintln!("scene: recording failed: {err}");
            }
        }
    }

    fn handle_pin_toolbar_hit(&mut self, pin_id: u64, hit: ToolbarHit, serial: Option<u32>) {
        match hit {
            ToolbarHit::Action(act) => match act {
                ToolbarAction::Save => {
                    self.active_pin_target = Some(pin_id);
                    self.dispatch_action(Action::PinSave, serial);
                    self.active_pin_target = None;
                }
                ToolbarAction::Copy => {
                    self.active_pin_target = Some(pin_id);
                    self.dispatch_action(Action::PinCopy, serial);
                    self.active_pin_target = None;
                }
                ToolbarAction::Done | ToolbarAction::Cancel => {
                    self.exit_pin_annotate(pin_id);
                }
                ToolbarAction::Pin | ToolbarAction::LiveToggle | ToolbarAction::Record => {}
            },
            other => {
                let mut outcome = Default::default();
                let mut next_persisted = None;
                if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                    outcome = pin.editor.apply_toolbar_hit(other, &self.text_engine);
                    if outcome.style_changed {
                        next_persisted =
                            Some((pin.editor.style.clone(), pin.editor.recent_fonts.clone()));
                    }
                    pin.mark_dirty();
                }
                if let Some((style, recents)) = next_persisted {
                    self.persist_style_if_changed(style, recents);
                }
                self.sync_pin_toolbar_if_active(pin_id);
                if outcome.ime_retarget {
                    self.retarget_ime_after_font_picker_toggle();
                } else if outcome.font_search_cleared {
                    self.redraw_active_text_surface_now(ActiveTextTarget::PinFontSearch(pin_id));
                    self.sync_ime_state(Some(ChangeCause::Other), true);
                } else if outcome.ended_text_session {
                    self.disable_ime();
                }
            }
        }
    }

    fn open_pin_context_menu(&mut self, pin_idx: usize, pos_in_pin: (f64, f64)) {
        self.close_context_menu();
        let Some(pin) = self.pins.get(pin_idx) else {
            return;
        };
        let mon_bounds = self.monitor_for_output(pin.output.as_ref());
        let cursor_on_mon = (
            pin.transform.margin_x.round() as i32 + pos_in_pin.0.round() as i32,
            pin.transform.margin_y.round() as i32 + pos_in_pin.1.round() as i32,
        );
        let menu_id = self.next_menu_id;
        self.next_menu_id += 1;

        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        match ContextMenu::open_for_pin(
            menu_id,
            pin,
            cursor_on_mon,
            mon_bounds,
            &self.keymap,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        ) {
            Ok(menu) => {
                self.context_menu = Some(menu);
                let _ = self.conn.flush();
            }
            Err(err) => eprintln!("scene: failed to open context menu: {err}"),
        }
    }
}

impl ShmHandler for DaemonState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl DataDeviceHandler for DaemonState {
    fn enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wayland_client::protocol::wl_data_device::WlDataDevice,
        _x: f64,
        _y: f64,
        _wl_surface: &wl_surface::WlSurface,
    ) {
    }

    fn leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wayland_client::protocol::wl_data_device::WlDataDevice,
    ) {
    }

    fn motion(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wayland_client::protocol::wl_data_device::WlDataDevice,
        _x: f64,
        _y: f64,
    ) {
    }

    fn selection(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wayland_client::protocol::wl_data_device::WlDataDevice,
    ) {
    }

    fn drop_performed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _data_device: &wayland_client::protocol::wl_data_device::WlDataDevice,
    ) {
    }
}

impl DataOfferHandler for DaemonState {
    fn source_actions(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _offer: &mut smithay_client_toolkit::data_device_manager::data_offer::DragOffer,
        _actions: DndAction,
    ) {
    }

    fn selected_action(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _offer: &mut smithay_client_toolkit::data_device_manager::data_offer::DragOffer,
        _actions: DndAction,
    ) {
    }
}

impl DataSourceHandler for DaemonState {
    fn accept_mime(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &WlDataSource,
        _mime: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &WlDataSource,
        mime: String,
        fd: WritePipe,
    ) {
        self.clipboard.handle_send_request(&mime, fd);
    }

    fn cancelled(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, source: &WlDataSource) {
        self.clipboard.handle_cancelled_for(source);
    }

    fn dnd_dropped(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _source: &WlDataSource) {
    }

    fn dnd_finished(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &WlDataSource,
    ) {
    }

    fn action(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _source: &WlDataSource,
        _action: DndAction,
    ) {
    }
}

impl Dispatch<ZwpRelativePointerV1, ()> for DaemonState {
    fn event(
        state: &mut Self,
        _proxy: &ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event {
            if let Some(tb) = &mut state.pin_toolbar
                && tb.dragging
            {
                tb.pending_drag_dx += dx;
                tb.pending_drag_dy += dy;
            } else if let Some(pin) = state.pins.iter_mut().find(|p| p.dragging) {
                pin.pending_drag_dx += dx;
                pin.pending_drag_dy += dy;
            }
        }
    }
}

impl Dispatch<ZwpTextInputV3, ()> for DaemonState {
    fn event(
        state: &mut Self,
        _proxy: &ZwpTextInputV3,
        event: zwp_text_input_v3::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwp_text_input_v3::Event::Enter { surface } => {
                state.ime_entered_surface = Some(surface);
                state.last_sent_cursor_rect = None;
                state.last_sent_surrounding = None;
                if let Some(ime) = state.active_text_input_mut() {
                    ime.on_enter();
                }
                state.enable_ime_for_active_editor();
            }
            zwp_text_input_v3::Event::Leave { surface } => {
                if state.ime_entered_surface.as_ref() == Some(&surface) {
                    state.ime_entered_surface = None;
                    state.ime_enabled_surface = None;
                    state.last_sent_cursor_rect = None;
                    state.last_sent_surrounding = None;
                    let target = state.active_text_target();
                    if let Some(ime) = state.active_text_input_mut() {
                        let _ = ime.on_leave();
                    }
                    if let Some(t) = target {
                        match t {
                            ActiveTextTarget::OverlayFontSearch(idx)
                            | ActiveTextTarget::Overlay(idx) => {
                                if let Some(ov) = &mut state.overlay {
                                    ov.mark_dirty(idx);
                                }
                            }
                            ActiveTextTarget::PinFontSearch(pin_id) => {
                                if let Some(tb) = &mut state.pin_toolbar
                                    && tb.pin_id == pin_id
                                {
                                    tb.needs_redraw = true;
                                }
                            }
                            ActiveTextTarget::Pin(pin_id) => {
                                if let Some(pin) = state.pins.iter_mut().find(|p| p.id == pin_id) {
                                    pin.mark_dirty();
                                }
                            }
                        }
                    }
                }
            }
            zwp_text_input_v3::Event::PreeditString {
                text,
                cursor_begin,
                cursor_end,
            } => {
                if let Some(ime) = state.active_text_input_mut() {
                    ime.queue_preedit(text, cursor_begin, cursor_end);
                }
            }
            zwp_text_input_v3::Event::CommitString { text } => {
                if let Some(ime) = state.active_text_input_mut() {
                    ime.queue_commit(text);
                }
            }
            zwp_text_input_v3::Event::DeleteSurroundingText {
                before_length,
                after_length,
            } => {
                if let Some(ime) = state.active_text_input_mut() {
                    ime.queue_delete_surrounding(before_length, after_length);
                }
            }
            zwp_text_input_v3::Event::Done { serial } => {
                let Some(target) = state.active_text_target() else {
                    return;
                };
                let outcome = match state.active_text_input_mut() {
                    Some(ime) => ime.on_done(serial),
                    None => return,
                };
                if outcome.changed {
                    match target {
                        ActiveTextTarget::OverlayFontSearch(_) => {
                            if let Some(ov) = &mut state.overlay {
                                ov.editor.font_picker.reset_caret_blink();
                                if outcome.text_changed {
                                    ov.editor.rebuild_font_entries(&state.text_engine);
                                }
                            }
                        }
                        ActiveTextTarget::PinFontSearch(pin_id) => {
                            if let Some(pin) = state.pins.iter_mut().find(|p| p.id == pin_id) {
                                pin.editor.font_picker.reset_caret_blink();
                                if outcome.text_changed {
                                    pin.editor.rebuild_font_entries(&state.text_engine);
                                }
                            }
                        }
                        ActiveTextTarget::Overlay(_) => {
                            if let Some(ov) = &mut state.overlay
                                && let Some(ts) = &mut ov.editor.text_session
                            {
                                ts.reset_caret_blink();
                            }
                        }
                        ActiveTextTarget::Pin(pin_id) => {
                            if let Some(pin) = state.pins.iter_mut().find(|p| p.id == pin_id)
                                && let Some(ts) = &mut pin.editor.text_session
                            {
                                ts.reset_caret_blink();
                            }
                        }
                    }
                    state.redraw_active_text_surface_now(target);
                    state.sync_ime_state(None, true);
                } else if outcome.serial_matched {
                    state.sync_ime_state(None, true);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, DragSyncCallback> for DaemonState {
    fn event(
        state: &mut Self,
        _proxy: &wl_callback::WlCallback,
        event: wl_callback::Event,
        data: &DragSyncCallback,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_callback::Event::Done { .. })
            && let Some(pin) = state.pins.iter_mut().find(|p| p.id == data.pin_id)
        {
            pin.fallback_sync_pending = false;
        }
    }
}

impl Dispatch<WpCursorShapeDeviceV1, ()> for DaemonState {
    fn event(
        _state: &mut Self,
        _proxy: &WpCursorShapeDeviceV1,
        _event: wp_cursor_shape_device_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpViewport, ()> for DaemonState {
    fn event(
        _state: &mut Self,
        _proxy: &WpViewport,
        _event: wp_viewport::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WpFractionalScaleV1, ScaleTarget> for DaemonState {
    fn event(
        state: &mut Self,
        _proxy: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        data: &ScaleTarget,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let wp_fractional_scale_v1::Event::PreferredScale { scale } = event else {
            return;
        };
        if scale == 0 {
            return;
        }
        let new_scale = f64::from(scale) / 120.0;
        match *data {
            ScaleTarget::Overlay {
                session_id,
                monitor_idx,
            } => {
                if let Some(ov) = &mut state.overlay
                    && ov.session_id == session_id
                    && let Some(mon) = ov.monitors.get_mut(monitor_idx)
                    && mon
                        .fractional_scale
                        .is_none_or(|old| (old - new_scale).abs() > 1e-4)
                {
                    mon.fractional_scale = Some(new_scale);
                    mon.needs_redraw = true;
                }
            }
            ScaleTarget::Pin(pin_id) => {
                if let Some(pin) = state.pins.iter_mut().find(|p| p.id == pin_id)
                    && let Some(surf) = &mut pin.surface
                    && surf
                        .fractional_scale
                        .is_none_or(|old| (old - new_scale).abs() > 1e-4)
                {
                    surf.fractional_scale = Some(new_scale);
                    surf.needs_redraw = true;
                }
            }
            ScaleTarget::PinToolbar(tb_id) => {
                if let Some(tb) = &mut state.pin_toolbar
                    && tb.id == tb_id
                    && tb
                        .fractional_scale
                        .is_none_or(|old| (old - new_scale).abs() > 1e-4)
                {
                    tb.fractional_scale = Some(new_scale);
                    tb.needs_redraw = true;
                }
            }
            ScaleTarget::Menu(menu_id) => {
                if let Some(menu) = &mut state.context_menu
                    && menu.id == menu_id
                    && menu
                        .fractional_scale
                        .is_none_or(|old| (old - new_scale).abs() > 1e-4)
                {
                    menu.fractional_scale = Some(new_scale);
                    menu.needs_redraw = true;
                }
            }
            ScaleTarget::RecordHud(session_id) => {
                if let Some(rec) = &mut state.active_recording
                    && rec.session_id == session_id
                    && rec
                        .hud
                        .fractional_scale
                        .is_none_or(|old| (old - new_scale).abs() > 1e-4)
                {
                    rec.hud.fractional_scale = Some(new_scale);
                    rec.hud.needs_redraw = true;
                }
            }
        }
    }
}

delegate_compositor!(DaemonState);
delegate_output!(DaemonState);
delegate_shm!(DaemonState);
delegate_seat!(DaemonState);
delegate_keyboard!(DaemonState);
delegate_pointer!(DaemonState);
delegate_layer!(DaemonState);
delegate_data_device!(DaemonState);
delegate_registry!(DaemonState);

delegate_simple!(DaemonState, WpViewporter, 1);
delegate_simple!(DaemonState, WpFractionalScaleManagerV1, 1);
delegate_simple!(DaemonState, ZwpRelativePointerManagerV1, 1);
delegate_simple!(DaemonState, WpCursorShapeManagerV1, 1);
delegate_simple!(DaemonState, ZwpTextInputManagerV3, 2);

impl ProvidesRegistryState for DaemonState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

// ── Geometry & Input Helpers ─────────────────────────────────────────────────

/// Pure geometry metadata extracted from a Wayland `wl_output` for deterministic matching and
/// combined-workspace slicing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputDescriptor {
    pub rect: MonitorRect,
    pub location: (i32, i32),
    pub logical_position: Option<(i32, i32)>,
    pub logical_size: Option<(i32, i32)>,
    pub mode_size: Option<(i32, i32)>,
    pub scale: Option<f64>,
}

/// Per-monitor capture slice ready to be bound to a Wayland `wl_output`.
#[derive(Debug, Clone)]
pub struct PreparedMonitorSlice {
    pub display: DisplayInfo,
    pub output_index: Option<usize>,
    pub image: RgbaImage,
}

struct PreparedDisplay {
    display: DisplayInfo,
    output: Option<wl_output::WlOutput>,
    image: RgbaImage,
}

fn monitor_topology_key(rects: &[MonitorRect]) -> Vec<(i32, i32, i32, i32)> {
    let mut key: Vec<(i32, i32, i32, i32)> = rects
        .iter()
        .map(|r| (r.x, r.y, r.width, r.height))
        .collect();
    key.sort_unstable();
    key
}

/// Assign each captured [`DisplayInfo`] to a **distinct** Wayland output index in `outputs`.
///
/// Uses a four-pass greedy matching strategy so no two captures are ever assigned to the same
/// `wl_output` when enough outputs exist:
/// 1. Exact logical position AND logical size match.
/// 2. Exact logical position (or `wl_output` location) match.
/// 3. Exact logical size OR exact physical mode dimensions match.
/// 4. Closest monitor center distance (breaking ties by lowest unassigned index).
pub fn assign_captures_to_outputs(
    displays: &[DisplayInfo],
    outputs: &[OutputDescriptor],
) -> Vec<Option<usize>> {
    let mut assigned = vec![None; displays.len()];
    if displays.is_empty() || outputs.is_empty() {
        return assigned;
    }

    let mut used = vec![false; outputs.len()];

    // Pass 1: exact logical position AND logical size match.
    for (di, d) in displays.iter().enumerate() {
        if assigned[di].is_some() {
            continue;
        }
        let pos = (d.rect.x, d.rect.y);
        let size = (d.rect.width as i32, d.rect.height as i32);
        if let Some(oi) = outputs.iter().enumerate().position(|(i, o)| {
            !used[i]
                && ((o.logical_position == Some(pos) && o.logical_size == Some(size))
                    || (o.rect.x == pos.0
                        && o.rect.y == pos.1
                        && o.rect.width == size.0
                        && o.rect.height == size.1))
        }) {
            assigned[di] = Some(oi);
            used[oi] = true;
        }
    }

    // Pass 2: exact logical position (or wl_output location) match.
    for (di, d) in displays.iter().enumerate() {
        if assigned[di].is_some() {
            continue;
        }
        let pos = (d.rect.x, d.rect.y);
        if let Some(oi) = outputs.iter().enumerate().position(|(i, o)| {
            !used[i]
                && (o.logical_position == Some(pos)
                    || o.location == pos
                    || (o.rect.x == pos.0 && o.rect.y == pos.1))
        }) {
            assigned[di] = Some(oi);
            used[oi] = true;
        }
    }

    // Pass 3: exact logical size OR exact physical mode dimensions match.
    for (di, d) in displays.iter().enumerate() {
        if assigned[di].is_some() {
            continue;
        }
        let lsize = (d.rect.width as i32, d.rect.height as i32);
        let psize = (d.pixel_width as i32, d.pixel_height as i32);
        if let Some(oi) = outputs.iter().enumerate().position(|(i, o)| {
            !used[i]
                && (o.logical_size == Some(lsize)
                    || (o.rect.width == lsize.0 && o.rect.height == lsize.1)
                    || o.mode_size == Some(psize))
        }) {
            assigned[di] = Some(oi);
            used[oi] = true;
        }
    }

    // Pass 4: closest monitor center distance (ties broken by lowest remaining unassigned index).
    for (di, d) in displays.iter().enumerate() {
        if assigned[di].is_some() {
            continue;
        }
        let dcx = i64::from(d.rect.x) * 2 + i64::from(d.rect.width);
        let dcy = i64::from(d.rect.y) * 2 + i64::from(d.rect.height);
        let best = outputs
            .iter()
            .enumerate()
            .filter(|&(i, _)| !used[i])
            .min_by_key(|&(i, o)| {
                let ocx = i64::from(o.rect.x) * 2 + i64::from(o.rect.width);
                let ocy = i64::from(o.rect.y) * 2 + i64::from(o.rect.height);
                let dx = dcx - ocx;
                let dy = dcy - ocy;
                (
                    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)),
                    i,
                )
            })
            .map(|(i, _)| i);
        if let Some(oi) = best {
            assigned[di] = Some(oi);
            used[oi] = true;
        }
    }

    assigned
}

/// Expand raw captured `(DisplayInfo, RgbaImage)` streams into per-monitor slices aligned with
/// `outputs`.
///
/// - If a single combined "Entire Workspace / All Screens" stream spans multiple monitors, slices
///   its backing `RgbaImage` cleanly into one [`PreparedMonitorSlice`] per covered monitor and
///   returns `(slices, true)`.
/// - Otherwise assigns each stream 1-to-1 to a distinct output via [`assign_captures_to_outputs`]
///   and returns `(slices, false)`.
pub fn prepare_display_slices(
    captures: Vec<(DisplayInfo, RgbaImage)>,
    outputs: &[OutputDescriptor],
) -> (Vec<PreparedMonitorSlice>, bool) {
    if captures.len() == 1 && outputs.len() > 1 {
        let monitor_rects: Vec<MonitorRect> = outputs.iter().map(|o| o.rect).collect();
        if let Some(mapping) = detect_combined_workspace(captures[0].0.rect, &monitor_rects) {
            let (_, ref full_image) = captures[0];
            let mut sliced = Vec::with_capacity(outputs.len());
            for (idx, out) in outputs.iter().enumerate() {
                if out.rect.width <= 0 || out.rect.height <= 0 {
                    continue;
                }
                let rel = RectI::new(
                    out.rect.x - mapping.origin_x,
                    out.rect.y - mapping.origin_y,
                    out.rect.width as u32,
                    out.rect.height as u32,
                );
                let Some(cropped) =
                    full_image.crop_logical(mapping.logical_width, mapping.logical_height, rel)
                else {
                    continue;
                };
                let scale = out
                    .scale
                    .filter(|s| s.is_finite() && *s > 0.1)
                    .unwrap_or_else(|| cropped.width as f64 / (out.rect.width.max(1) as f64));
                let display = DisplayInfo {
                    index: idx as u32,
                    primary: out.rect.contains(0, 0),
                    rect: ScreenRect {
                        x: out.rect.x,
                        y: out.rect.y,
                        width: out.rect.width as u32,
                        height: out.rect.height as u32,
                    },
                    pixel_width: cropped.width,
                    pixel_height: cropped.height,
                    scale,
                };
                sliced.push(PreparedMonitorSlice {
                    display,
                    output_index: Some(idx),
                    image: cropped,
                });
            }
            if sliced.len() >= 2 {
                if !sliced.iter().any(|s| s.display.primary)
                    && let Some(first) = sliced.first_mut()
                {
                    first.display.primary = true;
                }
                return (sliced, true);
            }
        }
    }

    let displays: Vec<DisplayInfo> = captures.iter().map(|(d, _)| d.clone()).collect();
    let assignments = assign_captures_to_outputs(&displays, outputs);
    let slices = captures
        .into_iter()
        .zip(assignments)
        .map(|((display, image), output_index)| PreparedMonitorSlice {
            display,
            output_index,
            image,
        })
        .collect();
    (slices, false)
}

/// Resolved PipeWire stream target for recording a monitor-local logical crop rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordingStreamTarget {
    /// `DisplayInfo::index` passed to [`CaptureSession::subscribe_frames`].
    pub display_index: u32,
    /// Logical crop rectangle in the PipeWire stream's coordinate space.
    pub stream_rect: RectI,
    /// Total logical dimensions `(width, height)` of the PipeWire stream.
    pub stream_logical_size: (u32, u32),
}

fn clamp_rect_to_size(rect: RectI, max_w: u32, max_h: u32) -> Option<RectI> {
    if max_w == 0 || max_h == 0 || rect.is_empty() {
        return None;
    }
    let mw = max_w as i32;
    let mh = max_h as i32;
    let x0 = rect.x.clamp(0, mw);
    let y0 = rect.y.clamp(0, mh);
    let x1 = rect.right().clamp(x0, mw);
    let y1 = rect.bottom().clamp(y0, mh);
    let w = (x1 - x0) as u32;
    let h = (y1 - y0) as u32;
    (w > 0 && h > 0).then(|| RectI::new(x0, y0, w, h))
}

/// Map a monitor-local logical recording rectangle (`local_rect` on `target_monitor_rect` /
/// `target_output_idx`) onto the exact PipeWire stream `(display_index, stream_rect, stream_logical_size)`.
///
/// Works seamlessly for single-monitor setups, multi-monitor per-display PipeWire streams, and
/// KDE's single combined "Entire Workspace" PipeWire stream (including negative origins).
pub fn resolve_recording_stream_target(
    displays: &[DisplayInfo],
    outputs: &[OutputDescriptor],
    target_output_idx: Option<usize>,
    target_monitor_rect: MonitorRect,
    local_rect: RectI,
) -> Option<RecordingStreamTarget> {
    if displays.is_empty() || local_rect.is_empty() {
        return None;
    }

    // 1. Combined-workspace stream spanning multiple Wayland monitors.
    if displays.len() == 1 && outputs.len() > 1 {
        let monitor_rects: Vec<MonitorRect> = outputs.iter().map(|o| o.rect).collect();
        if let Some(mapping) = detect_combined_workspace(displays[0].rect, &monitor_rects) {
            let mon_rect = target_output_idx
                .and_then(|idx| outputs.get(idx).map(|o| o.rect))
                .unwrap_or(target_monitor_rect);
            let shifted = RectI::new(
                mon_rect.x - mapping.origin_x + local_rect.x,
                mon_rect.y - mapping.origin_y + local_rect.y,
                local_rect.w,
                local_rect.h,
            );
            let stream_rect =
                clamp_rect_to_size(shifted, mapping.logical_width, mapping.logical_height)?;
            return Some(RecordingStreamTarget {
                display_index: displays[0].index,
                stream_rect,
                stream_logical_size: (mapping.logical_width, mapping.logical_height),
            });
        }
    }

    // 2. Per-monitor PipeWire streams: match via deterministic 1-to-1 output assignment.
    let assignments = assign_captures_to_outputs(displays, outputs);
    let display_idx = target_output_idx
        .and_then(|oi| assignments.iter().position(|&a| a == Some(oi)))
        .or_else(|| {
            // Fallback: match display whose rect matches target_monitor_rect closest by center.
            let tcx = i64::from(target_monitor_rect.x) * 2 + i64::from(target_monitor_rect.width);
            let tcy = i64::from(target_monitor_rect.y) * 2 + i64::from(target_monitor_rect.height);
            displays
                .iter()
                .enumerate()
                .min_by_key(|&(i, d)| {
                    let dcx = i64::from(d.rect.x) * 2 + i64::from(d.rect.width);
                    let dcy = i64::from(d.rect.y) * 2 + i64::from(d.rect.height);
                    let dx = tcx - dcx;
                    let dy = tcy - dcy;
                    (
                        dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)),
                        i,
                    )
                })
                .map(|(i, _)| i)
        })
        .unwrap_or(0);

    let display = &displays[display_idx];
    let stream_rect = clamp_rect_to_size(local_rect, display.rect.width, display.rect.height)?;
    Some(RecordingStreamTarget {
        display_index: display.index,
        stream_rect,
        stream_logical_size: (display.rect.width, display.rect.height),
    })
}

/// Trigger a best-effort detached desktop notification via `notify-send` when available.
fn notify_recording_saved(path: &Path) {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording")
        .to_owned();
    let body = format!("{filename}（已复制到剪贴板）");
    let _ = std::thread::Builder::new()
        .name("scene-notify".into())
        .spawn(move || {
            let _ = Command::new("notify-send")
                .args(["-a", "Scene", "-i", "video-x-generic", "录屏已保存", &body])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        });
}

fn best_display_for_rect(
    captures: &[PreparedDisplay],
    rect: ScreenRect,
) -> Option<(usize, &PreparedDisplay, RectI)> {
    let mut best: Option<(usize, u64, RectI)> = None;
    for (idx, cap) in captures.iter().enumerate() {
        let Some(inter) = rect.intersection(cap.display.rect) else {
            continue;
        };
        let area = u64::from(inter.width) * u64::from(inter.height);
        if area > 0 && best.is_none_or(|(_, best_area, _)| area > best_area) {
            let local = RectI::new(
                inter.x - cap.display.rect.x,
                inter.y - cap.display.rect.y,
                inter.width,
                inter.height,
            );
            best = Some((idx, area, local));
        }
    }
    best.map(|(idx, _, local)| (idx, &captures[idx], local))
}

fn key_event_to_stroke(event: &KeyEvent, mods: &Modifiers) -> Option<KeyStroke> {
    let key = match event.keysym {
        Keysym::Escape => "Escape".to_owned(),
        Keysym::Return | Keysym::KP_Enter => "Return".to_owned(),
        Keysym::space => "Space".to_owned(),
        Keysym::Tab => "Tab".to_owned(),
        Keysym::BackSpace => "BackSpace".to_owned(),
        Keysym::Delete => "Delete".to_owned(),
        Keysym::Insert => "Insert".to_owned(),
        Keysym::Home => "Home".to_owned(),
        Keysym::End => "End".to_owned(),
        Keysym::Page_Up => "PageUp".to_owned(),
        Keysym::Page_Down => "PageDown".to_owned(),
        Keysym::Up => "Up".to_owned(),
        Keysym::Down => "Down".to_owned(),
        Keysym::Left => "Left".to_owned(),
        Keysym::Right => "Right".to_owned(),
        Keysym::plus | Keysym::KP_Add => "+".to_owned(),
        Keysym::minus | Keysym::KP_Subtract => "-".to_owned(),
        other => {
            let raw = other.raw();
            if (0x0041..=0x005a).contains(&raw) {
                ((raw as u8) as char).to_string()
            } else if (0x0061..=0x007a).contains(&raw) {
                ((raw as u8) as char).to_ascii_uppercase().to_string()
            } else if (0x0030..=0x0039).contains(&raw) {
                ((raw as u8) as char).to_string()
            } else if (0xffbe..=0xffc9).contains(&raw) {
                format!("F{}", raw - 0xffbe + 1)
            } else {
                return None;
            }
        }
    };

    Some(KeyStroke {
        ctrl: mods.ctrl,
        alt: mods.alt,
        shift: mods.shift,
        logo: mods.logo,
        key,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn make_output(
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        mode_w: i32,
        mode_h: i32,
        scale: f64,
    ) -> OutputDescriptor {
        OutputDescriptor {
            rect: MonitorRect::new(x, y, w, h),
            location: (x, y),
            logical_position: Some((x, y)),
            logical_size: Some((w, h)),
            mode_size: Some((mode_w, mode_h)),
            scale: Some(scale),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn make_display(
        index: u32,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        pw: u32,
        ph: u32,
        scale: f64,
    ) -> DisplayInfo {
        DisplayInfo {
            index,
            primary: index == 0,
            rect: ScreenRect {
                x,
                y,
                width: w,
                height: h,
            },
            pixel_width: pw,
            pixel_height: ph,
            scale,
        }
    }

    fn make_quadrant_image(
        width: u32,
        height: u32,
        split_x: u32,
        split_y: u32,
        color_a: [u8; 4],
        color_b: [u8; 4],
    ) -> RgbaImage {
        let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * 4);
        for y in 0..height {
            for x in 0..width {
                let c = if x < split_x && y < split_y {
                    color_a
                } else {
                    color_b
                };
                pixels.extend_from_slice(&c);
            }
        }
        RgbaImage::new(width, height, pixels).unwrap()
    }

    #[test]
    fn combined_workspace_slices_side_by_side_monitors() {
        let outputs = [
            make_output(0, 0, 100, 60, 100, 60, 1.0),
            make_output(100, 0, 100, 60, 100, 60, 1.0),
        ];
        let left_px = [220, 40, 40, 255];
        let right_px = [40, 180, 220, 255];
        let full = make_quadrant_image(200, 60, 100, 60, left_px, right_px);
        let combined = make_display(0, 0, 0, 200, 60, 200, 60, 1.0);

        let (slices, was_sliced) = prepare_display_slices(vec![(combined, full)], &outputs);
        assert!(was_sliced);
        assert_eq!(slices.len(), 2);

        assert_eq!(slices[0].output_index, Some(0));
        assert_eq!(
            slices[0].display.rect,
            ScreenRect {
                x: 0,
                y: 0,
                width: 100,
                height: 60
            }
        );
        assert_eq!((slices[0].image.width, slices[0].image.height), (100, 60));
        assert_eq!(slices[0].image.pixel_at(50, 30), Some(left_px));

        assert_eq!(slices[1].output_index, Some(1));
        assert_eq!(
            slices[1].display.rect,
            ScreenRect {
                x: 100,
                y: 0,
                width: 100,
                height: 60
            }
        );
        assert_eq!((slices[1].image.width, slices[1].image.height), (100, 60));
        assert_eq!(slices[1].image.pixel_at(50, 30), Some(right_px));
    }

    #[test]
    fn combined_workspace_slices_vertically_stacked_monitors() {
        let outputs = [
            make_output(0, 0, 120, 60, 120, 60, 1.0),
            make_output(0, 60, 160, 80, 160, 80, 1.0),
        ];
        let top_px = [10, 200, 90, 255];
        let bot_px = [190, 90, 230, 255];
        let full = make_quadrant_image(160, 140, 160, 60, top_px, bot_px);
        let combined = make_display(0, 0, 0, 160, 140, 160, 140, 1.0);

        let (slices, was_sliced) = prepare_display_slices(vec![(combined, full)], &outputs);
        assert!(was_sliced);
        assert_eq!(slices.len(), 2);

        assert_eq!(slices[0].output_index, Some(0));
        assert_eq!((slices[0].image.width, slices[0].image.height), (120, 60));
        assert_eq!(slices[0].image.pixel_at(10, 10), Some(top_px));

        assert_eq!(slices[1].output_index, Some(1));
        assert_eq!((slices[1].image.width, slices[1].image.height), (160, 80));
        assert_eq!(slices[1].image.pixel_at(10, 10), Some(bot_px));
    }

    #[test]
    fn combined_workspace_slices_negative_origin_both_global_and_zero_normalized() {
        let outputs = [
            make_output(-100, 0, 100, 60, 100, 60, 1.0),
            make_output(0, 0, 100, 60, 100, 60, 1.0),
        ];
        let left_px = [255, 120, 0, 255];
        let right_px = [0, 120, 255, 255];

        for cap_origin_x in [-100, 0] {
            let full = make_quadrant_image(200, 60, 100, 60, left_px, right_px);
            let combined = make_display(0, cap_origin_x, 0, 200, 60, 200, 60, 1.0);

            let (slices, was_sliced) = prepare_display_slices(vec![(combined, full)], &outputs);
            assert!(was_sliced, "failed for cap_origin_x={cap_origin_x}");
            assert_eq!(slices.len(), 2);
            assert_eq!(slices[0].output_index, Some(0));
            assert_eq!(slices[0].display.rect.x, -100);
            assert_eq!(slices[0].image.pixel_at(20, 20), Some(left_px));
            assert_eq!(slices[1].output_index, Some(1));
            assert_eq!(slices[1].display.rect.x, 0);
            assert!(slices[1].display.primary);
            assert_eq!(slices[1].image.pixel_at(20, 20), Some(right_px));
        }
    }

    #[test]
    fn combined_workspace_slices_mixed_dpi_scaling() {
        // Monitor 0: 1.5x logical 100x60 (physical 150x90) at (0, 0)
        // Monitor 1: 1.0x logical 120x80 (physical 120x80) at (100, 0)
        // Combined workspace logical: 220x80 rendered at 1.5x physical -> 330x120.
        let outputs = [
            make_output(0, 0, 100, 60, 150, 90, 1.5),
            make_output(100, 0, 120, 80, 120, 80, 1.0),
        ];
        let left_px = [80, 240, 120, 255];
        let right_px = [240, 80, 180, 255];
        let full = make_quadrant_image(330, 120, 150, 90, left_px, right_px);
        let combined = make_display(0, 0, 0, 220, 80, 330, 120, 1.5);

        let (slices, was_sliced) = prepare_display_slices(vec![(combined, full)], &outputs);
        assert!(was_sliced);
        assert_eq!(slices.len(), 2);

        assert_eq!(slices[0].output_index, Some(0));
        assert_eq!((slices[0].image.width, slices[0].image.height), (150, 90));
        assert_eq!(slices[0].display.scale, 1.5);
        assert_eq!(slices[0].image.pixel_at(75, 45), Some(left_px));

        assert_eq!(slices[1].output_index, Some(1));
        assert_eq!((slices[1].image.width, slices[1].image.height), (180, 120));
        assert_eq!(slices[1].display.scale, 1.0);
        assert_eq!(slices[1].image.pixel_at(90, 60), Some(right_px));
    }

    #[test]
    fn assign_captures_to_outputs_is_one_to_one_across_edge_cases() {
        // 1. Exact match with reversed stream ordering.
        let outputs = [
            make_output(0, 0, 1920, 1080, 1920, 1080, 1.0),
            make_output(1920, 0, 2560, 1440, 2560, 1440, 1.0),
        ];
        let reversed = [
            make_display(0, 1920, 0, 2560, 1440, 2560, 1440, 1.0),
            make_display(1, 0, 0, 1920, 1080, 1920, 1080, 1.0),
        ];
        assert_eq!(
            assign_captures_to_outputs(&reversed, &outputs),
            vec![Some(1), Some(0)]
        );

        // 2. Missing portal positions (both report (0, 0)) -> matched by size without collision.
        let missing_pos = [
            make_display(0, 0, 0, 1920, 1080, 1920, 1080, 1.0),
            make_display(1, 0, 0, 2560, 1440, 2560, 1440, 1.0),
        ];
        assert_eq!(
            assign_captures_to_outputs(&missing_pos, &outputs),
            vec![Some(0), Some(1)]
        );

        // 3. Fractional-scale 1px rounding mismatch on logical size & position.
        let frac_outputs = [
            make_output(0, 0, 1707, 960, 2560, 1440, 1.5),
            make_output(1707, 0, 1920, 1080, 1920, 1080, 1.0),
        ];
        let frac_displays = [
            make_display(0, 0, 0, 1706, 960, 2560, 1440, 1.5),
            make_display(1, 1706, 0, 1920, 1080, 1920, 1080, 1.0),
        ];
        assert_eq!(
            assign_captures_to_outputs(&frac_displays, &frac_outputs),
            vec![Some(0), Some(1)]
        );

        // 4. Two identical 1920x1080 monitors where both portal streams report (0, 0, 1920, 1080):
        //    must NEVER assign the same wl_output twice!
        let identical_outputs = [
            make_output(0, 0, 1920, 1080, 1920, 1080, 1.0),
            make_output(1920, 0, 1920, 1080, 1920, 1080, 1.0),
        ];
        let identical_displays = [
            make_display(0, 0, 0, 1920, 1080, 1920, 1080, 1.0),
            make_display(1, 0, 0, 1920, 1080, 1920, 1080, 1.0),
        ];
        let assigned = assign_captures_to_outputs(&identical_displays, &identical_outputs);
        let unique: HashSet<usize> = assigned.iter().copied().flatten().collect();
        assert_eq!(assigned.len(), 2);
        assert_eq!(
            unique.len(),
            2,
            "duplicate wl_output assignment: {assigned:?}"
        );
    }

    #[test]
    fn resolve_recording_stream_target_handles_per_monitor_and_combined_workspace() {
        // 1. Dual monitors with reversed per-monitor PipeWire streams.
        let outputs = [
            make_output(0, 0, 1920, 1080, 1920, 1080, 1.0),
            make_output(1920, 0, 2560, 1440, 2560, 1440, 1.0),
        ];
        let reversed_streams = [
            make_display(7, 1920, 0, 2560, 1440, 2560, 1440, 1.0),
            make_display(3, 0, 0, 1920, 1080, 1920, 1080, 1.0),
        ];
        let right_target = resolve_recording_stream_target(
            &reversed_streams,
            &outputs,
            Some(1),
            outputs[1].rect,
            RectI::new(100, 120, 800, 600),
        )
        .unwrap();
        assert_eq!(right_target.display_index, 7);
        assert_eq!(right_target.stream_rect, RectI::new(100, 120, 800, 600));
        assert_eq!(right_target.stream_logical_size, (2560, 1440));

        let left_target = resolve_recording_stream_target(
            &reversed_streams,
            &outputs,
            Some(0),
            outputs[0].rect,
            RectI::new(50, 40, 640, 480),
        )
        .unwrap();
        assert_eq!(left_target.display_index, 3);
        assert_eq!(left_target.stream_rect, RectI::new(50, 40, 640, 480));
        assert_eq!(left_target.stream_logical_size, (1920, 1080));

        // 2. KDE single combined-workspace stream spanning two monitors (with negative origin).
        let neg_outputs = [
            make_output(-1920, 0, 1920, 1080, 1920, 1080, 1.0),
            make_output(0, 0, 1920, 1080, 1920, 1080, 1.0),
        ];
        for stream_origin_x in [-1920, 0] {
            let combined = [make_display(
                0,
                stream_origin_x,
                0,
                3840,
                1080,
                3840,
                1080,
                1.0,
            )];

            // Recording on left monitor (-1920..0) maps to x = 80 within 3840x1080.
            let t_left = resolve_recording_stream_target(
                &combined,
                &neg_outputs,
                Some(0),
                neg_outputs[0].rect,
                RectI::new(80, 60, 500, 400),
            )
            .unwrap();
            assert_eq!(t_left.display_index, 0);
            assert_eq!(t_left.stream_rect, RectI::new(80, 60, 500, 400));
            assert_eq!(t_left.stream_logical_size, (3840, 1080));

            // Recording on right monitor (0..1920) maps to x = 1920 + 80 = 2000 within 3840x1080.
            let t_right = resolve_recording_stream_target(
                &combined,
                &neg_outputs,
                Some(1),
                neg_outputs[1].rect,
                RectI::new(80, 60, 500, 400),
            )
            .unwrap();
            assert_eq!(t_right.display_index, 0);
            assert_eq!(t_right.stream_rect, RectI::new(2000, 60, 500, 400));
            assert_eq!(t_right.stream_logical_size, (3840, 1080));
        }
    }
}
