//! Embedded official Lucide SVG vector icon parser, cache, and `tiny-skia` renderer.
//!
//! All icons are embedded at compile time via `include_str!` from `assets/icons/*.svg`
//! (ISC licensed; see `assets/icons/LICENSE`) with zero external XML/SVG crate dependencies.
//! Each `24×24` Lucide SVG is parsed once on first use into a cached [`tiny_skia::Path`] stored
//! in a [`OnceLock`], so per-frame rendering only applies a single affine [`Transform`] and one
//! stroke call.

use std::f64::consts::{FRAC_PI_2, TAU};
use std::sync::OnceLock;

use tiny_skia::{LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform};

use crate::theme::IconKind;

/// Standard Lucide SVG coordinate space (`viewBox="0 0 24 24"`).
pub const LUCIDE_VIEWBOX: f32 = 24.0;

/// Cubic Bezier control-point factor for 90-degree circular arcs: `4 * (sqrt(2) - 1) / 3`.
const KAPPA: f64 = 0.552_284_749_830_793_6;

/// Parse error returned by [`parse_svg_paths`] and [`parse_path_data`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvgParseError {
    pub message: String,
}

impl std::fmt::Display for SvgParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SvgParseError {}

impl SvgParseError {
    fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
        }
    }
}

/// Return the raw embedded Lucide SVG markup for an [`IconKind`].
pub const fn svg_source(kind: IconKind) -> &'static str {
    match kind {
        IconKind::Pin => include_str!("../assets/icons/pin.svg"),
        IconKind::Save => include_str!("../assets/icons/download.svg"),
        IconKind::CopyCheck => include_str!("../assets/icons/check.svg"),
        IconKind::Copy => include_str!("../assets/icons/copy.svg"),
        IconKind::Cancel | IconKind::Close => include_str!("../assets/icons/x.svg"),
        IconKind::Ghost => include_str!("../assets/icons/ghost.svg"),
        IconKind::FlipH => include_str!("../assets/icons/flip-horizontal-2.svg"),
        IconKind::ResetZoom => include_str!("../assets/icons/rotate-ccw.svg"),
        IconKind::Delay => include_str!("../assets/icons/timer.svg"),
        IconKind::Select => include_str!("../assets/icons/mouse-pointer-2.svg"),
        IconKind::Rect => include_str!("../assets/icons/square.svg"),
        IconKind::Ellipse => include_str!("../assets/icons/circle.svg"),
        IconKind::Line => include_str!("../assets/icons/slash.svg"),
        IconKind::Arrow => include_str!("../assets/icons/arrow-up-right.svg"),
        IconKind::Pen => include_str!("../assets/icons/pencil.svg"),
        IconKind::Highlighter => include_str!("../assets/icons/highlighter.svg"),
        IconKind::StepBadge => include_str!("../assets/icons/circle-dot.svg"),
        IconKind::Mosaic => include_str!("../assets/icons/grid-2x2.svg"),
        IconKind::Loupe => include_str!("../assets/icons/zoom-in.svg"),
        IconKind::Text => include_str!("../assets/icons/type.svg"),
        IconKind::Undo => include_str!("../assets/icons/undo-2.svg"),
        IconKind::Redo => include_str!("../assets/icons/redo-2.svg"),
        IconKind::Annotate => include_str!("../assets/icons/square-pen.svg"),
        IconKind::Link => include_str!("../assets/icons/link-2.svg"),
        IconKind::Unlink => include_str!("../assets/icons/unlink-2.svg"),
        IconKind::Eyedropper => include_str!("../assets/icons/pipette.svg"),
        IconKind::Collapse => include_str!("../assets/icons/minimize-2.svg"),
        IconKind::Expand => include_str!("../assets/icons/maximize-2.svg"),
        IconKind::ScrollCapture => include_str!("../assets/icons/chevrons-down.svg"),
        IconKind::Ocr => include_str!("../assets/icons/scan-text.svg"),
        IconKind::QrCode => include_str!("../assets/icons/qr-code.svg"),
        IconKind::Record => include_str!("../assets/icons/video.svg"),
        IconKind::ChevronDown => include_str!("../assets/icons/chevron-down.svg"),
        IconKind::Search => include_str!("../assets/icons/search.svg"),
        IconKind::GripVertical => include_str!("../assets/icons/grip-vertical.svg"),
        IconKind::Play => include_str!("../assets/icons/play.svg"),
        IconKind::Pause => include_str!("../assets/icons/pause.svg"),
        IconKind::StopRecord => include_str!("../assets/icons/circle-stop.svg"),
        IconKind::VolumeOn => include_str!("../assets/icons/volume-2.svg"),
        IconKind::VolumeOff => include_str!("../assets/icons/volume-x.svg"),
        IconKind::MicOn => include_str!("../assets/icons/mic.svg"),
        IconKind::MicOff => include_str!("../assets/icons/mic-off.svg"),
        IconKind::CursorToggle => include_str!("../assets/icons/mouse-pointer.svg"),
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

// ── Minimal Zero-Dependency SVG Element Parser ───────────────────────────────

/// Parse all stroke geometry elements (`path`, `rect`, `circle`, `ellipse`, `line`, `polyline`,
/// `polygon`) from a `24×24` Lucide SVG document into a single combined [`tiny_skia::Path`].
pub fn parse_svg_paths(svg: &str) -> Result<Path, SvgParseError> {
    let mut pb = PathBuilder::new();
    let bytes = svg.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let Some(lt_rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        i += lt_rel;

        // Skip XML comments `<!-- ... -->`.
        if bytes[i..].starts_with(b"<!--") {
            let Some(end_rel) = find_subslice(&bytes[i + 4..], b"-->") else {
                return Err(SvgParseError::new("unterminated XML comment"));
            };
            i = i + 4 + end_rel + 3;
            continue;
        }
        // Skip processing instructions `<? ... ?>`.
        if bytes[i..].starts_with(b"<?") {
            let Some(end_rel) = find_subslice(&bytes[i + 2..], b"?>") else {
                return Err(SvgParseError::new(
                    "unterminated XML processing instruction",
                ));
            };
            i = i + 2 + end_rel + 2;
            continue;
        }
        // Skip declarations like `<!DOCTYPE ...>`.
        if bytes[i..].starts_with(b"<!") {
            let Some(gt_rel) = bytes[i + 2..].iter().position(|&b| b == b'>') else {
                return Err(SvgParseError::new("unterminated XML declaration"));
            };
            i = i + 2 + gt_rel + 1;
            continue;
        }

        // Locate tag end `>` while respecting quoted attribute values.
        let tag_start = i + 1;
        let tag_end = find_tag_end(bytes, tag_start)
            .ok_or_else(|| SvgParseError::new("unterminated XML tag"))?;
        let raw_tag = &svg[tag_start..tag_end];
        i = tag_end + 1;

        let trimmed = raw_tag.trim();
        if trimmed.is_empty() || trimmed.starts_with('/') {
            continue;
        }
        let body = trimmed.strip_suffix('/').unwrap_or(trimmed).trim();
        let (tag_name, attr_str) = split_tag_name(body);

        match tag_name {
            "path" => {
                let d = get_attr(attr_str, "d")
                    .ok_or_else(|| SvgParseError::new("<path> missing d attribute"))?;
                append_path_data(&mut pb, d)?;
            }
            "rect" => {
                let x = parse_opt_f64(attr_str, "x", 0.0)?;
                let y = parse_opt_f64(attr_str, "y", 0.0)?;
                let w = parse_opt_f64(attr_str, "width", 0.0)?;
                let h = parse_opt_f64(attr_str, "height", 0.0)?;
                let rx_opt = parse_maybe_f64(attr_str, "rx")?;
                let ry_opt = parse_maybe_f64(attr_str, "ry")?;
                append_rect(&mut pb, x, y, w, h, rx_opt, ry_opt);
            }
            "circle" => {
                let cx = parse_opt_f64(attr_str, "cx", 0.0)?;
                let cy = parse_opt_f64(attr_str, "cy", 0.0)?;
                let r = parse_opt_f64(attr_str, "r", 0.0)?;
                append_ellipse(&mut pb, cx, cy, r, r);
            }
            "ellipse" => {
                let cx = parse_opt_f64(attr_str, "cx", 0.0)?;
                let cy = parse_opt_f64(attr_str, "cy", 0.0)?;
                let rx = parse_opt_f64(attr_str, "rx", 0.0)?;
                let ry = parse_opt_f64(attr_str, "ry", 0.0)?;
                append_ellipse(&mut pb, cx, cy, rx, ry);
            }
            "line" => {
                let x1 = parse_opt_f64(attr_str, "x1", 0.0)?;
                let y1 = parse_opt_f64(attr_str, "y1", 0.0)?;
                let x2 = parse_opt_f64(attr_str, "x2", 0.0)?;
                let y2 = parse_opt_f64(attr_str, "y2", 0.0)?;
                pb.move_to(x1 as f32, y1 as f32);
                pb.line_to(x2 as f32, y2 as f32);
            }
            "polyline" => {
                let pts = get_attr(attr_str, "points")
                    .ok_or_else(|| SvgParseError::new("<polyline> missing points attribute"))?;
                append_poly(&mut pb, pts, false)?;
            }
            "polygon" => {
                let pts = get_attr(attr_str, "points")
                    .ok_or_else(|| SvgParseError::new("<polygon> missing points attribute"))?;
                append_poly(&mut pb, pts, true)?;
            }
            _ => {}
        }
    }

    pb.finish()
        .ok_or_else(|| SvgParseError::new("SVG contained no drawable geometry"))
}

/// Parse an SVG path `d` attribute string directly into a [`tiny_skia::Path`].
pub fn parse_path_data(d: &str) -> Result<Path, SvgParseError> {
    let mut pb = PathBuilder::new();
    append_path_data(&mut pb, d)?;
    pb.finish()
        .ok_or_else(|| SvgParseError::new("SVG path data produced an empty path"))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn find_tag_end(bytes: &[u8], mut i: usize) -> Option<usize> {
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn split_tag_name(body: &str) -> (&str, &str) {
    match body.find(|c: char| c.is_ascii_whitespace()) {
        Some(idx) => (&body[..idx], body[idx..].trim()),
        None => (body, ""),
    }
}

fn get_attr<'a>(attrs: &'a str, target: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let name_start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = &attrs[name_start..i];

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1; // skip '='

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let quote = bytes[i];
        if quote != b'"' && quote != b'\'' {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if name == target {
                return Some(&attrs[val_start..i]);
            }
            continue;
        }

        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        let val = &attrs[val_start..i];
        if i < bytes.len() {
            i += 1; // skip closing quote
        }
        if name == target {
            return Some(val);
        }
    }
    None
}

fn parse_maybe_f64(attrs: &str, name: &str) -> Result<Option<f64>, SvgParseError> {
    let Some(raw) = get_attr(attrs, name) else {
        return Ok(None);
    };
    let v = raw
        .trim()
        .parse::<f64>()
        .map_err(|_| SvgParseError::new(format!("invalid numeric attribute {name}='{raw}'")))?;
    if !v.is_finite() {
        return Err(SvgParseError::new(format!(
            "non-finite numeric attribute {name}='{raw}'"
        )));
    }
    Ok(Some(v))
}

fn parse_opt_f64(attrs: &str, name: &str, default: f64) -> Result<f64, SvgParseError> {
    Ok(parse_maybe_f64(attrs, name)?.unwrap_or(default))
}

// ── Basic SVG Shape Builders ─────────────────────────────────────────────────

fn append_rect(
    pb: &mut PathBuilder,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    rx_opt: Option<f64>,
    ry_opt: Option<f64>,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let (rx, ry) = match (rx_opt, ry_opt) {
        (Some(rx), Some(ry)) => (rx.max(0.0), ry.max(0.0)),
        (Some(rx), None) => {
            let r = rx.max(0.0);
            (r, r)
        }
        (None, Some(ry)) => {
            let r = ry.max(0.0);
            (r, r)
        }
        (None, None) => (0.0, 0.0),
    };
    let rx = rx.min(w * 0.5);
    let ry = ry.min(h * 0.5);

    let x0 = x;
    let y0 = y;
    let x1 = x + w;
    let y1 = y + h;

    if rx <= 1e-6 || ry <= 1e-6 {
        pb.move_to(x0 as f32, y0 as f32);
        pb.line_to(x1 as f32, y0 as f32);
        pb.line_to(x1 as f32, y1 as f32);
        pb.line_to(x0 as f32, y1 as f32);
        pb.close();
        return;
    }

    let kx = rx * KAPPA;
    let ky = ry * KAPPA;
    pb.move_to((x0 + rx) as f32, y0 as f32);
    pb.line_to((x1 - rx) as f32, y0 as f32);
    pb.cubic_to(
        (x1 - rx + kx) as f32,
        y0 as f32,
        x1 as f32,
        (y0 + ry - ky) as f32,
        x1 as f32,
        (y0 + ry) as f32,
    );
    pb.line_to(x1 as f32, (y1 - ry) as f32);
    pb.cubic_to(
        x1 as f32,
        (y1 - ry + ky) as f32,
        (x1 - rx + kx) as f32,
        y1 as f32,
        (x1 - rx) as f32,
        y1 as f32,
    );
    pb.line_to((x0 + rx) as f32, y1 as f32);
    pb.cubic_to(
        (x0 + rx - kx) as f32,
        y1 as f32,
        x0 as f32,
        (y1 - ry + ky) as f32,
        x0 as f32,
        (y1 - ry) as f32,
    );
    pb.line_to(x0 as f32, (y0 + ry) as f32);
    pb.cubic_to(
        x0 as f32,
        (y0 + ry - ky) as f32,
        (x0 + rx - kx) as f32,
        y0 as f32,
        (x0 + rx) as f32,
        y0 as f32,
    );
    pb.close();
}

fn append_ellipse(pb: &mut PathBuilder, cx: f64, cy: f64, rx: f64, ry: f64) {
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    let kx = rx * KAPPA;
    let ky = ry * KAPPA;

    pb.move_to((cx + rx) as f32, cy as f32);
    pb.cubic_to(
        (cx + rx) as f32,
        (cy + ky) as f32,
        (cx + kx) as f32,
        (cy + ry) as f32,
        cx as f32,
        (cy + ry) as f32,
    );
    pb.cubic_to(
        (cx - kx) as f32,
        (cy + ry) as f32,
        (cx - rx) as f32,
        (cy + ky) as f32,
        (cx - rx) as f32,
        cy as f32,
    );
    pb.cubic_to(
        (cx - rx) as f32,
        (cy - ky) as f32,
        (cx - kx) as f32,
        (cy - ry) as f32,
        cx as f32,
        (cy - ry) as f32,
    );
    pb.cubic_to(
        (cx + kx) as f32,
        (cy - ry) as f32,
        (cx + rx) as f32,
        (cy - ky) as f32,
        (cx + rx) as f32,
        cy as f32,
    );
    pb.close();
}

fn append_poly(pb: &mut PathBuilder, points: &str, close: bool) -> Result<(), SvgParseError> {
    let mut cursor = PathCursor::new(points);
    let mut first = true;
    while cursor.has_more_number() {
        let x = cursor.next_number()?;
        let y = cursor.next_number()?;
        if first {
            pb.move_to(x as f32, y as f32);
            first = false;
        } else {
            pb.line_to(x as f32, y as f32);
        }
    }
    if first {
        return Err(SvgParseError::new("polyline/polygon has no points"));
    }
    if close {
        pb.close();
    }
    Ok(())
}

// ── Full W3C SVG Path Data (`d`) Parser ──────────────────────────────────────

struct PathCursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> PathCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_wsp(&mut self) {
        while self.pos < self.bytes.len() && is_svg_wsp(self.bytes[self.pos]) {
            self.pos += 1;
        }
    }

    fn skip_comma_wsp(&mut self) {
        self.skip_wsp();
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b',' {
            self.pos += 1;
            self.skip_wsp();
        }
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn has_more_number(&mut self) -> bool {
        let saved = self.pos;
        self.skip_comma_wsp();
        let starts_num = matches!(self.peek_byte(), Some(b'0'..=b'9' | b'+' | b'-' | b'.'));
        self.pos = saved;
        starts_num
    }

    fn next_command(&mut self) -> Option<u8> {
        self.skip_comma_wsp();
        let b = self.peek_byte()?;
        if b.is_ascii_alphabetic() {
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }

    fn next_flag(&mut self) -> Result<bool, SvgParseError> {
        self.skip_comma_wsp();
        let Some(b) = self.peek_byte() else {
            return Err(SvgParseError::new("unexpected EOF while parsing arc flag"));
        };
        match b {
            b'0' => {
                self.pos += 1;
                Ok(false)
            }
            b'1' => {
                self.pos += 1;
                Ok(true)
            }
            _ => Err(SvgParseError::new(format!(
                "invalid arc flag '{}' at byte {}",
                b as char, self.pos
            ))),
        }
    }

    fn next_number(&mut self) -> Result<f64, SvgParseError> {
        self.skip_comma_wsp();
        let start = self.pos;
        if start >= self.bytes.len() {
            return Err(SvgParseError::new("unexpected EOF while parsing number"));
        }

        // Optional leading sign.
        if matches!(self.peek_byte(), Some(b'+' | b'-')) {
            self.pos += 1;
        }

        // Integer part.
        let mut has_digits = false;
        while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
            has_digits = true;
            self.pos += 1;
        }

        // Optional fractional part (stop at a second '.' so `.5.5` splits cleanly).
        if self.peek_byte() == Some(b'.') {
            self.pos += 1;
            while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                has_digits = true;
                self.pos += 1;
            }
        }

        if !has_digits {
            return Err(SvgParseError::new(format!(
                "expected number at byte {} in '{}'",
                start, self.src
            )));
        }

        // Optional exponent `e`/`E` with optional sign and required digits.
        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            let exp_start = self.pos;
            self.pos += 1;
            if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let mut has_exp_digits = false;
            while matches!(self.peek_byte(), Some(b'0'..=b'9')) {
                has_exp_digits = true;
                self.pos += 1;
            }
            if !has_exp_digits {
                // Rewind if 'e'/'E' was not actually an exponent.
                self.pos = exp_start;
            }
        }

        let token = &self.src[start..self.pos];
        let val = token
            .parse::<f64>()
            .map_err(|_| SvgParseError::new(format!("invalid floating point token '{token}'")))?;
        if !val.is_finite() {
            return Err(SvgParseError::new(format!("non-finite number '{token}'")));
        }
        Ok(val)
    }
}

