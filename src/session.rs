//! Lazy `skypath-core` ScreenCast session wrapper with atomic restore-token persistence.

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use skypath_core::windows::WindowInfo;
use skypath_core::{
    CursorMode, DesktopBackend, DisplayInfo, FrameStreamRequest, FrameSubscription,
    RawCaptureRequest, RawFrame, ScreenRect, SessionConfig,
};
use thiserror::Error;

use crate::geometry::MonitorRect;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Captured raw frame paired with its display geometry metadata.
#[derive(Debug)]
pub struct DisplayCapture {
    pub display: DisplayInfo,
    pub frame: RawFrame,
}

/// Errors produced by [`CaptureSession`].
#[derive(Debug, Error)]
pub enum SessionError {
    #[error("capture backend error: {0}")]
    Backend(#[from] skypath_core::Error),
    #[error("no displays reported by capture backend")]
    NoDisplays,
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
}

/// Default ScreenCast restore-token path:
/// `${XDG_STATE_HOME:-$HOME/.local/state}/scene/restore_token`.
pub fn default_token_path() -> PathBuf {
    if let Some(state_dir) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(state_dir).join("scene").join("restore_token");
    }
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".local/state/scene/restore_token");
    }
    PathBuf::from(".local/state/scene/restore_token")
}

/// Load a previously persisted restore token if it exists and is non-empty.
pub fn load_restore_token(path: &Path) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Atomically persist a restore token with directory mode `0700` and file mode `0600`.
pub fn save_restore_token(path: &Path, token: &str) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("restore_token");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{}.{seq}", std::process::id()));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp_path)?;
    file.set_permissions(fs::Permissions::from_mode(0o600))?;
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    drop(file);

    fs::rename(&tmp_path, path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

/// Filter window list to visible, non-minimized windows with valid positive bounds,
/// preserving top-most-first stacking order.
pub fn filter_visible_windows(windows: Vec<WindowInfo>) -> Vec<WindowInfo> {
    windows
        .into_iter()
        .filter(|w| !w.minimized && w.bounds.is_some_and(|b| b.width > 0 && b.height > 0))
        .collect()
}

/// Logical coordinate mapping describing how a single combined-workspace ScreenCast stream
/// maps onto multiple Wayland monitors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CombinedWorkspaceMapping {
    /// Global logical origin `(x, y)` corresponding to `(0, 0)` of the combined stream.
    pub origin_x: i32,
    pub origin_y: i32,
    /// Logical span `(width, height)` corresponding to the full combined stream frame.
    pub logical_width: u32,
    pub logical_height: u32,
    /// Number of distinct Wayland monitors significantly covered by this combined stream.
    pub covered_monitors: usize,
}

fn rect_intersection_area(a: ScreenRect, b: MonitorRect) -> u64 {
    if a.width == 0 || a.height == 0 || b.width <= 0 || b.height <= 0 {
        return 0;
    }
    let ax0 = i64::from(a.x);
    let ay0 = i64::from(a.y);
    let ax1 = ax0 + i64::from(a.width);
    let ay1 = ay0 + i64::from(a.height);

    let bx0 = i64::from(b.x);
    let by0 = i64::from(b.y);
    let bx1 = bx0 + i64::from(b.width);
    let by1 = by0 + i64::from(b.height);

    let ox = (ax1.min(bx1) - ax0.max(bx0)).max(0) as u64;
    let oy = (ay1.min(by1) - ay0.max(by0)).max(0) as u64;
    ox.saturating_mul(oy)
}

fn monitor_significantly_covered(capture: ScreenRect, mon: MonitorRect) -> bool {
    if mon.width <= 0 || mon.height <= 0 {
        return false;
    }
    let mon_area = (mon.width as u64).saturating_mul(mon.height as u64);
    let inter = rect_intersection_area(capture, mon);
    inter.saturating_mul(2) >= mon_area
}

fn monitors_union_bounds(monitor_rects: &[MonitorRect]) -> Option<(i32, i32, u32, u32)> {
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    for m in monitor_rects {
        if m.width <= 0 || m.height <= 0 {
            continue;
        }
        min_x = min_x.min(i64::from(m.x));
        min_y = min_y.min(i64::from(m.y));
        max_x = max_x.max(i64::from(m.x) + i64::from(m.width));
        max_y = max_y.max(i64::from(m.y) + i64::from(m.height));
    }
    if min_x >= max_x || min_y >= max_y {
        return None;
    }
    Some((
        min_x as i32,
        min_y as i32,
        (max_x - min_x) as u32,
        (max_y - min_y) as u32,
    ))
}

