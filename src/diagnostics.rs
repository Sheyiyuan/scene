//! Daemon log rotation and best-effort desktop notifications for background diagnostics.

use std::env;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Rotate `daemon.log` to `daemon.log.1` once it reaches 2 MiB.
pub const DEFAULT_LOG_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Default background daemon log path:
/// `${XDG_STATE_HOME:-$HOME/.local/state}/scene/daemon.log`.
pub fn default_log_path() -> PathBuf {
    log_path_from_env(
        env::var_os("XDG_STATE_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
    )
}

fn log_path_from_env(xdg_state_home: Option<&OsStr>, home: Option<&OsStr>) -> PathBuf {
    if let Some(state_dir) = xdg_state_home.filter(|v| !v.is_empty()) {
        return PathBuf::from(state_dir).join("scene").join("daemon.log");
    }
    if let Some(home_dir) = home.filter(|v| !v.is_empty()) {
        return PathBuf::from(home_dir).join(".local/state/scene/daemon.log");
    }
    PathBuf::from(".local/state/scene/daemon.log")
}

/// Open `path` for appending with `0600` permissions, rotating to `<filename>.1` if its current
/// size meets or exceeds `max_bytes`.
pub fn open_rotating_log_file(path: &Path, max_bytes: u64) -> io::Result<File> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }

    if max_bytes > 0
        && let Ok(meta) = fs::metadata(path)
        && meta.len() >= max_bytes
    {
        let rotated = rotated_backup_path(path);
        let _ = fs::rename(path, rotated);
    }

    OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)
}

fn rotated_backup_path(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".1");
    PathBuf::from(backup)
}

/// Return `true` when an error message indicates the user intentionally cancelled a portal dialog.
pub fn is_user_cancelled_error(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    lower.contains("portal denied")
        || lower.contains("no screen selected")
        || lower.contains("cancelled")
}

/// Trigger a best-effort detached desktop notification via `notify-send` when available.
pub fn notify_desktop(title: &str, body: &str, icon: &str) {
    let title = title.to_owned();
    let body = body.to_owned();
    let icon = icon.to_owned();
    let _ = std::thread::Builder::new()
        .name("scene-notify".into())
        .spawn(move || {
            let _ = Command::new("notify-send")
                .args(["-a", "Scene", "-i", &icon, "--", &title, &body])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        });
}

/// Log an operational warning to stderr (`daemon.log` in background).
pub fn log_warning(summary: &str, detail: &str) {
    eprintln!("scene: warning: {summary}: {detail}");
}

/// Log an operational error to stderr (`daemon.log` in background) and surface a desktop
/// notification unless the error reflects an intentional portal cancellation.
pub fn report_error(summary: &str, detail: &str) {
    eprintln!("scene: {summary}: {detail}");
    if !is_user_cancelled_error(detail) {
        notify_desktop(&format!("Scene · {summary}"), detail, "dialog-error");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!(
            "scene-diag-test-{}-{}-{seq}",
            label,
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn log_path_prefers_xdg_state_home_then_home() {
        assert_eq!(
            log_path_from_env(
                Some(OsStr::new("/tmp/xdg-state")),
                Some(OsStr::new("/home/u"))
            ),
            PathBuf::from("/tmp/xdg-state/scene/daemon.log")
        );
        assert_eq!(
            log_path_from_env(Some(OsStr::new("")), Some(OsStr::new("/home/u"))),
            PathBuf::from("/home/u/.local/state/scene/daemon.log")
        );
        assert_eq!(
            log_path_from_env(None, None),
            PathBuf::from(".local/state/scene/daemon.log")
        );
    }

    #[test]
    fn rotating_log_appends_under_limit_and_rotates_when_exceeded() {
        let dir = temp_dir("rotate");
        let log_path = dir.join("nested/daemon.log");
        let backup_path = rotated_backup_path(&log_path);

        {
            let mut f = open_rotating_log_file(&log_path, 32).unwrap();
            f.write_all(b"first-line\n").unwrap();
        }
        let mode = fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert!(!backup_path.exists());

        // Still under 32 bytes: should append without rotating.
        {
            let mut f = open_rotating_log_file(&log_path, 32).unwrap();
            f.write_all(b"second-line-exceeding-limit!\n").unwrap();
        }
        assert!(!backup_path.exists());
        assert!(fs::metadata(&log_path).unwrap().len() >= 32);

        // Next open exceeds limit: rotates previous content to `.1` and starts fresh file.
        {
            let mut f = open_rotating_log_file(&log_path, 32).unwrap();
            f.write_all(b"fresh-after-rotate\n").unwrap();
        }
        assert!(backup_path.exists());
        assert_eq!(
            fs::read_to_string(&backup_path).unwrap(),
            "first-line\nsecond-line-exceeding-limit!\n"
        );
        assert_eq!(
            fs::read_to_string(&log_path).unwrap(),
            "fresh-after-rotate\n"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_cancelled_detection_distinguishes_portal_cancel_from_failures() {
        assert!(is_user_cancelled_error(
            "screen capture failed: capture backend error: portal denied: Request cancelled"
        ));
        assert!(is_user_cancelled_error(
            "re-authorization failed: no screen selected"
        ));
        assert!(!is_user_cancelled_error(
            "ffmpeg exited with status 1: encoder not found"
        ));
        assert!(!is_user_cancelled_error(
            "clipboard is empty or does not contain an image/text"
        ));
    }
}
