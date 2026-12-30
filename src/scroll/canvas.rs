//! O(1) amortized bidirectional RGBA8 canvas backing [`super::ScrollStitcher`].

use crate::image_io::RgbaImage;

use super::matcher::LumaSampling;

/// Contiguous logical RGBA8 image assembled from four O(1)-updatable row bands:
/// `[header_rows] + [top_body_rev (reversed)] + [bottom_body] + [footer_rows]`.
pub(super) struct StitchedCanvas {
    width: u32,
    header_rows: Vec<u8>,
    top_body_rev: Vec<u8>,
    bottom_body: Vec<u8>,
    footer_rows: Vec<u8>,
}

impl StitchedCanvas {
    pub(super) fn new() -> Self {
        Self {
            width: 0,
            header_rows: Vec::new(),
            top_body_rev: Vec::new(),
            bottom_body: Vec::new(),
            footer_rows: Vec::new(),
        }
    }

    pub(super) fn reset_with_initial(&mut self, width: u32, pixels: Vec<u8>) {
        self.width = width;
        self.header_rows.clear();
        self.top_body_rev.clear();
        self.bottom_body = pixels;
        self.footer_rows.clear();
    }

    pub(super) fn row_bytes(&self) -> usize {
        (self.width as usize).saturating_mul(4)
    }

    pub(super) fn header_height(&self) -> u32 {
        self.header_rows
            .len()
            .checked_div(self.row_bytes())
            .unwrap_or(0) as u32
    }

    pub(super) fn top_body_rows(&self) -> u32 {
        self.top_body_rev
            .len()
            .checked_div(self.row_bytes())
            .unwrap_or(0) as u32
    }

    pub(super) fn bottom_body_rows(&self) -> u32 {
        self.bottom_body
            .len()
            .checked_div(self.row_bytes())
            .unwrap_or(0) as u32
    }

    pub(super) fn dynamic_body_height(&self) -> u32 {
        self.top_body_rows().saturating_add(self.bottom_body_rows())
    }

    pub(super) fn footer_height(&self) -> u32 {
        self.footer_rows
            .len()
            .checked_div(self.row_bytes())
            .unwrap_or(0) as u32
    }

    pub(super) fn total_height(&self) -> u32 {
        self.header_height()
            .saturating_add(self.dynamic_body_height())
            .saturating_add(self.footer_height())
    }

    pub(super) fn set_header_from_frame(&mut self, frame: &RgbaImage, rows: u32) {
        let rb = self.row_bytes();
        self.header_rows.clear();
        self.header_rows
            .extend_from_slice(&frame.pixels[..(rows as usize) * rb]);
    }

    pub(super) fn truncate_header(&mut self, rows: u32) {
        let rb = self.row_bytes();
        self.header_rows.truncate((rows as usize) * rb);
    }

    pub(super) fn set_footer_from_frame(&mut self, frame: &RgbaImage, rows: u32) {
        let rb = self.row_bytes();
        let start = ((frame.height.saturating_sub(rows)) as usize) * rb;
        self.footer_rows.clear();
        self.footer_rows.extend_from_slice(&frame.pixels[start..]);
    }

    pub(super) fn append_dynamic_rows_from_frame(
        &mut self,
        frame: &RgbaImage,
        src_start_y: u32,
        src_end_y: u32,
    ) {
        let rb = self.row_bytes();
        let byte_start = (src_start_y as usize) * rb;
        let byte_end = (src_end_y as usize) * rb;
        self.bottom_body
            .extend_from_slice(&frame.pixels[byte_start..byte_end]);
    }

    /// Prepend rows `[src_start_y .. src_end_y)` from `frame` above logical dynamic row 0 in O(k)
    /// time by pushing rows in reverse order onto `top_body_rev`.
    pub(super) fn prepend_dynamic_rows_from_frame(
        &mut self,
        frame: &RgbaImage,
        src_start_y: u32,
        src_end_y: u32,
    ) {
        let rb = self.row_bytes();
        let count = src_end_y.saturating_sub(src_start_y) as usize;
        if count == 0 || rb == 0 {
            return;
        }
        self.top_body_rev.reserve(count * rb);
        for y in (src_start_y..src_end_y).rev() {
            let off = (y as usize) * rb;
            self.top_body_rev
                .extend_from_slice(&frame.pixels[off..off + rb]);
        }
    }

