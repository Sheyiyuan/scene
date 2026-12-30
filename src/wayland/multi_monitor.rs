//! Multi-monitor `wl_output` metadata, portal stream matching, combined-workspace slicing,
//! and recording stream coordinate mapping.

use skypath_core::{DisplayInfo, ScreenRect};
use wayland_client::protocol::wl_output;

use crate::{
    fast_capture::FastOutputTarget,
    geometry::{MonitorRect, RectI},
    image_io::RgbaImage,
    session::detect_combined_workspace,
};

use super::DaemonState;

impl DaemonState {
    pub(super) fn collect_output_descriptors(
        &self,
    ) -> Vec<(wl_output::WlOutput, OutputDescriptor)> {
        let mut out = Vec::new();
        for output in self.output_state.outputs() {
            if let Some(info) = self.output_state.info(&output) {
                let (x, y) = info.logical_position.unwrap_or(info.location);
                let rotated = matches!(
                    info.transform,
                    wl_output::Transform::_90
                        | wl_output::Transform::_270
                        | wl_output::Transform::Flipped90
                        | wl_output::Transform::Flipped270
                );
                let mode_size = info.modes.iter().find(|m| m.current).map(|m| {
                    if rotated {
                        (m.dimensions.1, m.dimensions.0)
                    } else {
                        m.dimensions
                    }
                });
                let (w, h) = info
                    .logical_size
                    .filter(|&(w, h)| w > 0 && h > 0)
                    .unwrap_or_else(|| {
                        mode_size
                            .map(|(mw, mh)| {
                                let s = info.scale_factor.max(1);
                                (mw / s, mh / s)
                            })
                            .unwrap_or((1920, 1080))
                    });
                let scale = mode_size.and_then(|(mw, _)| {
                    if w > 0 {
                        Some(mw as f64 / w as f64)
                    } else {
                        None
                    }
                });
                let desc = OutputDescriptor {
                    rect: MonitorRect::new(x, y, w, h),
                    location: info.location,
                    logical_position: info.logical_position,
                    logical_size: info.logical_size.filter(|&(lw, lh)| lw > 0 && lh > 0),
                    mode_size,
                    scale,
                };
                out.push((output, desc));
            }
        }
        out
    }

    pub(super) fn collect_monitors(&self) -> Vec<(wl_output::WlOutput, MonitorRect, Option<f64>)> {
        self.collect_output_descriptors()
            .into_iter()
            .map(|(output, desc)| (output, desc.rect, desc.scale))
            .collect()
    }

    pub(super) fn monitor_for_output(
        &self,
        output: Option<&wl_output::WlOutput>,
    ) -> Option<MonitorRect> {
        let monitors = self.collect_monitors();
        if let Some(out) = output
            && let Some((_, rect, _)) = monitors.iter().find(|(o, _, _)| o == out)
        {
            return Some(*rect);
        }
        monitors.first().map(|(_, rect, _)| *rect)
    }

    pub(super) fn collect_fast_output_targets(
        &self,
        output_entries: &[(wl_output::WlOutput, OutputDescriptor)],
    ) -> Vec<FastOutputTarget> {
        output_entries
            .iter()
            .map(|(output, desc)| {
                let name = self
                    .output_state
                    .info(output)
                    .and_then(|info| info.name)
                    .unwrap_or_default();
                let logical_w = desc.rect.width.max(1) as u32;
                let logical_h = desc.rect.height.max(1) as u32;
                let scale = desc
                    .scale
                    .filter(|s| s.is_finite() && *s > 0.1)
                    .unwrap_or(1.0);
                FastOutputTarget {
                    name,
                    rect: desc.rect,
                    logical_w,
                    logical_h,
                    scale,
                }
            })
            .collect()
    }

