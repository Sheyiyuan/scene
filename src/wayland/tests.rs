use std::collections::HashSet;

use skypath_core::{DisplayInfo, ScreenRect};

use crate::{
    geometry::{MonitorRect, RectI},
    image_io::RgbaImage,
};

use super::*;

fn make_output(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    mode_w: i32,
    mode_h: i32,
    scale: f64,
) -> OutputDescriptor {
    OutputDescriptor {
        rect: MonitorRect::new(x, y, w, h),
        location: (x, y),
        logical_position: Some((x, y)),
        logical_size: Some((w, h)),
        mode_size: Some((mode_w, mode_h)),
        scale: Some(scale),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_display(
    index: u32,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    pw: u32,
    ph: u32,
    scale: f64,
) -> DisplayInfo {
    DisplayInfo {
        index,
        primary: index == 0,
        rect: ScreenRect {
            x,
            y,
            width: w,
            height: h,
        },
        pixel_width: pw,
        pixel_height: ph,
        scale,
    }
}

fn make_quadrant_image(
    width: u32,
    height: u32,
    split_x: u32,
    split_y: u32,
    color_a: [u8; 4],
    color_b: [u8; 4],
) -> RgbaImage {
    let mut pixels = Vec::with_capacity((width as usize) * (height as usize) * 4);
    for y in 0..height {
        for x in 0..width {
            let c = if x < split_x && y < split_y {
                color_a
            } else {
                color_b
            };
            pixels.extend_from_slice(&c);
        }
    }
    RgbaImage::new(width, height, pixels).unwrap()
}

#[test]
fn combined_workspace_slices_side_by_side_monitors() {
    let outputs = [
        make_output(0, 0, 100, 60, 100, 60, 1.0),
        make_output(100, 0, 100, 60, 100, 60, 1.0),
    ];
    let left_px = [220, 40, 40, 255];
    let right_px = [40, 180, 220, 255];
    let full = make_quadrant_image(200, 60, 100, 60, left_px, right_px);
    let combined = make_display(0, 0, 0, 200, 60, 200, 60, 1.0);

    let (slices, was_sliced) = prepare_display_slices(vec![(combined, full)], &outputs);
    assert!(was_sliced);
    assert_eq!(slices.len(), 2);

    assert_eq!(slices[0].output_index, Some(0));
    assert_eq!(
        slices[0].display.rect,
        ScreenRect {
            x: 0,
            y: 0,
            width: 100,
            height: 60
        }
    );
    assert_eq!((slices[0].image.width, slices[0].image.height), (100, 60));
    assert_eq!(slices[0].image.pixel_at(50, 30), Some(left_px));

    assert_eq!(slices[1].output_index, Some(1));
    assert_eq!(
        slices[1].display.rect,
        ScreenRect {
            x: 100,
            y: 0,
            width: 100,
            height: 60
        }
    );
    assert_eq!((slices[1].image.width, slices[1].image.height), (100, 60));
    assert_eq!(slices[1].image.pixel_at(50, 30), Some(right_px));
}

#[test]
fn combined_workspace_slices_vertically_stacked_monitors() {
    let outputs = [
        make_output(0, 0, 120, 60, 120, 60, 1.0),
        make_output(0, 60, 160, 80, 160, 80, 1.0),
    ];
    let top_px = [10, 200, 90, 255];
    let bot_px = [190, 90, 230, 255];
    let full = make_quadrant_image(160, 140, 160, 60, top_px, bot_px);
    let combined = make_display(0, 0, 0, 160, 140, 160, 140, 1.0);

    let (slices, was_sliced) = prepare_display_slices(vec![(combined, full)], &outputs);
    assert!(was_sliced);
    assert_eq!(slices.len(), 2);

    assert_eq!(slices[0].output_index, Some(0));
    assert_eq!((slices[0].image.width, slices[0].image.height), (120, 60));
    assert_eq!(slices[0].image.pixel_at(10, 10), Some(top_px));

    assert_eq!(slices[1].output_index, Some(1));
    assert_eq!((slices[1].image.width, slices[1].image.height), (160, 80));
    assert_eq!(slices[1].image.pixel_at(10, 10), Some(bot_px));
}

#[test]
fn combined_workspace_slices_negative_origin_both_global_and_zero_normalized() {
    let outputs = [
        make_output(-100, 0, 100, 60, 100, 60, 1.0),
        make_output(0, 0, 100, 60, 100, 60, 1.0),
    ];
    let left_px = [255, 120, 0, 255];
    let right_px = [0, 120, 255, 255];

    for cap_origin_x in [-100, 0] {
        let full = make_quadrant_image(200, 60, 100, 60, left_px, right_px);
        let combined = make_display(0, cap_origin_x, 0, 200, 60, 200, 60, 1.0);

        let (slices, was_sliced) = prepare_display_slices(vec![(combined, full)], &outputs);
        assert!(was_sliced, "failed for cap_origin_x={cap_origin_x}");
        assert_eq!(slices.len(), 2);
        assert_eq!(slices[0].output_index, Some(0));
        assert_eq!(slices[0].display.rect.x, -100);
        assert_eq!(slices[0].image.pixel_at(20, 20), Some(left_px));
        assert_eq!(slices[1].output_index, Some(1));
        assert_eq!(slices[1].display.rect.x, 0);
        assert!(slices[1].display.primary);
        assert_eq!(slices[1].image.pixel_at(20, 20), Some(right_px));
    }
}

#[test]
fn combined_workspace_slices_mixed_dpi_scaling() {
    // Monitor 0: 1.5x logical 100x60 (physical 150x90) at (0, 0)
    // Monitor 1: 1.0x logical 120x80 (physical 120x80) at (100, 0)
    // Combined workspace logical: 220x80 rendered at 1.5x physical -> 330x120.
    let outputs = [
        make_output(0, 0, 100, 60, 150, 90, 1.5),
        make_output(100, 0, 120, 80, 120, 80, 1.0),
    ];
    let left_px = [80, 240, 120, 255];
    let right_px = [240, 80, 180, 255];
    let full = make_quadrant_image(330, 120, 150, 90, left_px, right_px);
    let combined = make_display(0, 0, 0, 220, 80, 330, 120, 1.5);

    let (slices, was_sliced) = prepare_display_slices(vec![(combined, full)], &outputs);
    assert!(was_sliced);
    assert_eq!(slices.len(), 2);

    assert_eq!(slices[0].output_index, Some(0));
    assert_eq!((slices[0].image.width, slices[0].image.height), (150, 90));
    assert_eq!(slices[0].display.scale, 1.5);
    assert_eq!(slices[0].image.pixel_at(75, 45), Some(left_px));

    assert_eq!(slices[1].output_index, Some(1));
    assert_eq!((slices[1].image.width, slices[1].image.height), (180, 120));
    assert_eq!(slices[1].display.scale, 1.0);
    assert_eq!(slices[1].image.pixel_at(90, 60), Some(right_px));
}

#[test]
fn assign_captures_to_outputs_is_one_to_one_across_edge_cases() {
    // 1. Exact match with reversed stream ordering.
    let outputs = [
        make_output(0, 0, 1920, 1080, 1920, 1080, 1.0),
        make_output(1920, 0, 2560, 1440, 2560, 1440, 1.0),
    ];
    let reversed = [
        make_display(0, 1920, 0, 2560, 1440, 2560, 1440, 1.0),
        make_display(1, 0, 0, 1920, 1080, 1920, 1080, 1.0),
    ];
    assert_eq!(
        assign_captures_to_outputs(&reversed, &outputs),
        vec![Some(1), Some(0)]
    );

    // 2. Missing portal positions (both report (0, 0)) -> matched by size without collision.
    let missing_pos = [
        make_display(0, 0, 0, 1920, 1080, 1920, 1080, 1.0),
        make_display(1, 0, 0, 2560, 1440, 2560, 1440, 1.0),
    ];
    assert_eq!(
        assign_captures_to_outputs(&missing_pos, &outputs),
        vec![Some(0), Some(1)]
    );

    // 3. Fractional-scale 1px rounding mismatch on logical size & position.
    let frac_outputs = [
        make_output(0, 0, 1707, 960, 2560, 1440, 1.5),
        make_output(1707, 0, 1920, 1080, 1920, 1080, 1.0),
    ];
    let frac_displays = [
        make_display(0, 0, 0, 1706, 960, 2560, 1440, 1.5),
        make_display(1, 1706, 0, 1920, 1080, 1920, 1080, 1.0),
    ];
    assert_eq!(
        assign_captures_to_outputs(&frac_displays, &frac_outputs),
        vec![Some(0), Some(1)]
    );

    // 4. Two identical 1920x1080 monitors where both portal streams report (0, 0, 1920, 1080):
    //    must NEVER assign the same wl_output twice!
    let identical_outputs = [
        make_output(0, 0, 1920, 1080, 1920, 1080, 1.0),
        make_output(1920, 0, 1920, 1080, 1920, 1080, 1.0),
    ];
    let identical_displays = [
        make_display(0, 0, 0, 1920, 1080, 1920, 1080, 1.0),
        make_display(1, 0, 0, 1920, 1080, 1920, 1080, 1.0),
    ];
    let assigned = assign_captures_to_outputs(&identical_displays, &identical_outputs);
    let unique: HashSet<usize> = assigned.iter().copied().flatten().collect();
    assert_eq!(assigned.len(), 2);
    assert_eq!(
        unique.len(),
        2,
        "duplicate wl_output assignment: {assigned:?}"
    );
}

#[test]
fn resolve_recording_stream_target_handles_per_monitor_and_combined_workspace() {
    // 1. Dual monitors with reversed per-monitor PipeWire streams.
    let outputs = [
        make_output(0, 0, 1920, 1080, 1920, 1080, 1.0),
        make_output(1920, 0, 2560, 1440, 2560, 1440, 1.0),
    ];
    let reversed_streams = [
        make_display(7, 1920, 0, 2560, 1440, 2560, 1440, 1.0),
        make_display(3, 0, 0, 1920, 1080, 1920, 1080, 1.0),
    ];
    let right_target = resolve_recording_stream_target(
        &reversed_streams,
        &outputs,
        Some(1),
        outputs[1].rect,
        RectI::new(100, 120, 800, 600),
    )
    .unwrap();
    assert_eq!(right_target.display_index, 7);
    assert_eq!(right_target.stream_rect, RectI::new(100, 120, 800, 600));
    assert_eq!(right_target.stream_logical_size, (2560, 1440));

    let left_target = resolve_recording_stream_target(
        &reversed_streams,
        &outputs,
        Some(0),
        outputs[0].rect,
        RectI::new(50, 40, 640, 480),
    )
    .unwrap();
    assert_eq!(left_target.display_index, 3);
    assert_eq!(left_target.stream_rect, RectI::new(50, 40, 640, 480));
    assert_eq!(left_target.stream_logical_size, (1920, 1080));

    // 2. KDE single combined-workspace stream spanning two monitors (with negative origin).
    let neg_outputs = [
        make_output(-1920, 0, 1920, 1080, 1920, 1080, 1.0),
        make_output(0, 0, 1920, 1080, 1920, 1080, 1.0),
    ];
    for stream_origin_x in [-1920, 0] {
        let combined = [make_display(
            0,
            stream_origin_x,
            0,
            3840,
            1080,
            3840,
            1080,
            1.0,
        )];

        // Recording on left monitor (-1920..0) maps to x = 80 within 3840x1080.
        let t_left = resolve_recording_stream_target(
            &combined,
            &neg_outputs,
            Some(0),
            neg_outputs[0].rect,
            RectI::new(80, 60, 500, 400),
        )
        .unwrap();
        assert_eq!(t_left.display_index, 0);
        assert_eq!(t_left.stream_rect, RectI::new(80, 60, 500, 400));
        assert_eq!(t_left.stream_logical_size, (3840, 1080));

        // Recording on right monitor (0..1920) maps to x = 1920 + 80 = 2000 within 3840x1080.
        let t_right = resolve_recording_stream_target(
            &combined,
            &neg_outputs,
            Some(1),
            neg_outputs[1].rect,
            RectI::new(80, 60, 500, 400),
        )
        .unwrap();
        assert_eq!(t_right.display_index, 0);
        assert_eq!(t_right.stream_rect, RectI::new(2000, 60, 500, 400));
        assert_eq!(t_right.stream_logical_size, (3840, 1080));
    }
}

#[test]
fn low_res_combined_stream_detection_guards_hidpi_and_ignores_1x_or_rounding() {
    // 1. Standard 1.0x / <= 1.05x displays never trigger HiDPI low-res warnings.
    assert!(!is_low_res_combined_stream(1920, 1080, 1920, 1080, 1.0));
    assert!(!is_low_res_combined_stream(1280, 720, 1920, 1080, 1.0));
    assert!(!is_low_res_combined_stream(1280, 720, 1920, 1080, 1.05));

    // 2. Normal fractional-scale ±1–2px rounding (e.g. 1.3x: 2559 vs 2560) does NOT trigger.
    assert!(!is_low_res_combined_stream(2559, 1440, 2560, 1440, 1.3));
    assert!(!is_low_res_combined_stream(2560, 1438, 2560, 1440, 1.3));

    // 3. Combined workspace logical-resolution streams on HiDPI displays DO trigger.
    assert!(is_low_res_combined_stream(1969, 1108, 2560, 1440, 1.3));
    assert!(is_low_res_combined_stream(1707, 960, 2560, 1440, 1.5));
    assert!(is_low_res_combined_stream(1920, 1080, 3840, 2160, 2.0));

    // 4. Exact 90% threshold boundary vs just below 90%.
    assert!(!is_low_res_combined_stream(2304, 1296, 2560, 1440, 1.5));
    assert!(is_low_res_combined_stream(2303, 1440, 2560, 1440, 1.5));
    assert!(is_low_res_combined_stream(2560, 1295, 2560, 1440, 1.5));

    // 5. Degenerate / non-finite inputs safely return false.
    assert!(!is_low_res_combined_stream(0, 0, 0, 1440, 1.5));
    assert!(!is_low_res_combined_stream(1000, 1000, 2560, 0, 1.5));
    assert!(!is_low_res_combined_stream(
        1000,
        1000,
        2560,
        1440,
        f64::NAN
    ));
}
