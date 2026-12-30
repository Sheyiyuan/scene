//! Zero-prompt KDE Plasma 6 static capture backend (`org.kde.KWin.ScreenShot2`).
//!
//! Invokes `CaptureScreen(name, options, pipe)` over the session D-Bus with concurrent pipe
//! draining on a worker thread so large 4K/5K/HDR frames never deadlock the 64 KiB Linux pipe
//! buffer.

use std::collections::HashMap;
use std::io::Read;
use std::thread;

use skypath_core::{DisplayInfo, ScreenRect};
use zbus::{
    blocking::{Connection, Proxy},
    zvariant::{Fd, OwnedValue, Value},
};

use super::{FastCaptureError, FastDisplayFrame, FastOutputTarget, formats::qimage_buffer_to_rgba};

const KWIN_DESTINATION: &str = "org.kde.KWin";
const KWIN_SCREENSHOT2_PATH: &str = "/org/kde/KWin/ScreenShot2";
const KWIN_SCREENSHOT2_IFACE: &str = "org.kde.KWin.ScreenShot2";
/// Safety cap for raw uncompressed frames read from the KWin pipe (256 MiB covers up to 8K 32-bit
/// and 5K 64-bit HDR displays while protecting against malformed/runaway streams).
const MAX_KWIN_FRAME_BYTES: usize = 256 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct KwinFrameMeta {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub format: u32,
    pub scale: Option<f64>,
}

pub(crate) fn read_pipe_bounded(
    reader: impl Read,
    max_bytes: usize,
) -> Result<Vec<u8>, FastCaptureError> {
    let mut buf = Vec::new();
    let limit = (max_bytes as u64).saturating_add(1);
    reader
        .take(limit)
        .read_to_end(&mut buf)
        .map_err(|e| FastCaptureError::Failed(format!("KWin pipe read failed: {e}")))?;
    if buf.len() > max_bytes {
        return Err(FastCaptureError::Failed(format!(
            "KWin frame exceeded safety limit ({max_bytes} bytes)"
        )));
    }
    Ok(buf)
}

fn value_as_u32(val: &OwnedValue) -> Option<u32> {
    match &**val {
        Value::U32(v) => Some(*v),
        Value::I32(v) => u32::try_from(*v).ok(),
        Value::U64(v) => u32::try_from(*v).ok(),
        Value::I64(v) => u32::try_from(*v).ok(),
        Value::U16(v) => Some(u32::from(*v)),
        Value::I16(v) => u32::try_from(*v).ok(),
        _ => None,
    }
}

fn value_as_f64(val: &OwnedValue) -> Option<f64> {
    match &**val {
        Value::F64(v) => Some(*v),
        Value::U32(v) => Some(f64::from(*v)),
        Value::I32(v) => Some(f64::from(*v)),
        _ => None,
    }
}

pub(crate) fn parse_kwin_metadata(
    meta: &HashMap<String, OwnedValue>,
) -> Result<KwinFrameMeta, FastCaptureError> {
    let get_u32 = |key: &str| -> Result<u32, FastCaptureError> {
        meta.get(key)
            .and_then(value_as_u32)
            .ok_or_else(|| FastCaptureError::Failed(format!("missing or invalid '{key}' metadata")))
    };
    let width = get_u32("width")?;
    let height = get_u32("height")?;
    let stride = get_u32("stride")?;
    let format = get_u32("format")?;
    let scale = meta
        .get("scale")
        .and_then(value_as_f64)
        .filter(|s| s.is_finite() && *s > 0.1);
    Ok(KwinFrameMeta {
        width,
        height,
        stride,
        format,
        scale,
    })
}

pub(crate) fn classify_kwin_dbus_error(err: &zbus::Error) -> FastCaptureError {
    match err {
        zbus::Error::MethodError(name, desc, _) => {
            let name_str = name.as_str();
            let detail = desc
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(|d| format!("{name_str}: {d}"))
                .unwrap_or_else(|| name_str.to_owned());
            if name_str.ends_with(".Cancelled") {
                FastCaptureError::Failed(detail)
            } else {
                // ServiceUnknown, NameHasNoOwner, UnknownObject, UnknownInterface,
                // AccessDenied, Unauthorized, etc. mean ScreenShot2 cannot be used in this session.
                FastCaptureError::Unavailable(detail)
            }
        }
        other => FastCaptureError::Unavailable(other.to_string()),
    }
}

