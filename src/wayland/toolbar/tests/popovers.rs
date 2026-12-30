use tiny_skia::Pixmap;

use crate::{
    action::Keymap,
    annotate::AnnotationTool,
    geometry::RectI,
    ime::ComposedView,
    record::{AudioMode, RecordFormat},
    text::TextEngine,
};

use super::{
    super::{
        FONT_VISIBLE_ROWS, FontPickerEntry, SliderKind, TOOLBAR_TOOLS, ToolbarAction, ToolbarHit,
        ToolbarLayout, ToolbarMode,
        font_picker::{FONT_PICKER_H, FONT_PICKER_W},
        record_popover::{RECORD_POPOVER_H, RECORD_POPOVER_W},
        tooltip_for_hit,
    },
    sample_state,
};

#[test]
fn text_tool_font_picker_layout_hit_testing_and_render() {
    let mut state = sample_state(Some(AnnotationTool::Text), false);
    state.font_picker_open = true;
    state.font_search_view = ComposedView {
        full_text: "sans".to_owned(),
        preedit_range: None,
        preedit_selection_range: None,
        caret_byte_index: 4,
        caret_hidden: false,
    };
    state.font_entries = (0..12)
        .map(|i| FontPickerEntry {
            family: if i == 0 {
                None
            } else {
                Some(format!("FontFamily {i}"))
            },
            is_recent: i == 1,
        })
        .collect();
    state.font_scroll_offset = 2;
    state.font_highlighted = 3;

    assert!(state.has_font_control());
    assert!(state.show_font_picker());
    assert!(!state.show_color_picker());

    // Overlay layout places FontButton between Eyedropper and FontSize slider.
    let layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 120, 640, 320),
        1920,
        1080,
        ToolbarMode::Overlay,
        &state,
    );
    let eye = layout.item_rect(ToolbarHit::Eyedropper).unwrap();
    let font_btn = layout.item_rect(ToolbarHit::FontButton).unwrap();
    let font_size = layout.slider(SliderKind::FontSize).unwrap();
    assert!(font_btn.0 > eye.0 + eye.2);
    assert!(font_btn.0 + font_btn.2 < font_size.label_x);

    let panel = layout.font_picker_rect.expect("font picker popover rect");
    assert!((panel.2 - FONT_PICKER_W).abs() < 0.1);
    assert!((panel.3 - FONT_PICKER_H).abs() < 0.1);
    assert!(layout.contains_any_capsule((panel.0 + 4.0) as f64, (panel.1 + 4.0) as f64));
    // Padding edge hits FontPickerPanel so clicks don't fall through to canvas.
    assert_eq!(
        layout.hit_test((panel.0 + 3.0) as f64, (panel.1 + panel.3 - 3.0) as f64),
        Some(ToolbarHit::FontPickerPanel)
    );
    // Search input & clear button hit-test accurately.
    let sr = layout.font_search_rect().unwrap();
    assert_eq!(
        layout.hit_test((sr.0 + 30.0) as f64, (sr.1 + sr.3 * 0.5) as f64),
        Some(ToolbarHit::FontSearchInput)
    );
    let clear = layout.item_rect(ToolbarHit::FontSearchClear).unwrap();
    assert_eq!(
        layout.hit_test(
            (clear.0 + clear.2 * 0.5) as f64,
            (clear.1 + clear.3 * 0.5) as f64
        ),
        Some(ToolbarHit::FontSearchClear)
    );
    // Visible rows correspond to scroll_offset..(scroll_offset + FONT_VISIBLE_ROWS).
    assert!(layout.item_rect(ToolbarHit::FontListItem(1)).is_none());
    let row2 = layout.item_rect(ToolbarHit::FontListItem(2)).unwrap();
    assert_eq!(
        layout.hit_test((row2.0 + 20.0) as f64, (row2.1 + row2.3 * 0.5) as f64),
        Some(ToolbarHit::FontListItem(2))
    );
    assert!(
        layout
            .item_rect(ToolbarHit::FontListItem(2 + FONT_VISIBLE_ROWS - 1))
            .is_some()
    );
    assert!(
        layout
            .item_rect(ToolbarHit::FontListItem(2 + FONT_VISIBLE_ROWS))
            .is_none()
    );

    // Standalone PinToolbarSurface sizing expands to accommodate font picker popover & renders cleanly.
    let (sw, sh) =
        ToolbarLayout::standalone_surface_size_with_top_pad(ToolbarMode::Pin, &state, 16, 36);
    let standalone =
        ToolbarLayout::compute_standalone_with_top_pad(16.0, 52.0, ToolbarMode::Pin, &state, false);
    let mut pix = Pixmap::new(sw, sh).unwrap();
    let mut text = TextEngine::new();
    let caret = standalone
        .draw(
            &mut pix,
            &state,
            Some(ToolbarHit::FontListItem(3)),
            &mut text,
            1.0,
        )
        .expect("search caret rect returned when font picker is open");
    assert!(caret.w >= 2 && caret.h >= 18);
    assert!(pix.data().iter().any(|&b| b != 0));

    // StepBadge does NOT show FontButton.
    let badge_state = sample_state(Some(AnnotationTool::StepBadge), false);
    assert!(!badge_state.has_font_control());
    let badge_layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 120, 640, 320),
        1920,
        1080,
        ToolbarMode::Overlay,
        &badge_state,
    );
    assert!(badge_layout.item_rect(ToolbarHit::FontButton).is_none());
}

