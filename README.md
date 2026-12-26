# Scene

Wayland-native screenshot, screen-pinning, and non-destructive vector annotation tool built on [`skypath-core`](../skypath-core), `smithay-client-toolkit`, `tiny-skia`, and `cosmic-text` — zero GTK/Qt runtime dependencies, tailored for KDE Plasma 6 Wayland.

## Features (M1 + M2)

- **Multi-monitor frozen capture overlay (`Layer::Overlay`)**:
  - 1:1 physical-pixel rendering via `wp_fractional_scale_v1` + `wp_viewporter`.
  - Automatic window hover-snapping (`HoverSnap`) with click-to-select or freehand box drag.
  - 8-handle resize, interior drag, and pixel-accurate arrow-key nudging (`Arrow` moves by 1px, `Shift+Arrow` resizes by 1px).
  - Live **8× physical-pixel magnifier & color picker** (`C` copies HEX/RGB to clipboard, `Shift` / `Space` toggles HEX/RGB).
  - SkyPath Apple Modern Dark + Scene Fluorescent Lime (`#c8f526`) **dual-capsule annotation toolbar** (`Select`, 9 vector tools, `Undo`/`Redo`, `[贴图]`, `[保存]`, `[复制 ✓]`, `[取消 ×]`, plus secondary color/stroke/zoom capsule).
- **Non-destructive vector annotation engine & Fcitx5 CJK IME (`zwp_text_input_v3`)**:
  - **9 vector primitives** stored in logical base-image coordinates with 64-step Undo/Redo and lossless full physical-resolution rasterization on copy/save:
    - `1` Rectangle · `2` Ellipse · `3` Arrow · `4` Freehand Pen · `5` Translucent Highlighter
    - `6` Auto-incrementing Step Badge (`①②③…`) · `7` Block-averaging Mosaic blur
    - `8` **In-place & Callout Loupe Magnifier** (`1.5×` / `2.5×` / `4×`): click/drag to place in-place, then drag the lens disc to pull it into a dashed-source Callout loupe with connector leader, or drag the source focus ring to shift what is magnified
    - `9` **Multiline Text Annotation** with native Wayland `zwp_text_input_v3` + Fcitx5 double-buffered `Done` transactions, lime-underlined `preedit`, exact `set_cursor_rectangle` candidate tracking, `Shift+Enter` newline, `Enter` commit, and double-click to re-edit existing text
  - `V` Select tool to click, drag, restyle (color/stroke/loupe zoom), or `Delete`/`BackSpace` existing annotations.
  - **IME Guard**: automatically suppresses unmodified single-key shortcuts (`1..9`, `V`, `E`, etc.) while typing text so Fcitx5 never conflicts with tool hotkeys.
- **Zero-shift always-on-top multi-pinning & in-place second-pass annotation (`Layer::Top`)**:
  - Pinning from the overlay carries both the lossless base image **and** the editable vector `AnnotationDoc` seamlessly onto the desktop.
  - Press `E` (or right-click → **原地二次批注**) on any pin to open the detached floating dual-capsule toolbar and add, move, undo, or re-edit vector annotations directly on the floating pin.
  - **Zero-jitter drag** using `zwp_relative_pointer_v1` batched `set_margin + commit` (zero buffer redraw while dragging; automatic `wl_display.sync` barrier fallback) with **multi-monitor crossing**.
  - Center-anchored scroll zoom (`0.2× ~ 4.0×`), `Ctrl + scroll` opacity (`0.15 ~ 1.0`), double-click collapse (`96×96`), horizontal flip (`H`), and **Ghost click-through mode** (`T`).
  - Self-drawn dark right-click context menu (`Layer::Overlay`) clamped within monitor bounds, displaying live `keymap.toml` shortcuts.
- **Standalone image & stdin pipe annotation (`scene annotate`)**:
  - Annotate any local PNG file (`scene annotate ./shot.png`), stdin pipe (`cat shot.png | scene annotate -`), or in-memory history entry (`scene annotate --history 3`) without triggering a screen capture.
- **In-memory 20-entry history ring & instant recovery**:
  - Captures and closed pins (including their non-destructive `AnnotationDoc` JSON) are retained in a zero-disk-clutter 20-item ring buffer.
  - Recover the latest capture/closed pin via `scene pin --last`, global shortcut `Ctrl+Alt+F3`, or the tray menu **恢复上一张截图/贴图 (N)**, or inspect/reopen any entry via `scene history` / `scene pin --history <ID>`.
- **Native desktop integration**:
  - KDE StatusNotifierItem system tray (`ksni`) with live pin/ghost/visibility/history counts.
  - XDG `GlobalShortcuts` Portal registration (configurable in KDE System Settings).
  - Native `wl_data_device` resident clipboard ownership with automatic `wl-copy` / `wl-paste` fallback.
  - Persistent `skypath-core` ScreenCast `restore_token` stored atomically at `${XDG_STATE_HOME:-~/.local/state}/scene/restore_token` (`0600`).
  - Same-UID (`SO_PEERCRED`) Unix domain socket JSON-RPC 2.0 daemon with automatic CLI background launch.

