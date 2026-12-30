use std::time::{Duration, Instant};

use tiny_skia::{Color, Pixmap};

use crate::{
    annotate::{AnnotationKind, AnnotationStyle, AnnotationTool, COLOR_RED},
    geometry::{RectI, physical_size},
    record::RecordFormat,
    text::TextEngine,
    theme::{self, MENU_ANIM_DURATION, ThemeMode},
    wayland::{
        editor::CanvasEditor,
        overlay::ToolbarDragController,
        toolbar::{
            CAPTURE_DECK_H, CAPTURE_DECK_W, DeckMode, ToolbarAction, ToolbarAnimState, ToolbarHit,
            ToolbarLayout, ToolbarMode,
        },
    },
};

use super::{
    BORDER_THICKNESS, HUD_H, HUD_W, RecordHudChromeState, RecordHudHit, RecordHudLayout,
    compute_outer_border_strips, draw_clipped_annotations, format_hud_timer, format_status_badge,
    is_record_tool_supported,
    layout::{BORDER_OUTSET_GAP, CAPSULE_EDGE_MARGIN, CAPSULE_RECT_GAP},
    tooltip_for_hud_hit,
};

fn rects_overlap(a: (f32, f32, f32, f32), b: RectI) -> bool {
    let ax0 = a.0;
    let ay0 = a.1;
    let ax1 = a.0 + a.2;
    let ay1 = a.1 + a.3;

    let bx0 = b.x as f32;
    let by0 = b.y as f32;
    let bx1 = b.right() as f32;
    let by1 = b.bottom() as f32;

    ax0 < bx1 && ax1 > bx0 && ay0 < by1 && ay1 > by0
}

#[test]
fn outer_border_stays_strictly_outside_rect_and_zero_pixels_enter_interior() {
    let rect = RectI::new(100, 80, 200, 120);
    let bw = 500u32;
    let bh = 360u32;

    let strips = compute_outer_border_strips(rect, bw, bh, BORDER_THICKNESS);
    assert!(strips.iter().all(Option::is_some));
    for strip in strips.into_iter().flatten() {
        assert!(
            !rects_overlap(strip, rect),
            "border strip {strip:?} must never overlap recording rect {rect:?}"
        );
        assert!(strip.0 >= 0.0 && strip.1 >= 0.0);
        assert!(strip.0 + strip.2 <= bw as f32 + 1e-4);
        assert!(strip.1 + strip.3 <= bh as f32 + 1e-4);
    }

    // Render at 1.0x, 1.3x (fractional HiDPI), and 1.5x scale and verify EVERY pixel inside
    // `rect` AND inside the 1px transparent safety moat outside `rect` is 100% transparent!
    for scale in [1.0_f32, 1.3_f32, 1.5_f32] {
        let (pw, ph) = physical_size(bw, bh, f64::from(scale));
        let mut pix = Pixmap::new(pw, ph).unwrap();
        let mut text = TextEngine::new();
        let layout = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), false);
        layout.draw(
            &mut pix,
            RecordHudChromeState {
                format: RecordFormat::Mp4,
                fps: 30,
                elapsed: Duration::from_secs(75),
                paused: false,
                pulse_phase: 2,
                annotating: false,
                has_annotations: false,
                snapshot_flash: false,
                hovered: None,
                dragging: false,
            },
            bw as f32,
            bh as f32,
            &mut text,
            scale,
        );

        let ix0 = (rect.x as f32 * scale).ceil() as u32;
        let iy0 = (rect.y as f32 * scale).ceil() as u32;
        let ix1 = (rect.right() as f32 * scale).floor() as u32;
        let iy1 = (rect.bottom() as f32 * scale).floor() as u32;
        for y in iy0..iy1 {
            for x in ix0..ix1 {
                let px = pix.pixel(x, y).unwrap();
                assert_eq!(
                    px.alpha(),
                    0,
                    "interior pixel ({x}, {y}) at scale {scale} must have alpha == 0, got {px:?}"
                );
            }
        }

        // Transparent safety moat 1 logical px above top edge must remain alpha == 0.
        let bx = ((rect.x as f32 + 20.0) * scale).round() as u32;
        let moat_y = ((rect.y as f32 - 1.0) * scale).round() as u32;
        assert_eq!(
            pix.pixel(bx, moat_y).unwrap().alpha(),
            0,
            "transparent outset moat at scale {scale} must have alpha == 0"
        );

        // Border pixel 1 logical px beyond BORDER_OUTSET_GAP above top edge must be opaque coral red!
        let by = ((rect.y as f32 - BORDER_OUTSET_GAP - 1.0) * scale).round() as u32;
        let bpx = pix.pixel(bx, by).unwrap();
        assert_eq!(bpx.alpha(), 255);
        assert!(
            bpx.red() > 220 && bpx.green() < 80 && bpx.blue() < 110,
            "expected coral red border pixel, got {bpx:?}"
        );
    }

    // Fullscreen recording clips all 4 outer strips cleanly to None.
    let full = RectI::new(0, 0, 1920, 1080);
    let full_strips = compute_outer_border_strips(full, 1920, 1080, BORDER_THICKNESS);
    assert!(full_strips.iter().all(Option::is_none));
}