    /// Capture static full-resolution frames across all displays.
    ///
    /// Tries zero-prompt fast capture (`ext_image_copy_capture_manager_v1` ->
    /// `zwlr_screencopy_manager_v1` -> `org.kde.KWin.ScreenShot2`)
    /// first according to `[capture] backend`, and seamlessly falls back to the persistent
    /// `ScreenCast` PipeWire session when fast capture is unavailable or disabled.
    pub(super) fn capture_static_slices(
        &mut self,
        allow_reauth: bool,
        show_cursor: bool,
    ) -> Result<StaticCaptureResult, String> {
        let output_entries = self.collect_output_descriptors();
        let targets = self.collect_fast_output_targets(&output_entries);
        let backend_pref = self.app_config.capture.backend;
        if let Some((_backend, frames)) =
            self.fast_capture
                .capture_static(&targets, show_cursor, backend_pref)
        {
            let slices = frames
                .into_iter()
                .map(|frame| PreparedMonitorSlice {
                    display: frame.display,
                    output_index: Some(frame.output_index),
                    image: frame.image,
                })
                .collect();
            return Ok(StaticCaptureResult {
                output_entries,
                slices,
                was_sliced: false,
            });
        }

        let output_descs: Vec<OutputDescriptor> = output_entries.iter().map(|(_, d)| *d).collect();
        let monitor_rects: Vec<MonitorRect> = output_descs.iter().map(|d| d.rect).collect();
        let topology_key = monitor_topology_key(&monitor_rects);
        let effective_allow_reauth =
            allow_reauth && self.reauth_attempted_topology.as_ref() != Some(&topology_key);

        let (captures, reauthed) = self
            .session
            .capture_all_displays_with_cursor(&monitor_rects, effective_allow_reauth, show_cursor)
            .map_err(|e| format!("screen capture failed: {e}"))?;
        if reauthed {
            self.reauth_attempted_topology = Some(topology_key);
        }

        let raw_displays: Vec<(DisplayInfo, RgbaImage)> = captures
            .into_iter()
            .map(|cap| {
                let img = RgbaImage::from_raw_frame(&cap.frame);
                (cap.display, img)
            })
            .collect();
        let (slices, was_sliced) = prepare_display_slices(raw_displays, &output_descs);
        Ok(StaticCaptureResult {
            output_entries,
            slices,
            was_sliced,
        })
    }
}

pub(super) struct StaticCaptureResult {
    pub(super) output_entries: Vec<(wl_output::WlOutput, OutputDescriptor)>,
    pub(super) slices: Vec<PreparedMonitorSlice>,
    pub(super) was_sliced: bool,
}

/// Pure geometry metadata extracted from a Wayland `wl_output` for deterministic matching and
/// combined-workspace slicing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OutputDescriptor {
    pub rect: MonitorRect,
    pub location: (i32, i32),
    pub logical_position: Option<(i32, i32)>,
    pub logical_size: Option<(i32, i32)>,
    pub mode_size: Option<(i32, i32)>,
    pub scale: Option<f64>,
}

/// Per-monitor capture slice ready to be bound to a Wayland `wl_output`.
#[derive(Debug, Clone)]
pub struct PreparedMonitorSlice {
    pub display: DisplayInfo,
    pub output_index: Option<usize>,
    pub image: RgbaImage,
}

pub(super) struct PreparedDisplay {
    pub(super) display: DisplayInfo,
    pub(super) output: Option<wl_output::WlOutput>,
    pub(super) image: RgbaImage,
}

pub(super) fn monitor_topology_key(rects: &[MonitorRect]) -> Vec<(i32, i32, i32, i32)> {
    let mut key: Vec<(i32, i32, i32, i32)> = rects
        .iter()
        .map(|r| (r.x, r.y, r.width, r.height))
        .collect();
    key.sort_unstable();
    key
}

