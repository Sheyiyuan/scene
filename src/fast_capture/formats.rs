//! Pure pixel-format conversions (`QImage::Format`, `wl_shm::Format`) and `wl_output::Transform`
//! orientation correction for zero-prompt static screenshot capture.

use wayland_client::protocol::{wl_output, wl_shm};

use crate::image_io::RgbaImage;

use super::FastCaptureError;

/// Qt 6 `QImage::Format` integer constants relevant to `org.kde.KWin.ScreenShot2`.
pub const QIMAGE_FORMAT_RGB32: u32 = 4;
pub const QIMAGE_FORMAT_ARGB32: u32 = 5;
pub const QIMAGE_FORMAT_ARGB32_PREMULTIPLIED: u32 = 6;
pub const QIMAGE_FORMAT_RGB888: u32 = 13;
pub const QIMAGE_FORMAT_RGBX8888: u32 = 16;
pub const QIMAGE_FORMAT_RGBA8888: u32 = 17;
pub const QIMAGE_FORMAT_RGBA8888_PREMULTIPLIED: u32 = 18;
pub const QIMAGE_FORMAT_RGB30: u32 = 20;
pub const QIMAGE_FORMAT_A2RGB30_PREMULTIPLIED: u32 = 21;
pub const QIMAGE_FORMAT_A2BGR30_PREMULTIPLIED: u32 = 24;
pub const QIMAGE_FORMAT_BGR30: u32 = 25;
pub const QIMAGE_FORMAT_BGR888: u32 = 26;
pub const QIMAGE_FORMAT_RGBX64: u32 = 28;
pub const QIMAGE_FORMAT_RGBA64: u32 = 29;
pub const QIMAGE_FORMAT_RGBA64_PREMULTIPLIED: u32 = 30;

#[inline]
fn validate_layout(
    raw_len: usize,
    width: u32,
    height: u32,
    stride: u32,
    bpp: u32,
) -> Result<(usize, usize, usize), FastCaptureError> {
    if width == 0 || height == 0 {
        return Err(FastCaptureError::InvalidDimensions { width, height });
    }
    let min_row_bytes = width
        .checked_mul(bpp)
        .ok_or(FastCaptureError::InvalidDimensions { width, height })?;
    if stride < min_row_bytes {
        return Err(FastCaptureError::InvalidStride { stride, width, bpp });
    }
    let w = width as usize;
    let h = height as usize;
    let s = stride as usize;
    let required = h
        .checked_mul(s)
        .ok_or(FastCaptureError::InvalidDimensions { width, height })?;
    if raw_len < required {
        return Err(FastCaptureError::BufferTooSmall {
            expected: required,
            actual: raw_len,
        });
    }
    let out_len = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or(FastCaptureError::InvalidDimensions { width, height })?;
    Ok((w, s, out_len))
}

#[inline]
fn unpremultiply_u8(c: u8, a: u8) -> u8 {
    if a == 0 {
        0
    } else if a == 255 {
        c
    } else {
        ((u16::from(c) * 255 + u16::from(a) / 2) / u16::from(a)).min(255) as u8
    }
}

#[inline]
fn unpremultiply_u16_to_u8(c: u16, a: u16) -> u8 {
    if a == 0 {
        0
    } else if a == u16::MAX {
        (c >> 8) as u8
    } else {
        let straight =
            ((u32::from(c) * u32::from(u16::MAX) + u32::from(a) / 2) / u32::from(a)).min(65535);
        (straight >> 8) as u8
    }
}

#[inline]
fn scale_10bit_to_u8(v: u32) -> u8 {
    (((v & 0x3ff) * 255 + 511) / 1023) as u8
}

#[inline]
fn unpremultiply_10bit_a2_to_u8(c10: u32, a2: u32) -> u8 {
    match a2 & 0x3 {
        0 => 0,
        3 => scale_10bit_to_u8(c10),
        a => {
            let straight10 = (((c10 & 0x3ff) * 3 + a / 2) / a).min(1023);
            scale_10bit_to_u8(straight10)
        }
    }
}

#[inline]
fn read_u16_le(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}

