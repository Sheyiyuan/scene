use std::time::{Duration, Instant};

use tiny_skia::Pixmap;

use crate::{
    action::Keymap,
    annotate::AnnotationTool,
    geometry::RectI,
    ime::ComposedView,
    record::{AudioMode, RecordFormat},
    text::TextEngine,
    theme::{self, MENU_ANIM_DURATION, ThemeMode},
};

use super::{
    super::{
        CAPTURE_DECK_H, CAPTURE_DECK_W, DELAY_POPOVER_H, DELAY_POPOVER_W, DELAY_PRESETS, DeckMode,
        FONT_VISIBLE_ROWS, FULL_PALETTE_H, FontPickerEntry, RECORD_POPOVER_H, RECORD_POPOVER_W,
        SliderKind, TOOLS_ROW_H, ToolbarAction, ToolbarAnimState, ToolbarHit, ToolbarLayout,
        ToolbarMode,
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
    assert!((deck.3 - CAPTURE_DECK_H).abs() < 0.01);

    // ToggleAnnotate and DeckTimerToggle are non-interactive in live mode.
    for disabled_hit in [
        ToolbarHit::Action(ToolbarAction::ToggleAnnotate),
        ToolbarHit::DeckTimerToggle,
    ] {
        let r = layout.item_rect(disabled_hit).unwrap();
        assert_eq!(
            layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(ToolbarHit::DeckPanel),
            "{disabled_hit:?} must be disabled in Live Mode"
        );
    }

    // DeckDragHandle, DeckMode tabs, DeckCursorToggle, LiveToggle, Pin, Save, Copy, Cancel remain interactive.
    for hit in [
        ToolbarHit::DeckDragHandle,
        ToolbarHit::DeckMode(DeckMode::Photo),
        ToolbarHit::DeckMode(DeckMode::Record),
        ToolbarHit::DeckMode(DeckMode::Scroll),
        ToolbarHit::DeckCursorToggle,
        ToolbarHit::Action(ToolbarAction::LiveToggle),
        ToolbarHit::Action(ToolbarAction::Ocr),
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
fn capture_deck_single_row_384x38_alignment_wheel_logic_and_themes() {
    let sel = RectI::new(300, 180, 640, 360);

    // 1. Photo mode (default-open slim AnnotationPalette when active_tool == None):
    //    CaptureDeck is exact 384 x 38 below selection, slim 38px palette above selection.
    let mut photo_state = sample_state(None, false);
    photo_state.annotate_open = true;
    photo_state.deck_mode = DeckMode::Photo;

    let photo_layout =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &photo_state);
    let photo_deck = photo_layout.deck_rect.expect("Photo CaptureDeck rect");
    assert!((photo_deck.2 - 384.0).abs() < 0.01);
    assert!((photo_deck.3 - 38.0).abs() < 0.01);
    assert!((photo_deck.2 - CAPTURE_DECK_W).abs() < 0.01);
    assert!((photo_deck.3 - CAPTURE_DECK_H).abs() < 0.01);
    let ocr_r = photo_layout
        .item_rect(ToolbarHit::Action(ToolbarAction::Ocr))
        .expect("Photo OCR button rect");
    assert_eq!(
        photo_layout.hit_test(
            (ocr_r.0 + ocr_r.2 * 0.5) as f64,
            (ocr_r.1 + ocr_r.3 * 0.5) as f64,
        ),
        Some(ToolbarHit::Action(ToolbarAction::Ocr))
    );
    let km_ocr = Keymap::default_map();
    let (ocr_tip, ocr_sc) = tooltip_for_hit(
        ToolbarHit::Action(ToolbarAction::Ocr),
        ToolbarMode::Overlay,
        false,
        &km_ocr,
    )
    .expect("OCR tooltip");
    assert_eq!(ocr_tip, "提取文字");
    assert!(!ocr_tip.contains('(') && !ocr_tip.contains('（'));
    assert_eq!(ocr_sc.as_deref(), Some("O"));
    let slim_pal = photo_layout
        .palette_rect
        .expect("default-open AnnotationPalette");
    assert!((slim_pal.3 - TOOLS_ROW_H).abs() < 0.01);
    assert!(photo_deck.1 >= sel.bottom() as f32);
    assert!(slim_pal.1 + slim_pal.3 <= sel.y as f32);

    // 2. Record Ready & Scroll Ready modes: IDENTICAL 384 x 38 rect at IDENTICAL (x, y) (zero shift!).
    let mut rec_state = sample_state(Some(AnnotationTool::Text), true);
    rec_state.font_picker_open = true;
    rec_state.deck_mode = DeckMode::Record;
    rec_state.record.open = false;
    assert!(rec_state.show_record_controls());
    assert!(!rec_state.show_palette(ToolbarMode::Overlay));
    assert!(!rec_state.show_color_picker());
    assert!(!rec_state.show_font_picker());

    let rec_layout =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &rec_state);
    let rec_deck = rec_layout.deck_rect.expect("Record CaptureDeck rect");
    assert_eq!(rec_deck, photo_deck);
    assert!(rec_layout.palette_rect.is_none());
    assert!(rec_layout.record_popover_rect.is_none());

    let mut scroll_state = sample_state(Some(AnnotationTool::Text), true);
    scroll_state.font_picker_open = true;
    scroll_state.deck_mode = DeckMode::Scroll;
    assert!(!scroll_state.show_palette(ToolbarMode::Overlay));
    assert!(!scroll_state.show_color_picker());
    assert!(!scroll_state.show_font_picker());

    let scroll_layout =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &scroll_state);
    let scroll_deck = scroll_layout.deck_rect.expect("Scroll CaptureDeck rect");
    assert_eq!(scroll_deck, photo_deck);
    assert!(scroll_layout.palette_rect.is_none());
    let scroll_start_r = scroll_layout.item_rect(ToolbarHit::ScrollStart).unwrap();
    let rec_start_r = rec_layout.item_rect(ToolbarHit::RecordStart).unwrap();
    assert_eq!(
        scroll_start_r, rec_start_r,
        "ScrollStart CTA must align pixel-for-pixel with RecordStart CTA"
    );
    assert_eq!(
        scroll_layout.hit_test(
            (scroll_start_r.0 + scroll_start_r.2 * 0.5) as f64,
            (scroll_start_r.1 + scroll_start_r.3 * 0.5) as f64,
        ),
        Some(ToolbarHit::ScrollStart)
    );

    // Exact x/y/w/h alignment of shared left cluster & right-edge Close button across all 3 modes!
    for shared_hit in [
        ToolbarHit::DeckDragHandle,
        ToolbarHit::DeckMode(DeckMode::Photo),
        ToolbarHit::DeckMode(DeckMode::Record),
        ToolbarHit::DeckMode(DeckMode::Scroll),
        ToolbarHit::DeckCursorToggle,
        ToolbarHit::DeckTimerToggle,
        ToolbarHit::Action(ToolbarAction::Cancel),
    ] {
        let pr = photo_layout.item_rect(shared_hit).unwrap();
        let rr = rec_layout.item_rect(shared_hit).unwrap();
        let sr = scroll_layout.item_rect(shared_hit).unwrap();
        assert_eq!(
            pr, rr,
            "shared control {shared_hit:?} must keep exact coordinates across Photo & Record"
        );
        assert_eq!(
            pr, sr,
            "shared control {shared_hit:?} must keep exact coordinates across Photo & Scroll"
        );
    }

    // Record Ready bar exposes split-wheel summary pill + coral Start CTA.
    for hit in [
        ToolbarHit::DeckDragHandle,
        ToolbarHit::DeckMode(DeckMode::Photo),
        ToolbarHit::DeckMode(DeckMode::Record),
        ToolbarHit::DeckCursorToggle,
        ToolbarHit::DeckTimerToggle,
        ToolbarHit::RecordSummaryFormat,
        ToolbarHit::RecordSummaryFps,
        ToolbarHit::RecordStart,
        ToolbarHit::Action(ToolbarAction::Cancel),
    ] {
        let r = rec_layout.item_rect(hit).unwrap();
        assert_eq!(
            rec_layout.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(hit)
        );
    }

    // 3. Format circular wrapping, FPS clamping, and Delay 0..=15 clamping.
    let mut rec = rec_state.record;
    rec.select_format(RecordFormat::Webm);
    assert!(rec.cycle_format(1));
    assert_eq!(rec.format, RecordFormat::Mp4);
    assert!(rec.cycle_format(-1));
    assert_eq!(rec.format, RecordFormat::Webm);
    assert!(rec.cycle_format(-1));
    assert_eq!(rec.format, RecordFormat::Webp);

    rec.fps = 15;
    assert!(!rec.step_fps(-1));
    assert_eq!(rec.fps, 15);
    assert!(rec.step_fps(1));
    assert_eq!(rec.fps, 24);
    assert!(rec.step_fps(1));
    assert_eq!(rec.fps, 30);
    assert!(rec.step_fps(1));
    assert_eq!(rec.fps, 60);
    assert!(!rec.step_fps(1));
    assert_eq!(rec.fps, 60);

    let mut delay = photo_state.delay.clone();
    assert!(!delay.step(-1));
    assert_eq!(delay.delay_secs, 0);
    delay.set_delay(15);
    assert!(!delay.step(1));
    assert_eq!(delay.delay_secs, 15);
    assert!(delay.step(-3));
    assert_eq!(delay.delay_secs, 12);

    // 4. Render animated dial for 0s, 3s, 15s + Copy/RecordStart CTAs in Dark & Light themes.
    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev_mode = theme::theme_mode();
    let mut text = TextEngine::new();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let pal = theme::palette();

        let mut dial_hashes = Vec::new();
        for secs in [0u8, 3, 15] {
            let mut st = photo_state.clone();
            st.delay.set_delay(secs);
            let lay =
                ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &st);
            let mut pix = Pixmap::new(1920, 1080).unwrap();
            lay.draw(&mut pix, &st, None, &mut text, 1.0);
            let tr = lay.item_rect(ToolbarHit::DeckTimerToggle).unwrap();
            let mut sum: u64 = 0;
            for py in (tr.1 as u32)..((tr.1 + tr.3) as u32) {
                for px in (tr.0 as u32)..((tr.0 + tr.2) as u32) {
                    let p = pix.pixel(px, py).unwrap();
                    sum = sum.wrapping_mul(31).wrapping_add(
                        u64::from(p.red()) + u64::from(p.green()) + u64::from(p.blue()),
                    );
                }
            }
            dial_hashes.push(sum);
        }
        assert_ne!(
            dial_hashes[0], dial_hashes[1],
            "0s and 3s dial must differ in {mode:?}"
        );
        assert_ne!(
            dial_hashes[1], dial_hashes[2],
            "3s and 15s dial must differ in {mode:?}"
        );

        let mut photo_pix = Pixmap::new(1920, 1080).unwrap();
        photo_layout.draw(&mut photo_pix, &photo_state, None, &mut text, 1.0);
        let copy_r = photo_layout
            .item_rect(ToolbarHit::Action(ToolbarAction::Copy))
            .unwrap();
        let copy_px = photo_pix
            .pixel(
                (copy_r.0 + 3.0).round() as u32,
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
        let mut counting_state = rec_state.clone();
        counting_state.record_countdown_remaining = Some(3);
        rec_layout.draw(
            &mut rec_pix,
            &counting_state,
            Some(ToolbarHit::RecordStart),
            &mut text,
            1.0,
        );
        let start_r = rec_layout.item_rect(ToolbarHit::RecordStart).unwrap();
        let start_px = rec_pix
            .pixel(
                (start_r.0 + 4.0).round() as u32,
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

        let mut scroll_pix = Pixmap::new(1920, 1080).unwrap();
        let mut scroll_counting = scroll_state.clone();
        scroll_counting.scroll_countdown_remaining = Some(2);
        scroll_layout.draw(&mut scroll_pix, &scroll_counting, None, &mut text, 1.0);
        let sc_px = scroll_pix
            .pixel(
                (scroll_start_r.0 + 4.0).round() as u32,
                (scroll_start_r.1 + scroll_start_r.3 * 0.5).round() as u32,
            )
            .unwrap();
        assert_eq!(
            [sc_px.red(), sc_px.green(), sc_px.blue(), sc_px.alpha()],
            pal.accent,
            "ScrollStart CTA must render palette accent in {mode:?}"
        );
    }
    theme::set_theme_mode(prev_mode);
}

