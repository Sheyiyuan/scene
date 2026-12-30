use tiny_skia::Pixmap;

use crate::{
    action::Keymap,
    annotate::AnnotationTool,
    geometry::RectI,
    ime::ComposedView,
    record::{AudioMode, RecordFormat},
    text::TextEngine,
    theme::{self, ThemeMode},
};

use super::{
    super::{
        CAPTURE_DECK_PHOTO_H, CAPTURE_DECK_RECORD_H, CAPTURE_DECK_W, DeckMode, FONT_VISIBLE_ROWS,
        FontPickerEntry, SliderKind, ToolbarAction, ToolbarHit, ToolbarLayout, ToolbarMode,
        font_picker::{FONT_PICKER_H, FONT_PICKER_W},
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
    assert_eq!(
        layout.hit_test((panel.0 + 3.0) as f64, (panel.1 + panel.3 - 3.0) as f64),
        Some(ToolbarHit::FontPickerPanel)
    );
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

    // Standalone PinToolbarSurface sizing expands to accommodate font picker popover & renders
    // cleanly in both Dark and Light themes with zero bright green highlight pixels.
    let (sw, sh) =
        ToolbarLayout::standalone_surface_size_with_top_pad(ToolbarMode::Pin, &state, 16, 36);
    let standalone =
        ToolbarLayout::compute_standalone_with_top_pad(16.0, 52.0, ToolbarMode::Pin, &state, false);
    let mut text = TextEngine::new();
    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev_mode = theme::theme_mode();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let mut pix = Pixmap::new(sw, sh).unwrap();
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
        let has_lime = pix
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] > 200 && p[1] > 220 && p[0] > 170 && p[2] < 80);
        assert!(
            !has_lime,
            "font picker must never render legacy lime green in {mode:?}"
        );
    }
    theme::set_theme_mode(prev_mode);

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
fn live_mode_hides_palette_dims_annotate_and_keeps_capture_deck_interactive() {
    let mut state = sample_state(Some(AnnotationTool::Rect), true);
    state.live_mode = true;
    assert!(!state.show_palette(ToolbarMode::Overlay));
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
    assert!(layout.palette_rect.is_none());
    assert!(layout.attr_rect.is_none());
    assert!(layout.picker_rect.is_none());
    assert!(layout.font_picker_rect.is_none());
    let deck = layout.deck_rect.expect("CaptureDeck visible in live mode");
    assert_eq!(layout.primary_rect(), deck);
    assert!((deck.2 - CAPTURE_DECK_W).abs() < 0.01);
    assert!((deck.3 - CAPTURE_DECK_PHOTO_H).abs() < 0.01);

    // ToggleAnnotate is non-interactive in live mode (falls through to DeckPanel).
    let ann_r = layout
        .item_rect(ToolbarHit::Action(ToolbarAction::ToggleAnnotate))
        .unwrap();
    assert_eq!(
        layout.hit_test(
            (ann_r.0 + ann_r.2 * 0.5) as f64,
            (ann_r.1 + ann_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::DeckPanel)
    );

    // DeckDragHandle, DeckMode tabs, LiveToggle, Pin, Save, Copy, Cancel remain interactive.
    for hit in [
        ToolbarHit::DeckDragHandle,
        ToolbarHit::DeckMode(DeckMode::Photo),
        ToolbarHit::DeckMode(DeckMode::Record),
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

    // Standalone and Pin modes omit CaptureDeck while keeping AnnotationPalette DragHandle.
    let standalone_layout = ToolbarLayout::compute_for_overlay(
        RectI::new(200, 150, 600, 400),
        1920,
        1080,
        ToolbarMode::Standalone,
        &sample_state(Some(AnnotationTool::Arrow), false),
    );
    assert!(standalone_layout.deck_rect.is_none());
    assert!(standalone_layout.palette_rect.is_some());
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

    // Render Live Mode CaptureDeck and confirm LiveToggle pill renders restrained accent fill.
    let _theme_guard = theme::TEST_THEME_LOCK.read().unwrap();
    let expected = theme::palette().accent;
    let (dx, dy, dw, dh) = layout.primary_rect();
    let mut pix = Pixmap::new((dx + dw + 32.0) as u32, (dy + dh + 32.0) as u32).unwrap();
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
fn capture_deck_constant_width_zero_shift_inline_record_controls_and_themes() {
    let sel = RectI::new(300, 180, 640, 360);

    // 1. Photo mode (annotate_open = false): exact 324 x 84, no AnnotationPalette.
    let mut photo_state = sample_state(None, false);
    photo_state.annotate_open = false;
    photo_state.deck_mode = DeckMode::Photo;

    let photo_layout =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &photo_state);
    let photo_deck = photo_layout.deck_rect.expect("Photo CaptureDeck rect");
    assert!((photo_deck.2 - CAPTURE_DECK_W).abs() < 0.01);
    assert!((photo_deck.3 - CAPTURE_DECK_PHOTO_H).abs() < 0.01);
    assert!(photo_layout.palette_rect.is_none());

    // 2. Record mode: exact 324 x 224 at IDENTICAL X coordinate (zero horizontal shift!).
    let mut rec_state = sample_state(Some(AnnotationTool::Text), true);
    rec_state.font_picker_open = true;
    rec_state.deck_mode = DeckMode::Record;
    rec_state.record.open = true;
    assert!(rec_state.show_record_controls());
    assert!(!rec_state.show_palette(ToolbarMode::Overlay));
    assert!(!rec_state.show_color_picker());
    assert!(!rec_state.show_font_picker());

    let rec_layout =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &rec_state);
    let rec_deck = rec_layout.deck_rect.expect("Record CaptureDeck rect");
    assert!((rec_deck.2 - CAPTURE_DECK_W).abs() < 0.01);
    assert!((rec_deck.3 - CAPTURE_DECK_RECORD_H).abs() < 0.01);
    assert!(
        (rec_deck.0 - photo_deck.0).abs() < 0.01,
        "switching Photo <-> Record must have zero horizontal shift: photo_x={} record_x={}",
        photo_deck.0,
        rec_deck.0
    );
    assert!(rec_layout.palette_rect.is_none());
    assert!(rec_layout.picker_rect.is_none());
    assert!(rec_layout.font_picker_rect.is_none());

    // LiveToggle is disabled in Record mode (falls through to DeckPanel).
    let live_r = rec_layout
        .item_rect(ToolbarHit::Action(ToolbarAction::LiveToggle))
        .unwrap();
    assert_eq!(
        rec_layout.hit_test(
            (live_r.0 + live_r.2 * 0.5) as f64,
            (live_r.1 + live_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::DeckPanel)
    );

    // MP4 supports audio: all format, fps, audio, cursor, and coral CTA controls hit-test cleanly.
    for hit in [
        ToolbarHit::DeckDragHandle,
        ToolbarHit::DeckMode(DeckMode::Photo),
        ToolbarHit::DeckMode(DeckMode::Record),
        ToolbarHit::Action(ToolbarAction::Cancel),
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
        let r = rec_layout.item_rect(hit).unwrap();
        assert_eq!(
            rec_layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(hit)
        );
    }

    // Format -> FPS auto-adjustment & GIF audio disabling.
    rec_state.record.system_audio = true;
    rec_state.record.mic_audio = true;
    rec_state.record.select_format(RecordFormat::Gif);
    assert_eq!(rec_state.record.fps, 15);
    assert_eq!(
        rec_state.record.to_options(None, None).audio,
        AudioMode::None
    );

    let gif_layout =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &rec_state);
    for hit in [ToolbarHit::RecordSystemAudio, ToolbarHit::RecordMicAudio] {
        let r = gif_layout.item_rect(hit).unwrap();
        assert_eq!(
            gif_layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(ToolbarHit::DeckPanel),
            "{hit:?} must be disabled in GIF mode"
        );
    }
    let cur_r = gif_layout.item_rect(ToolbarHit::RecordCursor).unwrap();
    assert_eq!(
        gif_layout.hit_test(
            (cur_r.0 + cur_r.2 * 0.5) as f64,
            (cur_r.1 + cur_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::RecordCursor)
    );

    // Concise tooltips have zero parentheses.
    let km = Keymap::default_map();
    for hit in [
        ToolbarHit::DeckDragHandle,
        ToolbarHit::DeckMode(DeckMode::Photo),
        ToolbarHit::DeckMode(DeckMode::Record),
        ToolbarHit::Action(ToolbarAction::ToggleAnnotate),
        ToolbarHit::RecordSystemAudio,
        ToolbarHit::RecordMicAudio,
        ToolbarHit::RecordCursor,
        ToolbarHit::RecordStart,
    ] {
        let (label, _) = tooltip_for_hit(hit, ToolbarMode::Overlay, false, &km).unwrap();
        assert!(!label.is_empty());
        assert!(!label.contains('(') && !label.contains(')') && !label.contains('（'));
    }

    // Render CaptureDeck in both Dark and Light themes and verify coral CTA renders record_coral.
    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev_mode = theme::theme_mode();
    let mut text = TextEngine::new();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let pal = theme::palette();

        let mut photo_pix = Pixmap::new(1920, 1080).unwrap();
        photo_layout.draw(&mut photo_pix, &photo_state, None, &mut text, 1.0);
        let copy_r = photo_layout
            .item_rect(ToolbarHit::Action(ToolbarAction::Copy))
            .unwrap();
        let copy_px = photo_pix
            .pixel(
                (copy_r.0 + 4.0).round() as u32,
                (copy_r.1 + copy_r.3 * 0.5).round() as u32,
            )
            .unwrap();
        assert_eq!(
            [
                copy_px.red(),
                copy_px.green(),
                copy_px.blue(),
                copy_px.alpha()
            ],
            pal.accent,
            "Copy CTA must use palette accent in {mode:?}"
        );

        let mut rec_pix = Pixmap::new(1920, 1080).unwrap();
        rec_layout.draw(
            &mut rec_pix,
            &rec_state,
            Some(ToolbarHit::RecordStart),
            &mut text,
            1.0,
        );
        let start_r = rec_layout.item_rect(ToolbarHit::RecordStart).unwrap();
        let start_px = rec_pix
            .pixel(
                (start_r.0 + 12.0).round() as u32,
                (start_r.1 + start_r.3 * 0.5).round() as u32,
            )
            .unwrap();
        assert_eq!(
            [
                start_px.red(),
                start_px.green(),
                start_px.blue(),
                start_px.alpha()
            ],
            pal.record_coral_hover,
            "Hovered RecordStart CTA must render record_coral_hover in {mode:?}"
        );
    }
    theme::set_theme_mode(prev_mode);
}

#[test]
fn overlay_deck_and_unified_palette_never_overlap_across_selection_positions() {
    let state = sample_state(Some(AnnotationTool::Rect), false);
    let rects_overlap = |a: (f32, f32, f32, f32), b: (f32, f32, f32, f32)| {
        a.0 < b.0 + b.2 && a.0 + a.2 > b.0 && a.1 < b.1 + b.3 && a.1 + a.3 > b.1
    };

    for sel in [
        RectI::new(300, 220, 600, 360), // centered
        RectI::new(300, 0, 600, 360),   // touching top edge
        RectI::new(300, 720, 600, 360), // touching bottom edge
        RectI::new(0, 0, 1920, 1080),   // fullscreen selection
    ] {
        let layout =
            ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &state);
        let deck = layout.deck_rect.expect("CaptureDeck present");
        let palette = layout.palette_rect.expect("AnnotationPalette present");
        assert!(
            !rects_overlap(deck, palette),
            "CaptureDeck {deck:?} and AnnotationPalette {palette:?} must not overlap for selection {sel:?}"
        );
        // Both stay strictly inside monitor bounds.
        assert!(
            deck.0 >= 9.9
                && deck.1 >= 9.9
                && deck.0 + deck.2 <= 1910.1
                && deck.1 + deck.3 <= 1070.1
        );
        assert!(
            palette.0 >= 9.9
                && palette.1 >= 9.9
                && palette.0 + palette.2 <= 1910.1
                && palette.1 + palette.3 <= 1070.1
        );
    }
}
