//! Dual-channel zero-extra-dependency Wayland clipboard module.
//!
//! 1. **Primary channel (`WaylandClipboard`)**: manages native `wl_data_device` /
//!    `CopyPasteSource` selection ownership and serves `Send` requests asynchronously on a
//!    dedicated writer thread so the Wayland event loop is never blocked.
//! 2. **Fallback channel (`write_external` / `read_external`)**: headless / unfocused CLI
//!    interop via `wl-copy` and `wl-paste` with timeout guards and safe stdio handling.

use std::{
    env,
    fs::File,
    io::{self, Read, Write},
    os::unix::{ffi::OsStrExt, io::OwnedFd},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use smithay_client_toolkit::data_device_manager::{
    DataDeviceManagerState, WritePipe,
    data_device::DataDevice,
    data_source::{CopyPasteSource, DataSourceData},
};
use wayland_client::{Dispatch, QueueHandle, protocol::wl_data_source::WlDataSource};

/// Canonical PNG MIME type.
pub const MIME_PNG: &str = "image/png";
/// RFC 2483 file URI list MIME type (used by file managers, chat apps, and desktop paste targets).
pub const MIME_URI_LIST: &str = "text/uri-list";
/// Canonical UTF-8 plain text MIME type.
pub const MIME_TEXT_UTF8: &str = "text/plain;charset=utf-8";
/// Legacy X11 / Wayland UTF-8 text MIME alias.
pub const MIME_UTF8_STRING: &str = "UTF8_STRING";
/// Generic plain text MIME type.
pub const MIME_TEXT_PLAIN: &str = "text/plain";

const EXTERNAL_CMD_TIMEOUT: Duration = Duration::from_secs(2);

/// Clipboard payload supported by `scene`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardContent {
    Png(Vec<u8>),
    Text(String),
    /// A local file offered as `text/uri-list` (`file:///...\r\n`) with plain-text path fallback.
    FileUri {
        uri_list: String,
        path_text: String,
    },
}

/// High-level MIME category parsed from `wl-paste --list-types`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardMimeKind {
    Png,
    Text,
}

/// Convert a local filesystem path into an RFC 8089 `file:///...` URI with RFC 3986 percent-encoding
/// for spaces, UTF-8 bytes, and reserved/special characters.
pub fn path_to_file_uri(path: &Path) -> String {
    let abs: PathBuf = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = env::current_dir() {
        cwd.join(path)
    } else {
        PathBuf::from("/").join(path)
    };

    let raw = abs.as_os_str().as_bytes();
    let mut out = String::with_capacity(7 + raw.len() * 3 / 2);
    out.push_str("file://");
    if !raw.starts_with(b"/") {
        out.push('/');
    }
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    for &b in raw {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

impl ClipboardContent {
    /// Construct a [`ClipboardContent::FileUri`] offering `text/uri-list` (`file:///...\r\n`)
    /// alongside UTF-8 plain text containing the file path.
    pub fn file_uri(path: &Path) -> Self {
        let uri = path_to_file_uri(path);
        let path_text = if path.is_absolute() {
            path.to_string_lossy().into_owned()
        } else if let Ok(cwd) = env::current_dir() {
            cwd.join(path).to_string_lossy().into_owned()
        } else {
            path.to_string_lossy().into_owned()
        };
        Self::FileUri {
            uri_list: format!("{uri}\r\n"),
            path_text,
        }
    }

    /// MIME types advertised when offering this content via Wayland `wl_data_source`.
    pub fn offered_mimes(&self) -> &'static [&'static str] {
        match self {
            Self::Png(_) => &[MIME_PNG],
            Self::Text(_) => &[MIME_TEXT_UTF8, MIME_UTF8_STRING, MIME_TEXT_PLAIN],
            Self::FileUri { .. } => &[
                MIME_URI_LIST,
                MIME_TEXT_UTF8,
                MIME_UTF8_STRING,
                MIME_TEXT_PLAIN,
            ],
        }
    }

    /// Primary MIME type passed to `wl-copy --type`.
    pub fn primary_mime(&self) -> &'static str {
        match self {
            Self::Png(_) => MIME_PNG,
            Self::Text(_) => MIME_TEXT_UTF8,
            Self::FileUri { .. } => MIME_URI_LIST,
        }
    }

    /// Return the raw payload bytes if `mime` is compatible with this clipboard content.
    pub fn payload_for_mime(&self, mime: &str) -> Option<&[u8]> {
        let trimmed = mime.trim();
        match self {
            Self::Png(bytes) if is_png_mime(trimmed) => Some(bytes.as_slice()),
            Self::Text(text) if is_text_mime(trimmed) => Some(text.as_bytes()),
            Self::FileUri { uri_list, .. } if is_uri_list_mime(trimmed) => {
                Some(uri_list.as_bytes())
            }
            Self::FileUri { path_text, .. } if is_text_mime(trimmed) => Some(path_text.as_bytes()),
            _ => None,
        }
    }

    /// Raw bytes for the primary MIME type.
    pub fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Png(bytes) => bytes.as_slice(),
            Self::Text(text) => text.as_bytes(),
            Self::FileUri { uri_list, .. } => uri_list.as_bytes(),
        }
    }
}

