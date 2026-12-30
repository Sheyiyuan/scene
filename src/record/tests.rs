use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use skypath_core::{Frame, PixelFormat};

use crate::geometry::RectI;

use super::ffmpeg::{FfmpegSegment, finalize_segments};
use super::*;

#[test]
fn record_format_and_audio_mode_parsing_and_properties() {
    assert_eq!(RecordFormat::parse("MP4"), Some(RecordFormat::Mp4));
    assert_eq!(RecordFormat::parse(" gif "), Some(RecordFormat::Gif));
    assert_eq!(RecordFormat::parse("WebP"), Some(RecordFormat::Webp));
    assert_eq!(RecordFormat::parse("webm"), Some(RecordFormat::Webm));
    assert_eq!(RecordFormat::parse("avi"), None);
    assert!("avi".parse::<RecordFormat>().is_err());

    assert_eq!(RecordFormat::Mp4.default_fps(), 60);
    assert_eq!(RecordFormat::Webm.default_fps(), 60);
    assert_eq!(RecordFormat::Gif.default_fps(), 15);
    assert_eq!(RecordFormat::Webp.default_fps(), 24);
    assert_eq!(RecordFormat::Mp4.mime_type(), "video/mp4");
    assert_eq!(RecordFormat::Gif.mime_type(), "image/gif");
    assert_eq!(RecordFormat::Webp.mime_type(), "image/webp");
    assert_eq!(RecordFormat::Webm.mime_type(), "video/webm");
    assert!(RecordFormat::Mp4.supports_audio());
    assert!(RecordFormat::Webm.supports_audio());
    assert!(!RecordFormat::Gif.supports_audio());
    assert!(!RecordFormat::Webp.supports_audio());

    assert_eq!(AudioMode::parse("none"), Some(AudioMode::None));
    assert_eq!(AudioMode::parse("SYSTEM"), Some(AudioMode::System));
    assert_eq!(AudioMode::parse("mic"), Some(AudioMode::Mic));
    assert_eq!(AudioMode::parse("both"), Some(AudioMode::Both));
    assert_eq!(AudioMode::from_flags(false, false), AudioMode::None);
    assert_eq!(AudioMode::from_flags(true, false), AudioMode::System);
    assert_eq!(AudioMode::from_flags(false, true), AudioMode::Mic);
    assert_eq!(AudioMode::from_flags(true, true), AudioMode::Both);
    assert!(AudioMode::Both.has_system());
    assert!(AudioMode::Both.has_mic());
    assert!(AudioMode::System.has_system());
    assert!(!AudioMode::System.has_mic());
    assert!(!AudioMode::Mic.has_system());
    assert!(AudioMode::Mic.has_mic());
}

#[test]
fn record_region_from_logical_rect_handles_even_alignment_hidpi_and_edge_cases() {
    // 1:1 scale with odd dimensions -> aligned down to even when align_even == true.
    let r_even =
        RecordRegion::from_logical_rect(1920, 1080, 1920, 1080, RectI::new(10, 20, 101, 51), true)
            .unwrap();
    assert_eq!(
        r_even,
        RecordRegion {
            x: 10,
            y: 20,
            width: 100,
            height: 50,
        }
    );

    // Unaligned preserves odd dimensions (e.g., GIF / WebP).
    let r_odd =
        RecordRegion::from_logical_rect(1920, 1080, 1920, 1080, RectI::new(10, 20, 101, 51), false)
            .unwrap();
    assert_eq!(
        r_odd,
        RecordRegion {
            x: 10,
            y: 20,
            width: 101,
            height: 51,
        }
    );

    // 1.5x fractional HiDPI: logical 2560x1440 -> physical 3840x2160.
    let r_hidpi = RecordRegion::from_logical_rect(
        3840,
        2160,
        2560,
        1440,
        RectI::new(100, 100, 201, 101),
        true,
    )
    .unwrap();
    assert_eq!(r_hidpi.x, 150);
    assert_eq!(r_hidpi.y, 150);
    assert_eq!(r_hidpi.width % 2, 0);
    assert_eq!(r_hidpi.height % 2, 0);
    assert!(r_hidpi.width >= 300);
    assert!(r_hidpi.height >= 150);

    // Selection partially out of bounds clamps cleanly.
    let r_clamped = RecordRegion::from_logical_rect(
        1920,
        1080,
        1920,
        1080,
        RectI::new(-50, 1000, 200, 200),
        true,
    )
    .unwrap();
    assert_eq!(
        r_clamped,
        RecordRegion {
            x: 0,
            y: 1000,
            width: 150,
            height: 80,
        }
    );

    // 1px wide selection cannot satisfy align_even >= 2.
    assert_eq!(
        RecordRegion::from_logical_rect(1920, 1080, 1920, 1080, RectI::new(10, 10, 1, 50), true),
        None
    );
    // Empty or completely out-of-bounds returns None.
    assert_eq!(
        RecordRegion::from_logical_rect(1920, 1080, 1920, 1080, RectI::new(0, 0, 0, 50), false),
        None
    );
    assert_eq!(
        RecordRegion::from_logical_rect(
            1920,
            1080,
            1920,
            1080,
            RectI::new(2000, 0, 100, 100),
            true
        ),
        None
    );
}