/// Assign each captured [`DisplayInfo`] to a **distinct** Wayland output index in `outputs`.
///
/// Uses a four-pass greedy matching strategy so no two captures are ever assigned to the same
/// `wl_output` when enough outputs exist:
/// 1. Exact logical position AND logical size match.
/// 2. Exact logical position (or `wl_output` location) match.
/// 3. Exact logical size OR exact physical mode dimensions match.
/// 4. Closest monitor center distance (breaking ties by lowest unassigned index).
pub fn assign_captures_to_outputs(
    displays: &[DisplayInfo],
    outputs: &[OutputDescriptor],
) -> Vec<Option<usize>> {
    let mut assigned = vec![None; displays.len()];
    if displays.is_empty() || outputs.is_empty() {
        return assigned;
    }

    let mut used = vec![false; outputs.len()];

    // Pass 1: exact logical position AND logical size match.
    for (di, d) in displays.iter().enumerate() {
        if assigned[di].is_some() {
            continue;
        }
        let pos = (d.rect.x, d.rect.y);
        let size = (d.rect.width as i32, d.rect.height as i32);
        if let Some(oi) = outputs.iter().enumerate().position(|(i, o)| {
            !used[i]
                && ((o.logical_position == Some(pos) && o.logical_size == Some(size))
                    || (o.rect.x == pos.0
                        && o.rect.y == pos.1
                        && o.rect.width == size.0
                        && o.rect.height == size.1))
        }) {
            assigned[di] = Some(oi);
            used[oi] = true;
        }
    }

    // Pass 2: exact logical position (or wl_output location) match.
    for (di, d) in displays.iter().enumerate() {
        if assigned[di].is_some() {
            continue;
        }
        let pos = (d.rect.x, d.rect.y);
        if let Some(oi) = outputs.iter().enumerate().position(|(i, o)| {
            !used[i]
                && (o.logical_position == Some(pos)
                    || o.location == pos
                    || (o.rect.x == pos.0 && o.rect.y == pos.1))
        }) {
            assigned[di] = Some(oi);
            used[oi] = true;
        }
    }

    // Pass 3: exact logical size OR exact physical mode dimensions match.
    for (di, d) in displays.iter().enumerate() {
        if assigned[di].is_some() {
            continue;
        }
        let lsize = (d.rect.width as i32, d.rect.height as i32);
        let psize = (d.pixel_width as i32, d.pixel_height as i32);
        if let Some(oi) = outputs.iter().enumerate().position(|(i, o)| {
            !used[i]
                && (o.logical_size == Some(lsize)
                    || (o.rect.width == lsize.0 && o.rect.height == lsize.1)
                    || o.mode_size == Some(psize))
        }) {
            assigned[di] = Some(oi);
            used[oi] = true;
        }
    }

    // Pass 4: closest monitor center distance (ties broken by lowest remaining unassigned index).
    for (di, d) in displays.iter().enumerate() {
        if assigned[di].is_some() {
            continue;
        }
        let dcx = i64::from(d.rect.x) * 2 + i64::from(d.rect.width);
        let dcy = i64::from(d.rect.y) * 2 + i64::from(d.rect.height);
        let best = outputs
            .iter()
            .enumerate()
            .filter(|&(i, _)| !used[i])
            .min_by_key(|&(i, o)| {
                let ocx = i64::from(o.rect.x) * 2 + i64::from(o.rect.width);
                let ocy = i64::from(o.rect.y) * 2 + i64::from(o.rect.height);
                let dx = dcx - ocx;
                let dy = dcy - ocy;
                (
                    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)),
                    i,
                )
            })
            .map(|(i, _)| i);
        if let Some(oi) = best {
            assigned[di] = Some(oi);
            used[oi] = true;
        }
    }

    assigned
}

