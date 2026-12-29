//! Minimal zero-dependency SVG XML element parser and basic shape builders.

use tiny_skia::{Path, PathBuilder};

use super::path_data::{PathCursor, append_path_data};

/// Cubic Bezier control-point factor for 90-degree circular arcs: `4 * (sqrt(2) - 1) / 3`.
const KAPPA: f64 = 0.552_284_749_830_793_6;

/// Parse error returned by [`parse_svg_paths`] and [`super::parse_path_data`].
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
    pub(super) fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
        }
    }
}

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