/// Returns `true` if `mime` matches PNG (`image/png`).
pub fn is_png_mime(mime: &str) -> bool {
    mime.trim().eq_ignore_ascii_case(MIME_PNG)
}

/// Returns `true` if `mime` matches `text/uri-list`.
pub fn is_uri_list_mime(mime: &str) -> bool {
    let m = mime.trim();
    m.eq_ignore_ascii_case(MIME_URI_LIST) || m.to_ascii_lowercase().starts_with("text/uri-list;")
}

/// Returns `true` if `mime` matches UTF-8 / plain text clipboard offers.
pub fn is_text_mime(mime: &str) -> bool {
    let m = mime.trim();
    m.eq_ignore_ascii_case(MIME_TEXT_UTF8)
        || m.eq_ignore_ascii_case(MIME_TEXT_PLAIN)
        || m.eq_ignore_ascii_case(MIME_UTF8_STRING)
        || m.eq_ignore_ascii_case("text/plain; charset=utf-8")
        || m.to_ascii_lowercase().starts_with("text/plain;")
}

/// Pick the preferred MIME type from newline-separated `wl-paste --list-types` output.
///
/// Prefers `image/png` over text so image screenshots win when both are advertised;
/// otherwise prefers `text/plain;charset=utf-8`, then `UTF8_STRING`, then `text/plain`.
pub fn select_preferred_mime(mime_list: &str) -> Option<(ClipboardMimeKind, String)> {
    let mut best_text: Option<(u8, String)> = None;

    for raw_line in mime_list.lines() {
        let mime = raw_line.trim();
        if mime.is_empty() {
            continue;
        }
        if is_png_mime(mime) {
            return Some((ClipboardMimeKind::Png, mime.to_string()));
        }
        if is_text_mime(mime) {
            let priority = if mime.eq_ignore_ascii_case(MIME_TEXT_UTF8)
                || mime.eq_ignore_ascii_case("text/plain; charset=utf-8")
            {
                3
            } else if mime.eq_ignore_ascii_case(MIME_UTF8_STRING) {
                2
            } else if mime.eq_ignore_ascii_case(MIME_TEXT_PLAIN) {
                1
            } else {
                0
            };
            if best_text.as_ref().is_none_or(|(p, _)| priority > *p) {
                best_text = Some((priority, mime.to_string()));
            }
        }
    }

    best_text.map(|(_, mime)| (ClipboardMimeKind::Text, mime))
}

/// Native Wayland `wl_data_device` clipboard ownership manager.
#[derive(Debug, Default)]
pub struct WaylandClipboard {
    content: Option<Arc<ClipboardContent>>,
    source: Option<CopyPasteSource>,
}

impl WaylandClipboard {
    /// Create an empty clipboard state holder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Advertise `content` as the current Wayland selection for `data_device`.
    pub fn offer_selection<D>(
        &mut self,
        data_device_mgr: &DataDeviceManagerState,
        data_device: &DataDevice,
        qh: &QueueHandle<D>,
        serial: u32,
        content: ClipboardContent,
    ) where
        D: Dispatch<WlDataSource, DataSourceData> + 'static,
    {
        let source =
            data_device_mgr.create_copy_paste_source(qh, content.offered_mimes().iter().copied());
        source.set_selection(data_device, serial);
        self.content = Some(Arc::new(content));
        self.source = Some(source);
    }