    pub(super) fn trim_dynamic_top(&mut self, rows: u32) {
        let rb = self.row_bytes();
        if rows == 0 || rb == 0 {
            return;
        }
        let from_top = rows.min(self.top_body_rows());
        if from_top > 0 {
            let new_len = self.top_body_rev.len() - (from_top as usize) * rb;
            self.top_body_rev.truncate(new_len);
        }
        let rem = (rows - from_top).min(self.bottom_body_rows());
        if rem > 0 {
            self.bottom_body.drain(..(rem as usize) * rb);
        }
    }

    pub(super) fn trim_dynamic_bottom(&mut self, rows: u32) {
        let rb = self.row_bytes();
        if rows == 0 || rb == 0 {
            return;
        }
        let from_bottom = rows.min(self.bottom_body_rows());
        if from_bottom > 0 {
            let new_len = self.bottom_body.len() - (from_bottom as usize) * rb;
            self.bottom_body.truncate(new_len);
        }
        let rem = (rows - from_bottom).min(self.top_body_rows());
        if rem > 0 {
            self.top_body_rev.drain(..(rem as usize) * rb);
        }
    }

    pub(super) fn flush_header_tail_to_top_body(&mut self, rows: u32) {
        let rb = self.row_bytes();
        let header_h = self.header_height();
        let count = rows.min(header_h);
        if count == 0 || rb == 0 {
            return;
        }
        let start_row = header_h - count;
        self.top_body_rev.reserve((count as usize) * rb);
        for y in (start_row..header_h).rev() {
            let off = (y as usize) * rb;
            self.top_body_rev
                .extend_from_slice(&self.header_rows[off..off + rb]);
        }
    }

    pub(super) fn flush_footer_head_to_bottom_body(&mut self, rows: u32, drain_footer: bool) {
        let rb = self.row_bytes();
        let count = rows.min(self.footer_height());
        if count == 0 || rb == 0 {
            return;
        }
        let flush_bytes = (count as usize) * rb;
        self.bottom_body
            .extend_from_slice(&self.footer_rows[..flush_bytes]);
        if drain_footer {
            self.footer_rows.drain(..flush_bytes);
        }
    }

    /// Sample grayscale luma rows directly from logical dynamic body rows
    /// `[start_row .. start_row + row_count)` using `sampling`, spanning across `top_body_rev`
    /// and `bottom_body` without copying or materializing the full canvas.
    pub(super) fn sample_dynamic_luma_range(
        &self,
        start_row: u32,
        row_count: u32,
        sampling: LumaSampling,
    ) -> Vec<u8> {
        let dyn_h = self.dynamic_body_height();
        let clamped_start = start_row.min(dyn_h);
        let clamped_end = clamped_start.saturating_add(row_count).min(dyn_h);
        let actual_rows = (clamped_end - clamped_start) as usize;
        if actual_rows == 0 || sampling.sampled_w == 0 || self.width == 0 {
            return Vec::new();
        }

        let rb = self.row_bytes();
        let top_h = self.top_body_rows();
        let byte_start = sampling.x_start * 4;
        let byte_end = sampling.x_end * 4;
        let mut out = Vec::with_capacity(actual_rows * sampling.sampled_w);

        for dyn_y in clamped_start..clamped_end {
            let rgba_row = if dyn_y < top_h {
                let rev_idx = (top_h - 1 - dyn_y) as usize;
                let off = rev_idx * rb;
                &self.top_body_rev[off..off + rb]
            } else {
                let bot_y = (dyn_y - top_h) as usize;
                let off = bot_y * rb;
                &self.bottom_body[off..off + rb]
            };
            let slice = &rgba_row[byte_start..byte_end];
            for px in slice.as_chunks::<4>().0.iter().step_by(sampling.x_step) {
                let luma =
                    ((u32::from(px[0]) * 77 + u32::from(px[1]) * 150 + u32::from(px[2]) * 29 + 128)
                        >> 8) as u8;
                out.push(luma);
            }
        }
        debug_assert_eq!(out.len(), actual_rows * sampling.sampled_w);
        out
    }

    fn row_slice(
        &self,
        y: u32,
        header_h: u32,
        top_h: u32,
        bottom_h: u32,
        row_bytes: usize,
    ) -> &[u8] {
        if y < header_h {
            let start = (y as usize) * row_bytes;
            &self.header_rows[start..start + row_bytes]
        } else if y < header_h + top_h {
            let dyn_y = y - header_h;
            let rev_idx = (top_h - 1 - dyn_y) as usize;
            let start = rev_idx * row_bytes;
            &self.top_body_rev[start..start + row_bytes]
        } else if y < header_h + top_h + bottom_h {
            let bot_y = (y - header_h - top_h) as usize;
            let start = bot_y * row_bytes;
            &self.bottom_body[start..start + row_bytes]
        } else {
            let fy = (y - header_h - top_h - bottom_h) as usize;
            let start = fy * row_bytes;
            &self.footer_rows[start..start + row_bytes]
        }
    }