/// Detect whether a single ScreenCast stream `cap_rect` represents a combined "All Screens / Entire
/// Workspace" stream spanning two or more Wayland monitors, and compute its logical coordinate
/// mapping (handling both global-origin and `(0, 0)`-normalized portal rects).
pub fn detect_combined_workspace(
    cap_rect: ScreenRect,
    monitor_rects: &[MonitorRect],
) -> Option<CombinedWorkspaceMapping> {
    if monitor_rects.len() < 2 || cap_rect.width == 0 || cap_rect.height == 0 {
        return None;
    }
    let (min_x, min_y, union_w, union_h) = monitors_union_bounds(monitor_rects)?;
    let tol_w = (union_w / 20).max(16);
    let tol_h = (union_h / 20).max(16);

    let within_logical_union = cap_rect.width <= union_w.saturating_add(tol_w)
        && cap_rect.height <= union_h.saturating_add(tol_h);

    let matches_scaled_union = {
        let lhs = u64::from(cap_rect.width).saturating_mul(u64::from(union_h));
        let rhs = u64::from(cap_rect.height).saturating_mul(u64::from(union_w));
        cap_rect.width >= union_w
            && cap_rect.height >= union_h
            && lhs.abs_diff(rhs).saturating_mul(20) <= lhs.max(rhs)
    };

    if !within_logical_union {
        if matches_scaled_union {
            return Some(CombinedWorkspaceMapping {
                origin_x: min_x,
                origin_y: min_y,
                logical_width: union_w,
                logical_height: union_h,
                covered_monitors: monitor_rects.len(),
            });
        }
        return None;
    }

    let direct_covered = monitor_rects
        .iter()
        .filter(|&&m| monitor_significantly_covered(cap_rect, m))
        .count();

    let (origin_x, origin_y, covered) =
        if cap_rect.x == 0 && cap_rect.y == 0 && (min_x != 0 || min_y != 0) {
            let shifted = ScreenRect {
                x: min_x,
                y: min_y,
                width: cap_rect.width,
                height: cap_rect.height,
            };
            let shifted_covered = monitor_rects
                .iter()
                .filter(|&&m| monitor_significantly_covered(shifted, m))
                .count();
            if shifted_covered > direct_covered {
                (min_x, min_y, shifted_covered)
            } else {
                (cap_rect.x, cap_rect.y, direct_covered)
            }
        } else {
            (cap_rect.x, cap_rect.y, direct_covered)
        };

    if covered < 2 {
        return None;
    }

    Some(CombinedWorkspaceMapping {
        origin_x,
        origin_y,
        logical_width: cap_rect.width,
        logical_height: cap_rect.height,
        covered_monitors: covered,
    })
}

/// Count how many Wayland monitors in `monitor_rects` are covered by `captures_rects`
/// (recognizing both separate per-monitor streams and combined-workspace streams).
pub fn count_covered_monitors(
    captures_rects: &[ScreenRect],
    monitor_rects: &[MonitorRect],
) -> usize {
    if captures_rects.is_empty() || monitor_rects.is_empty() {
        return 0;
    }
    if captures_rects.len() >= monitor_rects.len() {
        return monitor_rects.len();
    }
    if captures_rects.len() == 1 {
        return detect_combined_workspace(captures_rects[0], monitor_rects).map_or(1, |mapping| {
            mapping.covered_monitors.min(monitor_rects.len())
        });
    }

    let direct = monitor_rects
        .iter()
        .filter(|&&m| {
            captures_rects
                .iter()
                .any(|&c| monitor_significantly_covered(c, m))
        })
        .count();
    direct.max(captures_rects.len().min(monitor_rects.len()))
}

/// Return `true` when `captures_rects` covers every monitor in `monitor_rects` (either via
/// per-monitor PipeWire streams or via a single combined-workspace stream).
pub fn captures_cover_monitors(
    captures_rects: &[ScreenRect],
    monitor_rects: &[MonitorRect],
) -> bool {
    if captures_rects.is_empty() {
        return false;
    }
    if monitor_rects.len() <= 1 {
        return true;
    }
    if captures_rects.len() >= monitor_rects.len() {
        return true;
    }
    if captures_rects.len() == 1 {
        return detect_combined_workspace(captures_rects[0], monitor_rects)
            .is_some_and(|mapping| mapping.covered_monitors >= monitor_rects.len());
    }

    monitor_rects.iter().all(|&m| {
        captures_rects
            .iter()
            .any(|&c| monitor_significantly_covered(c, m))
    })
}

