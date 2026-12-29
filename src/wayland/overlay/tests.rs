use std::time::{Duration, Instant};

use tiny_skia::{BlendMode, Color, Paint, Pixmap, Rect, Transform};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::geometry::SelectionHandle;

use super::{MonitorImageCache, ToolbarDragController, handle_cursor_shape};

#[test]
fn selection_handle_cursor_shapes_map_all_directions() {
    assert_eq!(
        handle_cursor_shape(SelectionHandle::TopLeft, false),
        Shape::NwseResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::BottomRight, true),
        Shape::NwseResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::TopRight, false),
        Shape::NeswResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::BottomLeft, true),
        Shape::NeswResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Top, false),
        Shape::NsResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Bottom, true),
        Shape::NsResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Left, false),
        Shape::EwResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Right, true),
        Shape::EwResize
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Move, false),
        Shape::Move
    );
    assert_eq!(
        handle_cursor_shape(SelectionHandle::Move, true),
        Shape::Grabbing
    );
}

#[test]
fn toolbar_drag_controller_drags_clamps_double_click_resets_and_auto_resets() {
    let mut ctrl = ToolbarDragController::default();
    let t0 = Instant::now();

    // First press starts a drag without resetting.
    assert!(!ctrl.on_grip_press_at((100.0, 200.0), t0));
    assert!(ctrl.is_dragging());

    // Dragging updates offset and applies clamping.
    assert!(ctrl.on_motion((140.0, 170.0), |(x, y)| (
        x.clamp(-50.0, 50.0),
        y.clamp(-50.0, 50.0)
    )));
    assert_eq!(ctrl.offset, (40.0, -30.0));
    assert!(ctrl.on_release());
    assert!(!ctrl.is_dragging());

    // Double-click within 400ms and 8px resets offset cleanly to (0.0, 0.0).
    let t1 = t0 + Duration::from_millis(500);
    assert!(!ctrl.on_grip_press_at((140.0, 170.0), t1));
    assert!(ctrl.on_release());
    let t2 = t1 + Duration::from_millis(180);
    assert!(ctrl.on_grip_press_at((143.0, 172.0), t2));
    assert_eq!(ctrl.offset, (0.0, 0.0));
    assert!(!ctrl.is_dragging());

    // Dragging again then explicit reset (selection adjust) clears offset.
    assert!(!ctrl.on_grip_press_at((50.0, 50.0), t2 + Duration::from_millis(600)));
    assert!(ctrl.on_motion((75.0, 90.0), |o| o));
    assert_eq!(ctrl.offset, (25.0, 40.0));
    ctrl.reset();
    assert_eq!(ctrl.offset, (0.0, 0.0));
    assert!(!ctrl.is_dragging());
}

#[test]
fn monitor_image_cache_invalidate_clears_base_and_dimmed_pixmaps() {
    let mut cache = MonitorImageCache::new();
    cache.base_pixmap = Pixmap::new(16, 16);
    cache.dimmed_pixmap = Pixmap::new(16, 16);
    assert!(cache.base_pixmap.is_some());
    assert!(cache.dimmed_pixmap.is_some());

    cache.invalidate();
    assert!(cache.base_pixmap.is_none());
    assert!(cache.dimmed_pixmap.is_none());
}

#[test]
fn live_mode_scrim_clears_selection_hole_to_exact_zero_alpha() {
    let mut pixmap = Pixmap::new(100, 80).unwrap();
    pixmap.fill(Color::from_rgba8(10, 12, 16, 118));
    let hole = Rect::from_xywh(20.0, 15.0, 40.0, 30.0).unwrap();
    let mut clear_paint = Paint {
        blend_mode: BlendMode::Source,
        anti_alias: false,
        ..Paint::default()
    };
    clear_paint.set_color(Color::TRANSPARENT);
    pixmap.fill_rect(hole, &clear_paint, Transform::identity(), None);

    let outside = pixmap.pixel(5, 5).unwrap();
    assert_eq!(outside.alpha(), 118);
    let inside = pixmap.pixel(35, 25).unwrap();
    assert_eq!(inside.alpha(), 0);
    assert_eq!(inside.red(), 0);
    assert_eq!(inside.green(), 0);
    assert_eq!(inside.blue(), 0);
}
