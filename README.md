# Scene

Wayland-native screenshot, screen-pinning, and color-picking tool built on [`skypath-core`](../skypath-core), `smithay-client-toolkit`, `tiny-skia`, and `cosmic-text` — zero GTK/Qt runtime dependencies, tailored for KDE Plasma 6 Wayland.

## Features (M1)

- **Multi-monitor frozen capture overlay (`Layer::Overlay`)**:
  - 1:1 physical-pixel rendering via `wp_fractional_scale_v1` + `wp_viewporter`.
  - Automatic window hover-snapping (`HoverSnap`) with click-to-select or freehand box drag.
  - 8-handle resize, interior drag, and pixel-accurate arrow-key nudging (`Arrow` moves by 1px, `Shift+Arrow` resizes by 1px).
  - Live **8× physical-pixel magnifier & color picker** (`C` copies HEX/RGB to clipboard, `Shift` / `Space` toggles HEX/RGB).
  - SkyPath Apple Modern Dark floating capsule toolbar (`[贴图]`, `[保存]`, `[复制 ✓]`, `[取消 ×]`).
  - Double-click inside selection to copy; right-click to clear selection or cancel.
- **Zero-shift always-on-top multi-pinning (`Layer::Top`)**:
  - Pinning from the overlay spawns a `PinWindow` at the exact screen position (`sel - shadow_pad`) before closing the overlay for a seamless cut-out transition.
  - **Zero-jitter drag** using `zwp_relative_pointer_v1` batched `set_margin + commit` (zero buffer redraw while dragging; automatic `wl_display.sync` barrier fallback) with **multi-monitor crossing**.
  - Center-anchored scroll zoom (`0.2× ~ 4.0×`, nearest-neighbor crisp pixels at `>= 1.5×`, bilinear otherwise).
  - `Ctrl + scroll` live opacity (`0.15 ~ 1.0`).
  - Double-click to collapse/expand into a `96×96` rounded thumbnail.
  - **Ghost click-through mode** (`T`) with empty Wayland `input_region`, `<= 0.80` opacity, and yellow dashed indicator border.
  - Self-drawn dark right-click context menu (`Layer::Overlay`) clamped within monitor bounds, displaying live `keymap.toml` shortcuts.
  - Pin clipboard PNG images or auto-styled dark text cards (`scene pin --clipboard` / `--text` / `--file`).
- **Native desktop integration**:
  - KDE StatusNotifierItem system tray (`ksni`) with live pin/ghost/visibility counts.
  - XDG `GlobalShortcuts` Portal registration (configurable in KDE System Settings).
  - Native `wl_data_device` resident clipboard ownership with automatic `wl-copy` / `wl-paste` fallback for headless CLI calls.
  - Persistent `skypath-core` ScreenCast `restore_token` stored atomically at `${XDG_STATE_HOME:-~/.local/state}/scene/restore_token` (`0600`).
  - Same-UID (`SO_PEERCRED`) Unix domain socket JSON-RPC 2.0 daemon with automatic CLI background launch.

## Build & Install

```bash
cd /home/syy/code/scene
cargo build --release --offline
```

The release binary is generated at `target/release/scene`. Optionally symlink or copy it into your `PATH`:

```bash
install -Dm755 target/release/scene ~/.local/bin/scene
```

## CLI Quick Reference

All interactive commands (`capture`, `pin`, `pins`, `trigger`) automatically start `scene daemon` in the background if it is not already running.

```bash
# Start daemon explicitly (foreground; usually auto-started or added to KDE Autostart)
scene daemon

# Capture workflows
scene capture                                   # Interactive region capture
scene capture --pin                             # Select region and pin immediately
scene capture --mode window --copy              # Copy active window directly
scene capture --mode screen --save ~/shot.png   # Save primary screen directly
scene capture --delay 3                         # Freeze screen after 3 seconds

# Floating pin windows
scene pin                                       # Pin clipboard image or text card
scene pin --clipboard                           # Explicit clipboard source
scene pin --file ~/Pictures/example.png         # Pin a PNG file
scene pin --text "Deploy checklist:\n1. Build\n2. Verify"

# Manage active pins
scene pins list [--json]
scene pins hide
scene pins show
scene pins toggle
scene pins unghost
scene pins clear

# Unified semantic actions & daemon inspection
scene actions [--json]                          # Works offline without starting daemon
scene trigger capture.region
scene status [--json]                           # Does not auto-start daemon
scene quit
```

## Custom Keymap (`keymap.toml`)

Scene loads optional key overrides from `${XDG_CONFIG_HOME:-~/.config}/scene/keymap.toml`. Both dotted keys and nested tables are supported; set any binding to `""` or `[]` to disable it.

```toml
# ~/.config/scene/keymap.toml
"overlay.pin" = ["P", "Ctrl+T"]
"overlay.copy" = ["Ctrl+C", "Return"]

[pin]
ghost_toggle = "T"
reset_zoom = "0"
flip_h = "H"
collapse_toggle = "Space"
close = "Escape"
```

Run `scene actions` to inspect all action IDs, scopes, and currently active shortcuts.

## KDE Plasma 6 Shortcuts & System Tray

- **Global shortcuts**: On startup, `scene daemon` registers global actions (`capture.region` -> `F1`, `capture.window` -> `Ctrl+F1`, `capture.screen` -> `Shift+F1`, `capture.delay_3s` -> `Alt+F1`, `pin.clipboard` -> `F3`, `pins.toggle` -> `Shift+F3`, `pins.unghost` -> `Ctrl+Shift+F3`) via XDG `GlobalShortcuts` Portal. You can customize or rebind them in **System Settings → Keyboard → Shortcuts → Scene** (or bind any KDE custom shortcut directly to `scene capture`, `scene pin`, `scene trigger ...`).
- **System tray**: Left-click the Scene tray icon to start a region capture, middle-click to hide/show all pins, or right-click to access delayed capture, clipboard pinning, unghosting, and cleanup controls.
- **Silent save location**: `Ctrl+S` saves lossless PNG files to `~/Pictures/Scene/scene-YYYYMMDD-HHMMSS.png`. `Ctrl+Shift+S` opens the native KDE Save-As portal dialog.

## License

Licensed under the **GNU General Public License v3.0 or later** (`GPL-3.0-or-later`). See [LICENSE](LICENSE) for details.
