use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};

use skypath_core::{DisplayInfo, ScreenRect};
use wayland_client::protocol::{wl_output, wl_shm};
use zbus::zvariant::OwnedValue;

use crate::{config::CaptureBackendPreference, geometry::MonitorRect, image_io::RgbaImage};

use super::{
    FastCaptureError, FastCaptureRouter, FastDisplayFrame, FastOutputTarget, StaticCaptureBackend,
    ext_image_copy::choose_preferred_shm_format,
    formats::{
        QIMAGE_FORMAT_A2BGR30_PREMULTIPLIED, QIMAGE_FORMAT_A2RGB30_PREMULTIPLIED,
        QIMAGE_FORMAT_ARGB32, QIMAGE_FORMAT_ARGB32_PREMULTIPLIED, QIMAGE_FORMAT_BGR30,
        QIMAGE_FORMAT_BGR888, QIMAGE_FORMAT_RGB30, QIMAGE_FORMAT_RGB32, QIMAGE_FORMAT_RGB888,
        QIMAGE_FORMAT_RGBA64, QIMAGE_FORMAT_RGBA64_PREMULTIPLIED, QIMAGE_FORMAT_RGBA8888,
        QIMAGE_FORMAT_RGBA8888_PREMULTIPLIED, QIMAGE_FORMAT_RGBX64, QIMAGE_FORMAT_RGBX8888,
        apply_output_transform, qimage_buffer_to_rgba, wl_shm_buffer_to_rgba,
    },
    kwin_screenshot2::{parse_kwin_metadata, read_pipe_bounded},
};

fn dummy_target() -> FastOutputTarget {
    FastOutputTarget {
        name: "DP-1".to_owned(),
        rect: MonitorRect::new(0, 0, 1920, 1080),
        logical_w: 1920,
        logical_h: 1080,
        scale: 1.5,
    }
}

fn dummy_frame(idx: usize) -> FastDisplayFrame {
    FastDisplayFrame {
        output_index: idx,
        display: DisplayInfo {
            index: idx as u32,
            rect: ScreenRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            pixel_width: 2,
            pixel_height: 2,
            scale: 1.5,
            primary: idx == 0,
        },
        image: RgbaImage::new(2, 2, vec![255; 16]).unwrap(),
    }
}

#[test]
fn qimage_8bit_formats_and_unpremultiply() {
    // RGB32 (4): [B, G, R, X] -> force alpha 255
    let img = qimage_buffer_to_rgba(&[30, 20, 10, 0], 1, 1, 4, QIMAGE_FORMAT_RGB32).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([10, 20, 30, 255]));

    // ARGB32 (5): [B, G, R, A] straight
    let img = qimage_buffer_to_rgba(&[30, 20, 10, 128], 1, 1, 4, QIMAGE_FORMAT_ARGB32).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([10, 20, 30, 128]));

    // ARGB32_Premultiplied (6): [B*a, G*a, R*a, A] -> un-premultiplied
    // Premultiplied (R=100, G=50, B=0, A=128) => straight approx (199, 100, 0, 128)
    let img = qimage_buffer_to_rgba(
        &[0, 50, 100, 128, 10, 20, 30, 0],
        2,
        1,
        8,
        QIMAGE_FORMAT_ARGB32_PREMULTIPLIED,
    )
    .unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([199, 100, 0, 128]));
    assert_eq!(img.pixel_at(1, 0), Some([0, 0, 0, 0]));

    // RGB888 (13): 3 bytes [R, G, B]
    let img =
        qimage_buffer_to_rgba(&[11, 22, 33, 44, 55, 66], 2, 1, 6, QIMAGE_FORMAT_RGB888).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([11, 22, 33, 255]));
    assert_eq!(img.pixel_at(1, 0), Some([44, 55, 66, 255]));

    // BGR888 (26): 3 bytes [B, G, R]
    let img = qimage_buffer_to_rgba(&[33, 22, 11], 1, 1, 3, QIMAGE_FORMAT_BGR888).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([11, 22, 33, 255]));

    // RGBX8888 (16): [R, G, B, X] -> force alpha 255
    let img = qimage_buffer_to_rgba(&[12, 34, 56, 7], 1, 1, 4, QIMAGE_FORMAT_RGBX8888).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([12, 34, 56, 255]));

    // RGBA8888 (17): straight passthrough
    let img = qimage_buffer_to_rgba(&[12, 34, 56, 78], 1, 1, 4, QIMAGE_FORMAT_RGBA8888).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([12, 34, 56, 78]));

    // RGBA8888_Premultiplied (18): un-premultiplied
    let img = qimage_buffer_to_rgba(
        &[100, 50, 25, 128],
        1,
        1,
        4,
        QIMAGE_FORMAT_RGBA8888_PREMULTIPLIED,
    )
    .unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([199, 100, 50, 128]));
}

