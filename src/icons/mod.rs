//! Embedded official Lucide SVG vector icon parser, cache, and `tiny-skia` renderer.
//!
//! All icons are embedded at compile time via `include_str!` from `assets/icons/*.svg`
//! (ISC licensed; see `assets/icons/LICENSE`) with zero external XML/SVG crate dependencies.
//! Each `24×24` Lucide SVG is parsed once on first use into a cached [`tiny_skia::Path`] stored
//! in a [`OnceLock`], so per-frame rendering only applies a single affine [`Transform`] and one
//! stroke call.

mod parser;
mod path_data;

#[cfg(test)]
mod tests;

use std::sync::OnceLock;

use tiny_skia::{LineCap, LineJoin, Paint, Path, Pixmap, Stroke, Transform};

use crate::theme::IconKind;

pub use self::parser::{SvgParseError, parse_svg_paths};
pub use self::path_data::parse_path_data;

/// Standard Lucide SVG coordinate space (`viewBox="0 0 24 24"`).
pub const LUCIDE_VIEWBOX: f32 = 24.0;

/// Return the raw embedded Lucide SVG markup for an [`IconKind`].
pub const fn svg_source(kind: IconKind) -> &'static str {
    match kind {
        IconKind::Pin => include_str!("../../assets/icons/pin.svg"),
        IconKind::Save => include_str!("../../assets/icons/download.svg"),
        IconKind::FolderDown => include_str!("../../assets/icons/folder-down.svg"),
        IconKind::Trash => include_str!("../../assets/icons/trash-2.svg"),
        IconKind::CopyCheck => include_str!("../../assets/icons/check.svg"),
        IconKind::Copy => include_str!("../../assets/icons/copy.svg"),
        IconKind::Cancel | IconKind::Close => include_str!("../../assets/icons/x.svg"),
        IconKind::Ghost => include_str!("../../assets/icons/ghost.svg"),
        IconKind::FlipH => include_str!("../../assets/icons/flip-horizontal-2.svg"),
        IconKind::ResetZoom => include_str!("../../assets/icons/rotate-ccw.svg"),
        IconKind::Delay => include_str!("../../assets/icons/timer.svg"),
        IconKind::Select => include_str!("../../assets/icons/mouse-pointer-2.svg"),
        IconKind::Rect => include_str!("../../assets/icons/square.svg"),
        IconKind::Ellipse => include_str!("../../assets/icons/circle.svg"),
        IconKind::Line => include_str!("../../assets/icons/slash.svg"),
        IconKind::Arrow => include_str!("../../assets/icons/arrow-up-right.svg"),
        IconKind::Pen => include_str!("../../assets/icons/pencil.svg"),
        IconKind::Highlighter => include_str!("../../assets/icons/highlighter.svg"),
        IconKind::StepBadge => include_str!("../../assets/icons/circle-dot.svg"),
        IconKind::Mosaic => include_str!("../../assets/icons/grid-2x2.svg"),
        IconKind::Loupe => include_str!("../../assets/icons/zoom-in.svg"),
        IconKind::Text => include_str!("../../assets/icons/type.svg"),
        IconKind::Undo => include_str!("../../assets/icons/undo-2.svg"),
        IconKind::Redo => include_str!("../../assets/icons/redo-2.svg"),
        IconKind::Annotate => include_str!("../../assets/icons/square-pen.svg"),
        IconKind::Link => include_str!("../../assets/icons/link-2.svg"),
        IconKind::Unlink => include_str!("../../assets/icons/unlink-2.svg"),
        IconKind::Eyedropper => include_str!("../../assets/icons/pipette.svg"),
        IconKind::Collapse => include_str!("../../assets/icons/minimize-2.svg"),
        IconKind::Expand => include_str!("../../assets/icons/maximize-2.svg"),
        IconKind::ScrollCapture => include_str!("../../assets/icons/chevrons-down.svg"),
        IconKind::Ocr => include_str!("../../assets/icons/scan-text.svg"),
        IconKind::QrCode => include_str!("../../assets/icons/qr-code.svg"),
        IconKind::Record => include_str!("../../assets/icons/video.svg"),
        IconKind::ChevronDown => include_str!("../../assets/icons/chevron-down.svg"),
        IconKind::Search => include_str!("../../assets/icons/search.svg"),
        IconKind::GripVertical => include_str!("../../assets/icons/grip-vertical.svg"),
        IconKind::Play => include_str!("../../assets/icons/play.svg"),
        IconKind::Pause => include_str!("../../assets/icons/pause.svg"),
        IconKind::StopRecord => include_str!("../../assets/icons/circle-stop.svg"),
        IconKind::VolumeOn => include_str!("../../assets/icons/volume-2.svg"),
        IconKind::VolumeOff => include_str!("../../assets/icons/volume-x.svg"),
        IconKind::MicOn => include_str!("../../assets/icons/mic.svg"),
        IconKind::MicOff => include_str!("../../assets/icons/mic-off.svg"),
        IconKind::CursorToggle => include_str!("../../assets/icons/mouse-pointer.svg"),
        IconKind::Camera => include_str!("../../assets/icons/camera.svg"),
        IconKind::Scroll => include_str!("../../assets/icons/unfold-vertical.svg"),
    }
}