#[test]
fn live_mode_suppresses_attr_dims_tools_and_keeps_actions_interactive() {
    let mut state = sample_state(Some(AnnotationTool::Rect), true);
    state.live_mode = true;
    assert!(!state.show_attributes());
    assert!(!state.show_color_picker());
    assert!(!state.show_font_picker());

    let layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 150, 600, 400),
        1920,
        1080,
        ToolbarMode::Overlay,
        &state,
    );
    assert!(layout.attr_rect.is_none());
    assert!(layout.picker_rect.is_none());
    assert!(layout.font_picker_rect.is_none());

    // Tool buttons & Undo/Redo are ignored by hit_test in Live Mode.
    for &(tool, _) in &TOOLBAR_TOOLS {
        let r = layout.item_rect(ToolbarHit::Tool(tool)).unwrap();
        assert_eq!(
            layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            None,
            "tool {tool:?} must not be clickable in Live Mode"
        );
    }
    for hit in [ToolbarHit::Undo, ToolbarHit::Redo] {
        let r = layout.item_rect(hit).unwrap();
        assert_eq!(
            layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            None
        );
    }

    // DragHandle, LiveToggle, Pin, Save, Copy, Cancel remain fully hit-testable!
    for hit in [
        ToolbarHit::DragHandle,
        ToolbarHit::Action(ToolbarAction::LiveToggle),
        ToolbarHit::Action(ToolbarAction::Pin),
        ToolbarHit::Action(ToolbarAction::Save),
        ToolbarHit::Action(ToolbarAction::Copy),
        ToolbarHit::Action(ToolbarAction::Cancel),
    ] {
        let r = layout.item_rect(hit).unwrap();
        assert_eq!(
            layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(hit),
            "{hit:?} must remain interactive in Live Mode"
        );
    }

    // Standalone and Pin modes omit LiveToggle while keeping DragHandle.
    let standalone_layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 150, 600, 400),
        1920,
        1080,
        ToolbarMode::Standalone,
        &sample_state(Some(AnnotationTool::Arrow), false),
    );
    assert!(
        standalone_layout
            .item_rect(ToolbarHit::DragHandle)
            .is_some()
    );
    assert!(
        standalone_layout
            .item_rect(ToolbarHit::Action(ToolbarAction::LiveToggle))
            .is_none()
    );

    // Render Live Mode toolbar and confirm LiveToggle pill renders restrained primary accent fill.
    let _theme_guard = crate::theme::TEST_THEME_LOCK.read().unwrap();
    let expected = crate::theme::palette().accent;
    let (mx, my, mw, mh) = layout.primary_rect();
    let mut pix = Pixmap::new((mx + mw + 32.0) as u32, (my + mh + 32.0) as u32).unwrap();
    let mut text = TextEngine::new();
    layout.draw(&mut pix, &state, None, &mut text, 1.0);
    let lr = layout
        .item_rect(ToolbarHit::Action(ToolbarAction::LiveToggle))
        .unwrap();
    let px = pix
        .pixel(
            (lr.0 + 4.0).round() as u32,
            (lr.1 + lr.3 * 0.5).round() as u32,
        )
        .unwrap();
    assert_eq!(
        [px.red(), px.green(), px.blue(), px.alpha()],
        expected,
        "LiveToggle in live_mode must render palette accent fill, got {px:?}"
    );
}