fn pack_2101010(a2: u32, hi10: u32, mid10: u32, lo10: u32) -> u32 {
    ((a2 & 0x3) << 30) | ((hi10 & 0x3ff) << 20) | ((mid10 & 0x3ff) << 10) | (lo10 & 0x3ff)
}

#[test]
fn qimage_10bit_and_16bit_hdr_formats() {
    // Format_RGB30 (20): A(2) R(10) G(10) B(10)
    let word_rgb30 = pack_2101010(3, 1023, 512, 0);
    let img =
        qimage_buffer_to_rgba(&word_rgb30.to_ne_bytes(), 1, 1, 4, QIMAGE_FORMAT_RGB30).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([255, 128, 0, 255]));

    // Format_A2RGB30_Premultiplied (21): a2=3 (255)
    let img = qimage_buffer_to_rgba(
        &word_rgb30.to_ne_bytes(),
        1,
        1,
        4,
        QIMAGE_FORMAT_A2RGB30_PREMULTIPLIED,
    )
    .unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([255, 128, 0, 255]));

    // Format_BGR30 (25): A(2) B(10) G(10) R(10)
    let word_bgr30 = pack_2101010(0, 1023, 512, 256);
    let img =
        qimage_buffer_to_rgba(&word_bgr30.to_ne_bytes(), 1, 1, 4, QIMAGE_FORMAT_BGR30).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([64, 128, 255, 255]));

    // Format_A2BGR30_Premultiplied (24): a2=2 (170), r_pre=341, g_pre=512
    let word_a2bgr30 = pack_2101010(2, 0, 512, 341);
    let img = qimage_buffer_to_rgba(
        &word_a2bgr30.to_ne_bytes(),
        1,
        1,
        4,
        QIMAGE_FORMAT_A2BGR30_PREMULTIPLIED,
    )
    .unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([128, 191, 0, 170]));

    // Format_RGBX64 (28) & RGBA64 (29) & RGBA64_Premultiplied (30)
    let mut hdr_bytes = Vec::new();
    for ch in [0xAB00u16, 0xCD00u16, 0xEF00u16, 0x8000u16] {
        hdr_bytes.extend_from_slice(&ch.to_le_bytes());
    }
    let img = qimage_buffer_to_rgba(&hdr_bytes, 1, 1, 8, QIMAGE_FORMAT_RGBX64).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([0xAB, 0xCD, 0xEF, 255]));

    let img = qimage_buffer_to_rgba(&hdr_bytes, 1, 1, 8, QIMAGE_FORMAT_RGBA64).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([0xAB, 0xCD, 0xEF, 0x80]));

    let mut hdr_pre = Vec::new();
    for ch in [0x4000u16, 0x2000u16, 0x0000u16, 0x8000u16] {
        hdr_pre.extend_from_slice(&ch.to_le_bytes());
    }
    let img = qimage_buffer_to_rgba(&hdr_pre, 1, 1, 8, QIMAGE_FORMAT_RGBA64_PREMULTIPLIED).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([0x80, 0x40, 0x00, 0x80]));
}

