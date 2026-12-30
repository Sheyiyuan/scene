<div align="center">
  <p>
    <img src="assets/scene.svg" width="84" alt="Scene Logo">
  </p>
  <h1>Scene</h1>
  <p>
    <strong>Wayland-native screenshot, bidirectional scroll capture, region recording, pinning, and offline OCR/QR workbench</strong>
  </p>
  <p>
    Built in Rust on a self-drawn Wayland stack — zero GTK, Qt, or OpenCV runtime dependencies.<br>
    Supports KDE Plasma 6, Hyprland, Niri, Sway, COSMIC, <del>GNOME</del>, and other mainstream Wayland compositors <b>except GNOME</b>.
  </p>

  <p>
    <a href="#install"><strong>Install</strong></a> ·
    <a href="#compositor-support"><strong>Compositor Support</strong></a> ·
    <a href="#tips--gestures"><strong>Tips &amp; Gestures</strong></a> ·
    <a href="CHANGELOG.md"><strong>Changelog</strong></a> ·
    <a href="README.md">简体中文</a> / English
  </p>

  <p>
    <img src="https://img.shields.io/badge/Wayland-Native-181b22?style=flat-square" alt="Wayland Native">
    <img src="https://img.shields.io/badge/Rust-Edition%202024-303644?style=flat-square" alt="Rust Edition 2024">
    <a href="https://github.com/Sheyiyuan/scene/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Sheyiyuan/scene/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-4b5563?style=flat-square" alt="GPL-3.0-or-later"></a>
  </p>

  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/scene-showcase-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/scene-showcase-light.png">
    <img src="docs/images/scene-showcase-dark.png" width="100%" alt="Scene real-engine UI showcase: 384x38 3-mode CaptureDeck, Spectacle-style opposite-side AnnotationPalette, Mosaic, Callout Loupe, and auto-QR pill">
  </picture>
</div>

---

## Features