/// Compute the sibling restore-token path used for `CursorMode::Embedded` sessions.
///
/// For `.../scene/restore_token`, returns `.../scene/restore_token_cursor`.
pub fn cursor_token_path_for(base_token_path: &Path) -> PathBuf {
    let parent = base_token_path.parent().unwrap_or_else(|| Path::new(""));
    let base_name = base_token_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("restore_token");
    parent.join(format!("{base_name}_cursor"))
}

/// Lazily initialized dual-cursor ScreenCast capture session built on `skypath-core`.
///
/// Manages two independent ScreenCast portal sessions on demand:
/// - `show_cursor == false` (`CursorMode::Hidden`), persisted at `restore_token` (default for screenshots)
/// - `show_cursor == true` (`CursorMode::Embedded`), persisted at `restore_token_cursor` (lazily created only when requested)
pub struct CaptureSession {
    backend_hidden: Option<Arc<dyn DesktopBackend>>,
    backend_cursor: Option<Arc<dyn DesktopBackend>>,
    token_path: PathBuf,
    cursor_token_path: PathBuf,
}

impl Default for CaptureSession {
    fn default() -> Self {
        Self::new()
    }
}

impl CaptureSession {
    /// Create a lazy capture session using [`default_token_path`].
    pub fn new() -> Self {
        Self::with_token_path(default_token_path())
    }

    /// Create a lazy capture session storing its hidden-cursor restore token at `token_path`
    /// and its embedded-cursor restore token at the sibling `*_cursor` file in the same directory.
    pub fn with_token_path(token_path: PathBuf) -> Self {
        let cursor_token_path = cursor_token_path_for(&token_path);
        Self {
            backend_hidden: None,
            backend_cursor: None,
            token_path,
            cursor_token_path,
        }
    }

    /// Restore-token path for the default (`CursorMode::Hidden`) session.
    pub fn token_path(&self) -> &Path {
        &self.token_path
    }

    /// Restore-token path for the cursor-embedded (`CursorMode::Embedded`) session.
    pub fn cursor_token_path(&self) -> &Path {
        &self.cursor_token_path
    }

    /// Restore-token path corresponding to `show_cursor`.
    pub fn token_path_for_cursor(&self, show_cursor: bool) -> &Path {
        if show_cursor {
            &self.cursor_token_path
        } else {
            &self.token_path
        }
    }

    /// Return `true` if a non-empty persisted restore token exists on disk for the hidden-cursor session.
    pub fn has_restore_token(&self) -> bool {
        self.has_restore_token_cursor(false)
    }

    /// Return `true` if a non-empty persisted restore token exists on disk for `show_cursor`.
    pub fn has_restore_token_cursor(&self, show_cursor: bool) -> bool {
        load_restore_token(self.token_path_for_cursor(show_cursor)).is_some()
    }

    /// Drop the cached PipeWire/portal backend connection for the hidden-cursor session and
    /// optionally remove its saved `restore_token` file so the next connection prompts for display selection.
    pub fn reset(&mut self, clear_token: bool) {
        self.reset_cursor(false, clear_token);
    }

    /// Drop the cached PipeWire/portal backend connection for `show_cursor` and optionally remove
    /// its persisted restore token on disk.
    pub fn reset_cursor(&mut self, show_cursor: bool, clear_token: bool) {
        if show_cursor {
            self.backend_cursor = None;
        } else {
            self.backend_hidden = None;
        }

        if clear_token {
            let path = self.token_path_for_cursor(show_cursor);
            if let Err(err) = fs::remove_file(path)
                && err.kind() != io::ErrorKind::NotFound
            {
                eprintln!(
                    "scene: failed to remove restore token {}: {err}",
                    path.display()
                );
            }
        }
    }

    /// Drop both hidden-cursor and embedded-cursor backend connections and optionally remove both
    /// persisted restore-token files on disk.
    pub fn reset_all(&mut self, clear_tokens: bool) {
        self.reset_cursor(false, clear_tokens);
        self.reset_cursor(true, clear_tokens);
    }

    /// Clear any saved hidden-cursor restore token, open a fresh portal ScreenCast authorization
    /// dialog, and return the newly authorized display list.
    pub fn reauthorize(&mut self) -> Result<Vec<DisplayInfo>, SessionError> {
        self.reauthorize_cursor(false)
    }