fn capture_single_screen(
    proxy: &Proxy<'_>,
    output_name: &str,
    show_cursor: bool,
) -> Result<(KwinFrameMeta, Vec<u8>), FastCaptureError> {
    let (reader, writer) = std::io::pipe()
        .map_err(|e| FastCaptureError::Failed(format!("failed to create pipe: {e}")))?;

    let reader_thread = thread::Builder::new()
        .name("scene-kwin-pipe".into())
        .spawn(move || read_pipe_bounded(reader, MAX_KWIN_FRAME_BYTES))
        .map_err(|e| FastCaptureError::Failed(format!("failed to spawn pipe reader: {e}")))?;

    let mut options: HashMap<&str, Value<'_>> = HashMap::with_capacity(2);
    options.insert("include-cursor", Value::from(show_cursor));
    options.insert("native-resolution", Value::from(true));

    let fd = Fd::from(&writer);
    let call_result: zbus::Result<HashMap<String, OwnedValue>> =
        proxy.call("CaptureScreen", &(output_name, options, fd));

    // Always close our write end immediately after the D-Bus call returns (both Ok and Err) so
    // the reader thread is guaranteed to observe EOF and never hang or leak.
    drop(writer);

    let read_result = reader_thread
        .join()
        .map_err(|_| FastCaptureError::Failed("KWin pipe reader thread panicked".to_owned()))?;

    let meta_map = call_result.map_err(|e| classify_kwin_dbus_error(&e))?;
    let raw = read_result?;
    let meta = parse_kwin_metadata(&meta_map)?;
    Ok((meta, raw))
}

/// Capture all target Wayland outputs via `org.kde.KWin.ScreenShot2.CaptureScreen`.
pub fn capture_outputs(
    outputs: &[FastOutputTarget],
    show_cursor: bool,
) -> Result<Vec<FastDisplayFrame>, FastCaptureError> {
    if outputs.is_empty() {
        return Err(FastCaptureError::Unavailable(
            "no outputs available for KWin ScreenShot2".to_owned(),
        ));
    }
    if outputs.iter().any(|o| o.name.trim().is_empty()) {
        return Err(FastCaptureError::Unavailable(
            "missing Wayland output connector name for KWin ScreenShot2".to_owned(),
        ));
    }

    let conn = Connection::session()
        .map_err(|e| FastCaptureError::Unavailable(format!("session D-Bus unavailable: {e}")))?;
    let proxy = Proxy::new(
        &conn,
        KWIN_DESTINATION,
        KWIN_SCREENSHOT2_PATH,
        KWIN_SCREENSHOT2_IFACE,
    )
    .map_err(|e| FastCaptureError::Unavailable(format!("KWin ScreenShot2 proxy error: {e}")))?;

    let mut frames = Vec::with_capacity(outputs.len());
    for (idx, target) in outputs.iter().enumerate() {
        let (meta, raw) = capture_single_screen(&proxy, target.name.trim(), show_cursor)?;
        let image = qimage_buffer_to_rgba(&raw, meta.width, meta.height, meta.stride, meta.format)?;
        let scale = meta
            .scale
            .or_else(|| (target.scale.is_finite() && target.scale > 0.1).then_some(target.scale))
            .unwrap_or_else(|| f64::from(image.width) / f64::from(target.logical_w.max(1)));
        let display = DisplayInfo {
            index: idx as u32,
            primary: target.rect.contains(0, 0),
            rect: ScreenRect {
                x: target.rect.x,
                y: target.rect.y,
                width: target.logical_w,
                height: target.logical_h,
            },
            pixel_width: image.width,
            pixel_height: image.height,
            scale,
        };
        frames.push(FastDisplayFrame {
            output_index: idx,
            display,
            image,
        });
    }

    if !frames.iter().any(|f| f.display.primary)
        && let Some(first) = frames.first_mut()
    {
        first.display.primary = true;
    }

    Ok(frames)
}