    /// Offer a local file path on the Wayland clipboard as `text/uri-list` plus UTF-8 path fallback.
    pub fn set_file_uri<D>(
        &mut self,
        data_device_mgr: &DataDeviceManagerState,
        data_device: &DataDevice,
        qh: &QueueHandle<D>,
        serial: u32,
        path: &Path,
    ) where
        D: Dispatch<WlDataSource, DataSourceData> + 'static,
    {
        self.offer_selection(
            data_device_mgr,
            data_device,
            qh,
            serial,
            ClipboardContent::file_uri(path),
        );
    }

    /// Serve a compositor `wl_data_source.send` request on a detached worker thread so
    /// slow or stalled clipboard readers never block the Wayland event loop.
    pub fn handle_send_request(&self, mime: &str, write_pipe: WritePipe) {
        let Some(content) = self.content.as_ref().map(Arc::clone) else {
            drop(write_pipe);
            return;
        };
        if content.payload_for_mime(mime).is_none() {
            drop(write_pipe);
            return;
        }

        let mime_owned = mime.to_string();
        let owned_fd: OwnedFd = write_pipe.into();
        let mut file = File::from(owned_fd);

        let _ = thread::Builder::new()
            .name("scene-clip-send".to_string())
            .spawn(move || {
                if let Some(bytes) = content.payload_for_mime(&mime_owned) {
                    let _ = file.write_all(bytes);
                    let _ = file.flush();
                }
            });
    }

    /// Release the hosted selection when another client takes over the clipboard.
    pub fn handle_cancelled(&mut self) {
        self.source = None;
        self.content = None;
    }

    /// Release the hosted selection only if `source` matches the currently active `CopyPasteSource`.
    ///
    /// Useful because replacing our own selection asynchronously delivers `Cancelled` for the
    /// previous `WlDataSource` proxy.
    pub fn handle_cancelled_for(&mut self, source: &WlDataSource) {
        if self.source.as_ref().is_some_and(|s| s.inner() == source) {
            self.handle_cancelled();
        }
    }

    /// Inspect the locally hosted clipboard snapshot (zero-copy) if this process owns it.
    pub fn local_snapshot(&self) -> Option<&ClipboardContent> {
        self.content.as_deref()
    }

    /// Returns `true` while this process currently holds an active Wayland selection.
    pub fn is_holding_selection(&self) -> bool {
        self.source.is_some() && self.content.is_some()
    }

    /// Read clipboard content, preferring this process's in-memory `local_snapshot` before
    /// falling back to `wl-paste`.
    pub fn read_preferring_local(&self) -> io::Result<Option<ClipboardContent>> {
        if let Some(local) = self.local_snapshot() {
            return Ok(Some(local.clone()));
        }
        read_external()
    }
}

/// Write `content` to the system Wayland clipboard via `wl-copy` with timeout protection.
///
/// Stdout and stderr are redirected to `/dev/null` so `wl-copy`'s background selection daemon
/// cannot keep inherited pipe descriptors open.
pub fn write_external(content: &ClipboardContent) -> io::Result<()> {
    let mut child = Command::new("wl-copy")
        .arg("--type")
        .arg(content.primary_mime())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    if let Some(mut stdin) = child.stdin.take() {
        let payload = content.as_bytes().to_vec();
        let writer = thread::spawn(move || -> io::Result<()> {
            stdin.write_all(&payload)?;
            stdin.flush()
        });
        let status = wait_child_with_timeout(&mut child, EXTERNAL_CMD_TIMEOUT)?;
        let write_res = writer
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("wl-copy stdin writer thread panicked")));
        if !status.success() {
            return Err(io::Error::other(format!(
                "wl-copy exited with status {status}"
            )));
        }
        write_res?;
        return Ok(());
    }

    let status = wait_child_with_timeout(&mut child, EXTERNAL_CMD_TIMEOUT)?;
    if !status.success() {
        return Err(io::Error::other(format!(
            "wl-copy exited with status {status}"
        )));
    }
    Ok(())
}

/// Write a local file path as `text/uri-list` to the Wayland clipboard via `wl-copy`.
pub fn copy_file_uri(path: &Path) -> io::Result<()> {
    write_external(&ClipboardContent::file_uri(path))
}

