//! Unified in-memory RGBA8 image representation, fast PNG I/O, default naming, and Portal save-as.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Cursor};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::thread;

use ashpd::desktop::file_chooser::{FileFilter, SaveFileRequest};
use skypath_core::RawFrame;
use thiserror::Error;

use crate::geometry::RectI;

/// Errors returned by image manipulation or PNG encoding/decoding.
#[derive(Debug, Error)]
pub enum ImageIoError {
    #[error("invalid image dimensions {width}x{height}")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("pixel buffer length mismatch: expected {expected}, got {actual}")]
    BufferLengthMismatch { expected: usize, actual: usize },
    #[error("PNG encode error: {0}")]
    PngEncode(#[from] png::EncodingError),
    #[error("PNG decode error: {0}")]
    PngDecode(#[from] png::DecodingError),
    #[error("unsupported PNG color type: {0}")]
    UnsupportedColorType(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Tightly packed straight-alpha RGBA8 image (`pixels.len() == width * height * 4`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    /// Construct a validated tightly packed RGBA8 image.
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, ImageIoError> {
        if width == 0 || height == 0 {
            return Err(ImageIoError::InvalidDimensions { width, height });
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(ImageIoError::InvalidDimensions { width, height })?;
        if pixels.len() != expected {
            return Err(ImageIoError::BufferLengthMismatch {
                expected,
                actual: pixels.len(),
            });
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Convert a `skypath_core::RawFrame` into straight RGBA8 pixels.
    pub fn from_raw_frame(raw: &RawFrame) -> Self {
        Self {
            width: raw.width(),
            height: raw.height(),
            pixels: raw.to_rgba(),
        }
    }

    /// Crop this physical-resolution image using a logical rectangle relative to
    /// `(logical_w, logical_h)`, preserving exact physical/logical scaling ratios.
    pub fn crop_logical(&self, logical_w: u32, logical_h: u32, crop: RectI) -> Option<Self> {
        let (x0, y0, x1, y1) =
            logical_rect_to_physical_bounds(self.width, self.height, logical_w, logical_h, crop)?;

        let out_w = x1 - x0;
        let out_h = y1 - y0;
        let src_stride = self.width as usize * 4;
        let dst_stride = out_w as usize * 4;
        let x_off = x0 as usize * 4;
        let mut out = Vec::with_capacity(dst_stride * out_h as usize);

        for y in y0 as usize..y1 as usize {
            let start = y * src_stride + x_off;
            out.extend_from_slice(&self.pixels[start..start + dst_stride]);
        }

        Some(Self {
            width: out_w,
            height: out_h,
            pixels: out,
        })
    }

    /// Splice the physical pixels corresponding to logical `rect` from `src` into `self`.
    ///
    /// Preserves all pixels outside `rect` untouched when dimensions match; falls back to
    /// replacing `self` with `src.clone()` if physical dimensions differ.
    pub fn blit_subrect_from(&mut self, src: &Self, logical_w: u32, logical_h: u32, rect: RectI) {
        splice_logical_rect_into_image(self, src, logical_w, logical_h, rect);
    }

    /// Read a single `[R, G, B, A]` pixel at `(x, y)`.
    pub fn pixel_at(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let idx = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        let slice = self.pixels.get(idx..idx + 4)?;
        Some([slice[0], slice[1], slice[2], slice[3]])
    }

    /// Encode this image to PNG bytes using fast compression for low-latency clipboard/save.
    pub fn encode_png(&self) -> Result<Vec<u8>, ImageIoError> {
        if self.width == 0 || self.height == 0 {
            return Err(ImageIoError::InvalidDimensions {
                width: self.width,
                height: self.height,
            });
        }
        let expected = (self.width as usize)
            .checked_mul(self.height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or(ImageIoError::InvalidDimensions {
                width: self.width,
                height: self.height,
            })?;
        if self.pixels.len() != expected {
            return Err(ImageIoError::BufferLengthMismatch {
                expected,
                actual: self.pixels.len(),
            });
        }

        let mut out = Vec::with_capacity(self.pixels.len() / 2);
        {
            let mut encoder = png::Encoder::new(&mut out, self.width, self.height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_compression(png::Compression::Fast);
            let mut writer = encoder.write_header()?;
            writer.write_image_data(&self.pixels)?;
        }
        Ok(out)
    }

    /// Decode PNG bytes (RGB, RGBA, Grayscale, GrayscaleAlpha, or Indexed) into RGBA8.
    pub fn decode_png(bytes: &[u8]) -> Result<Self, ImageIoError> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info()?;
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf)?;
        let raw = &buf[..info.buffer_size()];

        let pixel_count = (info.width as usize)
            .checked_mul(info.height as usize)
            .ok_or(ImageIoError::InvalidDimensions {
                width: info.width,
                height: info.height,
            })?;

        let pixels = match info.color_type {
            png::ColorType::Rgba => raw.to_vec(),
            png::ColorType::Rgb => {
                let mut out = Vec::with_capacity(pixel_count * 4);
                for &[r, g, b] in raw.as_chunks::<3>().0 {
                    out.extend_from_slice(&[r, g, b, 255]);
                }
                out
            }
            png::ColorType::Grayscale => {
                let mut out = Vec::with_capacity(pixel_count * 4);
                for &g in raw {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                out
            }
            png::ColorType::GrayscaleAlpha => {
                let mut out = Vec::with_capacity(pixel_count * 4);
                for &[g, a] in raw.as_chunks::<2>().0 {
                    out.extend_from_slice(&[g, g, g, a]);
                }
                out
            }
            other => {
                return Err(ImageIoError::UnsupportedColorType(format!("{other:?}")));
            }
        };

        Self::new(info.width, info.height, pixels)
    }

    /// Return a horizontally mirrored copy of this image.
    pub fn flip_horizontal(&self) -> Self {
        let w = self.width as usize;
        let h = self.height as usize;
        let stride = w * 4;
        let mut out = Vec::with_capacity(self.pixels.len());
        for y in 0..h {
            let row = &self.pixels[y * stride..(y + 1) * stride];
            for px in row.as_chunks::<4>().0.iter().rev() {
                out.extend_from_slice(px);
            }
        }
        Self {
            width: self.width,
            height: self.height,
            pixels: out,
        }
    }
}

/// Map a logical rectangle relative to `(logical_w, logical_h)` into clamped physical pixel
/// bounds `(x0, y0, x1, y1)` within `(phys_w, phys_h)`.
///
/// Matches [`RgbaImage::crop_logical`]'s exact floor-start / ceil-end rounding so cropping,
/// pixel splicing, and Live Mode transparent hole punching stay pixel-aligned.
pub fn logical_rect_to_physical_bounds(
    phys_w: u32,
    phys_h: u32,
    logical_w: u32,
    logical_h: u32,
    rect: RectI,
) -> Option<(u32, u32, u32, u32)> {
    if phys_w == 0 || phys_h == 0 || logical_w == 0 || logical_h == 0 || rect.is_empty() {
        return None;
    }

    let bounds = RectI::new(0, 0, logical_w, logical_h);
    let clipped = rect.intersection(bounds)?;

    let map_axis = |offset: u32, span: u32, logical: u32, physical: u32| -> Option<(u32, u32)> {
        let max_idx = physical.saturating_sub(1) as u64;
        let start = ((offset as u64 * physical as u64) / logical as u64).min(max_idx) as u32;
        let end = ((offset as u64 + span as u64) * physical as u64)
            .div_ceil(logical as u64)
            .clamp(start as u64 + 1, physical as u64) as u32;
        (start < end && end <= physical).then_some((start, end))
    };

    let (x0, x1) = map_axis(clipped.x as u32, clipped.w, logical_w, phys_w)?;
    let (y0, y1) = map_axis(clipped.y as u32, clipped.h, logical_h, phys_h)?;
    Some((x0, y0, x1, y1))
}

/// Splice physical pixels covered by logical `rect` from `src` into `dst`.
///
/// When `dst` and `src` have identical physical dimensions, copies only the rows inside `rect`
/// so pixels outside `rect` stay untouched (preventing the Live Mode outside scrim from being
/// captured and double-dimmed). If dimensions differ (e.g. display scale changed), falls back
/// to replacing `dst` with `src.clone()`.
pub fn splice_logical_rect_into_image(
    dst: &mut RgbaImage,
    src: &RgbaImage,
    logical_w: u32,
    logical_h: u32,
    rect: RectI,
) {
    if src.width == 0 || src.height == 0 {
        return;
    }
    if dst.width != src.width || dst.height != src.height {
        *dst = src.clone();
        return;
    }
    let Some((x0, y0, x1, y1)) =
        logical_rect_to_physical_bounds(dst.width, dst.height, logical_w, logical_h, rect)
    else {
        return;
    };

    let expected_len = (dst.width as usize)
        .saturating_mul(dst.height as usize)
        .saturating_mul(4);
    if dst.pixels.len() != expected_len || src.pixels.len() != expected_len {
        *dst = src.clone();
        return;
    }

    let stride = dst.width as usize * 4;
    let x_off = x0 as usize * 4;
    let row_bytes = (x1 - x0) as usize * 4;
    for y in y0 as usize..y1 as usize {
        let start = y * stride + x_off;
        dst.pixels[start..start + row_bytes].copy_from_slice(&src.pixels[start..start + row_bytes]);
    }
}

/// Default directory for silent screenshot saves: `$HOME/Pictures/Scene`.
pub fn default_save_dir() -> PathBuf {
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(home).join("Pictures").join("Scene")
    } else {
        PathBuf::from("Pictures").join("Scene")
    }
}

/// Generate a collision-free silent save path under `$HOME/Pictures/Scene`:
/// `scene-YYYYMMDD-HHMMSS.png` (appending `-1`, `-2`, ... if the same second already exists).
pub fn default_save_path() -> PathBuf {
    let dir = default_save_dir();
    let _ = fs::create_dir_all(&dir);
    let stamp = local_timestamp_compact();
    unique_path_in_dir(&dir, &stamp)
}

/// Suggested filename for Save-As dialogs (`scene-YYYYMMDD-HHMMSS.png`).
pub fn suggested_save_filename() -> String {
    format!("scene-{}.png", local_timestamp_compact())
}

fn unique_path_in_dir(dir: &Path, stamp: &str) -> PathBuf {
    let base = dir.join(format!("scene-{stamp}.png"));
    if !base.exists() {
        return base;
    }
    for n in 1u32.. {
        let candidate = dir.join(format!("scene-{stamp}-{n}.png"));
        if !candidate.exists() {
            return candidate;
        }
    }
    base
}

/// Encode `img` as PNG and save it to `path`, creating parent directories as needed.
pub fn save_png(path: &Path, img: &RgbaImage) -> Result<PathBuf, ImageIoError> {
    let bytes = img.encode_png()?;
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)?;
    Ok(path.to_path_buf())
}

/// Present the XDG `FileChooser` Save-As portal dialog on a background thread and write `png_bytes`
/// if the user picks a destination. Cancellation is silently ignored.
pub fn save_as_dialog(suggested_name: &str, png_bytes: Vec<u8>) {
    let suggested = suggested_name.to_owned();
    let _ = thread::Builder::new()
        .name("scene-save-as".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async move {
                let mut req = SaveFileRequest::default()
                    .title("保存截图")
                    .accept_label("保存")
                    .current_name(suggested.as_str())
                    .filter(
                        FileFilter::new("PNG 图像")
                            .mimetype("image/png")
                            .glob("*.png"),
                    );
                let default_dir = default_save_dir();
                if default_dir.is_dir()
                    && let Ok(with_folder) = req.current_folder(&default_dir)
                {
                    req = with_folder;
                } else {
                    req = SaveFileRequest::default()
                        .title("保存截图")
                        .accept_label("保存")
                        .current_name(suggested.as_str())
                        .filter(
                            FileFilter::new("PNG 图像")
                                .mimetype("image/png")
                                .glob("*.png"),
                        );
                }

                let Ok(handle) = req.send().await else {
                    return;
                };
                let Ok(selected) = handle.response() else {
                    // User cancelled or portal dismissed.
                    return;
                };
                if let Some(uri) = selected.uris().first()
                    && let Some(path) = file_uri_to_path(uri.as_str())
                    && let Err(err) = fs::write(&path, &png_bytes)
                {
                    eprintln!("scene: failed to save file {}: {err}", path.display());
                }
            });
        });
}

/// Decode a `file://` URI (including percent-encoded bytes) into a local [`PathBuf`].
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let raw_path = if let Some(after_host) = rest.strip_prefix("localhost/") {
        format!("/{after_host}")
    } else if rest.starts_with('/') {
        rest.to_owned()
    } else {
        return None;
    };

    let bytes = raw_path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            decoded.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }

    Some(PathBuf::from(OsString::from_vec(decoded)))
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[repr(C)]
struct Tm {
    tm_sec: i32,
    tm_min: i32,
    tm_hour: i32,
    tm_mday: i32,
    tm_mon: i32,
    tm_year: i32,
    tm_wday: i32,
    tm_yday: i32,
    tm_isdst: i32,
    tm_gmtoff: isize,
    tm_zone: *const std::ffi::c_char,
}

unsafe extern "C" {
    fn time(tloc: *mut i64) -> i64;
    fn localtime_r(timep: *const i64, result: *mut Tm) -> *mut Tm;
}

fn local_timestamp_compact() -> String {
    let mut now: i64 = 0;
    let mut tm = std::mem::MaybeUninit::<Tm>::zeroed();
    // SAFETY: `time` and `localtime_r` are thread-safe POSIX C library functions on Linux.
    let ok = unsafe {
        now = time(&mut now);
        !localtime_r(&now, tm.as_mut_ptr()).is_null()
    };
    if ok {
        // SAFETY: `localtime_r` succeeded and initialized `tm`.
        let tm = unsafe { tm.assume_init() };
        format!(
            "{:04}{:02}{:02}-{:02}{:02}{:02}",
            tm.tm_year + 1900,
            tm.tm_mon + 1,
            tm.tm_mday,
            tm.tm_hour,
            tm.tm_min,
            tm.tm_sec
        )
    } else {
        format!("{now}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn sample_image() -> RgbaImage {
        // 4x2 image with distinct pixels.
        let mut pixels = Vec::with_capacity(4 * 2 * 4);
        for y in 0..2u8 {
            for x in 0..4u8 {
                pixels.extend_from_slice(&[x * 40 + 10, y * 100 + 20, x + y * 10, 200 + x * 10]);
            }
        }
        RgbaImage::new(4, 2, pixels).unwrap()
    }

    #[test]
    fn png_encode_decode_lossless_roundtrip() {
        let img = sample_image();
        let encoded = img.encode_png().unwrap();
        assert!(encoded.starts_with(b"\x89PNG\r\n\x1a\n"));

        let decoded = RgbaImage::decode_png(&encoded).unwrap();
        assert_eq!(decoded, img);
        assert_eq!(decoded.pixel_at(2, 1), Some([90, 120, 12, 220]));
        assert_eq!(decoded.pixel_at(4, 0), None);
    }

    #[test]
    fn decode_rgb_grayscale_and_indexed_pngs() {
        // 2x1 RGB PNG.
        let mut rgb_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut rgb_png, 2, 1);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[10, 20, 30, 40, 50, 60]).unwrap();
        }
        let img = RgbaImage::decode_png(&rgb_png).unwrap();
        assert_eq!(img.pixels, vec![10, 20, 30, 255, 40, 50, 60, 255]);

        // 2x1 Grayscale PNG.
        let mut gray_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut gray_png, 2, 1);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[77, 200]).unwrap();
        }
        let img = RgbaImage::decode_png(&gray_png).unwrap();
        assert_eq!(img.pixels, vec![77, 77, 77, 255, 200, 200, 200, 255]);

        // 2x1 Indexed PNG with palette.
        let mut idx_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut idx_png, 2, 1);
            enc.set_color(png::ColorType::Indexed);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_palette(vec![1, 2, 3, 4, 5, 6]);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[0, 1]).unwrap();
        }
        let img = RgbaImage::decode_png(&idx_png).unwrap();
        assert_eq!(img.pixels, vec![1, 2, 3, 255, 4, 5, 6, 255]);
    }

    #[test]
    fn crop_logical_and_flip_horizontal() {
        // Physical 8x6 at 2x scale over logical 4x3.
        let mut pixels = Vec::with_capacity(8 * 6 * 4);
        for y in 0..6u8 {
            for x in 0..8u8 {
                pixels.extend_from_slice(&[x, y, x + y, 255]);
            }
        }
        let img = RgbaImage::new(8, 6, pixels).unwrap();
        let cropped = img.crop_logical(4, 3, RectI::new(1, 1, 2, 1)).unwrap();
        assert_eq!(cropped.width, 4);
        assert_eq!(cropped.height, 2);
        // Physical x in [2, 6), y in [2, 4).
        assert_eq!(cropped.pixel_at(0, 0), Some([2, 2, 4, 255]));
        assert_eq!(cropped.pixel_at(3, 1), Some([5, 3, 8, 255]));

        let flipped = cropped.flip_horizontal();
        assert_eq!(flipped.pixel_at(0, 0), Some([5, 2, 7, 255]));
        assert_eq!(flipped.pixel_at(3, 0), Some([2, 2, 4, 255]));
        assert_eq!(flipped.flip_horizontal(), cropped);
    }

    #[test]
    fn from_raw_frame_and_file_uri_decoding() {
        let frame = Arc::new(
            skypath_core::Frame::copy(
                2,
                1,
                skypath_core::Format::Bgra,
                8,
                &[30, 20, 10, 255, 70, 60, 50, 128],
            )
            .unwrap(),
        );
        let screen = skypath_core::ScreenRect {
            x: 0,
            y: 0,
            width: 2,
            height: 1,
        };
        let raw = frame.to_raw(screen, None).unwrap();
        let img = RgbaImage::from_raw_frame(&raw);
        assert_eq!(img.pixel_at(0, 0), Some([10, 20, 30, 255]));
        assert_eq!(img.pixel_at(1, 0), Some([50, 60, 70, 128]));

        assert_eq!(
            file_uri_to_path("file:///tmp/my%20shot%20%E6%88%AA%E5%9B%BE.png"),
            Some(PathBuf::from("/tmp/my shot 截图.png"))
        );
        assert_eq!(
            file_uri_to_path("file://localhost/tmp/a.png"),
            Some(PathBuf::from("/tmp/a.png"))
        );
        assert_eq!(file_uri_to_path("https://example.com/a.png"), None);
    }

    #[test]
    fn unique_save_path_avoids_same_second_collision() {
        let tmp = env::temp_dir().join(format!("scene-imageio-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let p0 = unique_path_in_dir(&tmp, "20261226-120000");
        assert_eq!(p0, tmp.join("scene-20261226-120000.png"));
        save_png(&p0, &sample_image()).unwrap();

        let p1 = unique_path_in_dir(&tmp, "20261226-120000");
        assert_eq!(p1, tmp.join("scene-20261226-120000-1.png"));
        save_png(&p1, &sample_image()).unwrap();

        let p2 = unique_path_in_dir(&tmp, "20261226-120000");
        assert_eq!(p2, tmp.join("scene-20261226-120000-2.png"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn splice_logical_rect_updates_interior_preserves_exterior_and_handles_full_and_mismatch() {
        // Physical 8x6 over logical 4x3 (2x scale).
        let mut dst_pixels = Vec::with_capacity(8 * 6 * 4);
        let mut src_pixels = Vec::with_capacity(8 * 6 * 4);
        for y in 0..6u8 {
            for x in 0..8u8 {
                dst_pixels.extend_from_slice(&[10, 20, 30, 255]);
                src_pixels.extend_from_slice(&[100 + x, 200 + y, 50, 255]);
            }
        }
        let mut dst = RgbaImage::new(8, 6, dst_pixels).unwrap();
        let src = RgbaImage::new(8, 6, src_pixels).unwrap();

        // Partial rect: logical (1, 1, 2, 1) -> physical x in [2, 6), y in [2, 4).
        splice_logical_rect_into_image(&mut dst, &src, 4, 3, RectI::new(1, 1, 2, 1));

        for y in 0..6u32 {
            for x in 0..8u32 {
                let inside = (2..6).contains(&x) && (2..4).contains(&y);
                let expected = if inside {
                    [100 + x as u8, 200 + y as u8, 50, 255]
                } else {
                    [10, 20, 30, 255]
                };
                assert_eq!(dst.pixel_at(x, y), Some(expected), "mismatch at ({x}, {y})");
            }
        }

        // Full-screen rect updates 100% of dst.
        splice_logical_rect_into_image(&mut dst, &src, 4, 3, RectI::new(0, 0, 4, 3));
        assert_eq!(dst, src);

        // Dimension mismatch falls back cleanly to replacing dst with src.clone().
        let scaled_src = RgbaImage::new(4, 3, vec![77; 4 * 3 * 4]).unwrap();
        dst.blit_subrect_from(&scaled_src, 4, 3, RectI::new(1, 1, 2, 1));
        assert_eq!(dst, scaled_src);
    }
}