#[test]
fn qimage_stride_padding_and_error_validation() {
    // 2x2 RGB888 with 8-byte stride (2 bytes padding per row).
    let raw = vec![
        1, 2, 3, 4, 5, 6, 0xFF, 0xFF, // row 0 + 2 pad bytes
        7, 8, 9, 10, 11, 12, 0xAA, 0xBB, // row 1 + 2 pad bytes
    ];
    let img = qimage_buffer_to_rgba(&raw, 2, 2, 8, QIMAGE_FORMAT_RGB888).unwrap();
    assert_eq!(img.pixel_at(0, 0), Some([1, 2, 3, 255]));
    assert_eq!(img.pixel_at(1, 0), Some([4, 5, 6, 255]));
    assert_eq!(img.pixel_at(0, 1), Some([7, 8, 9, 255]));
    assert_eq!(img.pixel_at(1, 1), Some([10, 11, 12, 255]));

    // Zero dimension rejected.
    assert!(matches!(
        qimage_buffer_to_rgba(&raw, 0, 2, 8, QIMAGE_FORMAT_RGB32),
        Err(FastCaptureError::InvalidDimensions { .. })
    ));
    // Stride smaller than width * bpp rejected.
    assert!(matches!(
        qimage_buffer_to_rgba(&raw, 2, 2, 4, QIMAGE_FORMAT_RGB32),
        Err(FastCaptureError::InvalidStride { .. })
    ));
    // Truncated buffer rejected without panic.
    assert!(matches!(
        qimage_buffer_to_rgba(&raw[..10], 2, 2, 8, QIMAGE_FORMAT_RGB32),
        Err(FastCaptureError::BufferTooSmall { .. })
    ));
    // Unknown format rejected.
    assert!(matches!(
        qimage_buffer_to_rgba(&raw, 1, 1, 4, 999),
        Err(FastCaptureError::UnsupportedFormat(_))
    ));
}

#[test]
fn wl_shm_formats_and_y_invert() {
    // 1x2 Xrgb8888 with row 0 = blue, row 1 = red.
    let raw = [
        200, 10, 5, 0, // row 0: B=200, G=10, R=5, X=0
        15, 25, 240, 0, // row 1: B=15, G=25, R=240, X=0
    ];
    let normal =
        wl_shm_buffer_to_rgba(&raw, 1, 2, 4, u32::from(wl_shm::Format::Xrgb8888), false).unwrap();
    assert_eq!(normal.pixel_at(0, 0), Some([5, 10, 200, 255]));
    assert_eq!(normal.pixel_at(0, 1), Some([240, 25, 15, 255]));

    let inverted =
        wl_shm_buffer_to_rgba(&raw, 1, 2, 4, u32::from(wl_shm::Format::Xrgb8888), true).unwrap();
    assert_eq!(inverted.pixel_at(0, 0), Some([240, 25, 15, 255]));
    assert_eq!(inverted.pixel_at(0, 1), Some([5, 10, 200, 255]));

    // Argb8888 preserves alpha.
    let argb = wl_shm_buffer_to_rgba(
        &[30, 20, 10, 120],
        1,
        1,
        4,
        u32::from(wl_shm::Format::Argb8888),
        false,
    )
    .unwrap();
    assert_eq!(argb.pixel_at(0, 0), Some([10, 20, 30, 120]));

    // Abgr8888 is memory-order [R, G, B, A].
    let abgr = wl_shm_buffer_to_rgba(
        &[10, 20, 30, 180],
        1,
        1,
        4,
        u32::from(wl_shm::Format::Abgr8888),
        false,
    )
    .unwrap();
    assert_eq!(abgr.pixel_at(0, 0), Some([10, 20, 30, 180]));

    // Xrgb2101010 10-bit panel.
    let word = pack_2101010(0, 1023, 512, 0);
    let ten_bit = wl_shm_buffer_to_rgba(
        &word.to_ne_bytes(),
        1,
        1,
        4,
        u32::from(wl_shm::Format::Xrgb2101010),
        false,
    )
    .unwrap();
    assert_eq!(ten_bit.pixel_at(0, 0), Some([255, 128, 0, 255]));

    // Unsupported format rejected.
    assert!(matches!(
        wl_shm_buffer_to_rgba(&raw, 1, 1, 4, 0xDEAD_BEEF, false),
        Err(FastCaptureError::UnsupportedFormat(_))
    ));
}

