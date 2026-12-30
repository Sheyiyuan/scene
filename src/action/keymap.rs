//! Configurable action keymap, TOML overrides, and IME-guarded resolution.

use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::{Action, ActionScope, KeyStroke, KeymapError};

/// Configurable keymap mapping semantic [`Action`]s to ordered lists of [`KeyStroke`]s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keymap {
    bindings: HashMap<Action, Vec<KeyStroke>>,
}

impl Default for Keymap {
    fn default() -> Self {
        Self::default_map()
    }
}

impl Keymap {
    /// Built-in default bindings across all scopes.
    pub fn default_map() -> Self {
        let mut bindings = HashMap::new();
        let mut bind = |action: Action, specs: &[&str]| {
            let strokes = specs
                .iter()
                .map(|s| KeyStroke::parse(s).expect("built-in keystroke must be valid"))
                .collect();
            bindings.insert(action, strokes);
        };

        // Global
        bind(Action::CaptureRegion, &["F1"]);
        bind(Action::CaptureWindow, &["Ctrl+F1"]);
        bind(Action::CaptureScreen, &["Shift+F1"]);
        bind(Action::CaptureDelay3s, &["Alt+F1"]);
        bind(Action::RecordRegion, &["Ctrl+Shift+R"]);
        bind(Action::PinClipboard, &["F3"]);
        bind(Action::PinReopenLast, &["Ctrl+Alt+F3"]);
        bind(Action::PinsToggle, &["Shift+F3"]);
        bind(Action::PinsUnghost, &["Ctrl+Shift+F3"]);

        // Overlay
        bind(Action::OverlayCopy, &["Ctrl+C", "Return"]);
        bind(Action::OverlayPin, &["P", "Ctrl+T"]);
        bind(Action::OverlaySave, &["Ctrl+S"]);
        bind(Action::OverlaySaveAs, &["Ctrl+Shift+S"]);
        bind(Action::OverlayOcr, &["O"]);
        bind(Action::OverlayQr, &["Q"]);
        bind(Action::OverlayColorCopy, &["C"]);
        bind(Action::OverlayColorFormatToggle, &["Space"]);
        bind(Action::OverlayCancel, &["Escape"]);
        bind(Action::OverlayNudgeUp, &["Up"]);
        bind(Action::OverlayNudgeDown, &["Down"]);
        bind(Action::OverlayNudgeLeft, &["Left"]);
        bind(Action::OverlayNudgeRight, &["Right"]);

        // Pin
        bind(Action::PinCopy, &["Ctrl+C"]);
        bind(Action::PinSave, &["Ctrl+S"]);
        bind(Action::PinSaveAs, &["Ctrl+Shift+S"]);
        bind(Action::PinOcr, &["O"]);
        bind(Action::PinQr, &["Q"]);
        bind(Action::PinGhostToggle, &["T"]);
        bind(Action::PinResetZoom, &["0"]);
        bind(Action::PinFlipH, &["H"]);
        bind(Action::PinCollapseToggle, &["Space"]);
        bind(Action::PinAnnotateToggle, &["E"]);
        bind(Action::PinClose, &["Escape"]);

        // Annotate (matches toolbar left-to-right order)
        bind(Action::AnnotateToolSelect, &["V"]);
        bind(Action::AnnotateToolRect, &["1"]);
        bind(Action::AnnotateToolEllipse, &["2"]);
        bind(Action::AnnotateToolLine, &["3"]);
        bind(Action::AnnotateToolArrow, &["4"]);
        bind(Action::AnnotateToolPen, &["5"]);
        bind(Action::AnnotateToolHighlighter, &["6"]);
        bind(Action::AnnotateToolStep, &["7"]);
        bind(Action::AnnotateToolMosaic, &["8"]);
        bind(Action::AnnotateToolLoupe, &["9"]);
        bind(Action::AnnotateToolText, &["T"]);
        bind(Action::AnnotateUndo, &["Ctrl+Z"]);
        bind(Action::AnnotateRedo, &["Ctrl+Shift+Z", "Ctrl+Y"]);
        bind(Action::AnnotateDelete, &["Delete", "BackSpace"]);

        // Scroll
        bind(Action::ScrollFinish, &["Return"]);
        bind(Action::ScrollCancel, &["Escape"]);

        Self { bindings }
    }