/// Convert raw Qt `QImage` pixel bytes (from `org.kde.KWin.ScreenShot2`) into a tightly packed
/// straight-alpha [`RgbaImage`].
pub fn qimage_buffer_to_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: u32,
) -> Result<RgbaImage, FastCaptureError> {
    let bpp = match format {
        QIMAGE_FORMAT_RGB888 | QIMAGE_FORMAT_BGR888 => 3,
        QIMAGE_FORMAT_RGB32
        | QIMAGE_FORMAT_ARGB32
        | QIMAGE_FORMAT_ARGB32_PREMULTIPLIED
        | QIMAGE_FORMAT_RGBX8888
        | QIMAGE_FORMAT_RGBA8888
        | QIMAGE_FORMAT_RGBA8888_PREMULTIPLIED
        | QIMAGE_FORMAT_RGB30
        | QIMAGE_FORMAT_A2RGB30_PREMULTIPLIED
        | QIMAGE_FORMAT_A2BGR30_PREMULTIPLIED
        | QIMAGE_FORMAT_BGR30 => 4,
        QIMAGE_FORMAT_RGBX64 | QIMAGE_FORMAT_RGBA64 | QIMAGE_FORMAT_RGBA64_PREMULTIPLIED => 8,
        other => {
            return Err(FastCaptureError::UnsupportedFormat(format!(
                "QImage::Format({other})"
            )));
        }
    };

    let (w, stride_usize, out_len) = validate_layout(raw.len(), width, height, stride, bpp)?;
    let row_bytes = w * bpp as usize;
    let mut out = Vec::with_capacity(out_len);

    for y in 0..height as usize {
        let row = &raw[y * stride_usize..y * stride_usize + row_bytes];
        match format {
            QIMAGE_FORMAT_RGB32 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            QIMAGE_FORMAT_ARGB32 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            }
            QIMAGE_FORMAT_ARGB32_PREMULTIPLIED => {
                for px in row.as_chunks::<4>().0 {
                    let a = px[3];
                    out.extend_from_slice(&[
                        unpremultiply_u8(px[2], a),
                        unpremultiply_u8(px[1], a),
                        unpremultiply_u8(px[0], a),
                        a,
                    ]);
                }
            }
            QIMAGE_FORMAT_RGB888 => {
                for px in row.as_chunks::<3>().0 {
                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            QIMAGE_FORMAT_BGR888 => {
                for px in row.as_chunks::<3>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            QIMAGE_FORMAT_RGBX8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            QIMAGE_FORMAT_RGBA8888 => {
                out.extend_from_slice(row);
            }
            QIMAGE_FORMAT_RGBA8888_PREMULTIPLIED => {
                for px in row.as_chunks::<4>().0 {
                    let a = px[3];
                    out.extend_from_slice(&[
                        unpremultiply_u8(px[0], a),
                        unpremultiply_u8(px[1], a),
                        unpremultiply_u8(px[2], a),
                        a,
                    ]);
                }
            }
            QIMAGE_FORMAT_RGB30 => {
                for px in row.as_chunks::<4>().0 {
                    let word = u32::from_ne_bytes(*px);
                    out.extend_from_slice(&[
                        scale_10bit_to_u8(word >> 20),
                        scale_10bit_to_u8(word >> 10),
                        scale_10bit_to_u8(word),
                        255,
                    ]);
                }
            }
            QIMAGE_FORMAT_A2RGB30_PREMULTIPLIED => {
                for px in row.as_chunks::<4>().0 {
                    let word = u32::from_ne_bytes(*px);
                    let a2 = (word >> 30) & 0x3;
                    let a = (a2 * 85) as u8;
                    let r = unpremultiply_10bit_a2_to_u8(word >> 20, a2);
                    let g = unpremultiply_10bit_a2_to_u8(word >> 10, a2);
                    let b = unpremultiply_10bit_a2_to_u8(word, a2);
                    out.extend_from_slice(&[r, g, b, a]);
                }
            }
            QIMAGE_FORMAT_BGR30 => {
                for px in row.as_chunks::<4>().0 {
                    let word = u32::from_ne_bytes(*px);
                    out.extend_from_slice(&[
                        scale_10bit_to_u8(word),
                        scale_10bit_to_u8(word >> 10),
                        scale_10bit_to_u8(word >> 20),
                        255,
                    ]);
                }
            }
            QIMAGE_FORMAT_A2BGR30_PREMULTIPLIED => {
                for px in row.as_chunks::<4>().0 {
                    let word = u32::from_ne_bytes(*px);
                    let a2 = (word >> 30) & 0x3;
                    let a = (a2 * 85) as u8;
                    let r = unpremultiply_10bit_a2_to_u8(word, a2);
                    let g = unpremultiply_10bit_a2_to_u8(word >> 10, a2);
                    let b = unpremultiply_10bit_a2_to_u8(word >> 20, a2);
                    out.extend_from_slice(&[r, g, b, a]);
                }
            }
            QIMAGE_FORMAT_RGBX64 => {
                for px in row.as_chunks::<8>().0 {
                    let r = (read_u16_le(&px[0..2]) >> 8) as u8;
                    let g = (read_u16_le(&px[2..4]) >> 8) as u8;
                    let b = (read_u16_le(&px[4..6]) >> 8) as u8;
                    out.extend_from_slice(&[r, g, b, 255]);
                }
            }
            QIMAGE_FORMAT_RGBA64 => {
                for px in row.as_chunks::<8>().0 {
                    let r = (read_u16_le(&px[0..2]) >> 8) as u8;
                    let g = (read_u16_le(&px[2..4]) >> 8) as u8;
                    let b = (read_u16_le(&px[4..6]) >> 8) as u8;
                    let a = (read_u16_le(&px[6..8]) >> 8) as u8;
                    out.extend_from_slice(&[r, g, b, a]);
                }
            }
            QIMAGE_FORMAT_RGBA64_PREMULTIPLIED => {
                for px in row.as_chunks::<8>().0 {
                    let r16 = read_u16_le(&px[0..2]);
                    let g16 = read_u16_le(&px[2..4]);
                    let b16 = read_u16_le(&px[4..6]);
                    let a16 = read_u16_le(&px[6..8]);
                    out.extend_from_slice(&[
                        unpremultiply_u16_to_u8(r16, a16),
                        unpremultiply_u16_to_u8(g16, a16),
                        unpremultiply_u16_to_u8(b16, a16),
                        (a16 >> 8) as u8,
                    ]);
                }
            }
            _ => unreachable!(),
        }
    }

    Ok(RgbaImage {
        width,
        height,
        pixels: out,
    })
}

/// Priority rank (lower is more preferred) for selecting a `wl_shm::Format` offered by
/// `ext_image_copy_capture_session_v1::Event::ShmFormat` or `zwlr_screencopy_frame_v1::Event::Buffer`.
/// Returns `None` for unsupported formats.
pub fn wl_shm_format_priority(format: wl_shm::Format) -> Option<u8> {
    match format {
        wl_shm::Format::Xrgb8888 => Some(0),
        wl_shm::Format::Argb8888 => Some(1),
        wl_shm::Format::Xbgr8888 => Some(2),
        wl_shm::Format::Abgr8888 => Some(3),
        wl_shm::Format::Bgrx8888 => Some(4),
        wl_shm::Format::Bgra8888 => Some(5),
        wl_shm::Format::Rgbx8888 => Some(6),
        wl_shm::Format::Rgba8888 => Some(7),
        wl_shm::Format::Xrgb2101010 => Some(8),
        wl_shm::Format::Argb2101010 => Some(9),
        wl_shm::Format::Xbgr2101010 => Some(10),
        wl_shm::Format::Abgr2101010 => Some(11),
        _ => None,
    }
}

/// Convert raw Wayland `wl_shm` pixel bytes into a tightly packed straight-alpha [`RgbaImage`].
///
/// Supports 8-bit (`Argb8888`, `Xrgb8888`, `Abgr8888`, `Xbgr8888`, `Bgra8888`, `Bgrx8888`,
/// `Rgba8888`, `Rgbx8888`) and 10-bit (`Xrgb2101010`, `Argb2101010`, `Xbgr2101010`,
/// `Abgr2101010`) DRM FourCC layouts, and applies vertical inversion when `y_invert` is set.
pub fn wl_shm_buffer_to_rgba(
    raw: &[u8],
    width: u32,
    height: u32,
    stride: u32,
    format: u32,
    y_invert: bool,
) -> Result<RgbaImage, FastCaptureError> {
    let shm_fmt = wl_shm::Format::try_from(format)
        .ok()
        .filter(|&f| wl_shm_format_priority(f).is_some())
        .ok_or_else(|| {
            FastCaptureError::UnsupportedFormat(format!("wl_shm::Format(0x{format:08x})"))
        })?;

    let (w, stride_usize, out_len) = validate_layout(raw.len(), width, height, stride, 4)?;
    let row_bytes = w * 4;
    let mut out = Vec::with_capacity(out_len);
    let h = height as usize;

    for dst_y in 0..h {
        let src_y = if y_invert { h - 1 - dst_y } else { dst_y };
        let row = &raw[src_y * stride_usize..src_y * stride_usize + row_bytes];
        match shm_fmt {
            wl_shm::Format::Xrgb8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            wl_shm::Format::Argb8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            }
            wl_shm::Format::Xbgr8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
            }
            wl_shm::Format::Abgr8888 => {
                out.extend_from_slice(row);
            }
            wl_shm::Format::Bgrx8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[1], px[2], px[3], 255]);
                }
            }
            wl_shm::Format::Bgra8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[1], px[2], px[3], px[0]]);
                }
            }
            wl_shm::Format::Rgbx8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[3], px[2], px[1], 255]);
                }
            }
            wl_shm::Format::Rgba8888 => {
                for px in row.as_chunks::<4>().0 {
                    out.extend_from_slice(&[px[3], px[2], px[1], px[0]]);
                }
            }
            wl_shm::Format::Xrgb2101010 => {
                for px in row.as_chunks::<4>().0 {
                    let word = u32::from_ne_bytes(*px);
                    out.extend_from_slice(&[
                        scale_10bit_to_u8(word >> 20),
                        scale_10bit_to_u8(word >> 10),
                        scale_10bit_to_u8(word),
                        255,
                    ]);
                }
            }
            wl_shm::Format::Argb2101010 => {
                for px in row.as_chunks::<4>().0 {
                    let word = u32::from_ne_bytes(*px);
                    let a = (((word >> 30) & 0x3) * 85) as u8;
                    out.extend_from_slice(&[
                        scale_10bit_to_u8(word >> 20),
                        scale_10bit_to_u8(word >> 10),
                        scale_10bit_to_u8(word),
                        a,
                    ]);
                }
            }
            wl_shm::Format::Xbgr2101010 => {
                for px in row.as_chunks::<4>().0 {
                    let word = u32::from_ne_bytes(*px);
                    out.extend_from_slice(&[
                        scale_10bit_to_u8(word),
                        scale_10bit_to_u8(word >> 10),
                        scale_10bit_to_u8(word >> 20),
                        255,
                    ]);
                }
            }
            wl_shm::Format::Abgr2101010 => {
                for px in row.as_chunks::<4>().0 {
                    let word = u32::from_ne_bytes(*px);
                    let a = (((word >> 30) & 0x3) * 85) as u8;
                    out.extend_from_slice(&[
                        scale_10bit_to_u8(word),
                        scale_10bit_to_u8(word >> 10),
                        scale_10bit_to_u8(word >> 20),
                        a,
                    ]);
                }
            }
            _ => unreachable!(),
        }
    }

    Ok(RgbaImage {
        width,
        height,
        pixels: out,
    })
}