#[test]
fn delay_and_record_popovers_layout_hit_testing_and_mutual_exclusivity() {
    let sel = RectI::new(300, 180, 640, 360);

    // 1. Delay Timer Popover (254 x 118): presets, stepper, custom input, disabled CTA at 0s.
    let mut delay_state = sample_state(Some(AnnotationTool::Rect), true);
    delay_state.delay.open = true;
    delay_state.delay.set_delay(0);
    // Mutual exclusivity: Delay popover suppresses Color picker and Record popover.
    assert!(delay_state.show_delay_popover(ToolbarMode::Overlay));
    assert!(!delay_state.show_color_picker());
    assert!(!delay_state.show_record_popover(ToolbarMode::Overlay));

    let lay0 =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &delay_state);
    let dp = lay0.delay_popover_rect.expect("Delay popover rect");
    assert!((dp.2 - DELAY_POPOVER_W).abs() < 0.01);
    assert!((dp.3 - DELAY_POPOVER_H).abs() < 0.01);
    assert!(lay0.picker_rect.is_none());
    assert!(lay0.record_popover_rect.is_none());

    for &secs in &DELAY_PRESETS {
        let r = lay0.item_rect(ToolbarHit::DelayPreset(secs)).unwrap();
        assert_eq!(
            lay0.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(ToolbarHit::DelayPreset(secs))
        );
    }
    let dec_r = lay0.item_rect(ToolbarHit::DelayStep(-1)).unwrap();
    assert_eq!(
        lay0.hit_test(
            (dec_r.0 + dec_r.2 * 0.5) as f64,
            (dec_r.1 + dec_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::DelayPopoverPanel),
        "decrement must be disabled at 0s"
    );
    let cta_r = lay0.item_rect(ToolbarHit::DelayRecapture).unwrap();
    assert_eq!(
        lay0.hit_test(
            (cta_r.0 + cta_r.2 * 0.5) as f64,
            (cta_r.1 + cta_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::DelayPopoverPanel),
        "DelayRecapture CTA must be disabled at 0s"
    );
    let input_r = lay0.item_rect(ToolbarHit::DelayCustomInput).unwrap();
    let inc_r = lay0.item_rect(ToolbarHit::DelayStep(1)).unwrap();
    assert_eq!(
        lay0.hit_test(
            (input_r.0 + input_r.2 * 0.5) as f64,
            (input_r.1 + input_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::DelayCustomInput)
    );
    // Compact right-aligned stepper cluster: generous 24x24 buttons, tight <= 4px gaps, compact total width.
    assert!(dec_r.2 >= 24.0 && dec_r.3 >= 24.0);
    assert!(inc_r.2 >= 24.0 && inc_r.3 >= 24.0);
    let left_gap = input_r.0 - (dec_r.0 + dec_r.2);
    let right_gap = inc_r.0 - (input_r.0 + input_r.2);
    let stepper_total_w = (inc_r.0 + inc_r.2) - dec_r.0;
    assert!(
        (0.0..=4.0).contains(&left_gap) && (0.0..=4.0).contains(&right_gap),
        "expected tight <= 4px stepper gaps, got left={left_gap}, right={right_gap}"
    );
    assert!(
        stepper_total_w <= 116.0,
        "expected compact unified stepper width <= 116px, got {stepper_total_w}"
    );
    // Wheel hit-testing still finds DelayStep(-1) at 0s so scrolling up works over the clamped minus button.
    assert_eq!(
        lay0.wheel_hit_test(
            (dec_r.0 + dec_r.2 * 0.5) as f64,
            (dec_r.1 + dec_r.3 * 0.5) as f64
        ),
        Some(ToolbarHit::DelayStep(-1))
    );

    // At 5s: decrement, increment, and DelayRecapture CTA are all active.
    delay_state.delay.set_delay(5);
    delay_state.delay.input_focused = true;
    let lay5 =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &delay_state);
    for hit in [
        ToolbarHit::DelayStep(-1),
        ToolbarHit::DelayStep(1),
        ToolbarHit::DelayRecapture,
    ] {
        let r = lay5.item_rect(hit).unwrap();
        assert_eq!(
            lay5.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(hit)
        );
    }

    // 2. Compact Record Settings Popover (254 x 114): 4 formats, 4 fps, 2 audio pills (no cursor).
    let mut rec_state = sample_state(None, false);
    rec_state.deck_mode = DeckMode::Record;
    rec_state.record.open = true;
    assert!(rec_state.show_record_popover(ToolbarMode::Overlay));
    let rec_lay =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &rec_state);
    let rp = rec_lay.record_popover_rect.expect("Record popover rect");
    assert!((rp.2 - RECORD_POPOVER_W).abs() < 0.01);
    assert!((rp.3 - RECORD_POPOVER_H).abs() < 0.01);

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
    ] {
        let r = rec_lay.item_rect(hit).unwrap();
        assert_eq!(
            rec_lay.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(hit)
        );
    }

    // GIF disables audio pills while keeping cursor toggle on the shared deck bar active.
    rec_state.record.system_audio = true;
    rec_state.record.mic_audio = true;
    rec_state.record.select_format(RecordFormat::Gif);
    assert_eq!(rec_state.record.fps, 15);
    assert_eq!(
        rec_state.record.to_options(None, None).audio,
        AudioMode::None
    );
    let gif_lay =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &rec_state);
    for hit in [ToolbarHit::RecordSystemAudio, ToolbarHit::RecordMicAudio] {
        let r = gif_lay.item_rect(hit).unwrap();
        assert_eq!(
            gif_lay.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(ToolbarHit::RecordPopoverPanel)
        );
    }

    // Render both popovers in Dark & Light themes cleanly without panic.
    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev_mode = theme::theme_mode();
    let mut text = TextEngine::new();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let mut pix1 = Pixmap::new(1920, 1080).unwrap();
        lay5.draw(
            &mut pix1,
            &delay_state,
            Some(ToolbarHit::DelayRecapture),
            &mut text,
            1.0,
        );
        assert!(pix1.data().iter().any(|&b| b != 0));
        let mut pix2 = Pixmap::new(1920, 1080).unwrap();
        rec_lay.draw(
            &mut pix2,
            &rec_state,
            Some(ToolbarHit::RecordSystemAudio),
            &mut text,
            1.0,
        );
        assert!(pix2.data().iter().any(|&b| b != 0));
    }
    theme::set_theme_mode(prev_mode);

    let km = Keymap::default_map();
    assert!(
        tooltip_for_hit(
            ToolbarHit::DeckCursorToggle,
            ToolbarMode::Overlay,
            false,
            &km
        )
        .is_some()
    );
    assert!(
        tooltip_for_hit(
            ToolbarHit::DeckTimerToggle,
            ToolbarMode::Overlay,
            false,
            &km
        )
        .is_some()
    );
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
        if sel == RectI::new(0, 0, 1920, 1080) || sel == RectI::new(300, 0, 600, 360) {
            assert!(
                palette.1 <= 20.0,
                "Fullscreen/top-edge overlay selection must anchor AnnotationPalette at top, got {palette:?} for {sel:?}"
            );
            assert!(
                deck.1 > palette.1 + palette.3 + 100.0,
                "CaptureDeck must remain separated at bottom, got deck={deck:?} palette={palette:?}"
            );
        }
    }
}