/// Return the cached `24×24` [`tiny_skia::Path`] for an [`IconKind`].
pub fn cached_icon_path(kind: IconKind) -> &'static Path {
    macro_rules! icon_cache {
        ($svg:expr) => {{
            static CACHE: OnceLock<Path> = OnceLock::new();
            CACHE.get_or_init(|| {
                parse_svg_paths($svg).expect("embedded Lucide SVG must parse cleanly")
            })
        }};
    }

    match kind {
        IconKind::Pin => icon_cache!(svg_source(IconKind::Pin)),
        IconKind::Save => icon_cache!(svg_source(IconKind::Save)),
        IconKind::FolderDown => icon_cache!(svg_source(IconKind::FolderDown)),
        IconKind::Trash => icon_cache!(svg_source(IconKind::Trash)),
        IconKind::CopyCheck => icon_cache!(svg_source(IconKind::CopyCheck)),
        IconKind::Copy => icon_cache!(svg_source(IconKind::Copy)),
        IconKind::Cancel | IconKind::Close => icon_cache!(svg_source(IconKind::Close)),
        IconKind::Ghost => icon_cache!(svg_source(IconKind::Ghost)),
        IconKind::FlipH => icon_cache!(svg_source(IconKind::FlipH)),
        IconKind::ResetZoom => icon_cache!(svg_source(IconKind::ResetZoom)),
        IconKind::Delay => icon_cache!(svg_source(IconKind::Delay)),
        IconKind::Select => icon_cache!(svg_source(IconKind::Select)),
        IconKind::Rect => icon_cache!(svg_source(IconKind::Rect)),
        IconKind::Ellipse => icon_cache!(svg_source(IconKind::Ellipse)),
        IconKind::Line => icon_cache!(svg_source(IconKind::Line)),
        IconKind::Arrow => icon_cache!(svg_source(IconKind::Arrow)),
        IconKind::Pen => icon_cache!(svg_source(IconKind::Pen)),
        IconKind::Highlighter => icon_cache!(svg_source(IconKind::Highlighter)),
        IconKind::StepBadge => icon_cache!(svg_source(IconKind::StepBadge)),
        IconKind::Mosaic => icon_cache!(svg_source(IconKind::Mosaic)),
        IconKind::Loupe => icon_cache!(svg_source(IconKind::Loupe)),
        IconKind::Text => icon_cache!(svg_source(IconKind::Text)),
        IconKind::Undo => icon_cache!(svg_source(IconKind::Undo)),
        IconKind::Redo => icon_cache!(svg_source(IconKind::Redo)),
        IconKind::Annotate => icon_cache!(svg_source(IconKind::Annotate)),
        IconKind::Link => icon_cache!(svg_source(IconKind::Link)),
        IconKind::Unlink => icon_cache!(svg_source(IconKind::Unlink)),
        IconKind::Eyedropper => icon_cache!(svg_source(IconKind::Eyedropper)),
        IconKind::Collapse => icon_cache!(svg_source(IconKind::Collapse)),
        IconKind::Expand => icon_cache!(svg_source(IconKind::Expand)),
        IconKind::ScrollCapture => icon_cache!(svg_source(IconKind::ScrollCapture)),
        IconKind::Ocr => icon_cache!(svg_source(IconKind::Ocr)),
        IconKind::QrCode => icon_cache!(svg_source(IconKind::QrCode)),
        IconKind::Record => icon_cache!(svg_source(IconKind::Record)),
        IconKind::ChevronDown => icon_cache!(svg_source(IconKind::ChevronDown)),
        IconKind::Search => icon_cache!(svg_source(IconKind::Search)),
        IconKind::GripVertical => icon_cache!(svg_source(IconKind::GripVertical)),
        IconKind::Play => icon_cache!(svg_source(IconKind::Play)),
        IconKind::Pause => icon_cache!(svg_source(IconKind::Pause)),
        IconKind::StopRecord => icon_cache!(svg_source(IconKind::StopRecord)),
        IconKind::VolumeOn => icon_cache!(svg_source(IconKind::VolumeOn)),
        IconKind::VolumeOff => icon_cache!(svg_source(IconKind::VolumeOff)),
        IconKind::MicOn => icon_cache!(svg_source(IconKind::MicOn)),
        IconKind::MicOff => icon_cache!(svg_source(IconKind::MicOff)),
        IconKind::CursorToggle => icon_cache!(svg_source(IconKind::CursorToggle)),
        IconKind::Camera => icon_cache!(svg_source(IconKind::Camera)),
        IconKind::Scroll => icon_cache!(svg_source(IconKind::Scroll)),
    }
}

