# Scene

Wayland-native screenshot, screen-pinning, non-destructive vector annotation, and region recording tool built on [`skypath-core`](https://github.com/Sheyiyuan/skypath-core), `smithay-client-toolkit`, `tiny-skia`, and `cosmic-text` — zero GTK/Qt runtime dependencies, tailored for KDE Plasma 6 Wayland.

## Features

- **Multi-monitor frozen capture overlay (`Layer::Top` with Fcitx5 IME stacking)**:
  - 1:1 physical-pixel rendering via `wp_fractional_scale_v1` + `wp_viewporter`.
  - Multi-monitor support with automatic stale-token detection, hotplug reset, 1-to-1 `wl_output` assignment, and automatic slicing of KDE Plasma "Entire Workspace" combined PipeWire streams.
  - Dual-cursor lazy ScreenCast sessions (`restore_token` & `restore_token_cursor`) so both screenshots and recordings can freely toggle cursor visibility.
  - Automatic window hover-snapping (`HoverSnap`), 8-handle resize, pixel-accurate arrow-key nudging, and live **8× physical-pixel magnifier & color picker** (`C` copies HEX/RGB, `Space` toggles format).
  - SkyPath Apple Modern Dark + Scene Fluorescent Lime (`#c8f526`) **dual-capsule annotation toolbar** with embedded official **Lucide** SVG icons, **MiSans** UI font subset, draggable grip handle (double-click to reset anchor), and dynamic `wp_cursor_shape_v1` cursors.
- **Non-destructive vector annotation engine & Fcitx5 CJK IME (`zwp_text_input_v3`)**:
  - **10 vector primitives** stored in logical base-image coordinates with 64-step Undo/Redo, independent stroke/fill color & opacity snap-sliders with link toggle, HSV color picker, Eyedropper pixel sampler, and persisted `~/.local/state/scene/style.json`:
    - `1` Rectangle · `2` Ellipse · `3` Line · `4` Arrow · `5` Freehand Pen · `6` Highlighter
    - `7` Auto-incrementing Step Badge (`①②③…`) · `8` Block-averaging Mosaic
    - `9` **Source-driven Callout Loupe Magnifier** (`Ellipse` / `RoundedRect`, `1.5×`–`4×`, optional zoom badge)
    - `T` **Multiline Text Annotation** with native Wayland `zwp_text_input_v3` + Fcitx5 candidate tracking, `Shift+Enter` newline, `Enter` commit, double-click re-edit, and a **live-searchable system font picker** (with Fcitx5 CJK search & per-font preview)
  - `V` Select tool to click, drag, restyle, or `Del`/`Backspace` existing annotations; `Shift` constrains squares, circles, and 45° lines.
- **Zero-shift always-on-top multi-pinning & in-place second-pass annotation (`Layer::Top`)**:
  - Pinning from the overlay carries both the lossless base image **and** the editable vector `AnnotationDoc` seamlessly onto the desktop.
  - Press `E` (or right-click → **原地二次批注**) on any pin to open the detached draggable annotation toolbar directly on the floating pin.
  - **Zero-jitter drag** using `zwp_relative_pointer_v1` batched `set_margin + commit` with **multi-monitor crossing**.
  - Center-anchored scroll zoom (`0.2× ~ 4.0×`), `Ctrl + scroll` opacity (`0.15 ~ 1.0`), double-click collapse, horizontal flip (`H`), and **Ghost click-through mode** (`T`).
  - Self-drawn dark right-click context menu (`Layer::Overlay`) clamped within monitor bounds.
- **Region & screen recording (`scene record`)**:
  - Pure outer-only `2px` pass-through viewfinder HUD (`Layer::Overlay`, zero dark scrim, zero keyboard steal) with a compact draggable timer/control capsule (`暂停` / `继续` / `停止` / `取消`).
  - Pre-record setup popover right on the capture toolbar: **MP4** (auto-probes `h264_nvenc` with seamless `libx264` fallback), **2-pass palette GIF**, **WebP**, **WebM**; **15 / 24 / 30 / 60 fps** CFR pacing; optional PipeWire **system audio / microphone**; and mouse cursor toggle.
  - Saves to `~/Videos/Scene/` by default, copies `text/uri-list` file URI to the clipboard, and sends a desktop notification.
- **Standalone annotation (`scene annotate`) & 20-entry history ring**:
  - Annotate any local PNG (`scene annotate ./shot.png`), stdin pipe (`cat shot.png | scene annotate -`), or in-memory history entry (`scene annotate --history 3`).
  - Recover the latest capture or closed pin via `scene pin --last`, `Ctrl+Alt+F3`, or the tray menu.
- **Native desktop integration**:
  - KDE StatusNotifierItem system tray (`ksni`), XDG `GlobalShortcuts` Portal, native `wl_data_device` resident clipboard (+ `wl-copy`/`wl-paste` fallback), and `SO_PEERCRED` Unix domain socket JSON-RPC 2.0 daemon with automatic CLI launch.

## Build & Install

Clone `skypath-core` alongside `scene` as a sibling directory:

```bash
git clone https://github.com/Sheyiyuan/skypath-core.git
git clone https://github.com/Sheyiyuan/scene.git
cd scene
cargo build --release
```

The release binary is generated at `target/release/scene`. Optionally install into your `PATH`:

```bash
install -Dm755 target/release/scene ~/.local/bin/scene
```

## CLI Quick Reference

Interactive commands (`capture`, `record`, `annotate`, `pin`, `pins`, `reauth`, `trigger`) automatically start `scene daemon` in the background if it is not already running.

```bash
# Start daemon explicitly (foreground; usually auto-started or added to KDE Autostart)
scene daemon

# Capture workflows
scene capture                                         # Interactive region capture + annotation
scene capture --pin                                   # Select region and pin immediately
scene capture --cursor                                # Include mouse cursor for this capture
scene capture --mode window --copy                    # Copy active window directly
scene capture --mode screen --save ~/shot.png         # Save primary screen directly
scene capture --delay 3                               # Freeze screen after 3 seconds

# Region & screen recording
scene record                                          # Select region + pre-record setup
scene record --region --format mp4 --audio system     # Record region MP4 with system audio
scene record --region --format gif                    # Record region 2-pass palette GIF
scene record --screen --fps 60 --no-cursor            # Record full screen without cursor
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

## Annotation & Pin Shortcuts

| Scope | Key | Action |
| :--- | :--- | :--- |
| **Annotate** | `V` | Select / move / double-click text to re-edit |
| **Annotate** | `1` .. `9` | Rect, Ellipse, Line, Arrow, Pen, Highlighter, StepBadge, Mosaic, Loupe |
| **Annotate** | `T` | Text annotation (with live font picker) |
| **Annotate** | `Ctrl+Z` / `Ctrl+Shift+Z`, `Ctrl+Y` | Undo / Redo (up to 64 steps) |
| **Annotate** | `Del` / `Backspace` | Delete selected annotation |
| **Text Edit** | `Shift+Enter` / `Enter` / `Esc` | Newline / Commit / Cancel (Fcitx5 IME safe) |
| **Pin** | `E` | Toggle in-place second-pass annotation |
| **Global** | `Ctrl+Shift+R` | Region screen recording (`record.region`) |
| **Global** | `Ctrl+Alt+F3` | Reopen last capture or closed pin (`pin.reopen_last`) |

## Configuration (`config.toml` & `keymap.toml`)

Optional application settings live at `${XDG_CONFIG_HOME:-~/.config}/scene/config.toml`:

```toml
# ~/.config/scene/config.toml
[font]
ui = "MiSans"
mono = "0xProto Nerd Font Mono"
annotation = ""

[capture]
show_cursor = false

[record]
format = "mp4"
fps = 60
audio = "none"
show_cursor = true
encoder = "auto" # "auto" | "h264_nvenc" | "libx264"
# save_dir = "~/Videos/Scene"
```

Optional keymap overrides live at `${XDG_CONFIG_HOME:-~/.config}/scene/keymap.toml` (set any binding to `""` or `[]` to disable it; run `scene actions` to inspect all action IDs):

```toml
# ~/.config/scene/keymap.toml
"overlay.pin" = ["P", "Ctrl+T"]
"overlay.copy" = ["Ctrl+C", "Enter"]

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
