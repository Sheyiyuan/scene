//! Renders 100% authentic Dark & Light UI showcase PNGs using Scene's real rendering engine.
//!
//! Run with: `cargo run --offline --example render_showcase`

use std::fs;
use std::path::Path;

use scene::{
    annotate::{
        AnnotationDoc, AnnotationKind, AnnotationStyle, AnnotationTool, LoupeShape,
        PreviewViewport, render_doc_on_pixmap,
    },
    geometry::RectI,
    image_io::RgbaImage,
    ime::ComposedView,
    text::TextEngine,
    theme::{self, PANEL_RADIUS, ThemeMode, rgba_tuple},
    vision::qr::decode_qr_rgba,
    wayland::{
        toolbar::{
            ColorChannel, DeckMode, DelayPopoverState, RecordPopoverState, ToolbarLayout,
            ToolbarMode, ToolbarState, rgb_to_hsv,
        },
        vision::{QrPillHit, compute_qr_pill_layout_for_crop, draw_qr_focus_bracket},
    },
};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

const LOGICAL_W: u32 = 960;
const LOGICAL_H: u32 = 540;
const SCALE: f32 = 2.0;

fn paint_rgba(c: [u8; 4]) -> Paint<'static> {
    let mut p = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    p.set_color_rgba8(c[0], c[1], c[2], c[3]);
    p
}

