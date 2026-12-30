mod popovers;

use tiny_skia::Pixmap;
use wayland_protocols::wp::cursor_shape::v1::client::wp_cursor_shape_device_v1::Shape;

use crate::{
    action::Keymap,
    annotate::{AnnotationStyle, AnnotationTool, LOUPE_ZOOM_MAX, LOUPE_ZOOM_MIN, LoupeShape},
    geometry::RectI,
    ime::ComposedView,
    text::TextEngine,
    theme::{self, ThemeMode},
};

use super::*;

pub(super) fn empty_composed_view() -> ComposedView {
    ComposedView {
        full_text: String::new(),
        preedit_range: None,
        preedit_selection_range: None,
        caret_byte_index: 0,
        caret_hidden: false,
    }
}

pub(super) fn sample_state(tool: Option<AnnotationTool>, picker_open: bool) -> ToolbarState {
    ToolbarState {
        active_tool: tool,
        selected_item_tool: None,
        style: AnnotationStyle::default(),
        can_undo: true,
        can_redo: false,
        has_annotations: true,
        active_color_channel: ColorChannel::Stroke,
        color_picker_open: picker_open,
        font_picker_open: false,
        font_search_view: empty_composed_view(),
        font_entries: Vec::new(),
        font_highlighted: 0,
        font_scroll_offset: 0,
        font_caret_visible: true,
        eyedropper_active: false,
        picker_hsv: rgb_to_hsv(239, 68, 68),
        live_mode: false,
        deck_mode: DeckMode::Photo,
        annotate_open: true,
        capture_show_cursor: false,
        delay: DelayPopoverState::default(),
        record: RecordPopoverState::default(),
        record_countdown_remaining: None,
        scroll_countdown_remaining: None,
    }
}

#[test]
fn hsv_rgb_roundtrip_accuracy() {
    let samples = [
        [255, 69, 58],
        [200, 245, 38], // Scene lime #c8f526
        [56, 189, 248],
        [168, 85, 247],
        [244, 243, 236],
        [0, 0, 0],
        [255, 255, 255],
        [128, 128, 128],
    ];
    for [r, g, b] in samples {
        let (h, s, v) = rgb_to_hsv(r, g, b);
        let [r2, g2, b2] = hsv_to_rgb(h, s, v);
        assert!(
            (i16::from(r) - i16::from(r2)).abs() <= 1
                && (i16::from(g) - i16::from(g2)).abs() <= 1
                && (i16::from(b) - i16::from(b2)).abs() <= 1,
            "roundtrip mismatch for [{r},{g},{b}] -> ({h},{s},{v}) -> [{r2},{g2},{b2}]"
        );
    }
}

#[test]
fn snap_slider_magnetically_snaps_and_smoothly_interpolates() {
    let slider = SnapSlider {
        kind: SliderKind::FillOpacity,
        min: 0.0,
        max: 100.0,
        snaps: SNAPS_OPACITY,
        label: "填透",
        label_x: 0.0,
        label_w: 26.0,
        track_x: 100.0,
        track_w: 100.0,
        center_y: 20.0,
        val_x: 206.0,
        val_w: 34.0,
        hit_x: 94.0,
        hit_y: 7.0,
        hit_w: 112.0,
        hit_h: 26.0,
    };

    // Within 6px of 50% (x=150) snaps cleanly to exact 50.0.
    assert_eq!(slider.value_from_x(150.0), 50.0);
    assert_eq!(slider.value_from_x(155.0), 50.0);
    assert_eq!(slider.value_from_x(145.0), 50.0);

    // Farther away (>6px) smoothly interpolates without snapping.
    let smooth = slider.value_from_x(163.0);
    assert_eq!(smooth, 63.0);

    // Loupe zoom snaps accurately to 2.5x and interpolates smoothly in between.
    let zoom_slider = SnapSlider {
        kind: SliderKind::LoupeZoom,
        min: LOUPE_ZOOM_MIN,
        max: LOUPE_ZOOM_MAX,
        snaps: SNAPS_LOUPE_ZOOM,
        label: "倍率",
        label_x: 0.0,
        label_w: 26.0,
        track_x: 0.0,
        track_w: 240.0,
        center_y: 20.0,
        val_x: 246.0,
        val_w: 34.0,
        hit_x: -6.0,
        hit_y: 7.0,
        hit_w: 252.0,
        hit_h: 26.0,
    };
    let x25 = zoom_slider.x_from_value(2.5);
    assert!((zoom_slider.value_from_x(x25 + 4.0) - 2.5).abs() < 1e-4);
    let x52 = zoom_slider.x_from_value(5.2);
    assert!((zoom_slider.value_from_x(x52) - 5.2).abs() < 0.05);
}