#[test]
fn apply_output_transform_all_orientations() {
    // 2x3 image with unique pixels encoded as [x, y, 0, 255]:
    // (0,0)=A  (1,0)=B
    // (0,1)=C  (1,1)=D
    // (0,2)=E  (1,2)=F
    let mut pixels = Vec::new();
    for y in 0..3u8 {
        for x in 0..2u8 {
            pixels.extend_from_slice(&[x, y, 0, 255]);
        }
    }
    let src = RgbaImage::new(2, 3, pixels).unwrap();

    // Normal: unchanged.
    assert_eq!(
        apply_output_transform(src.clone(), wl_output::Transform::Normal),
        src
    );

    // _90 (90 deg CW inverse): 3x2, (0,0)=E(0,2), (2,0)=A(0,0), (0,1)=F(1,2), (2,1)=B(1,0).
    let r90 = apply_output_transform(src.clone(), wl_output::Transform::_90);
    assert_eq!((r90.width, r90.height), (3, 2));
    assert_eq!(r90.pixel_at(0, 0), Some([0, 2, 0, 255]));
    assert_eq!(r90.pixel_at(2, 0), Some([0, 0, 0, 255]));
    assert_eq!(r90.pixel_at(0, 1), Some([1, 2, 0, 255]));
    assert_eq!(r90.pixel_at(2, 1), Some([1, 0, 0, 255]));

    // _180: 2x3, (0,0)=F(1,2), (1,2)=A(0,0).
    let r180 = apply_output_transform(src.clone(), wl_output::Transform::_180);
    assert_eq!((r180.width, r180.height), (2, 3));
    assert_eq!(r180.pixel_at(0, 0), Some([1, 2, 0, 255]));
    assert_eq!(r180.pixel_at(1, 2), Some([0, 0, 0, 255]));

    // _270 (90 deg CCW inverse): 3x2, (0,0)=B(1,0), (2,0)=F(1,2), (0,1)=A(0,0), (2,1)=E(0,2).
    let r270 = apply_output_transform(src.clone(), wl_output::Transform::_270);
    assert_eq!((r270.width, r270.height), (3, 2));
    assert_eq!(r270.pixel_at(0, 0), Some([1, 0, 0, 255]));
    assert_eq!(r270.pixel_at(2, 0), Some([1, 2, 0, 255]));
    assert_eq!(r270.pixel_at(0, 1), Some([0, 0, 0, 255]));
    assert_eq!(r270.pixel_at(2, 1), Some([0, 2, 0, 255]));

    // Flipped (horizontal mirror): (0,0)=B(1,0), (1,0)=A(0,0).
    let fl = apply_output_transform(src.clone(), wl_output::Transform::Flipped);
    assert_eq!((fl.width, fl.height), (2, 3));
    assert_eq!(fl.pixel_at(0, 0), Some([1, 0, 0, 255]));
    assert_eq!(fl.pixel_at(1, 0), Some([0, 0, 0, 255]));

    // Applying _90 followed by _270 restores the exact original image.
    let roundtrip = apply_output_transform(r90, wl_output::Transform::_270);
    assert_eq!(roundtrip, src);

    // Flipped90, Flipped180, Flipped270 dimensions and corner checks.
    let f90 = apply_output_transform(src.clone(), wl_output::Transform::Flipped90);
    assert_eq!((f90.width, f90.height), (3, 2));
    assert_eq!(f90.pixel_at(0, 0), Some([0, 0, 0, 255]));
    assert_eq!(f90.pixel_at(2, 1), Some([1, 2, 0, 255]));

    let f180 = apply_output_transform(src.clone(), wl_output::Transform::Flipped180);
    assert_eq!((f180.width, f180.height), (2, 3));
    assert_eq!(f180.pixel_at(0, 0), Some([0, 2, 0, 255]));
    assert_eq!(f180.pixel_at(1, 2), Some([1, 0, 0, 255]));

    let f270 = apply_output_transform(src, wl_output::Transform::Flipped270);
    assert_eq!((f270.width, f270.height), (3, 2));
    assert_eq!(f270.pixel_at(0, 0), Some([1, 2, 0, 255]));
    assert_eq!(f270.pixel_at(2, 1), Some([0, 0, 0, 255]));
}

#[test]
fn ext_image_copy_shm_format_selection_prefers_supported_formats() {
    assert_eq!(choose_preferred_shm_format(&[]), None);
    assert_eq!(choose_preferred_shm_format(&[wl_shm::Format::Rgb565]), None);
    assert_eq!(
        choose_preferred_shm_format(&[
            wl_shm::Format::Rgb565,
            wl_shm::Format::Abgr2101010,
            wl_shm::Format::Abgr8888,
            wl_shm::Format::Argb8888,
        ]),
        Some(wl_shm::Format::Argb8888)
    );
    assert_eq!(
        choose_preferred_shm_format(&[wl_shm::Format::Abgr8888, wl_shm::Format::Xrgb8888]),
        Some(wl_shm::Format::Xrgb8888)
    );
}