#[test]
fn capsule_placement_avoids_rect_when_space_permits_and_falls_back_on_fullscreen() {
    // 1. Centered region -> placed strictly below `rect`.
    let mid = RectI::new(300, 200, 600, 400);
    let layout_mid = RecordHudLayout::compute(mid, 1920, 1080, (0.0, 0.0), false);
    assert!(!rects_overlap(layout_mid.capsule_rect, mid));
    assert!(layout_mid.capsule_rect.1 >= mid.bottom() as f32 + CAPSULE_RECT_GAP - 0.1);

    // 2. Region touching bottom -> flips strictly above `rect`.
    let near_bottom = RectI::new(300, 650, 600, 420);
    let layout_above = RecordHudLayout::compute(near_bottom, 1920, 1080, (0.0, 0.0), false);
    assert!(!rects_overlap(layout_above.capsule_rect, near_bottom));
    assert!(
        layout_above.capsule_rect.1 + layout_above.capsule_rect.3
            <= near_bottom.y as f32 - CAPSULE_RECT_GAP + 0.1
    );

    // 3. Tall region touching top and bottom on left half -> places to the right.
    let tall_left = RectI::new(0, 0, 900, 1080);
    let layout_right = RecordHudLayout::compute(tall_left, 1920, 1080, (0.0, 0.0), false);
    assert!(!rects_overlap(layout_right.capsule_rect, tall_left));
    assert!(layout_right.capsule_rect.0 >= tall_left.right() as f32 + CAPSULE_RECT_GAP - 0.1);

    // 4. Tall region on right half -> places to the left.
    let tall_right = RectI::new(1000, 0, 920, 1080);
    let layout_left = RecordHudLayout::compute(tall_right, 1920, 1080, (0.0, 0.0), false);
    assert!(!rects_overlap(layout_left.capsule_rect, tall_right));
    assert!(
        layout_left.capsule_rect.0 + layout_left.capsule_rect.2
            <= tall_right.x as f32 - CAPSULE_RECT_GAP + 0.1
    );

    // 5. Fullscreen recording -> falls back cleanly inside bottom-center within monitor bounds.
    let full = RectI::new(0, 0, 1920, 1080);
    let layout_full = RecordHudLayout::compute(full, 1920, 1080, (0.0, 0.0), false);
    let (cx, cy, cw, ch) = layout_full.capsule_rect;
    assert!(cx >= CAPSULE_EDGE_MARGIN && cx + cw <= 1920.0 - CAPSULE_EDGE_MARGIN);
    assert!(cy >= 900.0 && cy + ch <= 1080.0 - CAPSULE_EDGE_MARGIN);
}

