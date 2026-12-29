//! Full W3C SVG path `d` attribute parser and elliptical arc-to-cubic conversion.

use std::f64::consts::{FRAC_PI_2, TAU};

use tiny_skia::{Path, PathBuilder};

use super::parser::SvgParseError;

/// Parse an SVG path `d` attribute string directly into a [`tiny_skia::Path`].
pub fn parse_path_data(d: &str) -> Result<Path, SvgParseError> {
    let mut pb = PathBuilder::new();
    append_path_data(&mut pb, d)?;
    pb.finish()
        .ok_or_else(|| SvgParseError::new("SVG path data produced an empty path"))
}

pub(super) struct PathCursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> PathCursor<'a> {
    pub(super) fn new(src: &'a str) -> Self {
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

    pub(super) fn has_more_number(&mut self) -> bool {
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

    pub(super) fn next_number(&mut self) -> Result<f64, SvgParseError> {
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

pub(super) fn append_path_data(pb: &mut PathBuilder, d: &str) -> Result<(), SvgParseError> {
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