- **Zero-prompt HiDPI static capture.** Routes static screenshots automatically through `ext-image-copy-capture-v1` (COSMIC / Hyprland) -> `zwlr_screencopy_manager_v1` (Sway / Niri / Labwc) -> `org.kde.KWin.ScreenShot2` (KDE Plasma 6) -> XDG Portal `ScreenCast` fallback, with 1:1 physical-pixel rendering, window hover-snapping, 8-handle resize, 1px arrow nudging, and 0–15s delayed recapture.
- **Restrained dual-theme UI.** Automatically follows XDG Desktop Portal `color-scheme` (dark/light), built around a constant-width `384 × 38` 3-mode `CaptureDeck` (`Photo` / `Record` / `Scroll`) with zero layout shift and Spectacle-style opposite-side `AnnotationPalette`.
- **High-refresh-rate bidirectional scroll capture.** Subscribes to native display refresh rates (up to 240Hz) with an O(1) bidirectional stitching canvas, sticky header/footer deduplication, ambiguity rejection, `CanvasWindow` relocation resync, and full click-through scroll pass-through.
- **Non-destructive vector annotation & native CJK IME.** 10 vector primitives (Rect, Ellipse, Line, Arrow, Pen, Highlighter, Step Badge, Mosaic, Callout Loupe, Multiline Text) with 64-step Undo/Redo, true painter's-order compositing for Mosaic and Loupe, strict canvas-bounds clipping, zero drift across resize/zoom, and `zwp_text_input_v3` Fcitx5 tracking.
- **Always-on-top pinning with in-place second-pass editing.** Pins carry both the lossless base image and editable vector `AnnotationDoc`; supports jitter-free multi-monitor dragging, center-anchored scroll zoom (`0.2×`–`4.0×`), `Ctrl + scroll` opacity, collapse, horizontal flip (`H`), Ghost click-through (`T`), and `E` in-place re-annotation.
- **Clean region & screen recording.** Outer-only 2px pass-through viewfinder HUD with zero dark scrim; supports MP4 (`h264_nvenc` / `libx264`), 2-pass palette GIF, WebP, WebM, 15 / 24 / 30 / 60 fps, PipeWire system/mic audio, live recording annotations, and mid-recording snapshots.
- **Offline QR & opt-in local PaddleOCR.** Built-in pure-Rust `rqrr` QR auto-detection pill (`Q` / `scene qr`) plus opt-in `--features ocr` offline PP-OCRv5 ONNX text recognition (`curl`/`wget` + SHA256 verification, zero silent downloads, clickable text boxes on pins).
- **Lean native footprint.** Built on [`skypath-core`](https://github.com/Sheyiyuan/skypath-core), `smithay-client-toolkit`, `tiny-skia`, and `cosmic-text`. Default release binary is ~20 MB and links only `libpipewire-0.3` and `libxkbcommon` beyond libc.

---

## Compositor Support

| Compositor / Desktop | Static Capture Fast-Path | Zero-Prompt Requirement | Recording / Scroll / Live |
| :--- | :--- | :--- | :--- |
| **KDE Plasma 6 (KWin)** | `org.kde.KWin.ScreenShot2` | Install system-wide via `./install.sh --system` (`/usr/share/applications/` with `X-KDE-DBUS-Restricted-Interfaces`); falls back to PipeWire otherwise | XDG Portal `ScreenCast` + PipeWire (`restore_token` persisted) |
| **COSMIC 1.0 / Hyprland** | `ext_image_copy_capture_manager_v1` | Works out of the box (verified in Arch KVM VM) | XDG Portal `ScreenCast` + PipeWire |
| **Sway / Niri / Labwc** | `zwlr_screencopy_manager_v1` | Works out of the box (verified in Arch KVM VM) | XDG Portal `ScreenCast` + PipeWire |
| **Other `wlr-layer-shell` compositors** | XDG Portal `ScreenCast` | Remember permission on first portal prompt | XDG Portal `ScreenCast` + PipeWire |

> [!NOTE]
> Scene relies on `wlr-layer-shell` for overlays, pins, and pass-through HUDs, so GNOME Mutter is not supported.

---

## Install

```bash
git clone https://github.com/Sheyiyuan/scene.git
cd scene

# User-local install (~/.local/bin, ~/.local/share, systemd --user)
./install.sh

# System-wide install (recommended on KDE Plasma 6 for zero-prompt KWin.ScreenShot2)
./install.sh --system

# System-wide install + offline PaddleOCR + start systemd --user daemon
./install.sh --system --ocr --enable-service
```

<details>
<summary><strong>Installer flags, systemd service, and distro build dependencies</strong></summary>

- `--user` (default), `--system`, `--prefix <dir>`, `--ocr`, `--no-build`, `--enable-service`, `--uninstall`.
- Build dependencies (Rust edition 2024):
  - Arch: `sudo pacman -S --needed pipewire libxkbcommon clang pkgconf`
  - Debian / Ubuntu: `sudo apt install libpipewire-0.3-dev libxkbcommon-dev libclang-dev pkg-config`
  - Fedora: `sudo dnf install pipewire-devel libxkbcommon-devel clang-devel pkgconf-pkg-config`
- Download verified PP-OCRv5 ONNX models manually (only when built with `--features ocr`; existing `~/.local/share/skypath/models/ocr` models are reused offline automatically):
  ```bash
  scene ocr --download-models
  ```

</details>

---

## Tips & Gestures

- **Delay timer wheel:** Hover the timer button on `CaptureDeck` and scroll to step `0–15s` in 1s increments; click to open presets or custom numeric input (`1–15s`, also wheel-adjustable).
- **Split-wheel recording pill:** In Record mode, scroll over the left half of `MP4 | 30` to cycle formats (`MP4 / GIF / WebP / WebM`) and over the right half to step FPS; click to expand audio options.
- **8× Eyedropper magnifier:** Normal selection stays uncluttered; activating the Eyedropper shows the `8×` physical-pixel color picker (`Space` toggles HEX/RGB, `C` copies).
- **Non-dismissing OCR / QR copy:** Recognizing text (`O`) or copying a QR payload (`Q` / QR pill) keeps the overlay open with a crisp copied toast so you can still pin, save, or annotate; on pins, `O` copies full text and overlays clickable text blocks (`Esc` exits highlight mode).

---

## Reference

<details>
<summary><strong>CLI Quick Reference</strong></summary>

```bash
scene daemon
scene capture [--pin | --cursor | --no-cursor | --mode window|screen | --delay 3 | --scroll]
scene scroll
scene ocr [~/shot.png] [--download-models] [--json] [--copy]
scene qr [~/qr.png] [--json] [--copy]
scene record [--region | --screen] [--format mp4|gif|webp|webm] [--fps 60] [--audio none|system|mic|both] [-o ~/demo.mp4]
scene record pause | stop | cancel
scene annotate [~/shot.png | - | --history 2] [--copy | --pin | --save ~/out.png]
scene pin [--clipboard | --file ~/shot.png | --text "Note" | --last | --history 5]
scene pins list | hide | show | toggle | unghost | clear
scene history [--json]
scene actions [--json]
scene reauth
scene status [--json]
scene quit
```

</details>

<details>
<summary><strong>Shortcuts</strong></summary>

| Scope | Key | Action |
| :--- | :--- | :--- |
| **Global** | `F1` / `Ctrl+Shift+R` / `F3` / `Ctrl+Alt+F3` | Region capture / Region record / Pin clipboard / Reopen last |
| **Overlay** | `Enter` / `P` / `Ctrl+S` / `O` / `Q` / `Esc` | Copy / Pin / Save / OCR / QR / Cancel |
| **Scroll** | `Enter` / `Esc` | Finish & copy / Cancel |
| **Annotate** | `V`, `1`..`9`, `T`, `Ctrl+Z`, `Ctrl+Shift+Z`, `Del` | Select, 9 primitives, Text, Undo/Redo, Delete |
| **Pin** | `E`, `O`, `Q`, `T`, `H`, `0`, `Space`, `Esc` | Annotate, OCR, QR, Ghost, Flip, Reset zoom, Collapse, Close |

</details>

<details>
<summary><strong>Configuration (<code>config.toml</code> &amp; <code>keymap.toml</code>) &amp; Runtime Dependencies</strong></summary>

```toml
# ~/.config/scene/config.toml
[ui]
theme = "auto" # "auto" | "dark" | "light"

[capture]
show_cursor = false
backend = "auto" # "auto" | "ext" | "wlr" | "kwin" | "portal"

[record]
format = "mp4"
fps = 60
audio = "none" # "none" | "system" | "mic" | "both"
show_cursor = true
encoder = "auto" # "auto" | "h264_nvenc" | "libx264"

[ocr]
# model_dir = "~/.local/share/scene/models/ocr"
auto_download = false
auto_detect_qr = true

[font]
ui = "MiSans"
mono = "0xProto Nerd Font Mono"
annotation = ""
```

Required shared libraries: `libpipewire-0.3`, `libxkbcommon`. Optional on-demand CLI tools: `ffmpeg`, `pactl`, `wl-copy`/`wl-paste`, `notify-send`, `xdg-open`, `curl`/`wget`.

</details>

---

## License

Licensed under **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See [LICENSE](LICENSE). Embedded Lucide icons are licensed under the ISC License ([assets/icons/LICENSE](assets/icons/LICENSE)).
