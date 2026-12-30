//! Screen recording lifecycle (start / pause / stop / cancel / completion) and notifications.

use std::path::{Path, PathBuf};

use serde_json::json;
use skypath_core::ScreenRect;
use smithay_client_toolkit::shell::{
    WaylandSurface,
    wlr_layer::{KeyboardInteractivity, Layer},
};
use wayland_client::protocol::wl_output;

use crate::{
    annotate::AnnotationDoc,
    config::RecordConfig,
    diagnostics,
    geometry::{MonitorRect, RectI},
    history::HistoryKind,
    protocol::{CaptureCommand, CaptureDelivery, CaptureMode, RecordCommand},
    record::{self, RecordCompletion, RecordError, RecordOptions, RecorderHandle},
    session::captures_cover_monitors,
};

use super::{
    ActiveRecording, DaemonState,
    live_mode::set_layer_if_supported,
    multi_monitor::{OutputDescriptor, monitor_topology_key, resolve_recording_stream_target},
    record_hud::RecordHud,
};

impl DaemonState {
    // ── Screen Recording Lifecycle ───────────────────────────────────────────

    pub(super) fn start_record_command(
        &mut self,
        cmd: RecordCommand,
    ) -> Result<serde_json::Value, String> {
        if self.active_recording.is_some() {
            return Err("a screen recording is already in progress".to_owned());
        }

        let cfg_opts = RecordOptions::from_config(&self.app_config.record);
        let format = cmd.format.unwrap_or(cfg_opts.format);
        let fps = cmd
            .fps
            .or_else(|| {
                if cmd.format.is_some() {
                    Some(format.default_fps())
                } else {
                    self.app_config.record.clamped_fps()
                }
            })
            .unwrap_or_else(|| format.default_fps())
            .clamp(RecordConfig::MIN_FPS, RecordConfig::MAX_FPS);
        let audio = cmd.audio.unwrap_or(cfg_opts.audio);
        let show_cursor = cmd.show_cursor.unwrap_or(cfg_opts.show_cursor);
        let options = RecordOptions {
            format,
            fps,
            audio,
            show_cursor,
            out_path: cmd.out,
            encoder: cfg_opts.encoder,
        };

        match cmd.mode {
            CaptureMode::Screen => {
                let output_entries = self.collect_output_descriptors();
                let (output, mon_rect, mon_scale) = output_entries
                    .iter()
                    .find(|(_, d)| d.rect.contains(0, 0))
                    .or_else(|| output_entries.first())
                    .map(|(o, d)| (Some(o.clone()), d.rect, d.scale))
                    .unwrap_or((None, MonitorRect::new(0, 0, 1920, 1080), Some(1.0)));
                let rect = RectI::new(
                    0,
                    0,
                    mon_rect.width.max(1) as u32,
                    mon_rect.height.max(1) as u32,
                );
                let out_path = self.start_recording_for_rect(
                    rect,
                    output,
                    mon_rect,
                    mon_scale,
                    (0.0, 0.0),
                    options,
                )?;
                Ok(json!({ "recording": true, "path": out_path }))
            }
            CaptureMode::Region | CaptureMode::Window => self.execute_capture(
                CaptureCommand {
                    mode: cmd.mode,
                    delay_secs: 0,
                    delivery: CaptureDelivery::Record(options),
                    show_cursor: None,
                },
                None,
            ),
        }
    }

    pub(super) fn start_recording_from_overlay(
        &mut self,
        options: RecordOptions,
    ) -> Result<PathBuf, String> {
        let Some((rect, output, mon_rect, mon_scale, deck_offset)) =
            self.overlay.as_ref().and_then(|ov| {
                let (mon_idx, rect) = ov.active_selection()?;
                let mon = ov.monitors.get(mon_idx)?;
                let mon_rect = MonitorRect::new(
                    mon.display.rect.x,
                    mon.display.rect.y,
                    mon.logical_w as i32,
                    mon.logical_h as i32,
                );
                Some((
                    rect,
                    mon.output.clone(),
                    mon_rect,
                    Some(mon.effective_scale()),
                    ov.deck_offset(),
                ))
            })
        else {
            return Err("no active selection to record".to_owned());
        };
        self.start_recording_for_rect(rect, output, mon_rect, mon_scale, deck_offset, options)
    }

