use std::time::{Duration, Instant};

use tiny_skia::Pixmap;

use crate::{
    geometry::{RectI, physical_size},
    record::RecordFormat,
    text::TextEngine,
    wayland::overlay::ToolbarDragController,
};

use super::{
    BORDER_THICKNESS, RecordHudHit, RecordHudLayout, compute_outer_border_strips,
    layout::{CAPSULE_EDGE_MARGIN, CAPSULE_RECT_GAP},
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

    // Render at both 1.0x and 1.5x scale and verify EVERY pixel inside `rect` is 100% transparent!
    for scale in [1.0_f32, 1.5_f32] {
        let (pw, ph) = physical_size(bw, bh, f64::from(scale));
        let mut pix = Pixmap::new(pw, ph).unwrap();
        let mut text = TextEngine::new();
        let layout = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), false);
        layout.draw(
            &mut pix,
            RecordFormat::Mp4,
            Duration::from_secs(75),
            false,
            2,
            None,
            false,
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

        // Border pixel 1 logical px above top edge must be opaque coral red!
        let bx = ((rect.x as f32 + 20.0) * scale).round() as u32;
        let by = ((rect.y as f32 - 1.0) * scale).round() as u32;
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

    // Normal mode hit-tests all 4 controls; finalizing disables Pause/Stop/Cancel while keeping DragHandle.
    let normal = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), false);
    for hit in [
        RecordHudHit::DragHandle,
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
            let tip = tooltip_for_hud_hit(hit, paused);
            assert!(!tip.is_empty());
            assert!(!tip.contains('(') && !tip.contains(')') && !tip.contains('（'));
        }
    }

    let finalizing = RecordHudLayout::compute(rect, bw, bh, (0.0, 0.0), true);
    assert!(finalizing.item_rect(RecordHudHit::DragHandle).is_some());
    assert!(finalizing.item_rect(RecordHudHit::PauseToggle).is_none());
    assert!(finalizing.item_rect(RecordHudHit::Stop).is_none());
    assert!(finalizing.item_rect(RecordHudHit::Cancel).is_none());
}