    /// Render a fast downsampled RGBA8 thumbnail of the stitched image (or its active growing
    /// edge — bottom tail when `show_top_edge` is false, top head when true — when taller than
    /// `max_h` at the target aspect ratio).
    pub(super) fn render_preview(
        &self,
        target_w: u32,
        max_h: u32,
        show_top_edge: bool,
    ) -> Option<RgbaImage> {
        let total_h = self.total_height();
        if self.width == 0 || total_h == 0 || target_w == 0 || max_h == 0 {
            return None;
        }

        let src_w = self.width;
        let out_w = target_w.min(src_w).max(1);
        let scaled_h = ((u64::from(total_h) * u64::from(out_w)) / u64::from(src_w)).max(1);

        let (out_h, src_y_start, src_y_span) = if scaled_h <= u64::from(max_h) {
            (scaled_h as u32, 0u32, total_h)
        } else {
            let span = ((u64::from(max_h) * u64::from(src_w)) / u64::from(out_w))
                .clamp(1, u64::from(total_h)) as u32;
            let start = if show_top_edge { 0 } else { total_h - span };
            (max_h, start, span)
        };

        let row_bytes = (src_w as usize) * 4;
        let header_h = self.header_height();
        let top_h = self.top_body_rows();
        let bottom_h = self.bottom_body_rows();
        let mut out = Vec::with_capacity((out_w as usize) * (out_h as usize) * 4);

        for oy in 0..out_h {
            let sy0 =
                src_y_start + ((u64::from(oy) * u64::from(src_y_span)) / u64::from(out_h)) as u32;
            let sy1 = (src_y_start
                + ((u64::from(oy + 1) * u64::from(src_y_span)) / u64::from(out_h)) as u32)
                .max(sy0 + 1)
                .min(total_h);
            let sy_mid = (sy0 + sy1 - 1) / 2;
            let sample_ys = if sy_mid != sy0 {
                [sy0, sy_mid]
            } else {
                [sy0, sy0]
            };
            let y_count = if sy_mid != sy0 { 2 } else { 1 };

            let row0 = self.row_slice(sample_ys[0], header_h, top_h, bottom_h, row_bytes);
            let row1 = self.row_slice(sample_ys[1], header_h, top_h, bottom_h, row_bytes);

            for ox in 0..out_w {
                let sx0 = ((u64::from(ox) * u64::from(src_w)) / u64::from(out_w)) as usize;
                let sx1 = (((u64::from(ox + 1) * u64::from(src_w)) / u64::from(out_w)) as usize)
                    .max(sx0 + 1)
                    .min(src_w as usize);
                let sx_mid = (sx0 + sx1 - 1) / 2;
                let x_count = if sx_mid != sx0 { 2 } else { 1 };

                let mut acc = [0u32; 4];
                let rows = [row0, row1];
                let xs = [sx0, sx_mid];
                for r in rows.iter().take(y_count) {
                    for &sx in xs.iter().take(x_count) {
                        let off = sx * 4;
                        acc[0] += u32::from(r[off]);
                        acc[1] += u32::from(r[off + 1]);
                        acc[2] += u32::from(r[off + 2]);
                        acc[3] += u32::from(r[off + 3]);
                    }
                }
                let denom = (y_count * x_count) as u32;
                out.push(((acc[0] + denom / 2) / denom) as u8);
                out.push(((acc[1] + denom / 2) / denom) as u8);
                out.push(((acc[2] + denom / 2) / denom) as u8);
                out.push(((acc[3] + denom / 2) / denom) as u8);
            }
        }

        RgbaImage::new(out_w, out_h, out).ok()
    }

    pub(super) fn finish(self) -> Option<RgbaImage> {
        let total_h = self.total_height();
        if self.width == 0 || total_h == 0 {
            return None;
        }
        let rb = self.row_bytes();
        let top_h = self.top_body_rows() as usize;
        let mut pixels = Vec::with_capacity((total_h as usize) * rb);
        pixels.extend_from_slice(&self.header_rows);
        for i in (0..top_h).rev() {
            let off = i * rb;
            pixels.extend_from_slice(&self.top_body_rev[off..off + rb]);
        }
        pixels.extend_from_slice(&self.bottom_body);
        pixels.extend_from_slice(&self.footer_rows);
        RgbaImage::new(self.width, total_h, pixels).ok()
    }
}