/// Read clipboard content via `wl-paste`, prioritizing `image/png` over UTF-8 plain text.
pub fn read_external() -> io::Result<Option<ClipboardContent>> {
    let (status, types_bytes) = run_command_stdout_with_timeout(
        Command::new("wl-paste").arg("--list-types"),
        EXTERNAL_CMD_TIMEOUT,
    )?;
    if !status.success() {
        return Ok(None);
    }

    let mime_list = String::from_utf8_lossy(&types_bytes);
    let Some((kind, chosen_mime)) = select_preferred_mime(&mime_list) else {
        return Ok(None);
    };

    let mut cmd = Command::new("wl-paste");
    cmd.arg("--no-newline").arg("--type").arg(&chosen_mime);
    let (data_status, bytes) = run_command_stdout_with_timeout(&mut cmd, EXTERNAL_CMD_TIMEOUT)?;
    if !data_status.success() || bytes.is_empty() {
        return Ok(None);
    }

    match kind {
        ClipboardMimeKind::Png => Ok(Some(ClipboardContent::Png(bytes))),
        ClipboardMimeKind::Text => {
            let text = String::from_utf8(bytes)
                .unwrap_or_else(|err| String::from_utf8_lossy(&err.into_bytes()).into_owned());
            Ok(Some(ClipboardContent::Text(text)))
        }
    }
}

/// Convenience helper: return `local.local_snapshot()` if present, else fall back to [`read_external`].
pub fn read_external_or_local(
    local: Option<&WaylandClipboard>,
) -> io::Result<Option<ClipboardContent>> {
    if let Some(snapshot) = local.and_then(WaylandClipboard::local_snapshot) {
        return Ok(Some(snapshot.clone()));
    }
    read_external()
}