#[test]
fn in_menu_transitions_animate_smoothly_keep_tools_row_stationary_and_settle_to_zero_cpu() {
    let sel = RectI::new(300, 180, 640, 360);
    let t0 = Instant::now();
    let mut anim = ToolbarAnimState::new(true, t0);
    let mut pix = Pixmap::new(1920, 1080).unwrap();
    let mut text = TextEngine::new();

    // 1. Seed settled in Photo mode with no active drawing tool (38px slim palette).
    let mut state = sample_state(None, false);
    let lay_collapsed =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &state);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_collapsed,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t0,
    );
    assert!(!anim.has_active_animations(t0));
    assert!((anim.palette_animated_height(t0) - TOOLS_ROW_H).abs() < 0.01);

    // 2. Selecting Rect expands palette 38px -> 73px over 140ms while keeping top tools row Y 100% stationary!
    state.active_tool = Some(AnnotationTool::Rect);
    let lay_expanded =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &state);
    assert!(
        (lay_collapsed.main_rect.1 - lay_expanded.main_rect.1).abs() < 0.01,
        "tools row must not jump vertically on expand: {} vs {}",
        lay_collapsed.main_rect.1,
        lay_expanded.main_rect.1
    );
    let t1 = t0 + Duration::from_millis(20);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_expanded,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t1,
    );
    assert!(anim.has_active_animations(t1));
    let mid_h = anim.palette_animated_height(t1 + Duration::from_millis(70));
    assert!(
        mid_h > TOOLS_ROW_H + 10.0 && mid_h < FULL_PALETTE_H - 1.0,
        "expected interpolated height between 38 and 73, got {mid_h}"
    );
    let t1_done = t1 + MENU_ANIM_DURATION;
    assert!(!anim.has_active_animations(t1_done));
    assert!((anim.palette_animated_height(t1_done) - FULL_PALETTE_H).abs() < 0.05);

    // Collapsing back to None smoothly interpolates 73px -> 38px and settles cleanly.
    state.active_tool = None;
    let t2 = t1_done + Duration::from_millis(10);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_collapsed,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t2,
    );
    assert!(anim.has_active_animations(t2));
    let mid_collapse = anim.palette_animated_height(t2 + Duration::from_millis(70));
    assert!(mid_collapse > TOOLS_ROW_H + 1.0 && mid_collapse < FULL_PALETTE_H - 10.0);
    assert!(!anim.has_active_animations(t2 + MENU_ANIM_DURATION));
    assert!((anim.palette_animated_height(t2 + MENU_ANIM_DURATION) - TOOLS_ROW_H).abs() < 0.05);

    // 3. Switching CaptureDeck Photo -> Record -> Scroll -> Photo glides mode pill (0.0 <-> 1.0 <-> 2.0).
    state.deck_mode = DeckMode::Record;
    let lay_rec = ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &state);
    let t3 = t2 + Duration::from_millis(200);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_rec,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t3,
    );
    assert!(anim.has_active_animations(t3));
    let mid_mode = anim.deck_mode_anim.value(t3 + Duration::from_millis(70));
    assert!(mid_mode > 0.5 && mid_mode < 1.0);
    let t3_done = t3 + MENU_ANIM_DURATION;
    assert!(!anim.has_active_animations(t3_done));
    assert!((anim.deck_mode_anim.value(t3_done) - 1.0).abs() < 1e-4);

    // Record -> Scroll glides 1.0 -> 2.0.
    state.deck_mode = DeckMode::Scroll;
    let lay_scroll =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &state);
    let t3b = t3_done + Duration::from_millis(10);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_scroll,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t3b,
    );
    assert!(anim.has_active_animations(t3b));
    let mid_scroll = anim.deck_mode_anim.value(t3b + Duration::from_millis(70));
    assert!(mid_scroll > 1.5 && mid_scroll < 2.0);
    let t3b_done = t3b + MENU_ANIM_DURATION;
    assert!(!anim.has_active_animations(t3b_done));
    assert!((anim.deck_mode_anim.value(t3b_done) - 2.0).abs() < 1e-4);

    // Scroll -> Record glides back 2.0 -> 1.0 for subsequent Record popover checks.
    state.deck_mode = DeckMode::Record;
    let t3c = t3b_done + Duration::from_millis(10);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_rec,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t3c,
    );
    let t3_done = t3c + MENU_ANIM_DURATION;
    assert!(!anim.has_active_animations(t3_done));
    assert!((anim.deck_mode_anim.value(t3_done) - 1.0).abs() < 1e-4);

    // 4. Delay popover preset pill glides smoothly (0s -> 5s, index 0 -> 3) and fades for custom 7s.
    state.delay.open = true;
    state.delay.set_delay(0);
    let lay_delay0 =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &state);
    let t4 = t3_done + Duration::from_millis(10);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_delay0,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t4,
    );
    let t4_open = t4 + MENU_ANIM_DURATION;
    assert!(!anim.has_active_animations(t4_open));

    state.delay.set_delay(5);
    let lay_delay5 =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &state);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_delay5,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t4_open,
    );
    assert!(anim.has_active_animations(t4_open));
    let mid_delay_pos = anim
        .delay_preset_pos
        .value(t4_open + Duration::from_millis(70));
    assert!(mid_delay_pos > 1.5 && mid_delay_pos < 3.0);
    assert!(!anim.has_active_animations(t4_open + MENU_ANIM_DURATION));
    assert!((anim.delay_preset_pos.value(t4_open + MENU_ANIM_DURATION) - 3.0).abs() < 1e-4);

    // 5. Record settings popover Format & FPS pills slide smoothly when switching MP4/60 -> GIF/15.
    state.delay.open = false;
    state.record.open = true;
    state.record.select_format(RecordFormat::Mp4);
    let lay_rec_mp4 =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &state);
    let t5 = t4_open + Duration::from_millis(200);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_rec_mp4,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t5,
    );
    let t5_open = t5 + MENU_ANIM_DURATION;
    assert!(!anim.has_active_animations(t5_open));

    state.record.select_format(RecordFormat::Gif); // format idx 0 -> 1, fps 60 (idx 3) -> 15 (idx 0)
    let lay_rec_gif =
        ToolbarLayout::compute_for_overlay(sel, 1920, 1080, ToolbarMode::Overlay, &state);
    let _ = anim.draw_overlay_layers(
        &mut pix,
        &lay_rec_gif,
        &state,
        ToolbarMode::Overlay,
        sel,
        None,
        &mut text,
        1.0,
        t5_open,
    );
    assert!(anim.has_active_animations(t5_open));
    let mid_fmt = anim
        .record_format_pos
        .value(t5_open + Duration::from_millis(70));
    let mid_fps = anim
        .record_fps_pos
        .value(t5_open + Duration::from_millis(70));
    assert!(mid_fmt > 0.5 && mid_fmt < 1.0);
    assert!(mid_fps > 0.0 && mid_fps < 1.5);
    assert!(!anim.has_active_animations(t5_open + MENU_ANIM_DURATION));
    assert!((anim.record_format_pos.value(t5_open + MENU_ANIM_DURATION) - 1.0).abs() < 1e-4);
    assert!(
        anim.record_fps_pos
            .value(t5_open + MENU_ANIM_DURATION)
            .abs()
            < 1e-4
    );
}