#[test]
fn overlay_and_pin_layouts_render_all_controls_and_hsv_picker() {
    // Rect with HSV picker open exposes dual color slots, StrokeWidth + active-channel opacity
    // slider (merged into ONE comfortable "透明" slider), SV/Hue/presets, and unified palette card.
    let rect_state = sample_state(Some(AnnotationTool::Rect), true);
    assert!(rect_state.show_attributes());
    assert!(rect_state.has_dual_color_slots());
    assert!(rect_state.show_color_picker());

    let layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 150, 600, 400),
        1920,
        1080,
        ToolbarMode::Overlay,
        &rect_state,
    );
    let pal_r = layout.palette_rect.expect("unified palette rect");
    let attr_r = layout.attr_rect.expect("attached attributes row");
    // Unified single-card geometry: attr row is attached directly below tools row with 1px divider
    // and exact same width.
    assert!((pal_r.2 - attr_r.2).abs() < 0.01);
    assert!((attr_r.1 - (pal_r.1 + TOOLS_ROW_H + ATTR_DIVIDER_H)).abs() < 0.01);
    assert!((pal_r.3 - (TOOLS_ROW_H + ATTR_DIVIDER_H + ATTR_H)).abs() < 0.01);

    assert!(layout.deck_rect.is_some());
    assert!(layout.picker_rect.is_some());
    assert!(layout.item_rect(ToolbarHit::LinkFillColor).is_some());
    assert!(layout.item_rect(ToolbarHit::Eyedropper).is_some());
    assert!(layout.slider(SliderKind::StrokeWidth).is_some());
    // Active channel is Stroke -> single opacity slider is StrokeOpacity (FillOpacity not shown simultaneously).
    let stroke_op = layout.slider(SliderKind::StrokeOpacity).unwrap();
    assert_eq!(stroke_op.label, "透明");
    assert!(stroke_op.track_w >= 96.0);
    assert!(layout.slider(SliderKind::FillOpacity).is_none());
    assert!(layout.sv_rect().is_some());
    assert!(layout.hue_rect().is_some());

    // Switching active channel to Fill dynamically switches the merged opacity slider to FillOpacity!
    let mut fill_state = rect_state.clone();
    fill_state.active_color_channel = ColorChannel::Fill;
    let fill_layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 150, 600, 400),
        1920,
        1080,
        ToolbarMode::Overlay,
        &fill_state,
    );
    let fill_op = fill_layout.slider(SliderKind::FillOpacity).unwrap();
    assert_eq!(fill_op.label, "透明");
    assert!(fill_op.track_w >= 96.0);
    assert!(fill_layout.slider(SliderKind::StrokeOpacity).is_none());
    // Same holds for Ellipse.
    let mut ellipse_fill = fill_state.clone();
    ellipse_fill.active_tool = Some(AnnotationTool::Ellipse);
    let ellipse_layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 150, 600, 400),
        1920,
        1080,
        ToolbarMode::Overlay,
        &ellipse_fill,
    );
    assert!(ellipse_layout.slider(SliderKind::FillOpacity).is_some());
    assert!(ellipse_layout.slider(SliderKind::StrokeOpacity).is_none());

    for item in &layout.items {
        if item.hit == ToolbarHit::DeckPanel {
            continue;
        }
        let cx = (item.x + item.w * 0.5) as f64;
        let cy = (item.y + item.h * 0.5) as f64;
        assert_eq!(layout.hit_test(cx, cy), Some(item.hit));
        assert!(layout.contains_any_capsule(cx, cy));
    }

    // Loupe exposes Ellipse/RoundedRect pills + LoupeZoom slider.
    let loupe_state = sample_state(Some(AnnotationTool::Loupe), false);
    let loupe_layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 150, 600, 400),
        1920,
        1080,
        ToolbarMode::Overlay,
        &loupe_state,
    );
    assert!(
        loupe_layout
            .item_rect(ToolbarHit::LoupeShape(LoupeShape::Ellipse))
            .is_some()
    );
    assert!(
        loupe_layout
            .item_rect(ToolbarHit::LoupeShape(LoupeShape::RoundedRect))
            .is_some()
    );
    assert!(
        loupe_layout
            .item_rect(ToolbarHit::LoupeBadgeToggle)
            .is_some()
    );
    assert!(loupe_layout.slider(SliderKind::LoupeZoom).is_some());

    // Standalone pin toolbar with picker open renders cleanly at fractional scale 1.25x.
    let (sw, sh) = ToolbarLayout::standalone_surface_size(ToolbarMode::Pin, &rect_state, 16);
    let standalone = ToolbarLayout::compute_standalone(16.0, ToolbarMode::Pin, &rect_state, false);
    let mut pix = Pixmap::new((sw as f32 * 1.25) as u32, (sh as f32 * 1.25) as u32).unwrap();
    let mut text = TextEngine::new();
    standalone.draw(
        &mut pix,
        &rect_state,
        Some(ToolbarHit::ColorSlot(ColorChannel::Fill)),
        &mut text,
        1.25,
    );
    assert!(pix.data().iter().any(|&b| b != 0));
}