#[test]
fn build_ffmpeg_args_covers_all_formats_and_audio_modes() {
    let sources = PulseSources {
        system_monitor: Some("alsa_out.monitor".into()),
        mic_source: Some("alsa_in.mic".into()),
    };

    // 1. MP4 with h264_nvenc + AudioMode::None
    let mp4_nvenc = build_ffmpeg_args(&FfmpegJobSpec {
        format: RecordFormat::Mp4,
        width: 1280,
        height: 720,
        fps: 60,
        pixel_format: PixelFormat::Bgrx,
        encoder: "h264_nvenc".into(),
        audio: resolve_audio_inputs(AudioMode::None, RecordFormat::Mp4, &sources),
        output_path: PathBuf::from("/tmp/out.mp4"),
    });
    assert!(mp4_nvenc.windows(2).any(|w| w == ["-pix_fmt", "bgr0"]));
    assert!(mp4_nvenc.windows(2).any(|w| w == ["-c:v", "h264_nvenc"]));
    assert!(mp4_nvenc.windows(2).any(|w| w == ["-preset", "p4"]));
    assert!(mp4_nvenc.windows(2).any(|w| w == ["-cq", "20"]));
    assert!(
        mp4_nvenc
            .windows(2)
            .any(|w| w == ["-movflags", "+faststart"])
    );
    assert!(!mp4_nvenc.iter().any(|a| a == "pulse"));

    // 2. MP4 with libx264 + AudioMode::Both
    let mp4_both = build_ffmpeg_args(&FfmpegJobSpec {
        format: RecordFormat::Mp4,
        width: 640,
        height: 480,
        fps: 30,
        pixel_format: PixelFormat::Rgba,
        encoder: "libx264".into(),
        audio: resolve_audio_inputs(AudioMode::Both, RecordFormat::Mp4, &sources),
        output_path: PathBuf::from("/tmp/both.mp4"),
    });
    assert!(mp4_both.windows(2).any(|w| w == ["-pix_fmt", "rgba"]));
    assert!(mp4_both.windows(2).any(|w| w == ["-c:v", "libx264"]));
    assert!(mp4_both.windows(2).any(|w| w == ["-preset", "veryfast"]));
    assert!(mp4_both.windows(2).any(|w| w == ["-c:a", "aac"]));
    assert!(mp4_both.iter().any(|a| a == "alsa_out.monitor"));
    assert!(mp4_both.iter().any(|a| a == "alsa_in.mic"));
    assert!(
        mp4_both
            .iter()
            .any(|a| a.contains("amix=inputs=2:duration=longest:dropout_transition=0"))
    );

    // 3. WebM with AudioMode::System
    let webm_sys = build_ffmpeg_args(&FfmpegJobSpec {
        format: RecordFormat::Webm,
        width: 800,
        height: 600,
        fps: 60,
        pixel_format: PixelFormat::Bgra,
        encoder: "libvpx-vp9".into(),
        audio: resolve_audio_inputs(AudioMode::System, RecordFormat::Webm, &sources),
        output_path: PathBuf::from("/tmp/out.webm"),
    });
    assert!(webm_sys.windows(2).any(|w| w == ["-pix_fmt", "bgra"]));
    assert!(webm_sys.windows(2).any(|w| w == ["-c:v", "libvpx-vp9"]));
    assert!(webm_sys.windows(2).any(|w| w == ["-c:a", "libopus"]));
    assert!(webm_sys.iter().any(|a| a == "alsa_out.monitor"));
    assert!(!webm_sys.iter().any(|a| a == "alsa_in.mic"));

    // 4. WebM with AudioMode::Mic
    let webm_mic = build_ffmpeg_args(&FfmpegJobSpec {
        format: RecordFormat::Webm,
        width: 800,
        height: 600,
        fps: 30,
        pixel_format: PixelFormat::Rgbx,
        encoder: "libvpx-vp9".into(),
        audio: resolve_audio_inputs(AudioMode::Mic, RecordFormat::Webm, &sources),
        output_path: PathBuf::from("/tmp/mic.webm"),
    });
    assert!(webm_mic.windows(2).any(|w| w == ["-pix_fmt", "rgb0"]));
    assert!(webm_mic.iter().any(|a| a == "alsa_in.mic"));
    assert!(!webm_mic.iter().any(|a| a == "alsa_out.monitor"));

    // 5. WebP ignores audio even if requested
    let webp_args = build_ffmpeg_args(&FfmpegJobSpec {
        format: RecordFormat::Webp,
        width: 320,
        height: 240,
        fps: 24,
        pixel_format: PixelFormat::Bgrx,
        encoder: "libwebp_anim".into(),
        audio: resolve_audio_inputs(AudioMode::Both, RecordFormat::Webp, &sources),
        output_path: PathBuf::from("/tmp/out.webp"),
    });
    assert!(webp_args.windows(2).any(|w| w == ["-c:v", "libwebp_anim"]));
    assert!(!webp_args.iter().any(|a| a == "pulse"));

    // 6. GIF Stage 1 + Stage 2
    let gif_s1 = build_ffmpeg_args(&FfmpegJobSpec {
        format: RecordFormat::Gif,
        width: 320,
        height: 240,
        fps: 15,
        pixel_format: PixelFormat::Bgrx,
        encoder: "libx264+palettegen".into(),
        audio: resolve_audio_inputs(AudioMode::Both, RecordFormat::Gif, &sources),
        output_path: PathBuf::from("/tmp/stage1.mkv"),
    });
    assert!(gif_s1.windows(2).any(|w| w == ["-c:v", "libx264"]));
    assert!(gif_s1.windows(2).any(|w| w == ["-f", "matroska"]));
    assert!(!gif_s1.iter().any(|a| a == "pulse"));

    let gif_s2 = build_gif_palette_args(Path::new("/tmp/stage1.mkv"), Path::new("/tmp/out.gif"));
    assert!(
        gif_s2
            .iter()
            .any(|a| a.contains("palettegen=stats_mode=diff")
                && a.contains("paletteuse=dither=bayer:bayer_scale=3"))
    );
}