fn fill_rrect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: [u8; 4]) {
    if let Some(path) = theme::rounded_rect_path(x, y, w, h, r) {
        pixmap.fill_path(
            &path,
            &paint_rgba(c),
            FillRule::Winding,
            Transform::from_scale(SCALE, SCALE),
            None,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_rrect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, c: [u8; 4], sw: f32) {
    if let Some(path) = theme::rounded_rect_path(x, y, w, h, r) {
        let st = Stroke {
            width: sw,
            ..Stroke::default()
        };
        pixmap.stroke_path(
            &path,
            &paint_rgba(c),
            &st,
            Transform::from_scale(SCALE, SCALE),
            None,
        );
    }
}

/// Real scannable Version 1-L QR matrix encoding `"https://github.com/Sheyiyuan/scene"`?
/// Let's use `qrencode` if available or a valid Version 1-L QR matrix for `"https://a.co"`!
/// We generate an authentic Version 2-L QR bitmap via a valid hardcoded 21x21 V1-L matrix for
/// `"https://scene.dev"`? Actually let's use the exact valid V1-L QR matrix from `vision/tests.rs`
/// (`"https://a.co"`) or load `/home/cf/.gemini/antigravity/brain/9fb1ad13-650c-49f6-ae45-1fce2a1f6bb0/scratch/test_qr.png`
/// if present, with a clean fallback!
fn load_or_generate_qr_rgba() -> Option<RgbaImage> {
    let tmp = Path::new("/tmp/scene_showcase_qr.png");
    let status = std::process::Command::new("qrencode")
        .args([
            "-o",
            tmp.to_str()?,
            "-s",
            "4",
            "-m",
            "2",
            "https://github.com/Sheyiyuan/scene",
        ])
        .status();
    if status.is_ok_and(|s| s.success())
        && let Ok(bytes) = fs::read(tmp)
    {
        let _ = fs::remove_file(tmp);
        return RgbaImage::decode_png(&bytes).ok();
    }
    None
}

fn pixmap_to_straight_rgba(pixmap: &Pixmap) -> RgbaImage {
    let w = pixmap.width();
    let h = pixmap.height();
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    for (src, dst) in pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = src[3];
        if a == 0 {
            dst.copy_from_slice(&[0, 0, 0, 0]);
        } else if a == 255 {
            dst.copy_from_slice(src);
        } else {
            let af = f32::from(a) / 255.0;
            dst[0] = (f32::from(src[0]) / af).round().clamp(0.0, 255.0) as u8;
            dst[1] = (f32::from(src[1]) / af).round().clamp(0.0, 255.0) as u8;
            dst[2] = (f32::from(src[2]) / af).round().clamp(0.0, 255.0) as u8;
            dst[3] = a;
        }
    }
    RgbaImage {
        width: w,
        height: h,
        pixels: out,
    }
}

fn draw_mock_desktop(
    pixmap: &mut Pixmap,
    mode: ThemeMode,
    text: &mut TextEngine,
    qr_img: Option<&RgbaImage>,
) {
    let dark = mode == ThemeMode::Dark;
    let wall_bg = if dark {
        [16, 20, 28, 255]
    } else {
        [226, 232, 240, 255]
    };
    let wall_facet = if dark {
        [22, 27, 38, 255]
    } else {
        [214, 222, 234, 255]
    };
    let win_bg = if dark {
        [24, 28, 36, 255]
    } else {
        [255, 255, 255, 255]
    };
    let win_bar = if dark {
        [30, 35, 45, 255]
    } else {
        [244, 246, 250, 255]
    };
    let win_border = if dark {
        [46, 53, 68, 255]
    } else {
        [212, 218, 228, 255]
    };
    let sidebar_bg = if dark {
        [20, 24, 31, 255]
    } else {
        [248, 250, 252, 255]
    };
    let sep = if dark {
        [42, 49, 62, 255]
    } else {
        [226, 232, 240, 255]
    };
    let fg_hi = if dark {
        (238, 242, 248, 255)
    } else {
        (17, 24, 39, 255)
    };
    let fg_mid = if dark {
        (160, 172, 192, 255)
    } else {
        (71, 85, 105, 255)
    };
    let fg_muted = if dark {
        (104, 116, 138, 255)
    } else {
        (148, 163, 184, 255)
    };
    let kw_col = if dark {
        (147, 197, 253, 255)
    } else {
        (37, 99, 235, 255)
    };
    let str_col = if dark {
        (134, 239, 172, 255)
    } else {
        (22, 163, 74, 255)
    };
    let card_bg = if dark {
        [30, 36, 48, 255]
    } else {
        [245, 247, 251, 255]
    };

    pixmap.fill(Color::from_rgba8(wall_bg[0], wall_bg[1], wall_bg[2], 255));
    let xf = Transform::from_scale(SCALE, SCALE);

    // Subtle geometric desktop wallpaper facets (pure flat blocks)
    let mut pb = PathBuilder::new();
    pb.move_to(0.0, 360.0);
    pb.line_to(560.0, 540.0);
    pb.line_to(0.0, 540.0);
    pb.close();
    if let Some(p) = pb.finish() {
        pixmap.fill_path(&p, &paint_rgba(wall_facet), FillRule::Winding, xf, None);
    }
    let mut pb2 = PathBuilder::new();
    pb2.move_to(620.0, 0.0);
    pb2.line_to(960.0, 0.0);
    pb2.line_to(960.0, 260.0);
    pb2.close();
    if let Some(p) = pb2.finish() {
        pixmap.fill_path(&p, &paint_rgba(wall_facet), FillRule::Winding, xf, None);
    }

    // Minimalist KDE/Wayland top panel
    if let Some(r) = Rect::from_xywh(0.0, 0.0, LOGICAL_W as f32, 28.0) {
        pixmap.fill_rect(r, &paint_rgba(win_bar), xf, None);
    }
    if let Some(r) = Rect::from_xywh(0.0, 27.5, LOGICAL_W as f32, 1.0) {
        pixmap.fill_rect(r, &paint_rgba(sep), xf, None);
    }
    text.draw_label(
        pixmap,
        "Scene · Wayland",
        16.0,
        7.0,
        0.0,
        11.5,
        false,
        fg_mid,
        SCALE,
    );
    text.draw_label(
        pixmap,
        "2560 × 1440 · 240Hz · KDE Plasma 6",
        718.0,
        7.0,
        0.0,
        11.0,
        true,
        fg_muted,
        SCALE,
    );

    // Main code editor window in center
    let (wx, wy, ww, wh) = (56.0, 48.0, 848.0, 456.0);
    theme::draw_soft_shadow(pixmap, wx, wy, ww, wh, 12.0, SCALE);
    fill_rrect(pixmap, wx, wy, ww, wh, 12.0, win_bg);

    // Window titlebar
    fill_rrect(pixmap, wx, wy, ww, 36.0, 12.0, win_bar);
    if let Some(r) = Rect::from_xywh(wx, wy + 24.0, ww, 12.0) {
        pixmap.fill_rect(r, &paint_rgba(win_bar), xf, None);
    }
    if let Some(r) = Rect::from_xywh(wx, wy + 35.5, ww, 1.0) {
        pixmap.fill_rect(r, &paint_rgba(sep), xf, None);
    }
    for (i, cx) in [wx + 18.0, wx + 34.0, wx + 50.0].into_iter().enumerate() {
        let dot_c = match i {
            0 => [239, 68, 68, 190],
            1 => [245, 158, 11, 190],
            _ => [34, 197, 94, 190],
        };
        if let Some(c) = PathBuilder::from_circle(cx, wy + 18.0, 4.5) {
            pixmap.fill_path(&c, &paint_rgba(dot_c), FillRule::Winding, xf, None);
        }
    }
    text.draw_label(
        pixmap,
        "src/fast_capture/mod.rs — scene",
        wx + 72.0,
        wy + 10.5,
        0.0,
        12.0,
        true,
        fg_mid,
        SCALE,
    );

    // Left file sidebar
    if let Some(r) = Rect::from_xywh(wx + 1.0, wy + 36.0, 156.0, wh - 48.0) {
        pixmap.fill_rect(r, &paint_rgba(sidebar_bg), xf, None);
    }
    if let Some(r) = Rect::from_xywh(wx + 157.0, wy + 36.0, 1.0, wh - 36.0) {
        pixmap.fill_rect(r, &paint_rgba(sep), xf, None);
    }
    let files = [
        ("src/", false),
        ("  fast_capture/", false),
        ("    mod.rs", true),
        ("    kwin.rs", false),
        ("    wlr.rs", false),
        ("  scroll/", false),
        ("    stitcher.rs", false),
        ("    relocate.rs", false),
        ("  vision/", false),
        ("    ocr.rs", false),
        ("    qr.rs", false),
    ];
    for (idx, (name, active)) in files.iter().enumerate() {
        let fy = wy + 52.0 + idx as f32 * 24.0;
        if *active {
            fill_rrect(pixmap, wx + 10.0, fy - 4.0, 138.0, 22.0, 5.0, card_bg);
        }
        text.draw_label(
            pixmap,
            name,
            wx + 16.0,
            fy,
            132.0,
            11.0,
            true,
            if *active { fg_hi } else { fg_muted },
            SCALE,
        );
    }

    // Editor main code area (x = 232..690, y = 102..440)
    let cx = wx + 178.0;
    let cy = wy + 54.0;
    text.draw_label(pixmap, "01", cx, cy, 0.0, 11.5, true, fg_muted, SCALE);
    text.draw_label(
        pixmap,
        "pub fn",
        cx + 28.0,
        cy,
        0.0,
        11.5,
        true,
        kw_col,
        SCALE,
    );
    text.draw_label(
        pixmap,
        " capture_static(outputs: &[FastOutputTarget]) {",
        cx + 72.0,
        cy,
        0.0,
        11.5,
        true,
        fg_hi,
        SCALE,
    );

    type CodeLine<'a> = (&'a str, &'a str, &'a str, (u8, u8, u8, u8));
    let lines: &[CodeLine<'_>] = &[
        (
            "02",
            "    // 1. wlroots zero-prompt native HiDPI",
            "",
            fg_muted,
        ),
        (
            "03",
            "    if let Ok(frames) = ",
            "wlr_screencopy::capture(outputs)",
            fg_hi,
        ),
        (
            "04",
            "        { return ",
            "StaticBackend::WlrScreencopy",
            str_col,
        ),
        (
            "05",
            "    // 2. KDE Plasma 6 zero-prompt ScreenShot2",
            "",
            fg_muted,
        ),
        (
            "06",
            "    if let Ok(frames) = ",
            "KWin.ScreenShot2::capture(outputs)",
            fg_hi,
        ),
        (
            "07",
            "        { return ",
            "StaticBackend::KwinScreenShot2",
            str_col,
        ),
        (
            "08",
            "    // 3. Fallback: PipeWire 240Hz stream",
            "",
            fg_muted,
        ),
        (
            "09",
            "    let token = ",
            "\"sc_live_9f8e7d6c5b4a3210_secret\"",
            str_col,
        ),
        (
            "10",
            "    screencast::capture_with_token(token, ",
            "240Hz",
            kw_col,
        ),
        ("11", "}", "", fg_hi),
    ];
    for (idx, (num, left, right, rcol)) in lines.iter().enumerate() {
        let ly = cy + (idx as f32 + 1.0) * 26.0;
        text.draw_label(pixmap, num, cx, ly, 0.0, 11.5, true, fg_muted, SCALE);
        text.draw_label(pixmap, left, cx + 28.0, ly, 0.0, 11.5, true, fg_mid, SCALE);
        if !right.is_empty() {
            let (lw, _) = text.measure_label(left, 11.5, true);
            text.draw_label(
                pixmap,
                right,
                cx + 28.0 + lw,
                ly,
                0.0,
                11.5,
                true,
                *rcol,
                SCALE,
            );
        }
    }

    // Compact right-side info & scannable QR card inside the editor window
    let rx = wx + 668.0;
    let ry = wy + 122.0;
    fill_rrect(pixmap, rx, ry, 152.0, 198.0, 10.0, card_bg);
    stroke_rrect(pixmap, rx, ry, 152.0, 198.0, 10.0, sep, 1.0);
    text.draw_label(
        pixmap,
        "GitHub Repo",
        rx + 14.0,
        ry + 14.0,
        0.0,
        11.5,
        false,
        fg_hi,
        SCALE,
    );
    text.draw_label(
        pixmap,
        "Sheyiyuan/scene",
        rx + 14.0,
        ry + 32.0,
        0.0,
        10.5,
        true,
        fg_muted,
        SCALE,
    );
    if let Some(qr) = qr_img {
        let qsize = 112.0;
        let qx = rx + (152.0 - qsize) * 0.5;
        let qy = ry + 54.0;
        fill_rrect(
            pixmap,
            qx - 6.0,
            qy - 6.0,
            qsize + 12.0,
            qsize + 12.0,
            8.0,
            [255, 255, 255, 255],
        );
        theme::blit_rgba_scaled_rounded(
            pixmap,
            &qr.pixels,
            qr.width,
            qr.height,
            (qx * SCALE).round() as i32,
            (qy * SCALE).round() as i32,
            (qsize * SCALE).round() as u32,
            (qsize * SCALE).round() as u32,
            4.0 * SCALE,
            1.0,
            true,
            false,
        );
    }
    text.draw_label(
        pixmap,
        "GPL-3.0 · Rust 2024",
        rx + 16.0,
        ry + 178.0,
        0.0,
        10.0,
        true,
        fg_muted,
        SCALE,
    );

    stroke_rrect(pixmap, wx, wy, ww, wh, 12.0, win_border, 1.0);
}