#[test]
fn secondary_capsule_hides_when_no_drawing_tool_and_no_selection() {
    let state = sample_state(None, false);
    assert!(!state.show_attributes());
    let layout = ToolbarLayout::compute_for_overlay(
        RectI::new(100, 100, 300, 200),
        1280,
        720,
        ToolbarMode::Overlay,
        &state,
    );
    assert!(layout.attr_rect.is_none());
    assert!(layout.picker_rect.is_none());
    assert!(layout.font_picker_rect.is_none());
}

#[test]
fn tooltip_covers_all_hits_and_clamps_within_bounds() {
    let km = Keymap::default_map();
    let all_hits = [
        ToolbarHit::DeckDragHandle,
        ToolbarHit::DeckMode(DeckMode::Photo),
        ToolbarHit::DeckMode(DeckMode::Record),
        ToolbarHit::DeckMode(DeckMode::Scroll),
        ToolbarHit::DeckCursorToggle,
        ToolbarHit::DeckTimerToggle,
        ToolbarHit::RecordSummaryFormat,
        ToolbarHit::RecordSummaryFps,
        ToolbarHit::RecordSystemAudio,
        ToolbarHit::RecordMicAudio,
        ToolbarHit::RecordStart,
        ToolbarHit::ScrollStart,
        ToolbarHit::DragHandle,
        ToolbarHit::Tool(AnnotationTool::Select),
        ToolbarHit::Tool(AnnotationTool::Rect),
        ToolbarHit::Tool(AnnotationTool::Ellipse),
        ToolbarHit::Tool(AnnotationTool::Line),
        ToolbarHit::Tool(AnnotationTool::Arrow),
        ToolbarHit::Tool(AnnotationTool::Freehand),
        ToolbarHit::Tool(AnnotationTool::Highlighter),
        ToolbarHit::Tool(AnnotationTool::StepBadge),
        ToolbarHit::Tool(AnnotationTool::Mosaic),
        ToolbarHit::Tool(AnnotationTool::Loupe),
        ToolbarHit::Tool(AnnotationTool::Text),
        ToolbarHit::Undo,
        ToolbarHit::Redo,
        ToolbarHit::Action(ToolbarAction::LiveToggle),
        ToolbarHit::Action(ToolbarAction::ToggleAnnotate),
        ToolbarHit::Action(ToolbarAction::Pin),
        ToolbarHit::Action(ToolbarAction::Save),
        ToolbarHit::Action(ToolbarAction::Copy),
        ToolbarHit::Action(ToolbarAction::Cancel),
        ToolbarHit::Action(ToolbarAction::ClearAll),
        ToolbarHit::Action(ToolbarAction::Done),
        ToolbarHit::ColorSlot(ColorChannel::Stroke),
        ToolbarHit::ColorSlot(ColorChannel::Fill),
        ToolbarHit::LinkFillColor,
        ToolbarHit::Eyedropper,
        ToolbarHit::FontButton,
        ToolbarHit::FontSearchClear,
        ToolbarHit::Slider(SliderKind::StrokeWidth),
        ToolbarHit::Slider(SliderKind::StrokeOpacity),
        ToolbarHit::Slider(SliderKind::FillOpacity),
        ToolbarHit::Slider(SliderKind::FontSize),
        ToolbarHit::Slider(SliderKind::MosaicBlock),
        ToolbarHit::Slider(SliderKind::LoupeZoom),
        ToolbarHit::LoupeShape(LoupeShape::Ellipse),
        ToolbarHit::LoupeShape(LoupeShape::RoundedRect),
        ToolbarHit::LoupeBadgeToggle,
        ToolbarHit::PickerSv,
        ToolbarHit::PickerHue,
        ToolbarHit::PickerPreset(0),
        ToolbarHit::PickerPreset(3),
        ToolbarHit::PickerPreset(8),
    ];

    for mode in [
        ToolbarMode::Overlay,
        ToolbarMode::Standalone,
        ToolbarMode::Pin,
        ToolbarMode::Record,
    ] {
        for live in [false, true] {
            for hit in all_hits {
                let (label, _) = tooltip_for_hit(hit, mode, live, &km)
                    .expect("every toolbar hit must have a tooltip");
                assert!(!label.is_empty());
                for ch in ['(', ')', '（', '）'] {
                    assert!(
                        !label.contains(ch),
                        "tooltip for {hit:?} ({mode:?}, live={live}) must not contain parenthetical hint '{ch}': {label:?}"
                    );
                }
            }
        }
    }
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::DeckCursorToggle,
            ToolbarMode::Overlay,
            false,
            &km
        ),
        Some(("含光标".to_owned(), None))
    );
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::DeckTimerToggle,
            ToolbarMode::Overlay,
            false,
            &km
        ),
        Some(("倒计时".to_owned(), None))
    );
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::RecordSummaryFormat,
            ToolbarMode::Overlay,
            false,
            &km
        ),
        Some(("录制格式".to_owned(), None))
    );
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::RecordSummaryFps,
            ToolbarMode::Overlay,
            false,
            &km
        ),
        Some(("录制帧率".to_owned(), None))
    );

    // Delay popover CTA labels contain zero parenthetical hints across all modes & states.
    assert_eq!(
        deck_popovers::delay_cta_label(DeckMode::Photo, 0),
        "延时重抓"
    );
    assert_eq!(
        deck_popovers::delay_cta_label(DeckMode::Record, 0),
        "延时录制"
    );
    assert_eq!(
        deck_popovers::delay_cta_label(DeckMode::Scroll, 0),
        "延时滚动"
    );
    for mode in [DeckMode::Photo, DeckMode::Record, DeckMode::Scroll] {
        for secs in [0u8, 1, 5, 15] {
            let cta = deck_popovers::delay_cta_label(mode, secs);
            for ch in ['(', ')', '（', '）'] {
                assert!(
                    !cta.contains(ch),
                    "delay CTA for ({mode:?}, {secs}s) must not contain '{ch}': {cta:?}"
                );
            }
        }
    }

    assert_eq!(
        tooltip_for_hit(ToolbarHit::DragHandle, ToolbarMode::Overlay, false, &km),
        Some(("拖动工具栏".to_owned(), None))
    );
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::Action(ToolbarAction::LiveToggle),
            ToolbarMode::Overlay,
            false,
            &km
        ),
        Some(("播放".to_owned(), None))
    );
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::Action(ToolbarAction::LiveToggle),
            ToolbarMode::Overlay,
            true,
            &km
        ),
        Some(("定格".to_owned(), None))
    );
    assert_eq!(
        cursor_shape_for_toolbar_hit(ToolbarHit::DragHandle, false, false),
        Shape::Grab
    );

    // Placement prefers above anchor and clamps cleanly near all edges.
    let (x_above, y_above) =
        place_tooltip_rect((200.0, 120.0, 28.0, 28.0), 120.0, 26.0, 800.0, 600.0);
    assert!(y_above < 120.0);
    assert!(x_above >= 6.0 && x_above + 120.0 <= 794.0);
    let (_, y_below) = place_tooltip_rect((200.0, 10.0, 28.0, 28.0), 120.0, 26.0, 800.0, 600.0);
    assert!(y_below >= 38.0);
    assert_eq!(
        place_tooltip_rect((2.0, 120.0, 20.0, 28.0), 140.0, 26.0, 400.0, 300.0).0,
        6.0
    );
    assert_eq!(
        place_tooltip_rect((380.0, 120.0, 20.0, 28.0), 140.0, 26.0, 400.0, 300.0).0,
        400.0 - 140.0 - 6.0
    );

    assert_eq!(
        tooltip_for_hit(ToolbarHit::FontButton, ToolbarMode::Overlay, false, &km),
        Some(("字体".to_owned(), None))
    );
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::FontPickerPanel,
            ToolbarMode::Overlay,
            false,
            &km
        ),
        None
    );
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::FontSearchInput,
            ToolbarMode::Overlay,
            false,
            &km
        ),
        None
    );
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::FontListItem(0),
            ToolbarMode::Overlay,
            false,
            &km
        ),
        None
    );
    assert_eq!(
        cursor_shape_for_toolbar_hit(ToolbarHit::FontSearchInput, false, false),
        Shape::Text
    );
    assert_eq!(
        cursor_shape_for_toolbar_hit(ToolbarHit::FontPickerPanel, false, false),
        Shape::Default
    );
    assert_eq!(
        cursor_shape_for_toolbar_hit(ToolbarHit::FontButton, false, false),
        Shape::Pointer
    );

    assert_eq!(
        cursor_shape_for_toolbar_hit(ToolbarHit::Undo, false, true),
        Shape::Default
    );
    assert_eq!(
        cursor_shape_for_toolbar_hit(ToolbarHit::PickerSv, false, false),
        Shape::Crosshair
    );
    assert_eq!(
        cursor_shape_for_toolbar_drag(ToolbarDrag::Slider(SliderKind::FillOpacity)),
        Shape::Grabbing
    );
}