#[test]
fn record_popover_layout_hit_test_format_fps_audio_disabling_and_exclusivity() {
    let mut state = sample_state(Some(AnnotationTool::Text), true);
    state.font_picker_open = true;
    state.record.open = true;

    // Mutual exclusivity: opening Record popover hides both HSV Color Picker and Font Picker.
    assert!(state.show_record_popover());
    assert!(!state.show_color_picker());
    assert!(!state.show_font_picker());

    // Overlay mode includes Record button & popover; Standalone & Pin omit Record button.
    let layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 140, 640, 360),
        1920,
        1080,
        ToolbarMode::Overlay,
        &state,
    );
    assert!(
        layout
            .item_rect(ToolbarHit::Action(ToolbarAction::Record))
            .is_some()
    );
    let panel = layout.record_popover_rect.expect("record popover rect");
    assert!((panel.2 - RECORD_POPOVER_W).abs() < 0.1);
    assert!((panel.3 - RECORD_POPOVER_H).abs() < 0.1);
    assert!(layout.picker_rect.is_none());
    assert!(layout.font_picker_rect.is_none());
    assert!(layout.contains_any_capsule((panel.0 + 4.0) as f64, (panel.1 + 4.0) as f64));

    // Standalone & Pin modes omit Record button and record popover.
    for mode in [ToolbarMode::Standalone, ToolbarMode::Pin] {
        let other = ToolbarLayout::compute_for_overlay(
            RectI::new(200, 140, 640, 360),
            1920,
            1080,
            mode,
            &state,
        );
        assert!(
            other
                .item_rect(ToolbarHit::Action(ToolbarAction::Record))
                .is_none()
        );
        assert!(other.record_popover_rect.is_none());
    }

    // MP4 supports audio: all format, fps, option, and Start buttons hit-test cleanly.
    for hit in [
        ToolbarHit::RecordFormat(RecordFormat::Mp4),
        ToolbarHit::RecordFormat(RecordFormat::Gif),
        ToolbarHit::RecordFormat(RecordFormat::Webp),
        ToolbarHit::RecordFormat(RecordFormat::Webm),
        ToolbarHit::RecordFps(15),
        ToolbarHit::RecordFps(24),
        ToolbarHit::RecordFps(30),
        ToolbarHit::RecordFps(60),
        ToolbarHit::RecordSystemAudio,
        ToolbarHit::RecordMicAudio,
        ToolbarHit::RecordCursor,
        ToolbarHit::RecordStart,
    ] {
        let r = layout.item_rect(hit).unwrap();
        assert_eq!(
            layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(hit)
        );
    }

    // Format -> FPS auto-adjustment & GIF/WebP audio disabling.
    state.record.system_audio = true;
    state.record.mic_audio = true;
    state.record.select_format(RecordFormat::Gif);
    assert_eq!(state.record.fps, 15);
    assert_eq!(state.record.to_options(None, None).audio, AudioMode::None);

    let gif_layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 140, 640, 360),
        1920,
        1080,
        ToolbarMode::Overlay,
        &state,
    );
    // Audio toggles are non-interactive when GIF is selected (fall through to panel).
    let sys_r = gif_layout.item_rect(ToolbarHit::RecordSystemAudio).unwrap();
    assert_eq!(
        gif_layout.hit_test(
            (sys_r.0 + sys_r.2 * 0.5) as f64,
            (sys_r.1 + sys_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::RecordPopoverPanel)
    );
    let mic_r = gif_layout.item_rect(ToolbarHit::RecordMicAudio).unwrap();
    assert_eq!(
        gif_layout.hit_test(
            (mic_r.0 + mic_r.2 * 0.5) as f64,
            (mic_r.1 + mic_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::RecordPopoverPanel)
    );
    // Cursor toggle & Start remain interactive in GIF mode.
    let cur_r = gif_layout.item_rect(ToolbarHit::RecordCursor).unwrap();
    assert_eq!(
        gif_layout.hit_test(
            (cur_r.0 + cur_r.2 * 0.5) as f64,
            (cur_r.1 + cur_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::RecordCursor)
    );

    state.record.select_format(RecordFormat::Webp);
    assert_eq!(state.record.fps, 24);
    assert_eq!(state.record.to_options(None, None).audio, AudioMode::None);

    state.record.select_format(RecordFormat::Webm);
    assert_eq!(state.record.fps, 60);
    assert_eq!(state.record.to_options(None, None).audio, AudioMode::Both);

    // Concise tooltips have zero parentheses.
    let km = Keymap::default_map();
    for hit in [
        ToolbarHit::Action(ToolbarAction::Record),
        ToolbarHit::RecordSystemAudio,
        ToolbarHit::RecordMicAudio,
        ToolbarHit::RecordCursor,
        ToolbarHit::RecordStart,
    ] {
        let (label, _) = tooltip_for_hit(hit, ToolbarMode::Overlay, false, &km).unwrap();
        assert!(!label.is_empty());
        assert!(!label.contains('(') && !label.contains(')') && !label.contains('（'));
    }

    // Render popover cleanly into a pixmap and confirm hovered RecordStart CTA uses accent_hover.
    let _theme_guard = crate::theme::TEST_THEME_LOCK.read().unwrap();
    let expected = crate::theme::palette().accent_hover;
    let mut pix = Pixmap::new(1920, 1080).unwrap();
    let mut text = TextEngine::new();
    layout.draw(
        &mut pix,
        &state,
        Some(ToolbarHit::RecordStart),
        &mut text,
        1.0,
    );
    let start_r = layout.item_rect(ToolbarHit::RecordStart).unwrap();
    let px = pix
        .pixel(
            (start_r.0 + 12.0).round() as u32,
            (start_r.1 + start_r.3 * 0.5).round() as u32,
        )
        .unwrap();
    assert_eq!(
        [px.red(), px.green(), px.blue(), px.alpha()],
        expected,
        "RecordStart CTA must render palette accent_hover fill, got {px:?}"
    );
}