    pub(super) fn start_recording_for_rect(
        &mut self,
        rect_logical: RectI,
        target_output: Option<wl_output::WlOutput>,
        target_monitor_rect: MonitorRect,
        target_scale: Option<f64>,
        initial_hud_offset: (f32, f32),
        mut options: RecordOptions,
    ) -> Result<PathBuf, String> {
        if self.active_recording.is_some() {
            return Err("a screen recording is already in progress".to_owned());
        }
        if rect_logical.is_empty() {
            return Err("recording region is empty".to_owned());
        }

        // Dismiss overlay / scroll / menus cleanly BEFORE starting PipeWire frame recording.
        self.cancel_scroll_session();
        self.close_context_menu();
        if let Some(ann_id) = self.annotating_pin_id() {
            self.exit_pin_annotate(ann_id);
        }
        self.close_overlay();
        let _ = self.conn.flush();

        if options.out_path.is_none() {
            options.out_path = Some(record::resolve_output_path(
                options.format,
                None,
                self.app_config.record.save_dir_str(),
            ));
        }
        if options.encoder.is_none() {
            options.encoder = self.app_config.record.encoder_str().map(str::to_owned);
        }

        let output_entries = self.collect_output_descriptors();
        let output_descs: Vec<OutputDescriptor> = output_entries.iter().map(|(_, d)| *d).collect();
        let monitor_rects: Vec<MonitorRect> = output_descs.iter().map(|d| d.rect).collect();
        let topology_key = monitor_topology_key(&monitor_rects);

        let had_token = self.session.has_restore_token_cursor(options.show_cursor);
        let backend = self
            .session
            .ensure_connected_cursor(options.show_cursor)
            .map_err(|e| format!("recording ScreenCast connect failed: {e}"))?;
        let mut displays = backend
            .list_displays()
            .map_err(|e| format!("failed to list recording displays: {e}"))?;
        let display_rects: Vec<ScreenRect> = displays.iter().map(|d| d.rect).collect();
        let allow_reauth = self.reauth_attempted_topology.as_ref() != Some(&topology_key);
        if allow_reauth
            && monitor_rects.len() > 1
            && had_token
            && !captures_cover_monitors(&display_rects, &monitor_rects)
        {
            self.reauth_attempted_topology = Some(topology_key);
            displays = self
                .session
                .reauthorize_cursor(options.show_cursor)
                .map_err(|e| format!("recording display re-authorization failed: {e}"))?;
        }
        if displays.is_empty() {
            return Err("no displays available for recording".to_owned());
        }

        let target_output_idx = target_output
            .as_ref()
            .and_then(|out| output_entries.iter().position(|(o, _)| o == out));
        let target = resolve_recording_stream_target(
            &displays,
            &output_descs,
            target_output_idx,
            target_monitor_rect,
            rect_logical,
        )
        .ok_or_else(|| "failed to map recording region onto PipeWire display stream".to_owned())?;

        let effective_fps = if options.fps == 0 {
            options.format.default_fps()
        } else {
            options.fps
        }
        .clamp(RecordConfig::MIN_FPS, RecordConfig::MAX_FPS);

        let sub = self
            .session
            .subscribe_frames(target.display_index, effective_fps, options.show_cursor)
            .map_err(|e| format!("failed to subscribe to screen frames: {e}"))?;

        let session_id = self.next_record_session_id;
        self.next_record_session_id += 1;
        let done_tx = self.record_done_tx.clone();
        let format = options.format;

        let recorder = RecorderHandle::start(
            sub,
            target.stream_rect,
            target.stream_logical_size,
            options,
            Some(Box::new(move |res| {
                let _ = done_tx.send((session_id, res));
            })),
        )
        .map_err(|e| format!("failed to start recorder: {e}"))?;

        let out_path = recorder.status().output_path;
        let viewporter = self.viewporter_proxy().cloned();
        let frac_mgr = self.fractional_scale_proxy().cloned();
        let hud = match RecordHud::new(
            session_id,
            rect_logical,
            target_monitor_rect,
            target_output,
            target_scale,
            format,
            effective_fps,
            initial_hud_offset,
            &self.persisted_style,
            &self.compositor_state,
            &self.layer_shell,
            &self.shm,
            viewporter.as_ref(),
            frac_mgr.as_ref(),
            &self.qh,
        ) {
            Ok(hud) => hud,
            Err(err) => {
                recorder.cancel();
                return Err(err);
            }
        };

        self.active_recording = Some(ActiveRecording {
            session_id,
            recorder,
            hud,
            finalizing: false,
            stop_serial: None,
            last_synced_secs: 0,
            last_synced_paused: false,
        });
        self.sync_tray();
        let _ = self.conn.flush();
        eprintln!("scene: started recording -> {}", out_path.display());
        Ok(out_path)
    }