#[test]
fn capsule_drag_clamping_double_click_reset_hit_test_and_tooltips() {
    let rect = RectI::new(400, 200, 500, 350);
    let bw = 1280u32;
    let bh = 720u32;

    // Huge offsets clamp strictly within monitor margins.
    let tl = RecordHudLayout::clamp_offset(rect, bw, bh, (-9000.0, -9000.0));
    let layout_tl = RecordHudLayout::compute(rect, bw, bh, tl, false);
    assert!((layout_tl.capsule_rect.0 - CAPSULE_EDGE_MARGIN).abs() < 0.01);
    assert!((layout_tl.capsule_rect.1 - CAPSULE_EDGE_MARGIN).abs() < 0.01);

    let br = RecordHudLayout::clamp_offset(rect, bw, bh, (9000.0, 9000.0));
    let layout_br = RecordHudLayout::compute(rect, bw, bh, br, false);
    assert!(
        (layout_br.capsule_rect.0 + layout_br.capsule_rect.2 - (bw as f32 - CAPSULE_EDGE_MARGIN))
            .abs()
            < 0.01
    );
    assert!(
        (layout_br.capsule_rect.1 + layout_br.capsule_rect.3 - (bh as f32 - CAPSULE_EDGE_MARGIN))
            .abs()
            < 0.01
    );

    // ToolbarDragController drag + double-click reset integration.
    let mut drag = ToolbarDragController::default();
    let t0 = Instant::now();
    assert!(!drag.on_grip_press_at((500.0, 600.0), t0));
    assert!(drag.on_motion((580.0, 540.0), |off| {
        RecordHudLayout::clamp_offset(rect, bw, bh, off)
    }));
    assert_eq!(drag.offset, (80.0, -60.0));
    assert!(drag.on_release());

    let t1 = t0 + Duration::from_millis(500);
    assert!(!drag.on_grip_press_at((580.0, 540.0), t1));
    assert!(drag.on_release());
    assert!(drag.on_grip_press_at((582.0, 541.0), t1 + Duration::from_millis(150)));
    assert_eq!(drag.offset, (0.0, 0.0));

    // Normal mode hit-tests all 6 controls; finalizing disables action buttons while keeping DragHandle.
    let normal = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), false);
    for hit in [
        RecordHudHit::DragHandle,
        RecordHudHit::AnnotateToggle,
        RecordHudHit::Snapshot,
        RecordHudHit::PauseToggle,
        RecordHudHit::Stop,
        RecordHudHit::Cancel,
    ] {
        let r = normal.item_rect(hit).unwrap();
        assert_eq!(
            normal.hit_test((r.0 + r.2 * 0.5) as f64, (r.1 + r.3 * 0.5) as f64),
            Some(hit)
        );
        for paused in [false, true] {
            for annotating in [false, true] {
                let tip = tooltip_for_hud_hit(hit, paused, annotating);
                assert!(!tip.is_empty());
                assert!(!tip.contains('(') && !tip.contains(')') && !tip.contains('（'));
            }
        }
    }
    assert_eq!(
        tooltip_for_hud_hit(RecordHudHit::AnnotateToggle, false, false),
        "实时批注"
    );
    assert_eq!(
        tooltip_for_hud_hit(RecordHudHit::AnnotateToggle, false, true),
        "退出批注"
    );
    assert_eq!(
        tooltip_for_hud_hit(RecordHudHit::Snapshot, false, false),
        "录制截图"
    );

    let finalizing = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), true);
    assert!(finalizing.item_rect(RecordHudHit::DragHandle).is_some());
    assert!(finalizing.item_rect(RecordHudHit::AnnotateToggle).is_none());
    assert!(finalizing.item_rect(RecordHudHit::Snapshot).is_none());
    assert!(finalizing.item_rect(RecordHudHit::PauseToggle).is_none());
    assert!(finalizing.item_rect(RecordHudHit::Stop).is_none());
    assert!(finalizing.item_rect(RecordHudHit::Cancel).is_none());
}

