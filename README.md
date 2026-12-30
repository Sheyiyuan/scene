# Scene

Wayland-native screenshot, bidirectional scroll capture, screen recording, pinning, non-destructive vector annotation, and offline OCR/QR tool built on [`skypath-core`](https://github.com/Sheyiyuan/skypath-core), `smithay-client-toolkit`, `tiny-skia`, and `cosmic-text` — zero GTK/Qt runtime dependencies.

## Features

- **Dual Dark/Light Flat Minimal UI & 3-mode `CaptureDeck`**:
  - Automatic dark/light theme adaptation (`[ui] theme = "auto" | "dark" | "light"`) tracking the XDG Desktop Portal `color-scheme` setting.
  - Constant-width `384 × 38` 3-mode `CaptureDeck` (`Photo` / `Record` / `Scroll`), Spectacle-style opposite-side `AnnotationPalette`, default vivid red annotation ink (`#ef4444`), zero layout shift, and 140ms UI transitions.
  - Embedded official **Lucide** SVG icons, embedded **MiSans** UI font subset, draggable grip handle (double-click to reset anchor), and dynamic `wp_cursor_shape_v1` cursors.
- **Zero-prompt static capture fast-path & multi-monitor support**:
  - Automatic backend routing (`[capture] backend = "auto"`):
    1. `zwlr_screencopy_manager_v1` on wlroots compositors (Hyprland, Sway, Niri, COSMIC).
    2. `org.kde.KWin.ScreenShot2` on KDE Plasma 6 for zero-prompt native-HiDPI static screenshots when installed system-wide (`./install.sh --system`).
    3. Automatic XDG Desktop Portal `ScreenCast` PipeWire fallback with dual-cursor lazy sessions (`restore_token` & `restore_token_cursor`), stale-token recovery, hotplug reset, and 1-to-1 `wl_output` assignment.
  - 1:1 physical-pixel rendering via `wp_fractional_scale_v1` + `wp_viewporter`, automatic window hover-snapping (`HoverSnap`), 8-handle resize, pixel-accurate arrow-key nudging, and live **8× physical-pixel magnifier & color picker** (`C` copies HEX/RGB, `Space` toggles format).
- **Live Mode**:
  - Click-through live desktop viewing inside the active capture region with freeze-on-deliver, plus live recording annotations and mid-recording snapshots.
- **Bidirectional Scroll Capture (`scene scroll`)**:
  - Native refresh-rate capture (up to 240Hz) with an O(1) bidirectional stitching canvas, sticky header/footer deduplication, ambiguity rejection, and `CanvasWindow` relocation resync.
- **Offline QR & Opt-in PaddleOCR (`scene qr` / `scene ocr`)**:
  - Built-in pure-Rust `rqrr` QR code auto-detection pill on selections and floating pins (`Q` shortcut or `scene qr`).
  - Opt-in `--features ocr` offline PP-OCRv5 ONNX engine with on-demand `curl`/`wget` model download, SHA256 verification, and interactive clickable OCR text boxes on floating pins (`O` shortcut or `scene ocr`).
- **Non-destructive vector annotation engine & Fcitx5 CJK IME (`zwp_text_input_v3`)**:
  - **10 vector primitives** stored in logical base-image coordinates with 64-step Undo/Redo, true painter's-order compositing for Mosaic and Loupe, strict canvas-bounds clipping, zero drift across selection resize and pin zoom, independent stroke/fill color & opacity snap-sliders with link toggle, HSV color picker, Eyedropper pixel sampler, and persisted `~/.local/state/scene/style.json`:
    - `1` Rectangle · `2` Ellipse · `3` Line · `4` Arrow · `5` Freehand Pen · `6` Highlighter
    - `7` Auto-incrementing Step Badge · `8` Block-averaging Mosaic
    - `9` **Source-driven Callout Loupe Magnifier** (`Ellipse` / `RoundedRect`, `1.5×`-`4×`, optional zoom badge)
    - `T` **Multiline Text Annotation** with native Wayland `zwp_text_input_v3` + Fcitx5 candidate tracking, `Shift+Enter` newline, `Enter` commit, double-click re-edit, and a **live-searchable system font picker**
  - `V` Select tool to click, drag, restyle, or `Del`/`Backspace` existing annotations; `Shift` constrains squares, circles, and 45-degree lines.
- **Always-on-top multi-pinning & in-place second-pass annotation (`Layer::Top`)**:
  - Pinning from the overlay carries both the lossless base image and editable vector `AnnotationDoc` seamlessly onto the desktop.
  - Press `E` (or right-click to enter in-place annotation) on any pin to open the detached draggable annotation toolbar directly on the floating pin.
  - Zero-jitter drag via `zwp_relative_pointer_v1` batched `set_margin + commit` with multi-monitor crossing, center-anchored scroll zoom (`0.2×`-`4.0×`), `Ctrl + scroll` opacity (`0.15`-`1.0`), double-click collapse, horizontal flip (`H`), **Ghost click-through mode** (`T`), and right-click context menu.
- **Region & screen recording (`scene record`)**:
  - Outer-only `2px` pass-through viewfinder HUD (`Layer::Overlay`, zero dark scrim, zero keyboard steal) with a compact draggable timer/control capsule (`Pause` / `Resume` / `Stop` / `Cancel`).
  - Pre-record setup popover right on the capture toolbar: **MP4** (auto-probes `h264_nvenc` with seamless `libx264` fallback), **2-pass palette GIF**, **WebP**, **WebM**; **15 / 24 / 30 / 60 fps** CFR pacing; optional PipeWire **system audio / microphone**; and mouse cursor toggle.
  - Saves to `~/Videos/Scene/` by default, copies `text/uri-list` file URI to the clipboard, and sends a desktop notification.
- **Standalone annotation (`scene annotate`), 20-entry history ring & native desktop integration**:
  - Annotate any local PNG (`scene annotate ./shot.png`), stdin pipe (`cat shot.png | scene annotate -`), or in-memory history entry (`scene annotate --history 3`), and recover the latest capture or closed pin via `scene pin --last`, `Ctrl+Alt+F3`, or the tray menu.
  - KDE StatusNotifierItem system tray (`ksni`), XDG `GlobalShortcuts` Portal, native `wl_data_device` resident clipboard (+ `wl-copy`/`wl-paste` fallback), and `SO_PEERCRED` Unix domain socket JSON-RPC 2.0 daemon with automatic CLI launch.

## Build & Install

Clone the repository and run `./install.sh`:

```bash
git clone https://github.com/Sheyiyuan/scene.git
cd scene

# User-local install (~/.local/bin, ~/.local/share, ~/.config/systemd/user)
./install.sh

# System-wide install (recommended for KDE Plasma 6 zero-prompt KWin.ScreenShot2)
./install.sh --system

# System-wide install with offline PaddleOCR enabled and systemd --user daemon started
./install.sh --system --ocr --enable-service
```

Installer flags:

- `--user` (default): installs into `~/.local/bin/scene`, `~/.local/share/applications/`, `~/.local/share/icons/hicolor/scalable/apps/`, and `~/.config/systemd/user/scene.service`.
- `--system`: installs the binary into `/usr/local/bin/scene`, the `.desktop` file (with `X-KDE-DBUS-Restricted-Interfaces=org.kde.KWin.ScreenShot2` and absolute `Exec=/usr/local/bin/scene ...`) into `/usr/share/applications/`, and the icon into `/usr/share/icons/hicolor/scalable/apps/`, plus the user `systemd` unit.
- `--prefix <dir>`: staged install under a custom directory (useful for distro packaging or verification).
- `--ocr`: builds with `--features ocr` for offline PP-OCRv5 ONNX text recognition.
- `--no-build`: installs an already-built `target/release/scene` without invoking Cargo.
- `--enable-service`: runs `systemctl --user daemon-reload && systemctl --user enable --now scene.service`.
- `--uninstall`: cleanly removes installed files and disables `scene.service` if active.

Manage the `systemd --user` daemon after installation:

```bash
systemctl --user daemon-reload
systemctl --user enable --now scene.service
systemctl --user status scene.service
journalctl --user -u scene.service -f
```

For manual builds without installing:

```bash
cargo build --release                 # Lightweight default build (includes offline QR)
cargo build --release --features ocr  # Include offline PaddleOCR (PP-OCRv5 ONNX)
```

## Runtime Dependencies

Build-time dependencies on Debian/Ubuntu: `libpipewire-0.3-dev`, `libxkbcommon-dev`, `libclang-dev`, `pkg-config`, and a stable Rust toolchain (edition 2024).

| Dependency | Requirement | Purpose |
| :--- | :--- | :--- |
| `libpipewire-0.3` | Required | ScreenCast stream capture and recording pipeline |
| `libxkbcommon` | Required | Wayland keyboard layout and shortcut resolution |
| `ffmpeg` | Optional (on-demand) | MP4 (`h264_nvenc`/`libx264`), GIF, WebP, and WebM recording |
| `pactl` | Optional (on-demand) | PipeWire/PulseAudio source discovery for system/mic recording audio |
| `wl-copy` / `wl-paste` | Optional (on-demand) | Clipboard fallback alongside native `wl_data_device` |
| `notify-send` | Optional (on-demand) | Desktop notifications after saving captures or recordings |
| `xdg-open` | Optional (on-demand) | Opening decoded QR URLs and saved file locations |
| `curl` / `wget` | Optional (on-demand) | Downloading SHA256-verified PP-OCRv5 ONNX models (`--features ocr`) |

## CLI Quick Reference

Interactive commands (`capture`, `scroll`, `ocr`, `qr`, `record`, `annotate`, `pin`, `pins`, `reauth`, `trigger`) automatically start `scene daemon` in the background if it is not already running.

```bash
# Start daemon explicitly (foreground; normally managed by systemd --user)
scene daemon

# Capture workflows
scene capture                                         # Interactive region capture + annotation
scene capture --pin                                   # Select region and pin immediately
scene capture --cursor                                # Include mouse cursor for this capture
scene capture --no-cursor                             # Exclude mouse cursor for this capture
scene capture --mode window --copy                    # Copy active window directly
scene capture --mode screen --save ~/shot.png         # Save primary screen directly
scene capture --delay 3                               # Freeze screen after 3 seconds
scene capture --scroll                                # Start interactive scroll capture

# Bidirectional scroll capture
scene scroll                                          # Alias for `scene capture --scroll`

# Offline OCR & QR code recognition
scene ocr                                             # Interactive region OCR
scene ocr ~/shot.png [--json] [--copy]                # Offline OCR on a PNG file
scene ocr --download-models [--json]                  # Download & verify PP-OCRv5 ONNX models
scene qr                                              # Interactive region QR decode
scene qr ~/qr.png [--json] [--copy]                   # Offline QR decode on a PNG file

# Region & screen recording
scene record                                          # Select region + pre-record setup
scene record --region --format mp4 --audio system     # Record region MP4 with system audio
scene record --region --format gif                    # Record region 2-pass palette GIF
scene record --screen --fps 60 --no-cursor            # Record full screen without cursor
scene record --region -o ~/demo.mp4                   # Save recording to explicit output path
scene record pause                                    # Pause / resume active recording
scene record stop                                     # Stop and finalize active recording
scene record cancel                                   # Abort and discard active recording

# Standalone annotation (file, stdin pipe, or history entry)
scene annotate ~/Pictures/diagram.png                 # Open PNG in centered annotation window
cat shot.png | scene annotate - --copy                # Pipe PNG from stdin; Enter copies result
scene annotate ~/shot.png --save ~/out.png            # Save annotated PNG to explicit path
scene annotate --history 2 --pin                      # Re-annotate history #2 with vector layers

# Floating pin windows & history recovery
scene pin                                             # Pin clipboard image or text card
scene pin --clipboard                                 # Explicit clipboard source
scene pin --file ~/Pictures/example.png               # Pin a PNG file
scene pin --text "Deploy checklist:\n1. Build\n2. Verify"
scene pin --last                                      # Reopen latest capture/closed pin
scene pin --history 5                                 # Reopen history entry #5 as a pin

# Multi-monitor ScreenCast re-authorization, history & daemon inspection
scene reauth                                          # Reset tokens & re-select displays in portal
scene history [--json]                                # List up to 20 recent captures & closed pins
scene pins list [--json]
scene pins hide | show | toggle | unghost | clear
scene actions [--json]                                # Works offline without starting daemon
scene trigger capture.region
scene status [--json]                                 # Does not auto-start daemon
scene quit
```

## Shortcuts

| Scope | Key | Action |
| :--- | :--- | :--- |
| **Overlay** | `Enter` / `Ctrl+C` | Copy selection to clipboard |
| **Overlay** | `P` / `Ctrl+T` | Pin selection onto desktop |
| **Overlay** | `Ctrl+S` / `Ctrl+Shift+S` | Save / Save As |
| **Overlay** | `O` / `Q` | Run offline OCR / decode QR code |
| **Overlay** | `C` / `Space` | Copy color value / toggle HEX and RGB format |
| **Overlay** | `Up` `Down` `Left` `Right` | Nudge selection by 1px |
| **Overlay** | `Esc` | Cancel capture |
| **Scroll** | `Enter` / `Esc` | Finish / cancel scroll capture |
| **Annotate** | `V` | Select / move / double-click text to re-edit |
| **Annotate** | `1` .. `9` | Rect, Ellipse, Line, Arrow, Pen, Highlighter, StepBadge, Mosaic, Loupe |
| **Annotate** | `T` | Text annotation (with live font picker) |
| **Annotate** | `Ctrl+Z` / `Ctrl+Shift+Z`, `Ctrl+Y` | Undo / Redo (up to 64 steps) |
| **Annotate** | `Del` / `Backspace` | Delete selected annotation |
| **Text Edit** | `Shift+Enter` / `Enter` / `Esc` | Newline / Commit / Cancel (Fcitx5 IME safe) |
| **Pin** | `E` | Toggle in-place second-pass annotation |
| **Pin** | `O` / `Q` | Run offline OCR (interactive text boxes) / decode QR code |
| **Pin** | `T` / `H` / `0` / `Space` / `Esc` | Ghost mode / Horizontal flip / Reset zoom / Collapse / Close |
| **Global** | `F1` | Region capture (`capture.region`) |
| **Global** | `Ctrl+Shift+R` | Region screen recording (`record.region`) |
| **Global** | `F3` / `Ctrl+Alt+F3` | Pin clipboard (`pin.clipboard`) / Reopen last (`pin.reopen_last`) |

## Configuration (`config.toml` & `keymap.toml`)

Optional application settings live at `${XDG_CONFIG_HOME:-~/.config}/scene/config.toml`:

```toml
# ~/.config/scene/config.toml
[ui]
theme = "auto" # "auto" | "dark" | "light"

[capture]
show_cursor = false
backend = "auto" # "auto" | "wlr" | "kwin" | "portal"

[record]
format = "mp4"
fps = 60
audio = "none" # "none" | "system" | "mic" | "both"
show_cursor = true
encoder = "auto" # "auto" | "h264_nvenc" | "libx264"
# save_dir = "~/Videos/Scene"

[ocr]
# model_dir = "~/.local/share/scene/ocr-models"
auto_download = false
auto_detect_qr = true

[font]
ui = "MiSans"
mono = "0xProto Nerd Font Mono"
annotation = ""
```

Optional keymap overrides live at `${XDG_CONFIG_HOME:-~/.config}/scene/keymap.toml` (set any binding to `""` or `[]` to disable it; run `scene actions` to inspect all action IDs):

```toml
# ~/.config/scene/keymap.toml
"overlay.pin" = ["P", "Ctrl+T"]
"overlay.copy" = ["Ctrl+C", "Return"]

[annotate]
tool_select = "V"
tool_loupe = "9"
tool_text = "T"
undo = "Ctrl+Z"
redo = ["Ctrl+Shift+Z", "Ctrl+Y"]
```

## License

Licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See [LICENSE](LICENSE) for details.
Embedded Lucide icons are licensed under the ISC License (see [assets/icons/LICENSE](assets/icons/LICENSE)).