#[inline]
fn is_svg_wsp(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C)
}

fn append_path_data(pb: &mut PathBuilder, d: &str) -> Result<(), SvgParseError> {
    let mut cursor = PathCursor::new(d);
    let mut cur = (0.0_f64, 0.0_f64);
    let mut subpath_start = (0.0_f64, 0.0_f64);
    let mut last_cmd: Option<u8> = None;
    let mut last_cubic_ctrl = (0.0_f64, 0.0_f64);
    let mut last_quad_ctrl = (0.0_f64, 0.0_f64);

    loop {
        cursor.skip_comma_wsp();
        if cursor.peek_byte().is_none() {
            break;
        }

        let cmd = cursor.next_command().ok_or_else(|| {
            SvgParseError::new(format!(
                "expected SVG path command at byte {} in '{d}'",
                cursor.pos
            ))
        })?;

        match cmd {
            b'M' | b'm' => {
                let mut is_rel = cmd == b'm';
                let mut first = true;
                loop {
                    let x = cursor.next_number()?;
                    let y = cursor.next_number()?;
                    let (nx, ny) = if is_rel {
                        (cur.0 + x, cur.1 + y)
                    } else {
                        (x, y)
                    };
                    if first {
                        pb.move_to(nx as f32, ny as f32);
                        subpath_start = (nx, ny);
                        first = false;
                        last_cmd = Some(cmd);
                    } else {
                        pb.line_to(nx as f32, ny as f32);
                        last_cmd = Some(if is_rel { b'l' } else { b'L' });
                    }
                    cur = (nx, ny);
                    last_cubic_ctrl = cur;
                    last_quad_ctrl = cur;
                    if !cursor.has_more_number() {
                        break;
                    }
                    // Implicit repeated coordinates after M/m become L/l.
                    is_rel = cmd == b'm';
                }
            }
            b'L' | b'l' => {
                let is_rel = cmd == b'l';
                loop {
                    let x = cursor.next_number()?;
                    let y = cursor.next_number()?;
                    let (nx, ny) = if is_rel {
                        (cur.0 + x, cur.1 + y)
                    } else {
                        (x, y)
                    };
                    pb.line_to(nx as f32, ny as f32);
                    cur = (nx, ny);
                    last_cmd = Some(cmd);
                    last_cubic_ctrl = cur;
                    last_quad_ctrl = cur;
                    if !cursor.has_more_number() {
                        break;
                    }
                }
            }
            b'H' | b'h' => {
                let is_rel = cmd == b'h';
                loop {
                    let x = cursor.next_number()?;
                    let nx = if is_rel { cur.0 + x } else { x };
                    pb.line_to(nx as f32, cur.1 as f32);
                    cur.0 = nx;
                    last_cmd = Some(cmd);
                    last_cubic_ctrl = cur;
                    last_quad_ctrl = cur;
                    if !cursor.has_more_number() {
                        break;
                    }
                }
            }
            b'V' | b'v' => {
                let is_rel = cmd == b'v';
                loop {
                    let y = cursor.next_number()?;
                    let ny = if is_rel { cur.1 + y } else { y };
                    pb.line_to(cur.0 as f32, ny as f32);
                    cur.1 = ny;
                    last_cmd = Some(cmd);
                    last_cubic_ctrl = cur;
                    last_quad_ctrl = cur;
                    if !cursor.has_more_number() {
                        break;
                    }
                }
            }
            b'C' | b'c' => {
                let is_rel = cmd == b'c';
                loop {
                    let x1 = cursor.next_number()?;
                    let y1 = cursor.next_number()?;
                    let x2 = cursor.next_number()?;
                    let y2 = cursor.next_number()?;
                    let x = cursor.next_number()?;
                    let y = cursor.next_number()?;
                    let (ax1, ay1, ax2, ay2, ax, ay) = if is_rel {
                        (
                            cur.0 + x1,
                            cur.1 + y1,
                            cur.0 + x2,
                            cur.1 + y2,
                            cur.0 + x,
                            cur.1 + y,
                        )
                    } else {
                        (x1, y1, x2, y2, x, y)
                    };
                    pb.cubic_to(
                        ax1 as f32, ay1 as f32, ax2 as f32, ay2 as f32, ax as f32, ay as f32,
                    );
                    last_cubic_ctrl = (ax2, ay2);
                    cur = (ax, ay);
                    last_quad_ctrl = cur;
                    last_cmd = Some(cmd);
                    if !cursor.has_more_number() {
                        break;
                    }
                }
            }
            b'S' | b's' => {
                let is_rel = cmd == b's';
                loop {
                    let x2 = cursor.next_number()?;
                    let y2 = cursor.next_number()?;
                    let x = cursor.next_number()?;
                    let y = cursor.next_number()?;
                    let (ax1, ay1) = match last_cmd {
                        Some(b'C' | b'c' | b'S' | b's') => (
                            2.0 * cur.0 - last_cubic_ctrl.0,
                            2.0 * cur.1 - last_cubic_ctrl.1,
                        ),
                        _ => cur,
                    };
                    let (ax2, ay2, ax, ay) = if is_rel {
                        (cur.0 + x2, cur.1 + y2, cur.0 + x, cur.1 + y)
                    } else {
                        (x2, y2, x, y)
                    };
                    pb.cubic_to(
                        ax1 as f32, ay1 as f32, ax2 as f32, ay2 as f32, ax as f32, ay as f32,
                    );
                    last_cubic_ctrl = (ax2, ay2);
                    cur = (ax, ay);
                    last_quad_ctrl = cur;
                    last_cmd = Some(cmd);
                    if !cursor.has_more_number() {
                        break;
                    }
                }
            }
            b'Q' | b'q' => {
                let is_rel = cmd == b'q';
                loop {
                    let x1 = cursor.next_number()?;
                    let y1 = cursor.next_number()?;
                    let x = cursor.next_number()?;
                    let y = cursor.next_number()?;
                    let (ax1, ay1, ax, ay) = if is_rel {
                        (cur.0 + x1, cur.1 + y1, cur.0 + x, cur.1 + y)
                    } else {
                        (x1, y1, x, y)
                    };
                    pb.quad_to(ax1 as f32, ay1 as f32, ax as f32, ay as f32);
                    last_quad_ctrl = (ax1, ay1);
                    cur = (ax, ay);
                    last_cubic_ctrl = cur;
                    last_cmd = Some(cmd);
                    if !cursor.has_more_number() {
                        break;
                    }
                }
            }
            b'T' | b't' => {
                let is_rel = cmd == b't';
                loop {
                    let x = cursor.next_number()?;
                    let y = cursor.next_number()?;
                    let (ax1, ay1) = match last_cmd {
                        Some(b'Q' | b'q' | b'T' | b't') => (
                            2.0 * cur.0 - last_quad_ctrl.0,
                            2.0 * cur.1 - last_quad_ctrl.1,
                        ),
                        _ => cur,
                    };
                    let (ax, ay) = if is_rel {
                        (cur.0 + x, cur.1 + y)
                    } else {
                        (x, y)
                    };
                    pb.quad_to(ax1 as f32, ay1 as f32, ax as f32, ay as f32);
                    last_quad_ctrl = (ax1, ay1);
                    cur = (ax, ay);
                    last_cubic_ctrl = cur;
                    last_cmd = Some(cmd);
                    if !cursor.has_more_number() {
                        break;
                    }
                }
            }
            b'A' | b'a' => {
                let is_rel = cmd == b'a';
                loop {
                    let rx = cursor.next_number()?;
                    let ry = cursor.next_number()?;
                    let x_axis_rotation = cursor.next_number()?;
                    let large_arc = cursor.next_flag()?;
                    let sweep = cursor.next_flag()?;
                    let x = cursor.next_number()?;
                    let y = cursor.next_number()?;
                    let (nx, ny) = if is_rel {
                        (cur.0 + x, cur.1 + y)
                    } else {
                        (x, y)
                    };
                    append_elliptical_arc(
                        pb,
                        cur.0,
                        cur.1,
                        nx,
                        ny,
                        rx,
                        ry,
                        x_axis_rotation,
                        large_arc,
                        sweep,
                    );
                    cur = (nx, ny);
                    last_cubic_ctrl = cur;
                    last_quad_ctrl = cur;
                    last_cmd = Some(cmd);
                    if !cursor.has_more_number() {
                        break;
                    }
                }
            }
            b'Z' | b'z' => {
                pb.close();
                cur = subpath_start;
                last_cubic_ctrl = cur;
                last_quad_ctrl = cur;
                last_cmd = Some(cmd);
            }
            other => {
                return Err(SvgParseError::new(format!(
                    "unsupported SVG path command '{}'",
                    other as char
                )));
            }
        }
    }

    Ok(())
}