#[test]
fn clipped_annotations_never_bleed_outside_record_rect_and_toggle_selection_handles() {
    let rect = RectI::new(80, 60, 160, 100);
    let bw = 360u32;
    let bh = 260u32;

    let mut editor = CanvasEditor::new(false, Some(AnnotationTool::Rect));
    let mut style = AnnotationStyle::default().with_stroke_width(12.0);
    style.color = COLOR_RED;
    style.set_fill_rgb(COLOR_RED[0], COLOR_RED[1], COLOR_RED[2]);
    style.set_fill_alpha(255);
    // Intentionally extend far outside [0..rect.w, 0..rect.h] on all 4 sides!
    let idx = editor.doc.add(
        style,
        AnnotationKind::Rect {
            x: -40.0,
            y: -40.0,
            w: 240.0,
            h: 180.0,
        },
    );
    editor.selected_item = Some(idx);

    let mut text = TextEngine::new();
    let mut annot_cache: Option<Pixmap> = None;

    for scale in [1.0_f32, 1.5_f32] {
        let (pw, ph) = physical_size(bw, bh, f64::from(scale));
        let mut pix = Pixmap::new(pw, ph).unwrap();
        pix.fill(Color::TRANSPARENT);

        draw_clipped_annotations(
            &mut pix,
            &mut annot_cache,
            rect,
            &mut editor,
            false,
            &mut text,
            scale,
        );

        let ix0 = (rect.x as f32 * scale).ceil() as u32;
        let iy0 = (rect.y as f32 * scale).ceil() as u32;
        let ix1 = (rect.right() as f32 * scale).floor() as u32;
        let iy1 = (rect.bottom() as f32 * scale).floor() as u32;

        // Interior center must be painted opaque red.
        let center_px = pix.pixel((ix0 + ix1) / 2, (iy0 + iy1) / 2).unwrap();
        assert_eq!(center_px.alpha(), 255);
        assert!(center_px.red() > 220);

        // EVERY pixel strictly outside `rect` (including the 2px outer border band) must have alpha == 0!
        for y in 0..ph {
            for x in 0..pw {
                let inside = x >= ix0 && x < ix1 && y >= iy0 && y < iy1;
                if !inside {
                    let px = pix.pixel(x, y).unwrap();
                    assert_eq!(
                        px.alpha(),
                        0,
                        "annotation bled outside record_rect at ({x}, {y}) scale={scale}: {px:?}"
                    );
                }
            }
        }
    }

    // Compare pass-through (show_selection=false) vs annotation mode (show_selection=true) on a
    // smaller centered rect: selection mode must draw crisp white selection chrome around the rect.
    let mut small_editor = CanvasEditor::new(false, Some(AnnotationTool::Select));
    let mut st = AnnotationStyle::default().with_stroke_width(2.0);
    st.color = COLOR_RED;
    let small_idx = small_editor.doc.add(
        st,
        AnnotationKind::Rect {
            x: 40.0,
            y: 30.0,
            w: 60.0,
            h: 40.0,
        },
    );
    small_editor.selected_item = Some(small_idx);

    let mut pass_pix = Pixmap::new(bw, bh).unwrap();
    pass_pix.fill(Color::TRANSPARENT);
    draw_clipped_annotations(
        &mut pass_pix,
        &mut annot_cache,
        rect,
        &mut small_editor,
        false,
        &mut text,
        1.0,
    );

    let mut ann_pix = Pixmap::new(bw, bh).unwrap();
    ann_pix.fill(Color::TRANSPARENT);
    draw_clipped_annotations(
        &mut ann_pix,
        &mut annot_cache,
        rect,
        &mut small_editor,
        true,
        &mut text,
        1.0,
    );

    let count_selection_white = |p: &Pixmap| -> usize {
        p.data()
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[3] > 200 && px[0] > 230 && px[1] > 230 && px[2] > 230)
            .count()
    };
    assert_eq!(
        count_selection_white(&pass_pix),
        0,
        "pass-through render must hide selection handles"
    );
    assert!(
        count_selection_white(&ann_pix) > 20,
        "annotation render must show crisp white selection chrome when item is selected"
    );
}

#[test]
fn clear_all_supports_undo_and_record_tool_filter_blocks_pixel_sampling_tools() {
    assert!(!is_record_tool_supported(AnnotationTool::Mosaic));
    assert!(!is_record_tool_supported(AnnotationTool::Loupe));
    for tool in [
        AnnotationTool::Select,
        AnnotationTool::Rect,
        AnnotationTool::Ellipse,
        AnnotationTool::Line,
        AnnotationTool::Arrow,
        AnnotationTool::Freehand,
        AnnotationTool::Highlighter,
        AnnotationTool::StepBadge,
        AnnotationTool::Text,
    ] {
        assert!(is_record_tool_supported(tool));
    }

    let mut editor = CanvasEditor::new(false, Some(AnnotationTool::Arrow));
    editor.doc.add(
        AnnotationStyle::default(),
        AnnotationKind::Arrow {
            x0: 10.0,
            y0: 10.0,
            x1: 80.0,
            y1: 50.0,
        },
    );
    editor.doc.add(
        AnnotationStyle::default(),
        AnnotationKind::StepBadge {
            cx: 40.0,
            cy: 40.0,
            number: 1,
        },
    );
    assert_eq!(editor.doc.len(), 2);

    assert!(editor.clear_all());
    assert!(editor.doc.is_empty());
    assert!(!editor.clear_all(), "clearing an empty doc returns false");

    // Undo restores all cleared annotations in a single step!
    assert!(editor.undo());
    assert_eq!(editor.doc.len(), 2);

    // Redo clears them again.
    assert!(editor.redo());
    assert!(editor.doc.is_empty());
}