#[test]
fn audio_resolution_degrades_gracefully_when_sources_missing() {
    let only_sys = PulseSources {
        system_monitor: Some("sink.monitor".into()),
        mic_source: None,
    };
    let resolved = resolve_audio_inputs(AudioMode::Both, RecordFormat::Mp4, &only_sys);
    assert_eq!(resolved.mode, AudioMode::System);
    assert_eq!(resolved.system_monitor.as_deref(), Some("sink.monitor"));
    assert_eq!(resolved.mic_source, None);

    let none = PulseSources::default();
    let degraded = resolve_audio_inputs(AudioMode::Mic, RecordFormat::Webm, &none);
    assert_eq!(degraded.mode, AudioMode::None);
}

#[test]
fn parse_xdg_user_dir_and_output_path_resolution() {
    let sample = r#"
        # Comment line
        XDG_DESKTOP_DIR="$HOME/Desktop"
        XDG_VIDEOS_DIR="$HOME/My Videos"
    "#;
    let home = Path::new("/home/tester");
    assert_eq!(
        parse_xdg_user_dir(sample, "XDG_VIDEOS_DIR", Some(home)),
        Some(PathBuf::from("/home/tester/My Videos"))
    );

    let explicit = PathBuf::from("/tmp/custom_video.mp4");
    assert_eq!(
        resolve_output_path(RecordFormat::Mp4, Some(&explicit), None),
        explicit
    );

    let tmp_dir = env::temp_dir().join(format!("scene-record-path-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();
    let p0 = unique_record_path_in_dir(&tmp_dir, "20261227_120000", "mp4");
    assert_eq!(p0, tmp_dir.join("scene_20261227_120000.mp4"));
    fs::write(&p0, b"stub").unwrap();
    let p1 = unique_record_path_in_dir(&tmp_dir, "20261227_120000", "mp4");
    assert_eq!(p1, tmp_dir.join("scene_20261227_120000_1.mp4"));
    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn select_mp4_encoder_falls_back_from_nvenc_for_small_regions() {
    let tiny = RecordRegion {
        x: 0,
        y: 0,
        width: 120,
        height: 120,
    };
    assert_eq!(select_mp4_encoder_for_region("h264_nvenc", tiny), "libx264");

    let large = RecordRegion {
        x: 0,
        y: 0,
        width: 640,
        height: 480,
    };
    assert_eq!(
        select_mp4_encoder_for_region("h264_nvenc", large),
        "h264_nvenc"
    );
    assert_eq!(probe_h264_encoder(Some("libx264")), "libx264");
    assert_eq!(probe_h264_encoder(Some("h264_nvenc")), "h264_nvenc");
}

#[test]
fn synthetic_end_to_end_mp4_and_gif_encoding_with_real_ffmpeg() {
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_err()
    {
        eprintln!("skipping real ffmpeg encoding test: ffmpeg not installed in PATH");
        return;
    }

    let tmp_dir = env::temp_dir().join(format!("scene-record-e2e-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();

    let width = 64u32;
    let height = 48u32;
    let region = RecordRegion {
        x: 8,
        y: 4,
        width: 48,
        height: 40,
    };
    let mut cropped = Vec::with_capacity(region.frame_byte_len());

    // 1. Real MP4 encode via libx264 piping 10 synthetic Bgrx frames.
    let mp4_path = tmp_dir.join("synthetic.mp4");
    let mp4_spec = FfmpegJobSpec {
        format: RecordFormat::Mp4,
        width: region.width,
        height: region.height,
        fps: 15,
        pixel_format: PixelFormat::Bgrx,
        encoder: "libx264".into(),
        audio: ResolvedAudio::default(),
        output_path: mp4_path.clone(),
    };
    let mut mp4_seg = FfmpegSegment::spawn(&mp4_spec).expect("spawn ffmpeg for MP4");
    for i in 0..10u8 {
        let mut raw = vec![0u8; (width * height * 4) as usize];
        for px in raw.as_chunks_mut::<4>().0 {
            px[0] = i.wrapping_mul(25); // B
            px[1] = 120; // G
            px[2] = 255u8.saturating_sub(i.wrapping_mul(20)); // R
            px[3] = 255; // X
        }
        let frame =
            Frame::copy(width, height, PixelFormat::Bgrx, (width * 4) as i32, &raw).unwrap();
        assert!(crop_frame_into(&frame, region, &mut cropped));
        mp4_seg.write_frame(&cropped).expect("write MP4 frame");
    }
    let produced_mp4 = mp4_seg.finish().expect("finish MP4");
    assert_eq!(produced_mp4, mp4_path);
    assert!(fs::metadata(&mp4_path).unwrap().len() > 0);

    // 2. Real 2-stage GIF encode (Stage 1 MKV -> Stage 2 palettegen/paletteuse GIF).
    let stage1_path = tmp_dir.join("synthetic_stage1.mkv");
    let gif_path = tmp_dir.join("synthetic.gif");
    let gif_spec = FfmpegJobSpec {
        format: RecordFormat::Gif,
        width: region.width,
        height: region.height,
        fps: 15,
        pixel_format: PixelFormat::Bgrx,
        encoder: "libx264+palettegen".into(),
        audio: ResolvedAudio::default(),
        output_path: stage1_path.clone(),
    };
    let mut gif_seg = FfmpegSegment::spawn(&gif_spec).expect("spawn ffmpeg for GIF stage 1");
    for i in 0..10u8 {
        let mut raw = vec![0u8; (width * height * 4) as usize];
        for px in raw.as_chunks_mut::<4>().0 {
            px[0] = 40;
            px[1] = i.wrapping_mul(25);
            px[2] = 200;
            px[3] = 255;
        }
        let frame =
            Frame::copy(width, height, PixelFormat::Bgrx, (width * 4) as i32, &raw).unwrap();
        assert!(crop_frame_into(&frame, region, &mut cropped));
        gif_seg.write_frame(&cropped).expect("write GIF frame");
    }
    let finished_stage1 = gif_seg.finish().expect("finish GIF stage 1");
    finalize_segments(
        RecordFormat::Gif,
        &[finished_stage1],
        &gif_path,
        &tmp_dir,
        "e2e",
    )
    .expect("finalize 2-pass GIF");

    assert!(!stage1_path.exists(), "temp stage1 mkv must be cleaned up");
    let gif_bytes = fs::read(&gif_path).unwrap();
    assert!(!gif_bytes.is_empty());
    assert!(
        gif_bytes.starts_with(b"GIF89a") || gif_bytes.starts_with(b"GIF87a"),
        "output must be a valid GIF file"
    );

    // 3. Multi-segment MP4 concat (simulating pause/resume with active audio).
    let seg0_path = tmp_dir.join("seg0.mp4");
    let seg1_path = tmp_dir.join("seg1.mp4");
    let merged_path = tmp_dir.join("merged.mp4");
    for (idx, seg_path) in [&seg0_path, &seg1_path].into_iter().enumerate() {
        let spec = FfmpegJobSpec {
            format: RecordFormat::Mp4,
            width: region.width,
            height: region.height,
            fps: 15,
            pixel_format: PixelFormat::Bgrx,
            encoder: "libx264".into(),
            audio: ResolvedAudio::default(),
            output_path: seg_path.clone(),
        };
        let mut seg = FfmpegSegment::spawn(&spec).expect("spawn ffmpeg segment");
        let mut raw = vec![0u8; (width * height * 4) as usize];
        for px in raw.as_chunks_mut::<4>().0 {
            px[0] = if idx == 0 { 220 } else { 30 };
            px[1] = 100;
            px[2] = if idx == 0 { 30 } else { 220 };
            px[3] = 255;
        }
        let frame =
            Frame::copy(width, height, PixelFormat::Bgrx, (width * 4) as i32, &raw).unwrap();
        assert!(crop_frame_into(&frame, region, &mut cropped));
        for _ in 0..4 {
            seg.write_frame(&cropped).expect("write segment frame");
        }
        seg.finish().expect("finish segment");
    }
    finalize_segments(
        RecordFormat::Mp4,
        &[seg0_path.clone(), seg1_path.clone()],
        &merged_path,
        &tmp_dir,
        "concat",
    )
    .expect("concat pause/resume MP4 segments");
    assert!(!seg0_path.exists());
    assert!(!seg1_path.exists());
    assert!(fs::metadata(&merged_path).unwrap().len() > 0);

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn crop_frame_to_rgba_converts_all_pixel_formats_and_crops_accurately() {
    use super::engine::crop_frame_to_rgba;

    let width = 8u32;
    let height = 6u32;
    let region = RecordRegion {
        x: 2,
        y: 1,
        width: 4,
        height: 3,
    };

    let cases = [
        (
            PixelFormat::Bgrx,
            [30u8, 120, 210, 0],
            [210u8, 120, 30, 255],
        ),
        (PixelFormat::Bgra, [30, 120, 210, 180], [210, 120, 30, 180]),
        (PixelFormat::Rgbx, [210, 120, 30, 0], [210, 120, 30, 255]),
        (PixelFormat::Rgba, [210, 120, 30, 180], [210, 120, 30, 180]),
    ];

    for (fmt, raw_px, expected_rgba) in cases {
        let mut raw = vec![0u8; (width * height * 4) as usize];
        for y in 0..height {
            for x in 0..width {
                let idx = ((y * width + x) * 4) as usize;
                let inside = x >= region.x
                    && x < region.x + region.width
                    && y >= region.y
                    && y < region.y + region.height;
                let px = if inside { raw_px } else { [1, 2, 3, 4] };
                raw[idx..idx + 4].copy_from_slice(&px);
            }
        }
        let frame = Frame::copy(width, height, fmt, (width * 4) as i32, &raw).unwrap();
        let img = crop_frame_to_rgba(&frame, region, fmt).expect("snapshot crop should succeed");
        assert_eq!(img.width, region.width);
        assert_eq!(img.height, region.height);
        for y in 0..region.height {
            for x in 0..region.width {
                assert_eq!(
                    img.pixel_at(x, y),
                    Some(expected_rgba),
                    "pixel mismatch for {fmt:?} at ({x}, {y})"
                );
            }
        }

        // Out-of-bounds crop must fail cleanly without panicking.
        let oob = RecordRegion {
            x: 6,
            y: 4,
            width: 4,
            height: 4,
        };
        assert!(crop_frame_to_rgba(&frame, oob, fmt).is_none());
    }
}