#[test]
fn stroke_and_fill_color_slots_render_independent_channel_colors_accurately() {
    // Stroke stays vivid red (#ef4444), Fill is explicitly Amber (#f5b82e, 50% alpha).
    let mut style = AnnotationStyle::default();
    style.set_fill_rgb(0xF5, 0xB8, 0x2E);
    style.set_fill_alpha(128);
    assert_eq!(&style.color[..3], &[239, 68, 68]);
    assert_eq!(&style.effective_fill_color()[..3], &[0xF5, 0xB8, 0x2E]);
    assert!(!style.link_fill_color);

    let state = ToolbarState {
        active_tool: Some(AnnotationTool::Rect),
        selected_item_tool: None,
        style,
        can_undo: false,
        can_redo: false,
        has_annotations: false,
        active_color_channel: ColorChannel::Fill,
        color_picker_open: true,
        font_picker_open: false,
        font_search_view: empty_composed_view(),
        font_entries: Vec::new(),
        font_highlighted: 0,
        font_scroll_offset: 0,
        font_caret_visible: true,
        eyedropper_active: false,
        picker_hsv: rgb_to_hsv(0xF5, 0xB8, 0x2E),
        live_mode: false,
        deck_mode: DeckMode::Photo,
        annotate_open: true,
        capture_show_cursor: false,
        delay: DelayPopoverState::default(),
        record: RecordPopoverState::default(),
        record_countdown_remaining: None,
        scroll_countdown_remaining: None,
    };
    assert_eq!(state.active_channel_rgba(), [0xF5, 0xB8, 0x2E, 128]);

    let (sw, sh) = ToolbarLayout::standalone_surface_size(ToolbarMode::Pin, &state, 16);
    let layout = ToolbarLayout::compute_standalone(16.0, ToolbarMode::Pin, &state, false);
    let mut pix = Pixmap::new(sw, sh).unwrap();
    let mut text = TextEngine::new();
    layout.draw(&mut pix, &state, None, &mut text, 1.0);

    // Inspect actual pixel on Stroke slot's ring (offset +7px from center): must be vivid red!
    let sr = layout
        .item_rect(ToolbarHit::ColorSlot(ColorChannel::Stroke))
        .unwrap();
    let sx = (sr.0 + sr.2 * 0.5 + 7.0).round() as u32;
    let sy = (sr.1 + sr.3 * 0.5).round() as u32;
    let s_px = pix.pixel(sx, sy).unwrap();
    assert!(
        s_px.red() > 210 && s_px.green() < 95 && s_px.blue() < 95,
        "Stroke slot ring must remain vivid red (#ef4444), got {s_px:?}"
    );

    // Inspect actual pixel at Fill slot's center: must be Amber (#F5B82E)!
    let fr = layout
        .item_rect(ToolbarHit::ColorSlot(ColorChannel::Fill))
        .unwrap();
    let fx = (fr.0 + fr.2 * 0.5).round() as u32;
    let fy = (fr.1 + fr.3 * 0.5).round() as u32;
    let f_px = pix.pixel(fx, fy).unwrap();
    assert!(
        f_px.red() > 225 && (160..=205).contains(&f_px.green()) && f_px.blue() < 70,
        "Fill slot disc must render Amber #F5B82E, got {f_px:?}"
    );
}