    /// Default path `${XDG_CONFIG_HOME:-$HOME/.config}/scene/keymap.toml`.
    pub fn default_path() -> Option<PathBuf> {
        if let Some(dir) = env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(dir).join("scene").join("keymap.toml"));
        }
        env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(|home| PathBuf::from(home).join(".config/scene/keymap.toml"))
    }

    /// Load defaults and apply overrides from `${XDG_CONFIG_HOME:-$HOME/.config}/scene/keymap.toml`
    /// if the file exists. Missing file silently returns defaults.
    pub fn load_default_path() -> Self {
        let mut map = Self::default_map();
        let Some(path) = Self::default_path() else {
            return map;
        };
        if !path.exists() {
            return map;
        }
        if let Err(err) = map.apply_toml_file(&path) {
            eprintln!("scene: failed to load keymap {}: {err}", path.display());
        }
        map
    }

    /// Load overrides from a TOML file on top of this keymap.
    pub fn apply_toml_file(&mut self, path: &Path) -> Result<(), KeymapError> {
        let content = fs::read_to_string(path)?;
        self.apply_toml_str(&content)
    }

    /// Apply TOML overrides on top of this keymap.
    ///
    /// Supports both quoted dotted keys (`"overlay.copy" = "Ctrl+C"`) and nested tables
    /// (`[overlay]\ncopy = ["Ctrl+C", "Return"]`). Setting an action to `""` or `[]` disables it.
    pub fn apply_toml_str(&mut self, toml_str: &str) -> Result<(), KeymapError> {
        let root: toml::Table = toml::from_str(toml_str)?;
        for (key, value) in root {
            if let toml::Value::Table(sub) = value {
                for (sub_key, sub_val) in sub {
                    let full_id = format!("{key}.{sub_key}");
                    self.apply_entry(&full_id, &sub_val)?;
                }
            } else {
                self.apply_entry(&key, &value)?;
            }
        }
        Ok(())
    }

    fn apply_entry(&mut self, action_id: &str, value: &toml::Value) -> Result<(), KeymapError> {
        let Some(action) = Action::from_id(action_id) else {
            return Err(KeymapError::UnknownAction(action_id.to_owned()));
        };

        let strokes = match value {
            toml::Value::String(s) => {
                if s.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![KeyStroke::parse(s)?]
                }
            }
            toml::Value::Array(items) => {
                let mut parsed = Vec::with_capacity(items.len());
                for item in items {
                    let Some(s) = item.as_str() else {
                        return Err(KeymapError::InvalidBindingValue(action_id.to_owned()));
                    };
                    if !s.trim().is_empty() {
                        parsed.push(KeyStroke::parse(s)?);
                    }
                }
                parsed
            }
            _ => return Err(KeymapError::InvalidBindingValue(action_id.to_owned())),
        };

        if strokes.is_empty() {
            self.bindings.remove(&action);
        } else {
            self.bindings.insert(action, strokes);
        }
        Ok(())
    }

    /// Resolve a keystroke within `scope`, respecting the IME guard when `text_editing` is true.
    ///
    /// When `text_editing == true`, unmodified single-character, digit, and arrow hotkeys are
    /// suppressed so text input and IME composition are never hijacked; only `Escape` and
    /// `Ctrl`/`Alt` control chords are allowed through.
    pub fn resolve(
        &self,
        scope: ActionScope,
        stroke: &KeyStroke,
        text_editing: bool,
    ) -> Option<Action> {
        let normalized = stroke.normalized();

        if text_editing && !normalized.ctrl && !normalized.alt && normalized.key != "Escape" {
            return None;
        }

        for &action in Action::all() {
            if action.scope() != scope {
                continue;
            }
            if let Some(list) = self.bindings.get(&action)
                && list.iter().any(|bound| bound == &normalized)
            {
                return Some(action);
            }
        }
        None
    }

    /// Primary shortcut label for rendering in menus and hints (e.g. `"Ctrl+C"` or `"P"`).
    pub fn display_shortcut(&self, action: Action) -> Option<String> {
        self.bindings
            .get(&action)
            .and_then(|list| list.first())
            .map(KeyStroke::to_label)
    }

    /// All configured keystrokes for an action.
    pub fn shortcuts_for(&self, action: Action) -> &[KeyStroke] {
        self.bindings.get(&action).map(Vec::as_slice).unwrap_or(&[])
    }

    /// Replace bindings for a specific action. Passing an empty vec disables it.
    pub fn set_bindings(&mut self, action: Action, strokes: Vec<KeyStroke>) {
        let normalized: Vec<KeyStroke> = strokes.into_iter().map(|s| s.normalized()).collect();
        if normalized.is_empty() {
            self.bindings.remove(&action);
        } else {
            self.bindings.insert(action, normalized);
        }
    }
}