#[test]
fn compact_hud_dimensions_dark_light_themes_and_snapshot_flash() {
    let (cw, ch) = RecordHudLayout::capsule_size();
    assert!((cw - HUD_W).abs() < 0.01 && (cw - 358.0).abs() < 0.01);
    assert!((ch - HUD_H).abs() < 0.01 && (ch - 38.0).abs() < 0.01);
    assert!((cw - CAPTURE_DECK_W).abs() < 0.01);
    assert!((ch - CAPTURE_DECK_H).abs() < 0.01);

    let rect = RectI::new(100, 80, 260, 140);
    let bw = 600u32;
    let bh = 360u32;
    let layout = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), false);
    let snap_r = layout.item_rect(RecordHudHit::Snapshot).unwrap();
    let ann_r = layout.item_rect(RecordHudHit::AnnotateToggle).unwrap();
    let stop_r = layout.item_rect(RecordHudHit::Stop).unwrap();
    assert!(
        snap_r.0 < ann_r.0,
        "Snapshot button should precede AnnotateToggle"
    );

    let _theme_guard = theme::TEST_THEME_LOCK.write().unwrap();
    let prev = theme::theme_mode();
    let mut text = TextEngine::new();

    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        theme::set_theme_mode(mode);
        let pal = theme::palette();

        // Active recording + annotating + hovered Stop -> coral border, accent Annotate, coral_hover Stop.
        let mut pix = Pixmap::new(bw, bh).unwrap();
        layout.draw(
            &mut pix,
            RecordHudChromeState {
                format: RecordFormat::Mp4,
                fps: 30,
                elapsed: Duration::from_secs(42),
                paused: false,
                pulse_phase: 2,
                annotating: true,
                has_annotations: false,
                snapshot_flash: false,
                hovered: Some(RecordHudHit::Stop),
                dragging: false,
            },
            bw as f32,
            bh as f32,
            &mut text,
            1.0,
        );
        let border_y = (80.0 - BORDER_OUTSET_GAP - 1.0) as u32;
        let bpx = pix.pixel(120, border_y).unwrap();
        assert_eq!(
            [bpx.red(), bpx.green(), bpx.blue(), bpx.alpha()],
            pal.record_coral,
            "recording border must use record_coral in {mode:?}"
        );
        let apx = pix
            .pixel((ann_r.0 + 3.0) as u32, (ann_r.1 + ann_r.3 * 0.5) as u32)
            .unwrap();
        assert_eq!(
            [apx.red(), apx.green(), apx.blue(), apx.alpha()],
            pal.accent,
            "active AnnotateToggle must use palette accent in {mode:?}"
        );
        let spx = pix
            .pixel((stop_r.0 + 4.0) as u32, (stop_r.1 + stop_r.3 * 0.5) as u32)
            .unwrap();
        assert_eq!(
            [spx.red(), spx.green(), spx.blue(), spx.alpha()],
            pal.record_coral_hover,
            "hovered Stop button must use record_coral_hover in {mode:?}"
        );

        // Paused state -> amber border and amber status dot.
        layout.draw(
            &mut pix,
            RecordHudChromeState {
                format: RecordFormat::Gif,
                fps: 15,
                elapsed: Duration::from_secs(3735),
                paused: true,
                pulse_phase: 0,
                annotating: false,
                has_annotations: false,
                snapshot_flash: false,
                hovered: None,
                dragging: false,
            },
            bw as f32,
            bh as f32,
            &mut text,
            1.0,
        );
        let paused_border = pix.pixel(120, border_y).unwrap();
        assert_eq!(
            [
                paused_border.red(),
                paused_border.green(),
                paused_border.blue(),
                paused_border.alpha()
            ],
            pal.record_amber,
            "paused border must use record_amber in {mode:?}"
        );
        let dot_px = pix
            .pixel(
                layout.dot_center.0.round() as u32,
                layout.dot_center.1.round() as u32,
            )
            .unwrap();
        assert_eq!(
            [dot_px.red(), dot_px.green(), dot_px.blue(), dot_px.alpha()],
            pal.record_amber,
            "paused status dot must use record_amber in {mode:?}"
        );

        // Snapshot flash -> restrained white border pulse + accent snapshot button (zero lime green).
        layout.draw(
            &mut pix,
            RecordHudChromeState {
                format: RecordFormat::Mp4,
                fps: 30,
                elapsed: Duration::from_secs(42),
                paused: false,
                pulse_phase: 2,
                annotating: false,
                has_annotations: false,
                snapshot_flash: true,
                hovered: None,
                dragging: false,
            },
            bw as f32,
            bh as f32,
            &mut text,
            1.0,
        );
        let flash_border = pix.pixel(120, border_y).unwrap();
        assert_eq!(
            [
                flash_border.red(),
                flash_border.green(),
                flash_border.blue(),
                flash_border.alpha()
            ],
            pal.selection_stroke,
            "snapshot flash border must use crisp selection_stroke in {mode:?}"
        );
        let flash_btn = pix
            .pixel((snap_r.0 + 3.0) as u32, (snap_r.1 + snap_r.3 * 0.5) as u32)
            .unwrap();
        assert_eq!(
            [
                flash_btn.red(),
                flash_btn.green(),
                flash_btn.blue(),
                flash_btn.alpha()
            ],
            pal.accent,
            "snapshot flash button must use palette accent in {mode:?}"
        );
        let has_lime = pix
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .any(|p| p[3] > 200 && p[1] > 220 && p[0] > 170 && p[2] < 80);
        assert!(
            !has_lime,
            "Recording HUD must never render legacy lime green in {mode:?}"
        );
    }

    theme::set_theme_mode(prev);
}