#[test]
fn toolbar_offset_clamps_to_bounds_and_flips_popover_above_unified_card() {
    let state = sample_state(Some(AnnotationTool::Rect), true);
    let sel = RectI::new(300, 200, 500, 300);

    // Huge negative offset clamps unified palette card cleanly to top-left margin (10, 10).
    let clamped_tl = ToolbarLayout::clamp_overlay_offset(
        sel,
        1280,
        720,
        ToolbarMode::Overlay,
        &state,
        (-5000.0, -5000.0),
    );
    let top_left = ToolbarLayout::compute_for_overlay_with_offset(
        sel,
        1280,
        720,
        ToolbarMode::Overlay,
        &state,
        clamped_tl,
    );
    let pal_tl = top_left.palette_rect.expect("unified palette rect");
    assert!((pal_tl.0 - 10.0).abs() < 0.01);
    assert!((pal_tl.1 - 10.0).abs() < 0.01);
    let picker_tl = top_left.picker_rect.expect("picker below near top edge");
    assert!(picker_tl.1 > pal_tl.1 + pal_tl.3);

    // Huge positive offset clamps entire unified palette card cleanly to bottom-right margin
    // and flips HSV picker popover above the unified card.
    let clamped_br = ToolbarLayout::clamp_overlay_offset(
        sel,
        1280,
        720,
        ToolbarMode::Overlay,
        &state,
        (5000.0, 5000.0),
    );
    let bot_right = ToolbarLayout::compute_for_overlay_with_offset(
        sel,
        1280,
        720,
        ToolbarMode::Overlay,
        &state,
        clamped_br,
    );
    let pal_br = bot_right.palette_rect.expect("unified palette rect");
    assert!((pal_br.0 + pal_br.2 - (1280.0 - 10.0)).abs() < 0.01);
    assert!((pal_br.1 + pal_br.3 - (720.0 - 10.0)).abs() < 0.01);
    let picker_br = bot_right
        .picker_rect
        .expect("picker flips above near bottom edge");
    assert!(picker_br.1 + picker_br.3 < pal_br.1);
}

