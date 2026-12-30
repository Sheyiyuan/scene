//! Auxiliary SCTK trait implementations, Wayland protocol `Dispatch` impls, and delegate macros.

use smithay_client_toolkit::{
    data_device_manager::{
        WritePipe, data_device::DataDeviceHandler, data_offer::DataOfferHandler,
        data_source::DataSourceHandler,
    },
    delegate_compositor, delegate_data_device, delegate_keyboard, delegate_layer, delegate_output,
    delegate_pointer, delegate_registry, delegate_seat, delegate_shm, delegate_simple,
    output::OutputState,
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::SeatState,
    shm::{Shm, ShmHandler},
};
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    protocol::{
        wl_callback, wl_data_device_manager::DndAction, wl_data_source::WlDataSource, wl_surface,
    },
};
use wayland_protocols::wp::{
    cursor_shape::v1::client::{
        wp_cursor_shape_device_v1::{self, WpCursorShapeDeviceV1},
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
    text_input::zv3::client::zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    viewporter::client::{
        wp_viewport::{self, WpViewport},
        wp_viewporter::WpViewporter,
    },
};

use super::{DaemonState, DragSyncCallback, ScaleTarget};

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
            ScaleTarget::ScrollHud(session_id) => {
                if let Some(sess) = &mut state.scroll_session
                    && sess.session_id == session_id
                    && sess
                        .hud
                        .fractional_scale
                        .is_none_or(|old| (old - new_scale).abs() > 1e-4)
                {
                    sess.hud.fractional_scale = Some(new_scale);
                    sess.hud.needs_redraw = true;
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