/// Expand raw captured `(DisplayInfo, RgbaImage)` streams into per-monitor slices aligned with
/// `outputs`.
///
/// - If a single combined "Entire Workspace / All Screens" stream spans multiple monitors, slices
///   its backing `RgbaImage` cleanly into one [`PreparedMonitorSlice`] per covered monitor and
///   returns `(slices, true)`.
/// - Otherwise assigns each stream 1-to-1 to a distinct output via [`assign_captures_to_outputs`]
///   and returns `(slices, false)`.
pub fn prepare_display_slices(
    captures: Vec<(DisplayInfo, RgbaImage)>,
    outputs: &[OutputDescriptor],
) -> (Vec<PreparedMonitorSlice>, bool) {
    if captures.len() == 1 && outputs.len() > 1 {
        let monitor_rects: Vec<MonitorRect> = outputs.iter().map(|o| o.rect).collect();
        if let Some(mapping) = detect_combined_workspace(captures[0].0.rect, &monitor_rects) {
            let (_, ref full_image) = captures[0];
            let mut sliced = Vec::with_capacity(outputs.len());
            for (idx, out) in outputs.iter().enumerate() {
                if out.rect.width <= 0 || out.rect.height <= 0 {
                    continue;
                }
                let rel = RectI::new(
                    out.rect.x - mapping.origin_x,
                    out.rect.y - mapping.origin_y,
                    out.rect.width as u32,
                    out.rect.height as u32,
                );
                let Some(cropped) =
                    full_image.crop_logical(mapping.logical_width, mapping.logical_height, rel)
                else {
                    continue;
                };
                let scale = out
                    .scale
                    .filter(|s| s.is_finite() && *s > 0.1)
                    .unwrap_or_else(|| cropped.width as f64 / (out.rect.width.max(1) as f64));
                let display = DisplayInfo {
                    index: idx as u32,
                    primary: out.rect.contains(0, 0),
                    rect: ScreenRect {
                        x: out.rect.x,
                        y: out.rect.y,
                        width: out.rect.width as u32,
                        height: out.rect.height as u32,
                    },
                    pixel_width: cropped.width,
                    pixel_height: cropped.height,
                    scale,
                };
                sliced.push(PreparedMonitorSlice {
                    display,
                    output_index: Some(idx),
                    image: cropped,
                });
            }
            if sliced.len() >= 2 {
                if !sliced.iter().any(|s| s.display.primary)
                    && let Some(first) = sliced.first_mut()
                {
                    first.display.primary = true;
                }
                return (sliced, true);
            }
        }
    }

    let displays: Vec<DisplayInfo> = captures.iter().map(|(d, _)| d.clone()).collect();
    let assignments = assign_captures_to_outputs(&displays, outputs);
    let slices = captures
        .into_iter()
        .zip(assignments)
        .map(|((display, image), output_index)| PreparedMonitorSlice {
            display,
            output_index,
            image,
        })
        .collect();
    (slices, false)
}

/// Resolved PipeWire stream target for recording a monitor-local logical crop rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordingStreamTarget {
    /// `DisplayInfo::index` passed to [`CaptureSession::subscribe_frames`].
    pub display_index: u32,
    /// Logical crop rectangle in the PipeWire stream's coordinate space.
    pub stream_rect: RectI,
    /// Total logical dimensions `(width, height)` of the PipeWire stream.
    pub stream_logical_size: (u32, u32),
}

fn clamp_rect_to_size(rect: RectI, max_w: u32, max_h: u32) -> Option<RectI> {
    if max_w == 0 || max_h == 0 || rect.is_empty() {
        return None;
    }
    let mw = max_w as i32;
    let mh = max_h as i32;
    let x0 = rect.x.clamp(0, mw);
    let y0 = rect.y.clamp(0, mh);
    let x1 = rect.right().clamp(x0, mw);
    let y1 = rect.bottom().clamp(y0, mh);
    let w = (x1 - x0) as u32;
    let h = (y1 - y0) as u32;
    (w > 0 && h > 0).then(|| RectI::new(x0, y0, w, h))
}

