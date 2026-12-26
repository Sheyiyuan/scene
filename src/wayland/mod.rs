//! Wayland daemon main loop, SCTK protocol dispatch, and unified semantic action router.

pub mod overlay;
pub mod pin;

use std::fs;
use std::path::PathBuf;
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
    compositor::{CompositorHandler, CompositorState},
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
        wlr_layer::{LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
    },
    shm::{Shm, ShmHandler},
};
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    globals::registry_queue_init,
    protocol::{
        wl_callback, wl_data_device_manager::DndAction, wl_data_source::WlDataSource, wl_keyboard,
        wl_output, wl_pointer, wl_seat, wl_surface,
    },
};
use wayland_protocols::wp::{
    fractional_scale::v1::client::{
        wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
        wp_fractional_scale_v1::{self, WpFractionalScaleV1},
    },
    relative_pointer::zv1::client::{
        zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        zwp_relative_pointer_v1::{self, ZwpRelativePointerV1},
    },
    viewporter::client::{
        wp_viewport::{self, WpViewport},
        wp_viewporter::WpViewporter,
    },
};

use crate::{
    action::{Action, ActionScope, KeyStroke, Keymap},
    clipboard::{self, ClipboardContent, WaylandClipboard},
    geometry::{LayerDragTarget, MonitorRect, RectI, resolve_layer_drag},
    image_io::{self, RgbaImage},
    protocol::{
        self, CaptureCommand, CaptureDelivery, CaptureMode, DaemonRequest, DaemonStatus,
        ERR_INTERNAL_ERROR, IncomingRpc, PinSource, PinSummary, RpcResult,
    },
    session::CaptureSession,
    shortcuts,
    text::TextEngine,
    tray::{TrayHandle, TraySnapshot},
};

use self::{
    overlay::{CaptureOverlay, OverlayMonitor, OverlayPointerOutcome},
    pin::{ContextMenu, PIN_SHADOW_PAD, PinWindow, scroll_steps},
};

/// User-data tag identifying which surface receives a `wp_fractional_scale_v1` event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScaleTarget {
    Overlay { session_id: u64, monitor_idx: usize },
    Pin(u64),
    Menu(u64),
}

/// Marker user-data for `wl_display.sync()` barrier used by the fallback drag path.
#[derive(Debug, Clone, Copy)]
pub struct DragSyncCallback {
    pub pin_id: u64,
}

/// Start the resident `scene` Wayland daemon and run until `Action::Quit` or fatal error.
pub fn run_daemon() -> Result<(), Box<dyn std::error::Error>> {
    let keymap = Keymap::load_default_path();

    let conn = Connection::connect_to_env()?;
    let (globals, event_queue) = registry_queue_init::<DaemonState>(&conn)?;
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

        keyboard: None,
        pointer: None,
        modifiers: Modifiers::default(),

        keymap,
        session: CaptureSession::new(),
        clipboard: WaylandClipboard::new(),
        text_engine: TextEngine::new(),
        tray,

        overlay: None,
        next_overlay_session_id: 1,
        pending_close_overlay_on_pin: None,

        pins: Vec::new(),
        next_pin_id: 1,
        pins_hidden: false,
        focused_pin_id: None,
        active_pin_target: None,

        context_menu: None,
        next_menu_id: 1,

        exit: false,
    };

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

    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    modifiers: Modifiers,

    keymap: Keymap,
    session: CaptureSession,
    clipboard: WaylandClipboard,
    text_engine: TextEngine,
    tray: Option<TrayHandle>,

    overlay: Option<CaptureOverlay>,
    next_overlay_session_id: u64,
    pending_close_overlay_on_pin: Option<u64>,

    pins: Vec<PinWindow>,
    next_pin_id: u64,
    pins_hidden: bool,
    focused_pin_id: Option<u64>,
    active_pin_target: Option<u64>,

    context_menu: Option<ContextMenu>,
    next_menu_id: u64,

    exit: bool,
}

impl DaemonState {
    fn viewporter_proxy(&self) -> Option<&WpViewporter> {
        self.viewporter.as_ref().and_then(|g| g.get().ok())
    }