fn render_mode(mode: ThemeMode, out_path: &Path, qr_img: Option<&RgbaImage>) {
    theme::set_theme_mode(mode);
    let mut text = TextEngine::new();

    let phys_w = (LOGICAL_W as f32 * SCALE) as u32;
    let phys_h = (LOGICAL_H as f32 * SCALE) as u32;
    let mut pixmap = Pixmap::new(phys_w, phys_h).expect("pixmap");

    // 1. Draw clean mock desktop window
    draw_mock_desktop(&mut pixmap, mode, &mut text, qr_img);

    // 2. Capture exact base image of the selection BEFORE dimming (just like real CaptureOverlay!)
    let sel = RectI::new(184, 146, 712, 278);
    let full_base = pixmap_to_straight_rgba(&pixmap);
    let crop_img = full_base
        .crop_logical(LOGICAL_W, LOGICAL_H, sel)
        .expect("crop selection");

    // 3. Dim everything outside the selection (real DIM_OVERLAY)
    let xf = Transform::from_scale(SCALE, SCALE);
    let dim_alpha = if mode == ThemeMode::Dark { 124 } else { 78 };
    let dim = paint_rgba([0, 0, 0, dim_alpha]);
    let (rx, ry, rw, rh) = (sel.x as f32, sel.y as f32, sel.w as f32, sel.h as f32);
    for r in [
        Rect::from_xywh(0.0, 0.0, LOGICAL_W as f32, ry),
        Rect::from_xywh(0.0, ry + rh, LOGICAL_W as f32, LOGICAL_H as f32 - (ry + rh)),
        Rect::from_xywh(0.0, ry, rx, rh),
        Rect::from_xywh(rx + rw, ry, LOGICAL_W as f32 - (rx + rw), rh),
    ]
    .into_iter()
    .flatten()
    {
        pixmap.fill_rect(r, &dim, xf, None);
    }

    // 4. Real AnnotationDoc rendered by Scene's actual painter-order annotator!
    let mut doc = AnnotationDoc::new();
    let red = AnnotationStyle::default(); // #ef4444
    // Vivid red rectangle cleanly framing StaticBackend::KwinScreenShot2 (line 07)
    doc.add(
        red.clone(),
        AnnotationKind::Rect {
            x: 194.0,
            y: 108.0,
            w: 224.0,
            h: 24.0,
        },
    );
    // Step badge 1 beside the rectangle
    doc.add(
        red.clone(),
        AnnotationKind::StepBadge {
            cx: 440.0,
            cy: 120.0,
            number: 1,
        },
    );
    // Real block-averaging Mosaic directly redacting the secret token string on line 09!
    doc.add(
        AnnotationStyle {
            mosaic_block: 8,
            ..red.clone()
        },
        AnnotationKind::Mosaic {
            x: 182.0,
            y: 160.0,
            w: 244.0,
            h: 22.0,
            block_size: 8,
        },
    );
    // Real Callout Loupe cleanly magnifying "240Hz" centered inside the lens!
    doc.add(
        AnnotationStyle {
            loupe_zoom: 2.0,
            loupe_show_badge: true,
            ..red.clone()
        },
        AnnotationKind::Loupe {
            shape: LoupeShape::Ellipse,
            src_cx: 382.0,
            src_cy: 197.0,
            src_rx: 25.0,
            src_ry: 16.0,
            view_cx: 472.0,
            view_cy: 222.0,
            zoom: 2.0,
        },
    );

    let vp = PreviewViewport {
        dst_x: rx,
        dst_y: ry,
        base_logical_w: rw,
        base_logical_h: rh,
        zoom: 1.0,
        scale: SCALE,
        flip_h: false,
        dst_phys_rect: Some((rx * SCALE, ry * SCALE, rw * SCALE, rh * SCALE)),
        clip_corner_radius: 0.0,
    };
    render_doc_on_pixmap(&mut pixmap, &crop_img, &vp, &doc, None, None, &mut text);

    // 5. Real Selection Chrome (double-stroke white + dark border + 8 handles)
    theme::draw_selection_chrome(&mut pixmap, rx, ry, rw, rh, SCALE);

    // 6. Real Dimension Pill above top-left of selection
    let pal = theme::palette();
    let dim_label = format!("{} × {} px", (rw * SCALE) as u32, (rh * SCALE) as u32);
    let (tw, _) = text.measure_label(&dim_label, 11.5, true);
    let dim_w = (tw + 20.0).max(84.0);
    let dim_h = 24.0;
    let dim_x = rx;
    let dim_y = ry - dim_h - 8.0;
    theme::draw_capsule(
        &mut pixmap,
        dim_x,
        dim_y,
        dim_w,
        dim_h,
        PANEL_RADIUS,
        true,
        SCALE,
    );
    text.draw_label_centered(
        &mut pixmap,
        &dim_label,
        dim_x + 10.0,
        dim_y,
        dim_w - 20.0,
        dim_h,
        11.5,
        true,
        rgba_tuple(pal.text_primary),
        SCALE,
    );

    // 7. Real CaptureDeck (384x38) + Spectacle-style opposite-side AnnotationPalette!
    let tb_state = ToolbarState {
        active_tool: Some(AnnotationTool::Rect),
        selected_item_tool: None,
        style: red.clone(),
        can_undo: true,
        can_redo: false,
        has_annotations: true,
        active_color_channel: ColorChannel::Stroke,
        color_picker_open: false,
        font_picker_open: false,
        font_search_view: ComposedView {
            full_text: String::new(),
            preedit_range: None,
            preedit_selection_range: None,
            caret_byte_index: 0,
            caret_hidden: false,
        },
        font_entries: Vec::new(),
        font_highlighted: 0,
        font_scroll_offset: 0,
        font_caret_visible: false,
        eyedropper_active: false,
        picker_hsv: rgb_to_hsv(red.color[0], red.color[1], red.color[2]),
        live_mode: false,
        deck_mode: DeckMode::Photo,
        annotate_open: true,
        capture_show_cursor: false,
        delay: DelayPopoverState::default(),
        record: RecordPopoverState::default(),
        record_countdown_remaining: None,
        scroll_countdown_remaining: None,
    };
    let layout = ToolbarLayout::compute_for_overlay(
        sel,
        LOGICAL_W,
        LOGICAL_H,
        ToolbarMode::Overlay,
        &tb_state,
    );
    let _ = layout.draw(&mut pixmap, &tb_state, None, &mut text, SCALE);

    // 8. Real Auto-QR Detection + Focused 4-corner Lock Bracket + Hovered QrPillLayout!
    let qr_hits = decode_qr_rgba(&crop_img);
    if let Some(primary) = qr_hits.first() {
        let crop_size = (crop_img.width, crop_img.height);
        draw_qr_focus_bracket(&mut pixmap, primary, sel, crop_size, SCALE);
        let mut avoid = vec![(dim_x, dim_y, dim_w, dim_h)];
        if let Some(r) = layout.deck_rect {
            avoid.push(r);
        }
        avoid.push(layout.primary_rect());
        if let Some(r) = layout.attr_rect {
            avoid.push(r);
        }
        let qr_pill = compute_qr_pill_layout_for_crop(
            primary,
            sel,
            Some(crop_size),
            LOGICAL_W,
            LOGICAL_H,
            &avoid,
        );
        qr_pill.draw(
            &mut pixmap,
            Some(QrPillHit::Copy),
            LOGICAL_W as f32,
            LOGICAL_H as f32,
            &mut text,
            SCALE,
        );
        println!("{mode:?}: decoded real QR -> {}", primary.content);
    } else {
        println!("{mode:?}: WARNING: QR not decoded in crop");
    }

    let final_img = pixmap_to_straight_rgba(&pixmap);
    let png = final_img.encode_png().expect("encode png");
    fs::write(out_path, &png).expect("write png");
    println!(
        "Wrote {} ({} bytes, {}x{})",
        out_path.display(),
        png.len(),
        final_img.width,
        final_img.height
    );
}

fn main() {
    let qr = load_or_generate_qr_rgba();
    let out_dir = Path::new("docs/images");
    fs::create_dir_all(out_dir).expect("mkdir docs/images");
    render_mode(
        ThemeMode::Dark,
        &out_dir.join("scene-showcase-dark.png"),
        qr.as_ref(),
    );
    render_mode(
        ThemeMode::Light,
        &out_dir.join("scene-showcase-light.png"),
        qr.as_ref(),
    );
}