/// Map a monitor-local logical recording rectangle (`local_rect` on `target_monitor_rect` /
/// `target_output_idx`) onto the exact PipeWire stream `(display_index, stream_rect, stream_logical_size)`.
///
/// Works seamlessly for single-monitor setups, multi-monitor per-display PipeWire streams, and
/// KDE's single combined "Entire Workspace" PipeWire stream (including negative origins).
pub fn resolve_recording_stream_target(
    displays: &[DisplayInfo],
    outputs: &[OutputDescriptor],
    target_output_idx: Option<usize>,
    target_monitor_rect: MonitorRect,
    local_rect: RectI,
) -> Option<RecordingStreamTarget> {
    if displays.is_empty() || local_rect.is_empty() {
        return None;
    }

    // 1. Combined-workspace stream spanning multiple Wayland monitors.
    if displays.len() == 1 && outputs.len() > 1 {
        let monitor_rects: Vec<MonitorRect> = outputs.iter().map(|o| o.rect).collect();
        if let Some(mapping) = detect_combined_workspace(displays[0].rect, &monitor_rects) {
            let mon_rect = target_output_idx
                .and_then(|idx| outputs.get(idx).map(|o| o.rect))
                .unwrap_or(target_monitor_rect);
            let shifted = RectI::new(
                mon_rect.x - mapping.origin_x + local_rect.x,
                mon_rect.y - mapping.origin_y + local_rect.y,
                local_rect.w,
                local_rect.h,
            );
            let stream_rect =
                clamp_rect_to_size(shifted, mapping.logical_width, mapping.logical_height)?;
            return Some(RecordingStreamTarget {
                display_index: displays[0].index,
                stream_rect,
                stream_logical_size: (mapping.logical_width, mapping.logical_height),
            });
        }
    }

    // 2. Per-monitor PipeWire streams: match via deterministic 1-to-1 output assignment.
    let assignments = assign_captures_to_outputs(displays, outputs);
    let display_idx = target_output_idx
        .and_then(|oi| assignments.iter().position(|&a| a == Some(oi)))
        .or_else(|| {
            // Fallback: match display whose rect matches target_monitor_rect closest by center.
            let tcx = i64::from(target_monitor_rect.x) * 2 + i64::from(target_monitor_rect.width);
            let tcy = i64::from(target_monitor_rect.y) * 2 + i64::from(target_monitor_rect.height);
            displays
                .iter()
                .enumerate()
                .min_by_key(|&(i, d)| {
                    let dcx = i64::from(d.rect.x) * 2 + i64::from(d.rect.width);
                    let dcy = i64::from(d.rect.y) * 2 + i64::from(d.rect.height);
                    let dx = tcx - dcx;
                    let dy = tcy - dcy;
                    (
                        dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy)),
                        i,
                    )
                })
                .map(|(i, _)| i)
        })
        .unwrap_or(0);

    let display = &displays[display_idx];
    let stream_rect = clamp_rect_to_size(local_rect, display.rect.width, display.rect.height)?;
    Some(RecordingStreamTarget {
        display_index: display.index,
        stream_rect,
        stream_logical_size: (display.rect.width, display.rect.height),
    })
}

pub(super) fn best_display_for_rect(
    captures: &[PreparedDisplay],
    rect: ScreenRect,
) -> Option<(usize, &PreparedDisplay, RectI)> {
    let mut best: Option<(usize, u64, RectI)> = None;
    for (idx, cap) in captures.iter().enumerate() {
        let Some(inter) = rect.intersection(cap.display.rect) else {
            continue;
        };
        let area = u64::from(inter.width) * u64::from(inter.height);
        if area > 0 && best.is_none_or(|(_, best_area, _)| area > best_area) {
            let local = RectI::new(
                inter.x - cap.display.rect.x,
                inter.y - cap.display.rect.y,
                inter.width,
                inter.height,
            );
            best = Some((idx, area, local));
        }
    }
    best.map(|(idx, _, local)| (idx, &captures[idx], local))
}
