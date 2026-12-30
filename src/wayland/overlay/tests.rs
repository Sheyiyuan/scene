use std::time::{Duration, Instant};

use tiny_skia::{BlendMode, Color, Paint, Pixmap, Rect, Transform};
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    annotate::{AnnotationKind, AnnotationStyle, AnnotationTool},
    config::RecordConfig,
    geometry::{RectI, SelectionHandle},
    protocol::CaptureDelivery,
};

use super::super::toolbar::DeckMode;
use super::{
    CaptureOverlay, MonitorImageCache, OverlayPointerOutcome, ToolbarDragController,
    handle_cursor_shape,
};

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

#[test]
fn overlay_annotate_default_closed_toggle_shortcut_auto_open_and_independent_drags() {
    let mut ov = CaptureOverlay::new(
        1,
        CaptureDelivery::Interactive,
        Vec::new(),
        Vec::new(),
        Some((0, RectI::new(100, 100, 500, 320))),
        AnnotationStyle::default(),
        Vec::new(),
        &RecordConfig::default(),
        false,
    );

    // 1. Default Overlay state: Photo mode, annotate_open = false, no active tool.
    assert_eq!(ov.deck_mode, DeckMode::Photo);
    assert!(!ov.annotate_open);
    assert_eq!(ov.editor.active_tool, None);

    // 2. Clicking [批注] opens AnnotationPalette and selects default drawing tool (Rect).
    assert_eq!(ov.toggle_annotate(), OverlayPointerOutcome::None);
    assert!(ov.annotate_open);
    assert_eq!(ov.editor.active_tool, Some(AnnotationTool::Rect));

    // Draw an annotation and switch to Arrow.
    ov.editor.doc.add(
        AnnotationStyle::default(),
        AnnotationKind::Rect {
            x: 10.0,
            y: 10.0,
            w: 80.0,
            h: 50.0,
        },
    );
    assert!(!ov.select_tool(AnnotationTool::Arrow));
    assert_eq!(ov.editor.active_tool, Some(AnnotationTool::Arrow));

    // 3. Clicking [批注] again closes AnnotationPalette, clears active_tool to None,
    //    and preserves drawn annotations + remembers Arrow for next open.
    assert_eq!(ov.toggle_annotate(), OverlayPointerOutcome::None);
    assert!(!ov.annotate_open);
    assert_eq!(ov.editor.active_tool, None);
    assert_eq!(ov.editor.doc.len(), 1);

    assert_eq!(ov.toggle_annotate(), OverlayPointerOutcome::None);
    assert!(ov.annotate_open);
    assert_eq!(ov.editor.active_tool, Some(AnnotationTool::Arrow));

    // 4. Switching Photo -> Record closes annotate_open, popovers, and live_mode.
    ov.editor.color_picker_open = true;
    ov.live_mode = true;
    assert_eq!(
        ov.set_deck_mode(DeckMode::Record),
        OverlayPointerOutcome::SyncLiveInputRegion
    );
    assert_eq!(ov.deck_mode, DeckMode::Record);
    assert!(!ov.annotate_open);
    assert!(!ov.live_mode);
    assert!(!ov.editor.color_picker_open);
    assert_eq!(ov.editor.active_tool, None);

    // 5. Pressing an annotation tool shortcut auto-switches back to Photo and opens palette!
    assert!(!ov.select_tool(AnnotationTool::Ellipse));
    assert_eq!(ov.deck_mode, DeckMode::Photo);
    assert!(ov.annotate_open);
    assert_eq!(ov.editor.active_tool, Some(AnnotationTool::Ellipse));

    // 6. Independent CaptureDeck vs AnnotationPalette drag controllers do not affect each other.
    let t0 = Instant::now();
    assert!(!ov.deck_drag.on_grip_press_at((200.0, 440.0), t0));
    assert!(ov.deck_drag.on_motion((240.0, 460.0), |off| off));
    assert!(ov.deck_drag.on_release());
    assert_eq!(ov.deck_offset(), (40.0, 20.0));
    assert_eq!(ov.toolbar_offset(), (0.0, 0.0));

    assert!(!ov.toolbar_drag.on_grip_press_at((300.0, 80.0), t0));
    assert!(ov.toolbar_drag.on_motion((270.0, 95.0), |off| off));
    assert!(ov.toolbar_drag.on_release());
    assert_eq!(ov.toolbar_offset(), (-30.0, 15.0));
    assert_eq!(ov.deck_offset(), (40.0, 20.0));

    // Double-clicking deck grip resets ONLY deck_drag, preserving toolbar_drag offset.
    let t1 = t0 + Duration::from_millis(500);
    assert!(!ov.deck_drag.on_grip_press_at((240.0, 460.0), t1));
    assert!(ov.deck_drag.on_release());
    assert!(
        ov.deck_drag
            .on_grip_press_at((242.0, 461.0), t1 + Duration::from_millis(120))
    );
    assert_eq!(ov.deck_offset(), (0.0, 0.0));
    assert_eq!(ov.toolbar_offset(), (-30.0, 15.0));
}