    pub(super) fn stop_recording(
        &mut self,
        serial: Option<u32>,
    ) -> Result<serde_json::Value, String> {
        if self.active_recording.is_none() {
            return Err("no active screen recording".to_owned());
        }
        if self
            .active_recording
            .as_ref()
            .is_some_and(|rec| rec.hud.annotating)
        {
            self.set_recording_annotating(false);
        }
        let Some(rec) = &mut self.active_recording else {
            return Err("no active screen recording".to_owned());
        };
        if !rec.finalizing {
            rec.finalizing = true;
            if serial.is_some() {
                rec.stop_serial = serial;
            }
            rec.hud.set_finalizing(true);
            rec.recorder.request_stop();
            let _ = self.conn.flush();
        }
        Ok(json!({ "stopping": true }))
    }

    pub(super) fn snapshot_recording(&mut self, serial: Option<u32>) {
        let Some((image, logical_dims)) = self.active_recording.as_ref().and_then(|rec| {
            if rec.finalizing {
                return None;
            }
            let dims = (rec.hud.record_rect.w, rec.hud.record_rect.h);
            Some((rec.recorder.snapshot_rgba(), dims))
        }) else {
            return;
        };

        let Some(image) = image else {
            diagnostics::report_error("录制截图失败", "无法获取当前录屏画面帧");
            return;
        };

        self.copy_image_to_clipboard(&image, serial);
        match self.save_image_silent(&image, None) {
            Ok(saved_path) => {
                let label = format!("Record snapshot {}×{}", image.width, image.height);
                self.push_history(
                    HistoryKind::Capture,
                    label,
                    image,
                    &AnnotationDoc::new(),
                    logical_dims,
                );
                if let Some(rec) = &mut self.active_recording {
                    rec.hud.trigger_snapshot_flash();
                }
                notify_record_snapshot_saved(&saved_path);
            }
            Err(err) => {
                diagnostics::report_error("录制截图失败", &err);
            }
        }
        let _ = self.conn.flush();
    }

    pub(super) fn set_recording_annotating(&mut self, enabled: bool) {
        let Some((currently_annotating, finalizing)) = self
            .active_recording
            .as_ref()
            .map(|rec| (rec.hud.annotating, rec.finalizing))
        else {
            return;
        };
        if enabled && finalizing {
            return;
        }
        if currently_annotating == enabled {
            return;
        }

        if enabled {
            let style = self.persisted_style.style.clone();
            let recents = self.persisted_style.recent_fonts.clone();
            if let Some(rec) = &mut self.active_recording {
                rec.hud.enter_annotate(style, recents);
                rec.hud
                    .layer
                    .set_keyboard_interactivity(KeyboardInteractivity::OnDemand);
            }
            self.sync_recording_hud_layer();
            if let Some(rec) = &self.active_recording {
                rec.hud.apply_input_region(&self.compositor_state);
            }
        } else {
            let had_ime = self
                .active_recording
                .as_mut()
                .is_some_and(|rec| rec.hud.exit_annotate());
            if had_ime {
                self.disable_ime();
            }
            if let Some(rec) = &self.active_recording {
                rec.hud
                    .layer
                    .set_keyboard_interactivity(KeyboardInteractivity::None);
            }
            self.sync_recording_hud_layer();
            if let Some(rec) = &self.active_recording {
                rec.hud.apply_input_region(&self.compositor_state);
            }
        }

        self.refresh_cursor_at_last_pointer();
        let _ = self.conn.flush();
    }

