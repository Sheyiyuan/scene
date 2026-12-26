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
    CursorMode, DesktopBackend, DisplayInfo, RawCaptureRequest, RawFrame, SessionConfig,
};
use thiserror::Error;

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

/// Lazily initialized ScreenCast capture session built on `skypath-core`.
pub struct CaptureSession {
    backend: Option<Arc<dyn DesktopBackend>>,
    token_path: PathBuf,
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

    /// Create a lazy capture session storing its restore token at `token_path`.
    pub fn with_token_path(token_path: PathBuf) -> Self {
        Self {
            backend: None,
            token_path,
        }
    }

    pub fn token_path(&self) -> &Path {
        &self.token_path
    }

    /// Connect to `skypath-core` ScreenCast on demand, loading and registering restore-token hooks.
    pub fn ensure_connected(&mut self) -> Result<Arc<dyn DesktopBackend>, SessionError> {
        if let Some(backend) = &self.backend {
            return Ok(Arc::clone(backend));
        }

        let config = SessionConfig::screencast()
            .with_max_fps(60)
            .with_cursor_mode(CursorMode::Hidden);
        let backend = skypath_core::screencast(config)?;

        if let Some(token) = load_restore_token(&self.token_path) {
            let _ = backend.set_restore_token(token);
        }

        let token_path = self.token_path.clone();
        backend.on_restore_token(Box::new(move |token| {
            if let Err(err) = save_restore_token(&token_path, &token) {
                eprintln!(
                    "scene: failed to persist restore_token to {}: {err}",
                    token_path.display()
                );
            }
        }))?;

        self.backend = Some(Arc::clone(&backend));
        Ok(backend)
    }

    /// Capture raw full-display frames for every active display.
    pub fn capture_all_displays(&mut self) -> Result<Vec<DisplayCapture>, SessionError> {
        let backend = self.ensure_connected()?;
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
}