#[test]
fn record_mode_toolbar_filters_tools_omits_grip_and_done_and_anchors_to_hud_capsule() {
    let km = Keymap::default_map();
    let rect_state = sample_state(Some(AnnotationTool::Rect), false);
    let capsule_mid = (600.0_f32, 300.0_f32, 344.0_f32, 36.0_f32);

    // 1. Compact tools row omits both DragHandle and duplicate Done (< 400px wide).
    let (tools_w, tools_h) = ToolbarLayout::tools_row_size(ToolbarMode::Record);
    assert!(
        (tools_w - 384.0).abs() < 0.01,
        "expected compact Record tools row width 384px, got {tools_w}"
    );
    assert!((tools_h - TOOLS_ROW_H).abs() < 0.01);

    // Overlay, Standalone, and Pin keep DragHandle; Record omits it.
    for mode in [
        ToolbarMode::Overlay,
        ToolbarMode::Standalone,
        ToolbarMode::Pin,
    ] {
        let lay = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 150, 600, 400),
            1920,
            1080,
            mode,
            &rect_state,
        );
        assert!(
            lay.item_rect(ToolbarHit::DragHandle).is_some(),
            "{mode:?} must keep DragHandle"
        );
    }

    // 2. Anchors below capsule with 10px gap when space permits.
    let below =
        ToolbarLayout::compute_for_record_hud(capsule_mid, 1920, 1080, &rect_state, (0.0, 0.0));
    assert!((below.main_rect.1 - (capsule_mid.1 + capsule_mid.3 + 10.0)).abs() < 0.01);
    let attr_below = below.attr_rect.expect("Rect tool shows attribute capsule");
    assert!(attr_below.1 > below.main_rect.1);

    // 3. Exposes exactly 9 live vector tools (no Mosaic, no Loupe), hides Eyedropper,
    //    and omits redundant DragHandle and Done controls.
    assert!(below.item_rect(ToolbarHit::DragHandle).is_none());
    assert!(
        below
            .item_rect(ToolbarHit::Action(ToolbarAction::Done))
            .is_none()
    );
    assert!(
        below
            .item_rect(ToolbarHit::Tool(AnnotationTool::Mosaic))
            .is_none()
    );
    assert!(
        below
            .item_rect(ToolbarHit::Tool(AnnotationTool::Loupe))
            .is_none()
    );
    assert!(below.item_rect(ToolbarHit::Eyedropper).is_none());
    for &(tool, _) in &RECORD_TOOLBAR_TOOLS {
        assert!(
            below.item_rect(ToolbarHit::Tool(tool)).is_some(),
            "Record mode must include tool {tool:?}"
        );
    }

    // 4. Right action cluster is [ClearAll] only (neutral at rest, disabled when empty).
    let clear_r = below
        .item_rect(ToolbarHit::Action(ToolbarAction::ClearAll))
        .expect("Record mode must include ClearAll");
    assert!(
        below
            .item_rect(ToolbarHit::Action(ToolbarAction::Copy))
            .is_none()
    );
    assert!(
        below
            .item_rect(ToolbarHit::Action(ToolbarAction::Save))
            .is_none()
    );
    assert_eq!(
        tooltip_for_hit(
            ToolbarHit::Action(ToolbarAction::ClearAll),
            ToolbarMode::Record,
            false,
            &km
        ),
        Some(("清空批注".to_owned(), None))
    );

    let mut empty_state = rect_state.clone();
    empty_state.has_annotations = false;
    let empty_layout =
        ToolbarLayout::compute_for_record_hud(capsule_mid, 1920, 1080, &empty_state, (0.0, 0.0));
    assert_eq!(
        empty_layout.hit_test(
            (clear_r.0 + clear_r.2 * 0.5) as f64,
            (clear_r.1 + clear_r.3 * 0.5) as f64
        ),
        None,
        "ClearAll must be non-interactive when empty"
    );

    // 5. Near bottom of screen -> entire unified card flips cleanly above capsule.
    let capsule_bottom = (600.0_f32, 1020.0_f32, 344.0_f32, 36.0_f32);
    let above =
        ToolbarLayout::compute_for_record_hud(capsule_bottom, 1920, 1080, &rect_state, (0.0, 0.0));
    let pal_above = above.palette_rect.expect("unified palette rect");
    assert!(pal_above.1 + pal_above.3 <= capsule_bottom.1 - 10.0 + 0.01);
    let attr_above = above
        .attr_rect
        .expect("attached attr row inside unified card");
    assert!((attr_above.1 - (pal_above.1 + TOOLS_ROW_H + ATTR_DIVIDER_H)).abs() < 0.01);

    // 6. Clamps cleanly and renders in both Dark and Light themes at 1.25x.
    let clamped = ToolbarLayout::clamp_record_hud_offset(
        capsule_mid,
        1280,
        720,
        &rect_state,
        (-9000.0, -9000.0),
    );
    let moved = ToolbarLayout::compute_for_record_hud(capsule_mid, 1280, 720, &rect_state, clamped);
    assert!((moved.main_rect.0 - 10.0).abs() < 0.01);
    assert!((moved.main_rect.1 - 10.0).abs() < 0.01);

    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev_mode = theme::theme_mode();
    let mut text = TextEngine::new();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let mut pix = Pixmap::new(1600, 900).unwrap();
        moved.draw(
            &mut pix,
            &rect_state,
            Some(ToolbarHit::Action(ToolbarAction::ClearAll)),
            &mut text,
            1.25,
        );
        assert!(pix.data().iter().any(|&b| b != 0));
    }
    theme::set_theme_mode(prev_mode);
}