## Build & Install

```bash
cd /home/syy/code/scene
cargo build --release --offline
```

The release binary is generated at `target/release/scene`. Optionally install into your `PATH`:

```bash
install -Dm755 target/release/scene ~/.local/bin/scene
```

## CLI Quick Reference

Interactive commands (`capture`, `annotate`, `pin`, `pins`, `trigger`) automatically start `scene daemon` in the background if it is not already running.

```bash
# Start daemon explicitly (foreground; usually auto-started or added to KDE Autostart)
scene daemon

# Capture workflows
scene capture                                   # Interactive region capture + annotation
scene capture --pin                             # Select region and pin immediately
scene capture --mode window --copy              # Copy active window directly
scene capture --mode screen --save ~/shot.png   # Save primary screen directly
scene capture --delay 3                         # Freeze screen after 3 seconds

# Standalone annotation (file, stdin pipe, or history entry)
scene annotate ~/Pictures/diagram.png           # Open PNG in centered annotation window
cat shot.png | scene annotate - --copy          # Pipe PNG from stdin; Enter copies result
scene annotate ~/shot.png --save ~/out.png      # Save annotated PNG to explicit path
scene annotate --history 2 --pin                # Re-annotate history #2 with vector layers

# Floating pin windows & history recovery
scene pin                                       # Pin clipboard image or text card
scene pin --clipboard                           # Explicit clipboard source
scene pin --file ~/Pictures/example.png         # Pin a PNG file
scene pin --text "Deploy checklist:\n1. Build\n2. Verify"
scene pin --last                                # Reopen latest capture/closed pin
scene pin --history 5                           # Reopen history entry #5 as a pin

# History & active pin management
scene history [--json]                          # List up to 20 recent captures & closed pins
scene pins list [--json]
scene pins hide | show | toggle | unghost | clear

# Unified semantic actions & daemon inspection
scene actions [--json]                          # Works offline without starting daemon
scene trigger capture.region
scene trigger pin.reopen_last
scene status [--json]                           # Does not auto-start daemon
scene quit
```

## Annotation & Pin Shortcuts

| Scope | Key | Action |
| :--- | :--- | :--- |
| **Annotate** | `V` | Select / move / double-click text to re-edit |
| **Annotate** | `1` .. `9` | Rect, Ellipse, Arrow, Pen, Highlighter, StepBadge, Mosaic, Loupe, Text |
| **Annotate** | `Ctrl+Z` / `Ctrl+Shift+Z`, `Ctrl+Y` | Undo / Redo (up to 64 steps) |
| **Annotate** | `Delete` / `BackSpace` | Delete selected annotation |
| **Text Edit** | `Shift+Enter` / `Enter` / `Esc` | Newline / Commit / Cancel (Fcitx5 IME safe) |
| **Pin** | `E` | Toggle in-place second-pass annotation |
| **Global** | `Ctrl+Alt+F3` | Reopen last capture or closed pin (`pin.reopen_last`) |

## Custom Keymap (`keymap.toml`)

Scene loads optional key overrides from `${XDG_CONFIG_HOME:-~/.config}/scene/keymap.toml`. Both dotted keys and nested tables are supported; set any binding to `""` or `[]` to disable it.

```toml
# ~/.config/scene/keymap.toml
"overlay.pin" = ["P", "Ctrl+T"]
"overlay.copy" = ["Ctrl+C", "Return"]

[annotate]
tool_select = "V"
tool_loupe = "8"
tool_text = "9"
undo = "Ctrl+Z"
redo = ["Ctrl+Shift+Z", "Ctrl+Y"]

[pin]
annotate_toggle = "E"
ghost_toggle = "T"
reset_zoom = "0"
flip_h = "H"
collapse_toggle = "Space"
close = "Escape"
```

Run `scene actions` to inspect all action IDs, scopes, and currently active shortcuts.

## KDE Plasma 6 Shortcuts & System Tray

- **Global shortcuts**: On startup, `scene daemon` registers global actions (`capture.region` -> `F1`, `capture.window` -> `Ctrl+F1`, `capture.screen` -> `Shift+F1`, `capture.delay_3s` -> `Alt+F1`, `pin.clipboard` -> `F3`, `pin.reopen_last` -> `Ctrl+Alt+F3`, `pins.toggle` -> `Shift+F3`, `pins.unghost` -> `Ctrl+Shift+F3`) via XDG `GlobalShortcuts` Portal. Customize or rebind them in **System Settings → Keyboard → Shortcuts → Scene**.
- **System tray**: Left-click the Scene tray icon to start a region capture, middle-click to hide/show all pins, or right-click to access delayed capture, clipboard pinning, **恢复上一张截图/贴图 (N)**, unghosting, and cleanup controls.
- **Silent save location**: `Ctrl+S` saves lossless PNG files to `~/Pictures/Scene/scene-YYYYMMDD-HHMMSS.png`. `Ctrl+Shift+S` opens the native KDE Save-As portal dialog.

## License

Licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See [LICENSE](LICENSE) for details.