    /// Clear any saved restore token for `show_cursor`, open a fresh portal ScreenCast
    /// authorization dialog, and return the newly authorized display list.
    pub fn reauthorize_cursor(
        &mut self,
        show_cursor: bool,
    ) -> Result<Vec<DisplayInfo>, SessionError> {
        self.reset_cursor(show_cursor, true);
        let backend = self.ensure_connected_cursor(show_cursor)?;
        let displays = backend.list_displays()?;
        if displays.is_empty() {
            return Err(SessionError::NoDisplays);
        }
        Ok(displays)
    }

    /// Connect to `skypath-core` ScreenCast (`CursorMode::Hidden`) on demand, loading and
    /// registering restore-token hooks.
    pub fn ensure_connected(&mut self) -> Result<Arc<dyn DesktopBackend>, SessionError> {
        self.ensure_connected_cursor(false)
    }

    /// Connect to `skypath-core` ScreenCast for `show_cursor` on demand, loading and registering
    /// its independent restore-token hook.
    pub fn ensure_connected_cursor(
        &mut self,
        show_cursor: bool,
    ) -> Result<Arc<dyn DesktopBackend>, SessionError> {
        let slot = if show_cursor {
            &self.backend_cursor
        } else {
            &self.backend_hidden
        };
        if let Some(backend) = slot {
            return Ok(Arc::clone(backend));
        }

        let cursor_mode = if show_cursor {
            CursorMode::Embedded
        } else {
            CursorMode::Hidden
        };
        let config = SessionConfig::screencast()
            .with_max_fps(240)
            .with_cursor_mode(cursor_mode);
        let backend = skypath_core::screencast(config)?;

        let token_path = self.token_path_for_cursor(show_cursor).to_path_buf();
        if let Some(token) = load_restore_token(&token_path) {
            let _ = backend.set_restore_token(token);
        }

        let persist_path = token_path;
        backend.on_restore_token(Box::new(move |token| {
            if let Err(err) = save_restore_token(&persist_path, &token) {
                eprintln!(
                    "scene: failed to persist restore token to {}: {err}",
                    persist_path.display()
                );
            }
        }))?;

        if show_cursor {
            self.backend_cursor = Some(Arc::clone(&backend));
        } else {
            self.backend_hidden = Some(Arc::clone(&backend));
        }
        Ok(backend)
    }

    /// Capture raw full-display frames for every active display using `CursorMode::Hidden`.
    pub fn capture_all_displays(&mut self) -> Result<Vec<DisplayCapture>, SessionError> {
        self.capture_all_displays_cursor(false)
    }

    /// Capture raw full-display frames for every active display with explicit cursor visibility.
    pub fn capture_all_displays_cursor(
        &mut self,
        show_cursor: bool,
    ) -> Result<Vec<DisplayCapture>, SessionError> {
        let backend = self.ensure_connected_cursor(show_cursor)?;
        let displays = backend.list_displays()?;
        if displays.is_empty() {
            return Err(SessionError::NoDisplays);
        }

        let mut out = Vec::with_capacity(displays.len());
        for display in displays {
            let captured = backend.capture_raw(RawCaptureRequest {
                display: display.index,
                crop: None,
                keep_frame: None,
            })?;
            out.push(DisplayCapture {
                display,
                frame: captured.frame,
            });
        }
        Ok(out)
    }

    /// Capture raw frames for all displays (`CursorMode::Hidden`), automatically clearing a stale
    /// `restore_token` and retrying once when `allow_reauth` is true and the restored portal
    /// session fails to cover all expected Wayland monitors.
    ///
    /// Returns `(captures, did_reauthorize)`.
    pub fn capture_all_displays_with_expected(
        &mut self,
        monitor_rects: &[MonitorRect],
        allow_reauth: bool,
    ) -> Result<(Vec<DisplayCapture>, bool), SessionError> {
        self.capture_all_displays_with_cursor(monitor_rects, allow_reauth, false)
    }