#[test]
fn router_priority_caching_preferences_and_reset() {
    let targets = [dummy_target()];
    let ext_calls = AtomicUsize::new(0);
    let wlr_calls = AtomicUsize::new(0);
    let kwin_calls = AtomicUsize::new(0);
    let mut router = FastCaptureRouter::new();

    // 1. Auto: ext unavailable -> wlr unavailable -> falls through to KWin and caches both.
    let res = router.capture_static_with(
        &targets,
        false,
        CaptureBackendPreference::Auto,
        |_, _| {
            ext_calls.fetch_add(1, Ordering::SeqCst);
            Err(FastCaptureError::Unavailable(
                "ext not advertised".to_owned(),
            ))
        },
        |_, _| {
            wlr_calls.fetch_add(1, Ordering::SeqCst);
            Err(FastCaptureError::Unavailable(
                "wlr not advertised".to_owned(),
            ))
        },
        |_, _| {
            kwin_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
    );
    assert_eq!(
        res.map(|(b, f)| (b, f.len())),
        Some((StaticCaptureBackend::KwinScreenShot2, 1))
    );
    assert_eq!(
        router.last_backend(),
        Some(StaticCaptureBackend::KwinScreenShot2)
    );
    assert_eq!(ext_calls.load(Ordering::SeqCst), 1);
    assert_eq!(wlr_calls.load(Ordering::SeqCst), 1);
    assert_eq!(kwin_calls.load(Ordering::SeqCst), 1);

    // 2. Second Auto call skips both ext and wlr completely (0ms overhead) and calls KWin directly.
    let res2 = router.capture_static_with(
        &targets,
        true,
        CaptureBackendPreference::Auto,
        |_, _| {
            ext_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            wlr_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            kwin_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
    );
    assert_eq!(
        res2.map(|(b, _)| b),
        Some(StaticCaptureBackend::KwinScreenShot2)
    );
    assert_eq!(ext_calls.load(Ordering::SeqCst), 1);
    assert_eq!(wlr_calls.load(Ordering::SeqCst), 1);
    assert_eq!(kwin_calls.load(Ordering::SeqCst), 2);

    // 3. Portal preference bypasses all fast backends immediately.
    let res_portal = router.capture_static_with(
        &targets,
        false,
        CaptureBackendPreference::Portal,
        |_, _| {
            ext_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            wlr_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            kwin_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
    );
    assert!(res_portal.is_none());
    assert_eq!(ext_calls.load(Ordering::SeqCst), 1);
    assert_eq!(wlr_calls.load(Ordering::SeqCst), 1);
    assert_eq!(kwin_calls.load(Ordering::SeqCst), 2);

    // 4. reset_cache() re-enables ext probing; ext now wins priority over wlr and KWin.
    router.reset_cache();
    let res3 = router.capture_static_with(
        &targets,
        false,
        CaptureBackendPreference::Auto,
        |_, _| {
            ext_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            wlr_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            kwin_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
    );
    assert_eq!(
        res3.map(|(b, _)| b),
        Some(StaticCaptureBackend::ExtImageCopy)
    );
    assert_eq!(
        StaticCaptureBackend::ExtImageCopy.label(),
        "ext-image-copy-capture"
    );
    assert_eq!(ext_calls.load(Ordering::SeqCst), 2);
    assert_eq!(wlr_calls.load(Ordering::SeqCst), 1);
    assert_eq!(kwin_calls.load(Ordering::SeqCst), 2);

    // 5. Auto: transient ext failure falls through to wlr without caching ext_unavailable.
    let res4 = router.capture_static_with(
        &targets,
        false,
        CaptureBackendPreference::Auto,
        |_, _| {
            ext_calls.fetch_add(1, Ordering::SeqCst);
            Err(FastCaptureError::Failed("session stopped".to_owned()))
        },
        |_, _| {
            wlr_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            kwin_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
    );
    assert_eq!(
        res4.map(|(b, _)| b),
        Some(StaticCaptureBackend::WlrScreencopy)
    );
    assert_eq!(ext_calls.load(Ordering::SeqCst), 3);
    assert_eq!(wlr_calls.load(Ordering::SeqCst), 2);
    assert_eq!(kwin_calls.load(Ordering::SeqCst), 2);

    // 6. Explicit Ext preference skips wlr/kwin and caches ext_unavailable on Unavailable.
    let res_ext_only = router.capture_static_with(
        &targets,
        false,
        CaptureBackendPreference::Ext,
        |_, _| {
            ext_calls.fetch_add(1, Ordering::SeqCst);
            Err(FastCaptureError::Unavailable("not advertised".to_owned()))
        },
        |_, _| {
            wlr_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            kwin_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
    );
    assert!(res_ext_only.is_none());
    assert_eq!(ext_calls.load(Ordering::SeqCst), 4);
    assert_eq!(wlr_calls.load(Ordering::SeqCst), 2);
    assert_eq!(kwin_calls.load(Ordering::SeqCst), 2);

    // Subsequent Ext call incurs 0 probes due to cached ext_unavailable.
    let res_ext_cached = router.capture_static_with(
        &targets,
        false,
        CaptureBackendPreference::Ext,
        |_, _| {
            ext_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| Ok(vec![dummy_frame(0)]),
        |_, _| Ok(vec![dummy_frame(0)]),
    );
    assert!(res_ext_cached.is_none());
    assert_eq!(ext_calls.load(Ordering::SeqCst), 4);

    // 7. Explicit Kwin preference skips ext and wlr even when available.
    router.reset_cache();
    let res_kwin_only = router.capture_static_with(
        &targets,
        false,
        CaptureBackendPreference::Kwin,
        |_, _| {
            ext_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            wlr_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
        |_, _| {
            kwin_calls.fetch_add(1, Ordering::SeqCst);
            Err(FastCaptureError::Unavailable("unauthorized".to_owned()))
        },
    );
    assert!(res_kwin_only.is_none());
    assert_eq!(ext_calls.load(Ordering::SeqCst), 4);
    assert_eq!(wlr_calls.load(Ordering::SeqCst), 2);
    assert_eq!(kwin_calls.load(Ordering::SeqCst), 3);

    // 8. KWin Unauthorized is cached: subsequent Kwin calls incur 0 D-Bus calls.
    let res_kwin_cached = router.capture_static_with(
        &targets,
        false,
        CaptureBackendPreference::Kwin,
        |_, _| Ok(vec![dummy_frame(0)]),
        |_, _| Ok(vec![dummy_frame(0)]),
        |_, _| {
            kwin_calls.fetch_add(1, Ordering::SeqCst);
            Ok(vec![dummy_frame(0)])
        },
    );
    assert!(res_kwin_cached.is_none());
    assert_eq!(kwin_calls.load(Ordering::SeqCst), 3);

    // 9. When all three fast backends are unavailable, Auto returns None (ScreenCast fallback).
    router.reset_cache();
    let res_all_unavail = router.capture_static_with(
        &targets,
        false,
        CaptureBackendPreference::Auto,
        |_, _| Err(FastCaptureError::Unavailable("no ext".to_owned())),
        |_, _| Err(FastCaptureError::Unavailable("no wlr".to_owned())),
        |_, _| Err(FastCaptureError::Unavailable("no kwin".to_owned())),
    );
    assert!(res_all_unavail.is_none());
}

#[test]
fn kwin_metadata_parsing_and_pipe_draining() {
    let mut meta: HashMap<String, OwnedValue> = HashMap::new();
    meta.insert("width".to_owned(), OwnedValue::from(3840u32));
    meta.insert("height".to_owned(), OwnedValue::from(2160i32));
    meta.insert("stride".to_owned(), OwnedValue::from(15360u32));
    meta.insert("format".to_owned(), OwnedValue::from(QIMAGE_FORMAT_RGB32));
    meta.insert("scale".to_owned(), OwnedValue::from(2.0f64));

    let parsed = parse_kwin_metadata(&meta).unwrap();
    assert_eq!(parsed.width, 3840);
    assert_eq!(parsed.height, 2160);
    assert_eq!(parsed.stride, 15360);
    assert_eq!(parsed.format, QIMAGE_FORMAT_RGB32);
    assert_eq!(parsed.scale, Some(2.0));

    // Concurrent pipe draining with payload larger than 64 KiB Linux pipe capacity (256 KiB).
    let payload: Vec<u8> = (0..(256 * 1024)).map(|i| (i % 251) as u8).collect();
    let (reader, mut writer) = std::io::pipe().unwrap();
    let handle = std::thread::spawn(move || read_pipe_bounded(reader, 512 * 1024));
    writer.write_all(&payload).unwrap();
    drop(writer);
    let received = handle.join().unwrap().unwrap();
    assert_eq!(received, payload);

    // Pipe exceeding safety cap fails cleanly.
    let (reader2, mut writer2) = std::io::pipe().unwrap();
    let handle2 = std::thread::spawn(move || read_pipe_bounded(reader2, 16));
    let _ = writer2.write_all(&[0u8; 32]);
    drop(writer2);
    assert!(handle2.join().unwrap().is_err());
}