/// Undo a `wl_output::Transform` on a raw scanout framebuffer so rotated or mirrored monitors
/// appear upright in logical desktop orientation.
///
/// In Wayland, `wl_output::Transform` describes an optional horizontal flip followed by a
/// counter-clockwise rotation applied when presenting to the physical panel. The inverse applied
/// here maps scanout buffer coordinates back to upright logical desktop coordinates.
pub fn apply_output_transform(img: RgbaImage, transform: wl_output::Transform) -> RgbaImage {
    if matches!(transform, wl_output::Transform::Normal) || img.width == 0 || img.height == 0 {
        return img;
    }

    let sw = img.width as usize;
    let sh = img.height as usize;
    let swaps_axes = matches!(
        transform,
        wl_output::Transform::_90
            | wl_output::Transform::_270
            | wl_output::Transform::Flipped90
            | wl_output::Transform::Flipped270
    );
    let (dw, dh) = if swaps_axes { (sh, sw) } else { (sw, sh) };
    let mut out = vec![0u8; dw * dh * 4];

    for dy in 0..dh {
        for dx in 0..dw {
            let (sx, sy) = match transform {
                wl_output::Transform::Normal => (dx, dy),
                wl_output::Transform::_90 => (dy, sh - 1 - dx),
                wl_output::Transform::_180 => (sw - 1 - dx, sh - 1 - dy),
                wl_output::Transform::_270 => (sw - 1 - dy, dx),
                wl_output::Transform::Flipped => (sw - 1 - dx, dy),
                wl_output::Transform::Flipped90 => (dy, dx),
                wl_output::Transform::Flipped180 => (dx, sh - 1 - dy),
                wl_output::Transform::Flipped270 => (sw - 1 - dy, sh - 1 - dx),
                _ => (dx, dy),
            };
            let src_idx = (sy * sw + sx) * 4;
            let dst_idx = (dy * dw + dx) * 4;
            out[dst_idx..dst_idx + 4].copy_from_slice(&img.pixels[src_idx..src_idx + 4]);
        }
    }

    RgbaImage {
        width: dw as u32,
        height: dh as u32,
        pixels: out,
    }
}