    /// Capture raw frames for all displays with explicit `show_cursor`, automatically clearing a
    /// stale restore token and retrying once when `allow_reauth` is true and the restored portal
    /// session fails to cover all expected Wayland monitors.
    ///
    /// Returns `(captures, did_reauthorize)`.
    pub fn capture_all_displays_with_cursor(
        &mut self,
        monitor_rects: &[MonitorRect],
        allow_reauth: bool,
        show_cursor: bool,
    ) -> Result<(Vec<DisplayCapture>, bool), SessionError> {
        let had_saved_token = self.has_restore_token_cursor(show_cursor);
        let captures = self.capture_all_displays_cursor(show_cursor)?;
        let capture_rects: Vec<ScreenRect> = captures.iter().map(|c| c.display.rect).collect();

        if allow_reauth
            && monitor_rects.len() > 1
            && had_saved_token
            && !captures_cover_monitors(&capture_rects, monitor_rects)
        {
            let covered = count_covered_monitors(&capture_rects, monitor_rects);
            eprintln!(
                "scene: ScreenCast session only covers {}/{} displays (stale restore token); re-authorizing displays...",
                covered,
                monitor_rects.len(),
            );
            self.reset_cursor(show_cursor, true);
            let retry = match self.capture_all_displays_cursor(show_cursor) {
                Ok(caps) => caps,
                Err(err) => {
                    self.reset_cursor(show_cursor, false);
                    return Err(err);
                }
            };
            return Ok((retry, true));
        }

        Ok((captures, false))
    }

    /// Subscribe to a continuous frame stream for `display_index` at up to `max_fps`
    /// (`None` = unthrottled native compositor cadence up to PipeWire's negotiated ceiling).
    ///
    /// Uses the `CursorMode::Embedded` session when `show_cursor == true`, or `CursorMode::Hidden`
    /// otherwise.
    pub fn subscribe_frames(
        &mut self,
        display_index: u32,
        max_fps: u32,
        show_cursor: bool,
    ) -> Result<FrameSubscription, SessionError> {
        let backend = self.ensure_connected_cursor(show_cursor)?;
        let request = FrameStreamRequest::new(display_index)
            .with_max_fps(max_fps.clamp(1, 240))
            .with_queue_capacity(24);
        Ok(backend.subscribe_frames(request)?)
    }

    /// Subscribe to an unthrottled frame stream matching the display's native refresh rate
    /// (up to 240Hz, zero artificial FPS ceiling) for high-refresh-rate scroll stitching.
    pub fn subscribe_frames_unthrottled(
        &mut self,
        display_index: u32,
        show_cursor: bool,
    ) -> Result<FrameSubscription, SessionError> {
        let backend = self.ensure_connected_cursor(show_cursor)?;
        let request = FrameStreamRequest::new(display_index).with_queue_capacity(24);
        Ok(backend.subscribe_frames(request)?)
    }

