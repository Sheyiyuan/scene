//! Canvas annotation preview and live text session caret/preedit overlay rendering.

use tiny_skia::{FillRule, LineCap, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::{
    annotate::{self, PreviewViewport},
    image_io::RgbaImage,
    ime::CaretRectLogical,
    text::TextEngine,
    theme,
};

use super::{CanvasEditor, TextEditSession};

impl TextEditSession {
    /// Render the live multiline text editor box, lime-underlined Fcitx5 preedit, and caret,
    /// returning the updated surface-logical [`CaretRectLogical`] for `set_cursor_rectangle`.
    pub fn draw_on_pixmap(
        &mut self,
        pixmap: &mut Pixmap,
        vp: &PreviewViewport,
        text: &mut TextEngine,
    ) -> CaretRectLogical {
        let scale = if vp.scale.is_finite() && vp.scale > 0.01 {
            vp.scale
        } else {
            1.0
        };
        let (origin_x_log, origin_y_log, zoom_x, zoom_y) = match vp.dst_phys_rect {
            Some((ox, oy, pw, ph))
                if ox.is_finite()
                    && oy.is_finite()
                    && pw.is_finite()
                    && ph.is_finite()
                    && pw > 0.0
                    && ph > 0.0
                    && vp.base_logical_w > 0.01
                    && vp.base_logical_h > 0.01 =>
            {
                (
                    ox / scale,
                    oy / scale,
                    (pw / scale) / vp.base_logical_w,
                    (ph / scale) / vp.base_logical_h,
                )
            }
            _ => {
                let z = if vp.zoom.is_finite() && vp.zoom > 0.01 {
                    vp.zoom
                } else {
                    1.0
                };
                (vp.dst_x, vp.dst_y, z, z)
            }
        };
        let zoom = (zoom_x + zoom_y) * 0.5;
        let eff = zoom * scale;
        let font_size = self.style.font_size.max(8.0);
        let font_family = self.style.font_family.as_deref();
        let line_height = (font_size * 1.35).max(font_size + 2.0);
        let composed = self.ime.composed_view();
        let caret_visible = self.caret_visible_now();
        self.last_caret_visible = caret_visible;

        // Compute line metrics & caret position in base-image logical coordinates.
        let mut line_starts = Vec::new();
        let mut line_slices = Vec::new();
        let mut offset = 0usize;
        for part in composed.full_text.split('\n') {
            line_starts.push(offset);
            line_slices.push(part);
            offset += part.len() + 1;
        }
        if line_slices.is_empty() {
            line_starts.push(0);
            line_slices.push("");
        }

        let mut max_line_w = font_size * 3.0;
        let mut caret_line_idx = 0usize;
        let mut caret_x_in_line = 0.0_f32;

        for (i, (&start, &line)) in line_starts.iter().zip(line_slices.iter()).enumerate() {
            let end = start + line.len();
            if !line.is_empty() {
                let (lw, _) = text.measure_annotation_text(line, font_size, font_family);
                max_line_w = max_line_w.max(lw);
            }
            if composed.caret_byte_index >= start && composed.caret_byte_index <= end {
                caret_line_idx = i;
                let rel = composed.caret_byte_index - start;
                let prefix = &line[..rel.min(line.len())];
                if !prefix.is_empty() {
                    caret_x_in_line = text
                        .measure_annotation_text(prefix, font_size, font_family)
                        .0;
                } else {
                    caret_x_in_line = 0.0;
                }
            }
        }

        let total_h = (line_slices.len().max(1) as f32) * line_height;
        let pad_x = 8.0_f32;
        let pad_y = 5.0_f32;

        // Map anchor from base-image logical space to surface logical space.
        let anchor_cx = if vp.flip_h {
            vp.base_logical_w - self.canvas_x
        } else {
            self.canvas_x
        };
        let surf_x = origin_x_log + anchor_cx * zoom_x;
        let surf_y = origin_y_log + self.canvas_y * zoom_y;

        let box_x = surf_x - pad_x * zoom;
        let box_y = surf_y - pad_y * zoom;
        let box_w = (max_line_w + pad_x * 2.0 + 6.0) * zoom;
        let box_h = (total_h + pad_y * 2.0) * zoom;
        let xf = Transform::from_scale(scale, scale);

        let pal = theme::palette();

        // 1. Translucent surface backing box + crisp accent focus outline.
        if let Some(bg_path) = theme::rounded_rect_path(box_x, box_y, box_w, box_h, 6.0 * zoom) {
            let mut bg = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            bg.set_color_rgba8(pal.surface_bg[0], pal.surface_bg[1], pal.surface_bg[2], 215);
            pixmap.fill_path(&bg_path, &bg, FillRule::Winding, xf, None);

            let mut border = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            border.set_color_rgba8(pal.accent[0], pal.accent[1], pal.accent[2], 235);
            let st = Stroke {
                width: 1.5,
                ..Stroke::default()
            };
            pixmap.stroke_path(&bg_path, &border, &st, xf, None);
        }

        // 2. Render each line, plus preedit lime underline & optional selection tint.
        let base_draw_x = surf_x / zoom;
        let base_draw_y = surf_y / zoom;
        let shadow_alpha = ((u16::from(self.style.color[3]) * 165 + 127) / 255) as u8;

        for (i, (&start, &line)) in line_starts.iter().zip(line_slices.iter()).enumerate() {
            let end = start + line.len();
            let ly = base_draw_y + i as f32 * line_height;

            // Highlight selected sub-range inside preedit if Fcitx5 provides one.
            if let Some((sel_s, sel_e)) = composed.preedit_selection_range {
                let ov_s = sel_s.max(start);
                let ov_e = sel_e.min(end);
                if ov_s < ov_e {
                    let pre_w = text
                        .measure_annotation_text(&line[..ov_s - start], font_size, font_family)
                        .0;
                    let seg_w = text
                        .measure_annotation_text(
                            &line[ov_s - start..ov_e - start],
                            font_size,
                            font_family,
                        )
                        .0;
                    if let Some(hl) = Rect::from_xywh(
                        surf_x + pre_w * zoom,
                        surf_y + (i as f32 * line_height) * zoom,
                        seg_w.max(2.0) * zoom,
                        line_height * zoom,
                    ) {
                        let mut hl_paint = Paint::default();
                        hl_paint.set_color_rgba8(
                            pal.surface_active[0],
                            pal.surface_active[1],
                            pal.surface_active[2],
                            pal.surface_active[3].max(56),
                        );
                        pixmap.fill_rect(hl, &hl_paint, xf, None);
                    }
                }
            }

            if !line.is_empty() {
                text.draw_annotation_text(
                    pixmap,
                    line,
                    base_draw_x + 1.0,
                    ly + 1.2,
                    0.0,
                    font_size,
                    font_family,
                    (10, 12, 16, shadow_alpha),
                    eff,
                );
                text.draw_annotation_text(
                    pixmap,
                    line,
                    base_draw_x,
                    ly,
                    0.0,
                    font_size,
                    font_family,
                    (
                        self.style.color[0],
                        self.style.color[1],
                        self.style.color[2],
                        self.style.color[3],
                    ),
                    eff,
                );
            }

            // Crisp lime underline beneath active Fcitx5 preedit string.
            if let Some((pre_s, pre_e)) = composed.preedit_range {
                let ov_s = pre_s.max(start);
                let ov_e = pre_e.min(end);
                if ov_s < ov_e {
                    let pre_w = text
                        .measure_annotation_text(&line[..ov_s - start], font_size, font_family)
                        .0;
                    let seg_w = text
                        .measure_annotation_text(
                            &line[ov_s - start..ov_e - start],
                            font_size,
                            font_family,
                        )
                        .0;
                    let ux0 = surf_x + pre_w * zoom;
                    let ux1 = ux0 + seg_w.max(4.0) * zoom;
                    let uy = surf_y + ((i as f32 + 1.0) * line_height - 2.0) * zoom;
                    let mut pb = PathBuilder::new();
                    pb.move_to(ux0, uy);
                    pb.line_to(ux1, uy);
                    if let Some(ul) = pb.finish() {
                        let mut ul_paint = Paint {
                            anti_alias: true,
                            ..Paint::default()
                        };
                        ul_paint.set_color_rgba8(
                            pal.accent[0],
                            pal.accent[1],
                            pal.accent[2],
                            pal.accent[3],
                        );
                        let st = Stroke {
                            width: (2.0 * zoom).clamp(1.2, 3.0),
                            line_cap: LineCap::Round,
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(&ul, &ul_paint, &st, xf, None);
                    }
                }
            }
        }

        // 3. Draw blinking vertical caret and compute exact surface-logical CaretRectLogical.
        let caret_surf_x = surf_x + caret_x_in_line * zoom;
        let caret_surf_y = surf_y + (caret_line_idx as f32 * line_height) * zoom;
        let caret_surf_h = (line_height * zoom).max(14.0);

        if caret_visible
            && !composed.caret_hidden
            && let Some(caret_r) = Rect::from_xywh(
                caret_surf_x,
                caret_surf_y + 1.0,
                (2.0 * zoom).clamp(1.5, 3.0),
                (caret_surf_h - 2.0).max(10.0),
            )
        {
            let mut cp = Paint::default();
            cp.set_color_rgba8(pal.accent[0], pal.accent[1], pal.accent[2], pal.accent[3]);
            pixmap.fill_rect(caret_r, &cp, xf, None);
        }

        let caret_rect = CaretRectLogical::new(
            caret_surf_x.round() as i32,
            caret_surf_y.round() as i32,
            2,
            caret_surf_h.round().max(14.0) as i32,
        );
        self.last_caret_rect = Some(caret_rect);
        caret_rect
    }
}

impl CanvasEditor {
    /// Render committed annotations, live draft, selection highlight, and active text editor onto `pixmap`.
    ///
    /// Returns the updated surface-logical [`CaretRectLogical`] if a [`TextEditSession`] is active.
    pub fn render_on_pixmap(
        &mut self,
        pixmap: &mut Pixmap,
        base: &RgbaImage,
        vp: &PreviewViewport,
        show_selection: bool,
        text: &mut TextEngine,
    ) -> Option<CaretRectLogical> {
        self.render_on_pixmap_opt_base(pixmap, Some(base), vp, show_selection, text)
    }

    /// Render committed annotations, live draft, selection highlight, and active text editor onto
    /// `pixmap`, supporting `base == None` for Live Playback Mode wireframe previews.
    pub fn render_on_pixmap_opt_base(
        &mut self,
        pixmap: &mut Pixmap,
        base: Option<&RgbaImage>,
        vp: &PreviewViewport,
        show_selection: bool,
        text: &mut TextEngine,
    ) -> Option<CaretRectLogical> {
        let sel = if show_selection && self.text_session.is_none() {
            self.selected_item
        } else {
            None
        };

        // When re-editing an existing Text annotation, hide the old committed copy while typing
        // so the live editor box does not draw on top of stale text.
        if let Some(editing_idx) = self.text_session.as_ref().and_then(|t| t.editing_item_idx) {
            let mut filtered = self.doc.clone();
            let _ = filtered.remove(editing_idx);
            annotate::render_doc_on_pixmap_opt_base(
                pixmap,
                base,
                vp,
                &filtered,
                self.draft.as_ref(),
                None,
                text,
            );
        } else {
            annotate::render_doc_on_pixmap_opt_base(
                pixmap,
                base,
                vp,
                &self.doc,
                self.draft.as_ref(),
                sel,
                text,
            );
        }

        self.text_session
            .as_mut()
            .map(|session| session.draw_on_pixmap(pixmap, vp, text))
    }
}