/// Convert an SVG elliptical arc into one or more cubic Bezier segments per
/// W3C SVG 1.1 Implementation Notes (Appendix F.6).
#[allow(clippy::too_many_arguments)]
fn append_elliptical_arc(
    pb: &mut PathBuilder,
    x1: f64,
    y1: f64,
    x2: f64,
    y2: f64,
    rx_in: f64,
    ry_in: f64,
    x_axis_rotation_deg: f64,
    large_arc: bool,
    sweep: bool,
) {
    // F.6.2: Identical endpoints -> omit arc.
    if (x1 - x2).abs() < 1e-9 && (y1 - y2).abs() < 1e-9 {
        return;
    }

    // F.6.2: Zero radius -> straight line segment.
    let mut rx = rx_in.abs();
    let mut ry = ry_in.abs();
    if rx < 1e-9 || ry < 1e-9 {
        pb.line_to(x2 as f32, y2 as f32);
        return;
    }

    let phi = x_axis_rotation_deg.to_radians();
    let cos_phi = phi.cos();
    let sin_phi = phi.sin();

    // F.6.5.1: Midpoint in rotated ellipse frame.
    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let x1p = cos_phi * dx2 + sin_phi * dy2;
    let y1p = -sin_phi * dx2 + cos_phi * dy2;

    // F.6.6: Ensure radii are large enough to reach between endpoints.
    let mut rx_sq = rx * rx;
    let mut ry_sq = ry * ry;
    let x1p_sq = x1p * x1p;
    let y1p_sq = y1p * y1p;
    let lambda = x1p_sq / rx_sq + y1p_sq / ry_sq;
    if lambda > 1.0 {
        let scale = lambda.sqrt();
        rx *= scale;
        ry *= scale;
        rx_sq = rx * rx;
        ry_sq = ry * ry;
    }

    // F.6.5.2: Compute center (cxp, cyp) in rotated frame.
    let num = (rx_sq * ry_sq - rx_sq * y1p_sq - ry_sq * x1p_sq).max(0.0);
    let den = rx_sq * y1p_sq + ry_sq * x1p_sq;
    let mut coef = if den > 1e-12 { (num / den).sqrt() } else { 0.0 };
    if large_arc == sweep {
        coef = -coef;
    }
    let cxp = coef * (rx * y1p / ry);
    let cyp = coef * -(ry * x1p / rx);

    // F.6.5.3: Transform center back to original SVG frame.
    let cx = cos_phi * cxp - sin_phi * cyp + (x1 + x2) * 0.5;
    let cy = sin_phi * cxp + cos_phi * cyp + (y1 + y2) * 0.5;

    // F.6.5.4–F.6.5.6: Compute start angle theta1 and angular sweep dtheta.
    let ux = (x1p - cxp) / rx;
    let uy = (y1p - cyp) / ry;
    let vx = (-x1p - cxp) / rx;
    let vy = (-y1p - cyp) / ry;

    let theta1 = vec_angle(1.0, 0.0, ux, uy);
    let mut dtheta = vec_angle(ux, uy, vx, vy);
    if !sweep && dtheta > 0.0 {
        dtheta -= TAU;
    } else if sweep && dtheta < 0.0 {
        dtheta += TAU;
    }

    // Split into <= 90-degree cubic Bezier segments.
    let seg_count = (dtheta.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
    let delta = dtheta / seg_count as f64;
    let alpha = (4.0 / 3.0) * (delta * 0.25).tan();

    let map_pt = |ex: f64, ey: f64| -> (f64, f64) {
        (
            cx + cos_phi * rx * ex - sin_phi * ry * ey,
            cy + sin_phi * rx * ex + cos_phi * ry * ey,
        )
    };

    for idx in 0..seg_count {
        let a1 = theta1 + delta * idx as f64;
        let a2 = a1 + delta;
        let (sin1, cos1) = a1.sin_cos();
        let (sin2, cos2) = a2.sin_cos();

        let (c1x, c1y) = map_pt(cos1 - alpha * sin1, sin1 + alpha * cos1);
        let (c2x, c2y) = map_pt(cos2 + alpha * sin2, sin2 - alpha * cos2);
        let (ex, ey) = if idx + 1 == seg_count {
            (x2, y2)
        } else {
            map_pt(cos2, sin2)
        };

        pb.cubic_to(
            c1x as f32, c1y as f32, c2x as f32, c2y as f32, ex as f32, ey as f32,
        );
    }
}

#[inline]
fn vec_angle(ux: f64, uy: f64, vx: f64, vy: f64) -> f64 {
    let dot = ux * vx + uy * vy;
    let cross = ux * vy - uy * vx;
    cross.atan2(dot)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tiny_skia::Color;

    #[test]
    fn all_embedded_lucide_icons_parse_with_valid_24x24_bounds() {
        assert_eq!(IconKind::ALL.len(), 44);
        assert!(IconKind::ALL.contains(&IconKind::GripVertical));
        assert!(IconKind::ALL.contains(&IconKind::Play));
        assert!(IconKind::ALL.contains(&IconKind::Pause));
        assert!(IconKind::ALL.contains(&IconKind::StopRecord));
        assert!(IconKind::ALL.contains(&IconKind::VolumeOn));
        assert!(IconKind::ALL.contains(&IconKind::VolumeOff));
        assert!(IconKind::ALL.contains(&IconKind::MicOn));
        assert!(IconKind::ALL.contains(&IconKind::MicOff));
        assert!(IconKind::ALL.contains(&IconKind::CursorToggle));
        for &kind in IconKind::ALL {
            let path = parse_svg_paths(svg_source(kind))
                .unwrap_or_else(|e| panic!("failed to parse icon {kind:?}: {e}"));
            assert!(
                !path.is_empty(),
                "icon {kind:?} produced an empty tiny_skia::Path"
            );

            let bounds = path.bounds();
            assert!(
                bounds.left() >= -2.0
                    && bounds.top() >= -2.0
                    && bounds.right() <= 26.0
                    && bounds.bottom() <= 26.0,
                "icon {kind:?} bounds out of 24x24 range: {bounds:?}"
            );

            // Also ensure cached lookup succeeds and matches.
            let cached = cached_icon_path(kind);
            assert_eq!(cached.bounds(), bounds);
        }
    }

    #[test]
    fn all_embedded_lucide_icons_render_visible_pixels() {
        for &kind in IconKind::ALL {
            let mut pixmap = Pixmap::new(36, 36).unwrap();
            pixmap.fill(Color::TRANSPARENT);
            draw_lucide_icon(
                &mut pixmap,
                kind,
                18.0,
                18.0,
                18.0,
                (248, 250, 252, 255),
                1.0,
            );
            let lit_pixels = pixmap
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] > 0)
                .count();
            assert!(
                lit_pixels >= 12,
                "icon {kind:?} rendered too few visible pixels ({lit_pixels})"
            );
        }
    }

    #[test]
    fn path_parser_handles_compact_arc_flags_chained_decimals_and_negatives() {
        // Compact flags without spaces (`012`, `10-5`), chained decimals (`.5.5`), negative without space (`10-5`), scientific notation.
        let p1 = parse_path_data("M2 2a2 2 0 012 2A10 10 0 10-5 5").unwrap();
        assert!(!p1.is_empty());

        let p2 = parse_path_data("M.5.5L10-5h1e1v-2.5e0z").unwrap();
        let b2 = p2.bounds();
        assert!((b2.left() - 0.5).abs() < 1e-3);
        assert!((b2.right() - 20.0).abs() < 1e-3);
        assert!((b2.top() - (-7.5)).abs() < 1e-3);
        assert!((b2.bottom() - 0.5).abs() < 1e-3);

        // Implicit repeated M -> L and m -> l.
        let p3 = parse_path_data("M1 2 5 6 9 2m2 2 4 4").unwrap();
        let b3 = p3.bounds();
        assert!((b3.left() - 1.0).abs() < 1e-3);
        assert!((b3.right() - 15.0).abs() < 1e-3);
        assert!((b3.top() - 2.0).abs() < 1e-3);
        assert!((b3.bottom() - 8.0).abs() < 1e-3);
    }

    #[test]
    fn path_parser_handles_all_bezier_and_basic_svg_shapes() {
        // Cubic C/c, smooth cubic S/s, quadratic Q/q, smooth quadratic T/t, H/h, V/v, Z/z.
        let d = "M2 12C2 6 6 2 12 2S22 6 22 12c0 4-3 8-8 8s-8-4-8-8Q6 4 12 4T18 12q-2 4-6 4t-6-4H4h2V6v2Z";
        let path = parse_path_data(d).unwrap();
        assert!(!path.is_empty());

        // Basic SVG shapes: rounded rect (rx/ry), sharp rect, circle, ellipse, line, polyline, polygon.
        let svg = r#"
            <svg viewBox="0 0 24 24">
                <!-- comment to ignore -->
                <rect x="2" y="3" width="10" height="8" rx="2" ry="1.5" />
                <rect x="14" y="3" width="6" height="6" />
                <circle cx="8" cy="17" r="3" />
                <ellipse cx="18" cy="17" rx="3" ry="2" />
                <line x1="2" y1="22" x2="22" y2="22" />
                <polyline points="1 1, 3 2, 5 1" />
                <polygon points="10,10 14,10 12,14" />
            </svg>
        "#;
        let combined = parse_svg_paths(svg).unwrap();
        assert!(!combined.is_empty());
        let b = combined.bounds();
        assert!((b.left() - 1.0).abs() < 1e-3);
        assert!((b.top() - 1.0).abs() < 1e-3);
        assert!((b.right() - 22.0).abs() < 1e-3);
        assert!((b.bottom() - 22.0).abs() < 1e-3);
    }

    #[test]
    fn qr_code_micro_dot_segments_render_distinct_round_dots() {
        // Lucide's qr-code.svg uses `M21 21v.01` and `M3 12h.01` for round dot pixels.
        let mut pixmap = Pixmap::new(48, 48).unwrap();
        pixmap.fill(Color::TRANSPARENT);
        draw_lucide_icon(
            &mut pixmap,
            IconKind::QrCode,
            24.0,
            24.0,
            48.0,
            (255, 255, 255, 255),
            1.0,
        );
        // Bottom-right dot at (21, 21) in 24x24 space -> pixel (42, 42) in 48x48 pixmap.
        let idx = (42 * 48 + 42) * 4;
        assert!(
            pixmap.data()[idx + 3] > 200,
            "expected QrCode (21,21) dot to be visibly stroked"
        );
    }

    #[test]
    fn arc_edge_cases_and_invalid_inputs_behave_per_spec() {
        // Zero radius degenerates to straight line; identical endpoints are skipped safely;
        // undersized radii auto-scale per W3C F.6.6; rotated ellipse parses cleanly.
        let path =
            parse_path_data("M2 2A0 5 0 0 1 10 2A5 5 0 0 1 10 2A1 1 0 0 1 20 2A6 3 45 1 0 4 18")
                .unwrap();
        assert!(!path.is_empty());

        // Invalid arc flag and unknown command must return explicit errors.
        assert!(parse_path_data("M0 0A5 5 0 2 1 10 10").is_err());
        assert!(parse_path_data("M0 0X10 10").is_err());
    }

    #[test]
    fn render_contact_sheet_on_dark_background() {
        use crate::text::TextEngine;
        use crate::theme::{ACCENT_LIME, TEXT_PRIMARY, TEXT_SECONDARY, rounded_rect_path};
        use tiny_skia::FillRule;

        let cols = 6_usize;
        let rows = IconKind::ALL.len().div_ceil(cols);
        let cell_w = 188.0_f32;
        let cell_h = 104.0_f32;
        let gap = 12.0_f32;
        let header_h = 50.0_f32;
        let width = (cols as f32 * cell_w + (cols + 1) as f32 * gap).ceil() as u32;
        let height = (header_h + rows as f32 * cell_h + (rows + 1) as f32 * gap).ceil() as u32;

        let mut pixmap = Pixmap::new(width, height).unwrap();
        // #181a1f dark canvas
        pixmap.fill(Color::from_rgba8(0x18, 0x1a, 0x1f, 255));

        let mut text = TextEngine::new();
        text.draw_label(
            &mut pixmap,
            "Scene — Official Lucide SVG Icons (18px & 36px · White & #C8F526)",
            gap,
            16.0,
            width as f32 - gap * 2.0,
            15.0,
            true,
            TEXT_PRIMARY,
            1.0,
        );

        let mut card_bg = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        card_bg.set_color_rgba8(0x21, 0x24, 0x2b, 255);

        let mut card_border = Paint {
            anti_alias: true,
            ..Paint::default()
        };
        card_border.set_color_rgba8(255, 255, 255, 24);
        let border_stroke = Stroke {
            width: 1.0,
            ..Stroke::default()
        };

        for (idx, &kind) in IconKind::ALL.iter().enumerate() {
            let col = idx % cols;
            let row = idx / cols;
            let x = gap + col as f32 * (cell_w + gap);
            let y = header_h + gap + row as f32 * (cell_h + gap);

            if let Some(card) = rounded_rect_path(x, y, cell_w, cell_h, 10.0) {
                pixmap.fill_path(
                    &card,
                    &card_bg,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
                pixmap.stroke_path(
                    &card,
                    &card_border,
                    &border_stroke,
                    Transform::identity(),
                    None,
                );
            }

            let label = format!("{kind:?}");
            text.draw_label_centered(
                &mut pixmap,
                &label,
                x,
                y + 8.0,
                cell_w,
                18.0,
                11.5,
                true,
                TEXT_SECONDARY,
                1.0,
            );

            let icon_y = y + 64.0;
            // 18px white, 18px lime, 36px white, 36px lime
            draw_lucide_icon(&mut pixmap, kind, x + 26.0, icon_y, 18.0, TEXT_PRIMARY, 1.0);
            draw_lucide_icon(&mut pixmap, kind, x + 56.0, icon_y, 18.0, ACCENT_LIME, 1.0);
            draw_lucide_icon(
                &mut pixmap,
                kind,
                x + 102.0,
                icon_y,
                36.0,
                TEXT_PRIMARY,
                1.0,
            );
            draw_lucide_icon(&mut pixmap, kind, x + 154.0, icon_y, 36.0, ACCENT_LIME, 1.0);
        }

        // Verify lime pixels are present across the rendered contact sheet.
        assert!(
            pixmap
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[0] >= 180 && px[1] >= 220 && px[2] <= 60)
        );

        if let Some(out_path) = std::env::var_os("SCENE_ICON_PREVIEW_PATH") {
            let path = std::path::PathBuf::from(out_path);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            pixmap.save_png(&path).unwrap();
        }
    }
}