/// Render an official Lucide vector icon centered at logical `(cx, cy)` with logical box `size`.
///
/// Uses Lucide's exact rounded-cap / rounded-join visual language and scales stroke weight cleanly
/// in physical pixel space so 12–18px dark-UI toolbar icons stay crisp without becoming blobby.
pub fn draw_lucide_icon(
    pixmap: &mut Pixmap,
    kind: IconKind,
    cx: f32,
    cy: f32,
    size: f32,
    color: (u8, u8, u8, u8),
    scale: f32,
) {
    if !cx.is_finite() || !cy.is_finite() || !size.is_finite() || size <= 1.0 {
        return;
    }
    let s = if scale.is_finite() && scale > 0.01 {
        scale
    } else {
        1.0
    };
    let size_phys = size * s;
    let icon_scale = size_phys / LUCIDE_VIEWBOX;
    if icon_scale <= 1e-4 {
        return;
    }

    let path = cached_icon_path(kind);

    // Map (12, 12) in 24x24 Lucide space directly onto physical center (cx * s, cy * s).
    let tx = (cx - size * 0.5) * s;
    let ty = (cy - size * 0.5) * s;
    let xf = Transform::from_row(icon_scale, 0.0, 0.0, icon_scale, tx, ty);

    // Compute physical stroke thickness first, then express it in 24x24 path space because
    // tiny-skia strokes in local coordinates before applying `xf`.
    let stroke_phys = (1.85 / LUCIDE_VIEWBOX * size_phys).max(1.25);
    let stroke_local = stroke_phys / icon_scale;

    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color_rgba8(color.0, color.1, color.2, color.3);

    let stroke = Stroke {
        width: stroke_local,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };

    pixmap.stroke_path(path, &paint, &stroke, xf, None);
}