    /// Return visible, non-minimized top-level windows with valid bounds (top-most first).
    pub fn list_windows(&self) -> Vec<WindowInfo> {
        filter_visible_windows(skypath_core::windows::list().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skypath_core::ScreenRect;

    #[test]
    fn restore_token_atomic_save_and_permissions() {
        let dir = env::temp_dir().join(format!("scene-session-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let token_path = dir.join("scene").join("restore_token");

        assert_eq!(load_restore_token(&token_path), None);

        save_restore_token(&token_path, "token-alpha-123").unwrap();
        assert_eq!(
            load_restore_token(&token_path).as_deref(),
            Some("token-alpha-123")
        );

        let dir_mode = fs::metadata(token_path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);

        // Overwrite atomically.
        save_restore_token(&token_path, "token-beta-456").unwrap();
        assert_eq!(
            load_restore_token(&token_path).as_deref(),
            Some("token-beta-456")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn filter_visible_windows_keeps_order_and_drops_minimized_or_boundless() {
        let valid = |id: u64, title: &str| WindowInfo {
            id,
            title: title.into(),
            bounds: Some(ScreenRect {
                x: 10,
                y: 20,
                width: 800,
                height: 600,
            }),
            minimized: false,
            ..Default::default()
        };
        let list = vec![
            valid(1, "Top"),
            WindowInfo {
                id: 2,
                minimized: true,
                bounds: Some(ScreenRect {
                    x: 0,
                    y: 0,
                    width: 400,
                    height: 300,
                }),
                ..Default::default()
            },
            WindowInfo {
                id: 3,
                minimized: false,
                bounds: None,
                ..Default::default()
            },
            WindowInfo {
                id: 4,
                minimized: false,
                bounds: Some(ScreenRect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 100,
                }),
                ..Default::default()
            },
            valid(5, "Bottom"),
        ];

        let filtered = filter_visible_windows(list);
        let ids: Vec<u64> = filtered.iter().map(|w| w.id).collect();
        assert_eq!(ids, vec![1, 5]);
    }

    #[test]
    fn capture_session_reset_respects_clear_token_flag() {
        let dir = env::temp_dir().join(format!("scene-session-reset-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let token_path = dir.join("scene").join("restore_token");

        let mut session = CaptureSession::with_token_path(token_path.clone());
        assert!(!session.has_restore_token());

        save_restore_token(&token_path, "token-keep-then-clear").unwrap();
        assert!(session.has_restore_token());

        // reset(false) preserves the on-disk token.
        session.reset(false);
        assert!(session.has_restore_token());

        // reset(true) removes the on-disk token and is idempotent when already removed.
        session.reset(true);
        assert!(!session.has_restore_token());
        session.reset(true);
        assert!(!session.has_restore_token());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dual_cursor_token_paths_and_independent_reset() {
        let dir = env::temp_dir().join(format!("scene-session-dual-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let base_token = dir.join("scene").join("restore_token");
        let expected_cursor_token = dir.join("scene").join("restore_token_cursor");

        let mut session = CaptureSession::with_token_path(base_token.clone());
        assert_eq!(session.token_path(), base_token.as_path());
        assert_eq!(session.cursor_token_path(), expected_cursor_token.as_path());
        assert_eq!(session.token_path_for_cursor(false), base_token.as_path());
        assert_eq!(
            session.token_path_for_cursor(true),
            expected_cursor_token.as_path()
        );
        assert!(!session.has_restore_token_cursor(false));
        assert!(!session.has_restore_token_cursor(true));

        save_restore_token(&base_token, "tok-hidden").unwrap();
        save_restore_token(&expected_cursor_token, "tok-cursor").unwrap();
        assert!(session.has_restore_token_cursor(false));
        assert!(session.has_restore_token_cursor(true));

        // Resetting only cursor token leaves hidden token untouched.
        session.reset_cursor(true, true);
        assert!(session.has_restore_token_cursor(false));
        assert!(!session.has_restore_token_cursor(true));

        // Re-create cursor token, then reset_all(false) keeps both on disk.
        save_restore_token(&expected_cursor_token, "tok-cursor-2").unwrap();
        session.reset_all(false);
        assert!(session.has_restore_token_cursor(false));
        assert!(session.has_restore_token_cursor(true));

        // reset_all(true) removes both on disk.
        session.reset_all(true);
        assert!(!session.has_restore_token_cursor(false));
        assert!(!session.has_restore_token_cursor(true));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn captures_cover_monitors_handles_single_stale_multi_stream_and_combined_workspace() {
        let dual_side_by_side = [
            MonitorRect::new(0, 0, 1920, 1080),
            MonitorRect::new(1920, 0, 1920, 1080),
        ];

        // 1-of-2 single monitor capture must NOT cover both monitors (triggers auto-reauth).
        let single_mon = [ScreenRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }];
        assert!(!captures_cover_monitors(&single_mon, &dual_side_by_side));
        assert_eq!(count_covered_monitors(&single_mon, &dual_side_by_side), 1);

        // Single 4K physical frame (3840x2160) on a 3840x1080 dual-1080p layout must NOT be
        // misclassified as a combined workspace stream.
        let single_4k_misreported = [ScreenRect {
            x: 0,
            y: 0,
            width: 3840,
            height: 2160,
        }];
        assert!(!captures_cover_monitors(
            &single_4k_misreported,
            &dual_side_by_side
        ));

        // 2 separate per-monitor streams cover both monitors.
        let two_streams = [
            ScreenRect {
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
            },
            ScreenRect {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            },
        ];
        assert!(captures_cover_monitors(&two_streams, &dual_side_by_side));

        // 1 combined workspace stream (KDE "Entire Workspace") covers both monitors.
        let combined = [ScreenRect {
            x: 0,
            y: 0,
            width: 3840,
            height: 1080,
        }];
        assert!(captures_cover_monitors(&combined, &dual_side_by_side));
        assert_eq!(count_covered_monitors(&combined, &dual_side_by_side), 2);

        // Negative-origin left monitor + (0, 0) primary monitor:
        let neg_origin = [
            MonitorRect::new(-1920, 0, 1920, 1080),
            MonitorRect::new(0, 0, 1920, 1080),
        ];
        // Stale single-monitor capture of right monitor must NOT cover both.
        assert!(!captures_cover_monitors(&single_mon, &neg_origin));
        // Combined workspace starting at (-1920, 0) covers both.
        let combined_neg = [ScreenRect {
            x: -1920,
            y: 0,
            width: 3840,
            height: 1080,
        }];
        assert!(captures_cover_monitors(&combined_neg, &neg_origin));
        // Combined workspace normalized to (0, 0) also covers both.
        assert!(captures_cover_monitors(&combined, &neg_origin));
    }
}
