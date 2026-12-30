<div align="center">
  <p>
    <img src="assets/scene.svg" width="84" alt="Scene Logo">
  </p>
  <h1>Scene</h1>
  <p>
    Wayland-native screenshot, scrolling capture, screen recording, and pinning tool.<br>
    Supports KDE Plasma 6, Hyprland, Niri, Sway, COSMIC, <del>GNOME</del>, and other mainstream Wayland compositors <b>except GNOME</b>.
  </p>

  <p>
    <a href="#install"><strong>Install</strong></a> ·
    <a href="#desktop-support"><strong>Desktop Support</strong></a> ·
    <a href="#usage-tips"><strong>Usage Tips</strong></a> ·
    <a href="CHANGELOG.md"><strong>Changelog</strong></a> ·
    <a href="README.md">简体中文</a> / English
  </p>

  <p>
    <img src="https://img.shields.io/badge/Wayland-Native-181b22?style=flat-square" alt="Wayland Native">
    <img src="https://img.shields.io/badge/Rust-2024-303644?style=flat-square" alt="Rust">
    <a href="https://github.com/Sheyiyuan/scene/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Sheyiyuan/scene/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status"></a>
    <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0--or--later-4b5563?style=flat-square" alt="GPL-3.0-or-later"></a>
  </p>

  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/scene-showcase-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="docs/images/scene-showcase-light.png">
    <img src="docs/images/scene-showcase-dark.png" width="100%" alt="Scene UI preview">
  </picture>
</div>

---

## Features

- **Screenshots**: Region, window, full-screen, and delayed capture with multi-monitor HiDPI support, window snapping, and 1px arrow-key nudging.
- **Scrolling Capture**: Select a region and scroll up or down to stitch long screenshots, with backtracking and sticky header/footer removal.
- **Annotations**: Rectangle, ellipse, line, arrow, freehand pen, highlighter, step numbers, mosaic, magnifier loupe, and text with undo/redo, re-editing, eyedropper, and CJK IME support.
- **Pins**: Keep captures or clipboard content floating above windows with dragging, zooming, opacity control, collapsing, flipping, click-through mode, and in-place annotation.
- **Recording**: Record a region or full screen to MP4, GIF, WebP, or WebM with selectable FPS, cursor, system audio, or microphone, plus live annotation and snapshots while recording.
- **QR & Offline OCR**: Automatically detects QR codes in selections or pins to copy or open links; build with `--features ocr` for offline text recognition and per-block click-to-copy on pins.
- **Themes**: Automatically follows system light/dark mode, or can be set manually in config.

---

## Desktop Support

| Desktop / Compositor | Zero-Prompt Static Capture | Notes |
| :--- | :--- | :--- |
| **KDE Plasma 6** | Yes | Requires `./install.sh --system` to install the system `.desktop` file; falls back to the portal prompt otherwise |
| **Hyprland / Sway / Niri / Labwc / COSMIC** | Yes | Works out of the box |
| **Other Wayland compositors** | Depends on compositor | Requires `wlr-layer-shell`, so GNOME is not supported |

Recording, scrolling capture, and live pass-through mode use the desktop portal (PipeWire) and remember permission after the first prompt.

---

## Install

```bash
git clone https://github.com/Sheyiyuan/scene.git
cd scene

# User install (~/.local/bin)
./install.sh

# System install (recommended on KDE Plasma 6 for zero-prompt screenshots)
./install.sh --system

# System install + offline OCR + systemd user service
./install.sh --system --ocr --enable-service
```

<details>
<summary><strong>Installer flags, build dependencies, and background service</strong></summary>

- Flags: `--user` (default), `--system`, `--prefix <dir>`, `--ocr`, `--no-build`, `--enable-service`, `--uninstall`.
- Build dependencies (Rust Edition 2024):
  - Arch Linux: `sudo pacman -S --needed pipewire libxkbcommon clang pkgconf`
  - Debian / Ubuntu: `sudo apt install libpipewire-0.3-dev libxkbcommon-dev libclang-dev pkg-config`
  - Fedora: `sudo dnf install pipewire-devel libxkbcommon-devel clang-devel pkgconf-pkg-config`
- Download offline OCR models (only needed once for `--ocr` builds):
  ```bash
  scene ocr --download-models
  ```

</details>

---

## Usage Tips

- **Delay timer**: Scroll over the timer icon to adjust `0–15s`, or click to pick a preset or enter a custom duration.
- **Recording settings**: In Record mode, scroll over the left or right half of the format/FPS pill to switch format or FPS, and click to expand audio options.
- **Eyedropper**: Click the eyedropper in the annotation bar to inspect pixels; press `Space` to switch HEX/RGB and `C` to copy.
- **OCR & QR**: Copying text or QR content from a selection keeps the overlay open with a copied confirmation; pressing `O` on a pin highlights recognized lines for single-click copy (`Esc` exits highlights).
- **Live pass-through**: Click the play icon on the bar to interact with windows underneath before freezing and capturing.

---

## Reference

<details>
<summary><strong>CLI Commands</strong></summary>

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
| **Selection** | `Enter` / `P` / `Ctrl+S` / `O` / `Q` / `Esc` | Copy / Pin / Save / OCR / QR / Cancel |
| **Scroll** | `Enter` / `Esc` | Finish & copy / Cancel |
| **Annotate** | `V`, `1`..`9`, `T`, `Ctrl+Z`, `Ctrl+Shift+Z`, `Del` | Select, 9 tools, Text, Undo/Redo, Delete |
| **Pin** | `E`, `O`, `Q`, `T`, `H`, `0`, `Space`, `Esc` | Annotate, OCR, QR, Click-through, Flip, Reset zoom, Collapse, Close |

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

Required libraries: `libpipewire-0.3`, `libxkbcommon`. Optional tools: `ffmpeg`, `pactl`, `wl-copy`/`wl-paste`, `notify-send`, `xdg-open`, `curl`/`wget`.

</details>

---

## License

Licensed under **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See [LICENSE](LICENSE). Embedded Lucide icons are licensed under the ISC License ([assets/icons/LICENSE](assets/icons/LICENSE)).