fn wait_child_with_timeout(
    child: &mut Child,
    timeout: Duration,
) -> io::Result<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "clipboard helper command timed out",
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn run_command_stdout_with_timeout(
    cmd: &mut Command,
    timeout: Duration,
) -> io::Result<(std::process::ExitStatus, Vec<u8>)> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;

    let stdout_handle = child.stdout.take().map(|mut stdout| {
        thread::spawn(move || -> io::Result<Vec<u8>> {
            let mut buf = Vec::new();
            stdout.read_to_end(&mut buf)?;
            Ok(buf)
        })
    });

    let status = wait_child_with_timeout(&mut child, timeout)?;
    let bytes = match stdout_handle {
        Some(handle) => handle
            .join()
            .unwrap_or_else(|_| Err(io::Error::other("stdout reader thread panicked")))?,
        None => Vec::new(),
    };
    Ok((status, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_content_mime_matching_png_and_text() {
        let png = ClipboardContent::Png(vec![0x89, b'P', b'N', b'G']);
        assert_eq!(png.offered_mimes(), &[MIME_PNG]);
        assert_eq!(png.primary_mime(), MIME_PNG);
        assert_eq!(
            png.payload_for_mime("image/png"),
            Some(&[0x89, b'P', b'N', b'G'][..])
        );
        assert_eq!(
            png.payload_for_mime("IMAGE/PNG"),
            Some(&[0x89, b'P', b'N', b'G'][..])
        );
        assert_eq!(png.payload_for_mime("text/plain"), None);

        let text = ClipboardContent::Text("你好 Scene".to_string());
        assert_eq!(
            text.offered_mimes(),
            &[MIME_TEXT_UTF8, MIME_UTF8_STRING, MIME_TEXT_PLAIN]
        );
        assert_eq!(text.primary_mime(), MIME_TEXT_UTF8);
        assert_eq!(
            text.payload_for_mime("text/plain;charset=utf-8"),
            Some("你好 Scene".as_bytes())
        );
        assert_eq!(
            text.payload_for_mime("UTF8_STRING"),
            Some("你好 Scene".as_bytes())
        );
        assert_eq!(
            text.payload_for_mime("text/plain"),
            Some("你好 Scene".as_bytes())
        );
        assert_eq!(text.payload_for_mime("image/png"), None);
    }

    #[test]
    fn select_preferred_mime_prioritizes_png_then_utf8_text() {
        let both = "text/plain\nimage/png\nUTF8_STRING\n";
        assert_eq!(
            select_preferred_mime(both),
            Some((ClipboardMimeKind::Png, "image/png".to_string()))
        );

        let text_only = "text/html\ntext/plain\nUTF8_STRING\ntext/plain;charset=utf-8\n";
        assert_eq!(
            select_preferred_mime(text_only),
            Some((
                ClipboardMimeKind::Text,
                "text/plain;charset=utf-8".to_string()
            ))
        );

        let utf8_fallback = "application/octet-stream\nUTF8_STRING\n";
        assert_eq!(
            select_preferred_mime(utf8_fallback),
            Some((ClipboardMimeKind::Text, "UTF8_STRING".to_string()))
        );

        assert_eq!(select_preferred_mime("application/pdf\nimage/jpeg\n"), None);
        assert_eq!(select_preferred_mime(""), None);
    }

    #[test]
    fn wayland_clipboard_local_snapshot_and_cancel() {
        let mut clip = WaylandClipboard::new();
        assert!(clip.local_snapshot().is_none());
        assert!(!clip.is_holding_selection());

        clip.content = Some(Arc::new(ClipboardContent::Text("cached".into())));
        assert_eq!(
            clip.local_snapshot(),
            Some(&ClipboardContent::Text("cached".into()))
        );

        // read_preferring_local returns the in-memory snapshot without spawning wl-paste.
        let read_back = clip.read_preferring_local().unwrap();
        assert_eq!(read_back, Some(ClipboardContent::Text("cached".into())));

        clip.handle_cancelled();
        assert!(clip.local_snapshot().is_none());
    }

    #[test]
    fn path_to_file_uri_encodes_ascii_spaces_utf8_and_special_chars() {
        assert_eq!(
            path_to_file_uri(Path::new("/tmp/scene_20261227_120000.mp4")),
            "file:///tmp/scene_20261227_120000.mp4"
        );
        assert_eq!(
            path_to_file_uri(Path::new("/home/syy/Videos/my recording 01.mp4")),
            "file:///home/syy/Videos/my%20recording%2001.mp4"
        );
        assert_eq!(
            path_to_file_uri(Path::new("/tmp/录屏 测试/视频.gif")),
            "file:///tmp/%E5%BD%95%E5%B1%8F%20%E6%B5%8B%E8%AF%95/%E8%A7%86%E9%A2%91.gif"
        );
        assert_eq!(
            path_to_file_uri(Path::new("/tmp/100%#a?b+c&d.webp")),
            "file:///tmp/100%25%23a%3Fb%2Bc%26d.webp"
        );

        // Verify exact roundtrip with image_io::file_uri_to_path.
        let sample = PathBuf::from("/tmp/Scene 录屏 #1 (100%).mp4");
        let uri = path_to_file_uri(&sample);
        assert_eq!(crate::image_io::file_uri_to_path(&uri), Some(sample));
    }

    #[test]
    fn clipboard_content_file_uri_offers_uri_list_and_plain_text_fallback() {
        let path = Path::new("/tmp/my video 录屏.mp4");
        let content = ClipboardContent::file_uri(path);
        assert_eq!(
            content.offered_mimes(),
            &[
                MIME_URI_LIST,
                MIME_TEXT_UTF8,
                MIME_UTF8_STRING,
                MIME_TEXT_PLAIN
            ]
        );
        assert_eq!(content.primary_mime(), MIME_URI_LIST);
        assert_eq!(
            content.payload_for_mime("text/uri-list"),
            Some("file:///tmp/my%20video%20%E5%BD%95%E5%B1%8F.mp4\r\n".as_bytes())
        );
        assert_eq!(
            content.payload_for_mime("TEXT/URI-LIST"),
            Some("file:///tmp/my%20video%20%E5%BD%95%E5%B1%8F.mp4\r\n".as_bytes())
        );
        assert_eq!(
            content.payload_for_mime("text/plain;charset=utf-8"),
            Some("/tmp/my video 录屏.mp4".as_bytes())
        );
        assert_eq!(
            content.payload_for_mime("UTF8_STRING"),
            Some("/tmp/my video 录屏.mp4".as_bytes())
        );
        assert_eq!(content.payload_for_mime("image/png"), None);
    }
}