    /// Keep the recording HUD on `Layer::Overlay` normally so it stays above fullscreen apps,
    /// dropping to `Layer::Top` only while text editing or font searching so Fcitx5 candidate
    /// windows float cleanly above the HUD.
    pub(super) fn sync_recording_hud_layer(&mut self) {
        let Some(rec) = &mut self.active_recording else {
            return;
        };
        let needs_top_for_ime = rec.hud.annotating
            && !rec.finalizing
            && (rec.hud.editor.is_text_editing() || rec.hud.editor.is_font_picker_open());
        let target_layer = if needs_top_for_ime {
            Layer::Top
        } else {
            Layer::Overlay
        };
        if rec.hud.current_layer != target_layer {
            set_layer_if_supported(&rec.hud.layer, target_layer);
            rec.hud.current_layer = target_layer;
            rec.hud.layer.commit();
        }
    }

    pub(super) fn toggle_pause_recording(&mut self) -> Result<serde_json::Value, String> {
        let Some(rec) = &mut self.active_recording else {
            return Err("no active screen recording".to_owned());
        };
        if rec.finalizing {
            return Ok(json!({ "finalizing": true }));
        }
        let paused = rec.recorder.toggle_pause();
        rec.hud.set_paused(paused);
        rec.last_synced_paused = paused;
        self.sync_tray();
        let _ = self.conn.flush();
        Ok(json!({ "paused": paused }))
    }

    pub(super) fn cancel_recording(&mut self) -> Result<serde_json::Value, String> {
        let had_ime = self.active_recording.as_ref().is_some_and(|rec| {
            rec.hud.annotating
                && (rec.hud.editor.is_text_editing() || rec.hud.editor.is_font_picker_open())
        });
        if had_ime {
            self.disable_ime();
        }
        let Some(mut rec) = self.active_recording.take() else {
            return Err("no active screen recording".to_owned());
        };
        rec.hud.destroy();
        rec.recorder.request_cancel();
        self.sync_tray();
        let _ = self.conn.flush();
        Ok(json!({ "cancelled": true }))
    }

    pub(super) fn on_recording_done(
        &mut self,
        session_id: u64,
        result: Result<RecordCompletion, RecordError>,
    ) {
        let stop_serial = self
            .active_recording
            .as_ref()
            .filter(|rec| rec.session_id == session_id)
            .and_then(|rec| rec.stop_serial);

        if let Ok(completion) = &result {
            // Offer file URI while our HUD surface/connection is still live (falling back to wl-copy).
            self.copy_file_uri_to_clipboard(&completion.path, stop_serial);
        }

        if self
            .active_recording
            .as_ref()
            .is_some_and(|rec| rec.session_id == session_id)
        {
            let had_ime = self.active_recording.as_ref().is_some_and(|rec| {
                rec.hud.annotating
                    && (rec.hud.editor.is_text_editing() || rec.hud.editor.is_font_picker_open())
            });
            if had_ime {
                self.disable_ime();
            }
            if let Some(mut rec) = self.active_recording.take() {
                rec.hud.destroy();
                let _ = self.conn.flush();
                self.sync_tray();
            }
        }

        match result {
            Ok(completion) => {
                eprintln!(
                    "scene: saved recording {} ({:.1}s, {} frames, {} KiB)",
                    completion.path.display(),
                    completion.duration.as_secs_f64(),
                    completion.frames,
                    completion.size_bytes.div_ceil(1024),
                );
                notify_recording_saved(&completion.path);
            }
            Err(RecordError::Cancelled) => {
                eprintln!("scene: recording cancelled");
            }
            Err(err) => {
                diagnostics::report_error("录屏失败", &err.to_string());
            }
        }
    }
}

/// Trigger a best-effort detached desktop notification via `notify-send` when available.
fn notify_recording_saved(path: &Path) {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording");
    let body = format!("{filename}（已复制到剪贴板）");
    diagnostics::notify_desktop("录屏已保存", &body, "video-x-generic");
}

fn notify_record_snapshot_saved(path: &Path) {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("snapshot.png");
    let body = format!("{filename}（已复制到剪贴板）");
    diagnostics::notify_desktop("录制截图已保存", &body, "camera-photo");
}