#[test]
fn hud_geometry_matches_capture_deck_pixel_for_pixel_with_zero_transition_jump() {
    let rect = RectI::new(400, 260, 520, 320);
    let bw = 1920u32;
    let bh = 1080u32;

    let mut editor = CanvasEditor::new(true, None);
    let mut tb_state = editor.toolbar_state();
    tb_state.deck_mode = DeckMode::Record;
    tb_state.annotate_open = false;

    let deck_layout =
        ToolbarLayout::compute_for_overlay(rect, bw, bh, ToolbarMode::Overlay, &tb_state);
    let deck_rect = deck_layout.deck_rect.expect("CaptureDeck rect");
    let hud_layout = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), false);
    let (cx, cy, cw, ch) = hud_layout.capsule_rect;

    // Exact 0px position & size match between Record Ready CaptureDeck and active RecordHud.
    assert!((cx - deck_rect.0).abs() < 0.01);
    assert!((cy - deck_rect.1).abs() < 0.01);
    assert!((cw - 358.0).abs() < 0.01);
    assert!((ch - 38.0).abs() < 0.01);

    // Exact slot coordinates matching CaptureDeck Record Ready skeleton.
    let grip = hud_layout.item_rect(RecordHudHit::DragHandle).unwrap();
    let snap = hud_layout.item_rect(RecordHudHit::Snapshot).unwrap();
    let ann = hud_layout.item_rect(RecordHudHit::AnnotateToggle).unwrap();
    let pause = hud_layout.item_rect(RecordHudHit::PauseToggle).unwrap();
    let stop = hud_layout.item_rect(RecordHudHit::Stop).unwrap();
    let cancel = hud_layout.item_rect(RecordHudHit::Cancel).unwrap();

    assert_eq!((grip.0 - cx, grip.2), (6.0, 12.0));
    assert_eq!((snap.0 - cx, snap.2, snap.3), (33.0, 26.0, 26.0));
    assert_eq!((ann.0 - cx, ann.2, ann.3), (80.0, 26.0, 26.0));
    assert_eq!((pause.0 - cx, pause.2, pause.3), (127.0, 26.0, 26.0));
    assert!((hud_layout.seps[0] - (cx + 171.0)).abs() < 0.01);
    assert_eq!(
        (hud_layout.status_rect.0 - cx, hud_layout.status_rect.2),
        (177.0, 74.0)
    );
    assert!((hud_layout.seps[1] - (cx + 256.0)).abs() < 0.01);
    assert_eq!((stop.0 - cx, stop.2, stop.3), (262.0, 67.0, 26.0));
    assert_eq!((cancel.0 - cx, cancel.2, cancel.3), (332.0, 20.0, 26.0));

    // Verify Stop CTA matches CaptureDeck's RecordStart CTA slot pixel-for-pixel.
    let deck_start = deck_layout.item_rect(ToolbarHit::RecordStart).unwrap();
    let deck_cancel = deck_layout
        .item_rect(ToolbarHit::Action(ToolbarAction::Cancel))
        .unwrap();
    assert_eq!(stop, deck_start);
    assert_eq!(cancel, deck_cancel);
    let _ = &mut editor;
}