    fn fractional_scale_proxy(&self) -> Option<&WpFractionalScaleManagerV1> {
        self.fractional_scale_mgr
            .as_ref()
            .and_then(|g| g.get().ok())
    }

    fn cleanup(&mut self) {
        self.close_context_menu();
        self.close_overlay();
        for pin in &mut self.pins {
            pin.destroy();
        }
        self.pins.clear();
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
            tray.update(TraySnapshot {
                pin_count: self.pins.len(),
                ghost_count,
                pins_hidden: self.pins_hidden,
            });
        }
    }

    fn status(&self) -> DaemonStatus {
        DaemonStatus {
            running: true,
            pid: std::process::id(),
            pin_count: self.pins.len(),
            ghost_count: self.pins.iter().filter(|p| p.transform.ghost).count(),
            hidden: self.pins_hidden,
            overlay_active: self.overlay.is_some(),
        }
    }

    fn close_overlay(&mut self) {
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
                    },
                    serial,
                );
            }
            Action::PinClipboard => {
                if let Err(err) = self.pin_from_source(PinSource::Clipboard) {
                    eprintln!("scene: pin clipboard failed: {err}");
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
            Action::Quit => {
                self.exit = true;
            }

            // ── Overlay actions ──────────────────────────────────────────────
            Action::OverlayCopy => {
                let selection = self
                    .overlay
                    .as_ref()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    self.copy_image_to_clipboard(&sel.image, serial);
                    self.close_overlay();
                }
            }
            Action::OverlayPin => {
                let selection = self
                    .overlay
                    .as_ref()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    let scale = if sel.display.scale.is_finite() && sel.display.scale > 0.1 {
                        Some(sel.display.scale)
                    } else {
                        None
                    };
                    match self.spawn_pin_exact(
                        sel.image,
                        (sel.logical_rect.x - PIN_SHADOW_PAD) as f64,
                        (sel.logical_rect.y - PIN_SHADOW_PAD) as f64,
                        sel.logical_rect.w,
                        sel.logical_rect.h,
                        1.0,
                        sel.output,
                        scale,
                    ) {
                        Ok(pin_id) => {
                            // Wait for the pin's first configure+commit before closing the overlay
                            // so the transition is visually seamless with zero flicker or shift.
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
                let selection = self
                    .overlay
                    .as_ref()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    if let Err(err) = self.save_image_silent(&sel.image, None) {
                        eprintln!("scene: {err}");
                    }
                    self.close_overlay();
                }
            }
            Action::OverlaySaveAs => {
                let selection = self
                    .overlay
                    .as_ref()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    self.save_image_as(&sel.image);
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
                if let Some(img) = self.target_pin().map(PinWindow::export_image) {
                    self.copy_image_to_clipboard(&img, serial);
                }
            }
            Action::PinSave => {
                if let Some(img) = self.target_pin().map(PinWindow::export_image)
                    && let Err(err) = self.save_image_silent(&img, None)
                {
                    eprintln!("scene: {err}");
                }
            }
            Action::PinSaveAs => {
                if let Some(img) = self.target_pin().map(PinWindow::export_image) {
                    self.save_image_as(&img);
                }
            }
            Action::PinGhostToggle => {
                if let Some(pin_id) = self.target_pin_id() {
                    if let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id) {
                        let next = !pin.transform.ghost;
                        pin.set_ghost(next, &self.compositor_state);
                    }
                    self.sync_tray();
                }
            }
            Action::PinResetZoom => {
                if let Some(pin_id) = self.target_pin_id()
                    && let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id)
                {
                    pin.reset_zoom(&self.compositor_state);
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
                if let Some(pin_id) = self.target_pin_id()
                    && let Some(pin) = self.pins.iter_mut().find(|p| p.id == pin_id)
                {
                    pin.toggle_collapse(&self.compositor_state);
                }
            }
            Action::PinClose => {
                if let Some(pin_id) = self.target_pin_id() {
                    self.remove_pin(pin_id);
                }
            }

            // Reserved for M3 scrolling capture.
            Action::ScrollFinish | Action::ScrollCancel => {}
        }
    }

    fn target_pin_id(&self) -> Option<u64> {
        self.active_pin_target
            .or(self.focused_pin_id)
            .or_else(|| self.pins.last().map(|p| p.id))
    }

    fn target_pin(&self) -> Option<&PinWindow> {
        let id = self.target_pin_id()?;
        self.pins.iter().find(|p| p.id == id)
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
        self.close_overlay();

        let captures = self
            .session
            .capture_all_displays()
            .map_err(|e| format!("screen capture failed: {e}"))?;
        let visible_windows = self.session.list_windows();
        let window_rects: Vec<ScreenRect> =
            visible_windows.iter().filter_map(|w| w.bounds).collect();

        // Direct non-interactive delivery for Screen and Window modes.
        if cmd.delivery != CaptureDelivery::Interactive && cmd.mode != CaptureMode::Region {
            return match cmd.mode {
                CaptureMode::Screen => {
                    let cap = captures
                        .iter()
                        .find(|c| c.display.primary)
                        .or_else(|| captures.first())
                        .ok_or_else(|| "no displays captured".to_owned())?;
                    let img = RgbaImage::from_raw_frame(&cap.frame);
                    let wl_out = match_wl_output(&self.output_state, &cap.display, 0);
                    let rect = RectI::new(0, 0, cap.display.rect.width, cap.display.rect.height);
                    self.deliver_direct(img, rect, wl_out, &cap.display, cmd.delivery, serial)
                }
                CaptureMode::Window => {
                    let target_win = visible_windows
                        .iter()
                        .find(|w| w.focused && w.bounds.is_some())
                        .or_else(|| visible_windows.iter().find(|w| w.bounds.is_some()));

                    if let Some(win) = target_win
                        && let Some(bounds) = win.bounds
                        && let Some((idx, cap, local_rect)) =
                            best_display_for_rect(&captures, bounds)
                    {
                        let full = RgbaImage::from_raw_frame(&cap.frame);
                        let cropped = full
                            .crop_logical(
                                cap.display.rect.width,
                                cap.display.rect.height,
                                local_rect,
                            )
                            .unwrap_or(full);
                        let wl_out = match_wl_output(&self.output_state, &cap.display, idx);
                        return self.deliver_direct(
                            cropped,
                            local_rect,
                            wl_out,
                            &cap.display,
                            cmd.delivery,
                            serial,
                        );
                    }
                    // Fallback to primary screen if no visible window bounds were reported.
                    let cap = captures
                        .iter()
                        .find(|c| c.display.primary)
                        .or_else(|| captures.first())
                        .ok_or_else(|| "no displays captured".to_owned())?;
                    let img = RgbaImage::from_raw_frame(&cap.frame);
                    let wl_out = match_wl_output(&self.output_state, &cap.display, 0);
                    let rect = RectI::new(0, 0, cap.display.rect.width, cap.display.rect.height);
                    self.deliver_direct(img, rect, wl_out, &cap.display, cmd.delivery, serial)
                }
                CaptureMode::Region => unreachable!(),
            };
        }

        // Interactive overlay (or Region mode with custom delivery like --pin / --copy / --save).
        let session_id = self.next_overlay_session_id;
        self.next_overlay_session_id += 1;

        let initial_selection = match cmd.mode {
            CaptureMode::Screen => {
                let primary_idx = captures.iter().position(|c| c.display.primary).unwrap_or(0);
                captures.get(primary_idx).map(|c| {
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
                .and_then(|bounds| best_display_for_rect(&captures, bounds))
                .map(|(idx, _, rect)| (idx, rect)),
            CaptureMode::Region => None,
        };

        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();

        let mut monitors = Vec::with_capacity(captures.len());
        for (idx, cap) in captures.into_iter().enumerate() {
            let output = match_wl_output(&self.output_state, &cap.display, idx);
            let img = RgbaImage::from_raw_frame(&cap.frame);
            let mon = OverlayMonitor::new(
                session_id,
                idx,
                cap.display,
                output,
                img,
                &self.compositor_state,
                &self.layer_shell,
                &self.shm,
                viewporter.as_ref(),
                frac_mgr.as_ref(),
                &self.qh,
            )?;
            monitors.push(mon);
        }

        self.overlay = Some(CaptureOverlay::new(
            session_id,
            cmd.delivery,
            monitors,
            window_rects,
            initial_selection,
        ));
        let _ = self.conn.flush();
        Ok(json!({ "overlay_active": true }))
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
        match delivery {
            CaptureDelivery::Copy => {
                self.copy_image_to_clipboard(&image, serial);
                Ok(json!({ "delivered": "copy", "width": image.width, "height": image.height }))
            }
            CaptureDelivery::Pin => {
                let scale = if display.scale.is_finite() && display.scale > 0.1 {
                    Some(display.scale)
                } else {
                    None
                };
                let pin_id = self.spawn_pin_exact(
                    image,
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
                Ok(json!({ "delivered": "save", "path": saved }))
            }
            CaptureDelivery::Interactive => Ok(json!({ "ok": true })),
        }
    }

    fn deliver_overlay_selection(&mut self, serial: Option<u32>) {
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
            CaptureDelivery::Save(path) => {
                let selection = self
                    .overlay
                    .as_ref()
                    .and_then(CaptureOverlay::extract_selection);
                if let Some(sel) = selection {
                    if let Err(err) = self.save_image_silent(&sel.image, Some(path)) {
                        eprintln!("scene: {err}");
                    }
                    self.close_overlay();
                }
            }
        }
    }

    fn pin_from_source(&mut self, source: PinSource) -> Result<u64, String> {
        let (image, logical_size) = match source {
            PinSource::Clipboard => {
                let content = clipboard::read_external_or_local(Some(&self.clipboard))
                    .map_err(|e| format!("failed to read clipboard: {e}"))?
                    .ok_or_else(|| "clipboard is empty or has no PNG/text content".to_owned())?;
                match content {
                    ClipboardContent::Png(bytes) => {
                        let img = RgbaImage::decode_png(&bytes)
                            .map_err(|e| format!("failed to decode clipboard PNG: {e}"))?;
                        let dims = (img.width, img.height);
                        (img, dims)
                    }
                    ClipboardContent::Text(text) => {
                        let (w, h, pixels) = self.text_engine.render_text_pin_card(&text, 520);
                        let img = RgbaImage::new(w, h, pixels)
                            .map_err(|e| format!("failed to build text card image: {e}"))?;
                        (img, (w, h))
                    }
                }
            }
            PinSource::File(path) => {
                let bytes = fs::read(&path)
                    .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
                let img = RgbaImage::decode_png(&bytes)
                    .map_err(|e| format!("failed to decode PNG {}: {e}", path.display()))?;
                let dims = (img.width, img.height);
                (img, dims)
            }
            PinSource::Text(text) => {
                let (w, h, pixels) = self.text_engine.render_text_pin_card(&text, 520);
                let img = RgbaImage::new(w, h, pixels)
                    .map_err(|e| format!("failed to build text card image: {e}"))?;
                (img, (w, h))
            }
        };

        let monitors = self.collect_monitors();
        let (output, mon_rect, mon_scale) = monitors
            .first()
            .map(|(o, r, s)| (Some(o.clone()), *r, *s))
            .unwrap_or((None, MonitorRect::new(0, 0, 1920, 1080), None));

        // Fit large external images cleanly inside 75% of monitor bounds while keeping lossless pixels.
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
            image,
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
        image: RgbaImage,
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
            image,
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
        if let Some(idx) = self.pins.iter().position(|p| p.id == pin_id) {
            let mut pin = self.pins.remove(idx);
            pin.destroy();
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
        for pin in &mut self.pins {
            pin.destroy();
        }
        self.pins.clear();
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
            DaemonRequest::Pin(src) => match self.pin_from_source(src) {
                Ok(pin_id) => RpcResult::ok(json!({ "pin_id": pin_id })),
                Err(msg) => RpcResult::err(ERR_INTERNAL_ERROR, msg),
            },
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
            DaemonRequest::Quit => {
                self.exit = true;
                RpcResult::ok(json!({ "quitting": true }))
            }
        };
        rpc.respond(result);
    }

    fn collect_monitors(&self) -> Vec<(wl_output::WlOutput, MonitorRect, Option<f64>)> {
        let mut out = Vec::new();
        for output in self.output_state.outputs() {
            if let Some(info) = self.output_state.info(&output) {
                let (x, y) = info.logical_position.unwrap_or(info.location);
                let (w, h) = info
                    .logical_size
                    .filter(|&(w, h)| w > 0 && h > 0)
                    .unwrap_or_else(|| {
                        info.modes
                            .iter()
                            .find(|m| m.current)
                            .map(|m| {
                                let s = info.scale_factor.max(1);
                                (m.dimensions.0 / s, m.dimensions.1 / s)
                            })
                            .unwrap_or((1920, 1080))
                    });
                let scale = info.modes.iter().find(|m| m.current).and_then(|m| {
                    if w > 0 {
                        Some(m.dimensions.0 as f64 / w as f64)
                    } else {
                        None
                    }
                });
                out.push((output, MonitorRect::new(x, y, w, h), scale));
            }
        }
        out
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
        if let Some(ov) = &mut self.overlay {
            for idx in 0..ov.monitors.len() {
                if ov.monitors[idx].configured
                    && ov.monitors[idx].needs_redraw
                    && !ov.monitors[idx].frame_pending
                {
                    ov.draw_monitor(idx, &mut self.text_engine, &self.qh);
                }
            }
        }

        for pin in &mut self.pins {
            let should_draw = pin
                .surface
                .as_ref()
                .is_some_and(|s| s.configured && s.needs_redraw && !s.frame_pending);
            if should_draw {
                pin.draw(&mut self.text_engine, &self.qh);
            }
        }

        if let Some(menu) = &mut self.context_menu
            && menu.configured
            && menu.needs_redraw
            && !menu.frame_pending
        {
            menu.draw(&mut self.text_engine, &self.qh);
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

        // 2. Active capture overlay handles all keyboard input exclusively.
        if self.overlay.is_some() {
            // Standalone Shift press toggles HEX/RGB readout on the magnifier card.
            if matches!(event.keysym, Keysym::Shift_L | Keysym::Shift_R) {
                if let Some(ov) = &mut self.overlay {
                    ov.toggle_color_format();
                }
                return;
            }

            // Shift + Arrow keys resize selection by 1px.
            if self.modifiers.shift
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

            if let Some(stroke) = key_event_to_stroke(event, &self.modifiers)
                && let Some(action) = self.keymap.resolve(ActionScope::Overlay, &stroke, false)
            {
                // If user pressed Return/Copy while a non-interactive delivery (like --pin) is active,
                // honor the requested delivery for Return, and explicit action for others.
                if action == Action::OverlayCopy
                    && matches!(event.keysym, Keysym::Return | Keysym::KP_Enter)
                {
                    self.deliver_overlay_selection(Some(serial));
                } else {
                    self.dispatch_action(action, Some(serial));
                }
            }
            return;
        }

        // 3. Focused pin window routes shortcuts through Keymap (ActionScope::Pin).
        if let Some(pin_id) = self.focused_pin_id
            && let Some(stroke) = key_event_to_stroke(event, &self.modifiers)
            && let Some(action) = self.keymap.resolve(ActionScope::Pin, &stroke, false)
        {
            self.active_pin_target = Some(pin_id);
            self.dispatch_action(action, Some(serial));
            self.active_pin_target = None;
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
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.integer_scale = scale;
            menu.needs_redraw = true;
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
                ov.draw_monitor(idx, &mut self.text_engine, &self.qh);
            }
            return;
        }
        for pin in &mut self.pins {
            if pin.matches_surface(surface) {
                if let Some(surf) = &mut pin.surface {
                    surf.frame_pending = false;
                    if surf.configured && surf.needs_redraw {
                        pin.draw(&mut self.text_engine, &self.qh);
                    }
                }
                return;
            }
        }
        if let Some(menu) = &mut self.context_menu
            && menu.wl_surface() == surface
        {
            menu.frame_pending = false;
            if menu.configured && menu.needs_redraw {
                menu.draw(&mut self.text_engine, &self.qh);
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
    }
}

impl LayerShellHandler for DaemonState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, layer: &LayerSurface) {
        let surface = layer.wl_surface();
        if self
            .overlay
            .as_ref()
            .is_some_and(|ov| ov.monitor_index_for_surface(surface).is_some())
        {
            self.close_overlay();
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
                ov.draw_monitor(idx, &mut self.text_engine, &self.qh);
            }
            return;
        }

        // 2. Context menu configure.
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

        // 3. Pin window configure.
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
                    pin.draw(&mut self.text_engine, &self.qh);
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
                    self.pointer = Some(pointer);
                }
                Err(err) => eprintln!("scene: failed to create wl_pointer: {err}"),
            }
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
        if let Some(pin_id) = self
            .pins
            .iter()
            .find(|p| p.matches_surface(surface))
            .map(|p| p.id)
        {
            if self.focused_pin_id == Some(pin_id) {
                self.focused_pin_id = None;
            }
            // If user clicked an external app while context menu was open on this pin, close menu.
            if self
                .context_menu
                .as_ref()
                .is_some_and(|m| m.pin_id == pin_id && !m.keyboard_focused)
            {
                self.close_context_menu();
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

            // 1. Capture overlay pointer handling.
            if let Some(mon_idx) = self
                .overlay
                .as_ref()
                .and_then(|ov| ov.monitor_index_for_surface(surface))
            {
                match event.kind {
                    PointerEventKind::Enter { .. } => {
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
                        if let Some(ov) = &mut self.overlay {
                            ov.on_pointer_motion(mon_idx, event.position);
                        }
                    }
                    PointerEventKind::Press { button, serial, .. } if button == BTN_LEFT => {
                        let outcome = self
                            .overlay
                            .as_mut()
                            .map_or(OverlayPointerOutcome::None, |ov| {
                                ov.on_left_press(mon_idx, event.position)
                            });
                        self.handle_overlay_pointer_outcome(outcome, Some(serial));
                    }
                    PointerEventKind::Release { button, serial, .. } if button == BTN_LEFT => {
                        let outcome = self
                            .overlay
                            .as_mut()
                            .map_or(OverlayPointerOutcome::None, |ov| {
                                ov.on_left_release(mon_idx, event.position)
                            });
                        self.handle_overlay_pointer_outcome(outcome, Some(serial));
                    }
                    PointerEventKind::Press { button, serial, .. } if button == BTN_RIGHT => {
                        let outcome = self
                            .overlay
                            .as_mut()
                            .map_or(OverlayPointerOutcome::None, CaptureOverlay::on_right_press);
                        self.handle_overlay_pointer_outcome(outcome, Some(serial));
                    }
                    _ => {}
                }
                continue;
            }

            // 2. Context menu pointer handling.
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
                continue;
            }

            // 3. Pin window pointer handling.
            if let Some(pin_idx) = self.pins.iter().position(|p| p.matches_surface(surface)) {
                let pin_id = self.pins[pin_idx].id;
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

impl DaemonState {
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
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event
            && let Some(pin) = state.pins.iter_mut().find(|p| p.dragging)
        {
            pin.pending_drag_dx += dx;
            pin.pending_drag_dy += dy;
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

impl ProvidesRegistryState for DaemonState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

// ── Geometry & Input Helpers ─────────────────────────────────────────────────

fn match_wl_output(
    output_state: &OutputState,
    display: &DisplayInfo,
    fallback_idx: usize,
) -> Option<wl_output::WlOutput> {
    let outputs: Vec<wl_output::WlOutput> = output_state.outputs().collect();
    if outputs.is_empty() {
        return None;
    }

    // 1. Exact logical position + logical size match.
    for o in &outputs {
        if let Some(info) = output_state.info(o)
            && info.logical_position == Some((display.rect.x, display.rect.y))
            && info.logical_size == Some((display.rect.width as i32, display.rect.height as i32))
        {
            return Some(o.clone());
        }
    }

    // 2. Logical position match.
    for o in &outputs {
        if let Some(info) = output_state.info(o)
            && (info.logical_position == Some((display.rect.x, display.rect.y))
                || info.location == (display.rect.x, display.rect.y))
        {
            return Some(o.clone());
        }
    }

    // 3. Fallback by index or first output.
    outputs
        .get(fallback_idx)
        .or_else(|| outputs.first())
        .cloned()
}

fn best_display_for_rect(
    captures: &[crate::session::DisplayCapture],
    rect: ScreenRect,
) -> Option<(usize, &crate::session::DisplayCapture, RectI)> {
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
