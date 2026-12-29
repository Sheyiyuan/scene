//! Screen recording lifecycle (start / pause / stop / cancel / completion) and notifications.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::json;
use skypath_core::ScreenRect;
use wayland_client::protocol::wl_output;

use crate::{
    config::RecordConfig,
    geometry::{MonitorRect, RectI},
    protocol::{CaptureCommand, CaptureDelivery, CaptureMode, RecordCommand},
    record::{self, RecordCompletion, RecordError, RecordOptions, RecorderHandle},
    session::captures_cover_monitors,
};

use super::{
    ActiveRecording, DaemonState,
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
                let out_path =
                    self.start_recording_for_rect(rect, output, mon_rect, mon_scale, options)?;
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
        let Some((rect, output, mon_rect, mon_scale)) = self.overlay.as_ref().and_then(|ov| {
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
            ))
        }) else {
            return Err("no active selection to record".to_owned());
        };
        self.start_recording_for_rect(rect, output, mon_rect, mon_scale, options)
    }

    pub(super) fn start_recording_for_rect(
        &mut self,
        rect_logical: RectI,
        target_output: Option<wl_output::WlOutput>,
        target_monitor_rect: MonitorRect,
        target_scale: Option<f64>,
        mut options: RecordOptions,
    ) -> Result<PathBuf, String> {
        if self.active_recording.is_some() {
            return Err("a screen recording is already in progress".to_owned());
        }
        if rect_logical.is_empty() {
            return Err("recording region is empty".to_owned());
        }

        // Dismiss overlay / menus cleanly BEFORE starting PipeWire frame recording.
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
            && let Some(mut rec) = self.active_recording.take()
        {
            rec.hud.destroy();
            let _ = self.conn.flush();
            self.sync_tray();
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
                eprintln!("scene: recording failed: {err}");
            }
        }
    }
}

/// Trigger a best-effort detached desktop notification via `notify-send` when available.
fn notify_recording_saved(path: &Path) {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("recording")
        .to_owned();
    let body = format!("{filename}（已复制到剪贴板）");
    let _ = std::thread::Builder::new()
        .name("scene-notify".into())
        .spawn(move || {
            let _ = Command::new("notify-send")
                .args(["-a", "Scene", "-i", "video-x-generic", "录屏已保存", &body])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        });
}