#[test]
fn embedded_timer_and_status_badge_formatting() {
    assert_eq!(format_hud_timer(0), "00:00");
    assert_eq!(format_hud_timer(42), "00:42");
    assert_eq!(format_hud_timer(3599), "59:59");
    assert_eq!(format_hud_timer(3735), "1:02:15");
    assert_eq!(format_hud_timer(36000), "10:00:00");

    assert_eq!(
        format_status_badge(RecordFormat::Mp4, 30, false, false),
        "MP4·30"
    );
    assert_eq!(
        format_status_badge(RecordFormat::Gif, 15, false, false),
        "GIF·15"
    );
    assert_eq!(
        format_status_badge(RecordFormat::Mp4, 60, true, false),
        "已暂停"
    );
    assert_eq!(
        format_status_badge(RecordFormat::Webm, 30, false, true),
        "保存中"
    );
}

#[test]
fn record_hud_palette_anchors_opposite_side_and_animates_cleanly() {
    let editor = CanvasEditor::new(false, Some(AnnotationTool::Arrow));
    let tb_state = editor.toolbar_state();

    // 1. Mid-screen record_rect -> HUD sits below rect, palette sits strictly ABOVE rect.
    let mid = RectI::new(400, 300, 500, 320);
    let hud_mid = RecordHudLayout::compute(mid, 1920, 1080, (0.0, 0.0), false);
    let pal_mid = ToolbarLayout::compute_for_record_hud_with_rect(
        mid,
        hud_mid.capsule_rect,
        1920,
        1080,
        &tb_state,
        (0.0, 0.0),
    );
    let pr = pal_mid.palette_rect.expect("Record palette rect");
    assert!(
        hud_mid.capsule_rect.1 >= mid.bottom() as f32 + CAPSULE_RECT_GAP - 0.1,
        "HUD sits below record_rect"
    );
    assert!(
        pr.1 + pr.3 <= mid.y as f32 - 10.0 + 0.1,
        "Spectacle opposite-side palette must anchor strictly above record_rect: {pr:?} vs {mid:?}"
    );

    // 2. Record rect touching top edge -> no room above, falls cleanly below HUD with 8px gap.
    let near_top = RectI::new(400, 8, 500, 320);
    let hud_top = RecordHudLayout::compute(near_top, 1920, 1080, (0.0, 0.0), false);
    let pal_top = ToolbarLayout::compute_for_record_hud_with_rect(
        near_top,
        hud_top.capsule_rect,
        1920,
        1080,
        &tb_state,
        (0.0, 0.0),
    );
    let pr_top = pal_top.palette_rect.expect("Fallback palette rect");
    let expected_below_hud = hud_top.capsule_rect.1 + hud_top.capsule_rect.3 + 8.0;
    assert!(
        (pr_top.1 - expected_below_hud).abs() < 0.01,
        "expected 8px gap below HUD ({expected_below_hud}), got {}",
        pr_top.1
    );

    // 3. ToolbarAnimState drives 140ms open/close animation and settles to 0% idle CPU.
    let t0 = Instant::now();
    let mut anim = ToolbarAnimState::new(false, t0);
    assert!(!anim.has_active_animations(t0));

    let mut pix = Pixmap::new(1920, 1080).unwrap();
    let mut text = TextEngine::new();
    let _ = anim.draw_record_hud_layers(
        &mut pix,
        Some(&pal_mid),
        &tb_state,
        mid,
        true,
        None,
        &mut text,
        1.0,
        t0,
    );
    assert!(anim.has_active_animations(t0));
    assert!(anim.has_active_animations(t0 + Duration::from_millis(70)));
    assert!(!anim.has_active_animations(t0 + MENU_ANIM_DURATION));

    // Close triggers smooth fade-out from cached layout and settles at +140ms.
    let t_close = t0 + Duration::from_millis(200);
    let _ = anim.draw_record_hud_layers(
        &mut pix, None, &tb_state, mid, false, None, &mut text, 1.0, t_close,
    );
    assert!(anim.has_active_animations(t_close));
    assert!(
        anim.palette_anim
            .is_visible(t_close + Duration::from_millis(50))
    );
    assert!(!anim.has_active_animations(t_close + MENU_ANIM_DURATION));
}
