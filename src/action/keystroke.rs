//! Keystroke parsing, canonicalization, and display formatting.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors produced while parsing keystrokes or `keymap.toml`.
#[derive(Debug, Error)]
pub enum KeymapError {
    #[error("empty keystroke specification")]
    EmptyKeyStroke,
    #[error("missing key name in keystroke '{0}'")]
    MissingKey(String),
    #[error("unknown action id '{0}' in keymap")]
    UnknownAction(String),
    #[error("invalid binding value for action '{0}' (expected string or array of strings)")]
    InvalidBindingValue(String),
    #[error("failed to parse keymap TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("failed to read keymap file: {0}")]
    Io(#[from] std::io::Error),
}

/// Normalized keyboard shortcut representation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyStroke {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
    pub key: String,
}

impl KeyStroke {
    /// Construct an unmodified keystroke with canonicalized key name.
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            ctrl: false,
            alt: false,
            shift: false,
            logo: false,
            key: canonicalize_key(&key.into()),
        }
    }

    /// Return a copy with the key name canonicalized.
    pub fn normalized(&self) -> Self {
        Self {
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
            logo: self.logo,
            key: canonicalize_key(&self.key),
        }
    }

    /// Parse a human-readable keystroke string such as `"Ctrl+Shift+S"`, `"Return"`, `"F1"`, or `"Space"`.
    pub fn parse(spec: &str) -> Result<Self, KeymapError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(KeymapError::EmptyKeyStroke);
        }

        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut logo = false;
        let mut key: Option<String> = None;

        // Handle trailing literal "+" (e.g. "Ctrl++" or "+") gracefully.
        let parts: Vec<&str> = if trimmed == "+" {
            vec!["+"]
        } else if let Some(prefix) = trimmed.strip_suffix("++") {
            let mut v: Vec<&str> = prefix.split('+').filter(|s| !s.is_empty()).collect();
            v.push("+");
            v
        } else {
            trimmed.split('+').collect()
        };

        for raw_part in parts {
            let token = raw_part.trim();
            if token.is_empty() {
                continue;
            }
            match token.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" | "mod1" => alt = true,
                "shift" => shift = true,
                "logo" | "super" | "meta" | "win" | "mod4" => logo = true,
                _ => {
                    key = Some(canonicalize_key(token));
                }
            }
        }

        let Some(key) = key else {
            return Err(KeymapError::MissingKey(spec.to_owned()));
        };

        Ok(Self {
            ctrl,
            alt,
            shift,
            logo,
            key,
        })
    }

    /// Format as a human-readable shortcut label (e.g. `"Ctrl+Shift+S"`, `"Esc"`, `"Enter"`).
    pub fn to_label(&self) -> String {
        let mut parts = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.logo {
            parts.push("Super");
        }
        let canonical = canonicalize_key(&self.key);
        let display_key = match canonical.as_str() {
            "Return" => "Enter",
            "Escape" => "Esc",
            "BackSpace" => "Backspace",
            "Delete" => "Del",
            other => other,
        };
        parts.push(display_key);
        parts.join("+")
    }

    /// Format as an XDG `GlobalShortcuts` Portal `preferred_trigger` hint
    /// (e.g. `"Ctrl+Shift+R"`, `"F1"`, `"Super+Print"`).
    pub fn to_portal_trigger(&self) -> String {
        let mut parts = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.logo {
            parts.push("Super");
        }
        let canonical = canonicalize_key(&self.key);
        parts.push(canonical.as_str());
        parts.join("+")
    }
}

impl fmt::Display for KeyStroke {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_label())
    }
}

fn canonicalize_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == " " {
        return "Space".to_owned();
    }
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "return" | "enter" | "kp_enter" => "Return".to_owned(),
        "escape" | "esc" => "Escape".to_owned(),
        "space" | "spacebar" => "Space".to_owned(),
        "tab" => "Tab".to_owned(),
        "backspace" => "BackSpace".to_owned(),
        "delete" | "del" => "Delete".to_owned(),
        "insert" | "ins" => "Insert".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" | "page_up" | "prior" => "PageUp".to_owned(),
        "pagedown" | "page_down" | "next" => "PageDown".to_owned(),
        "up" | "arrowup" => "Up".to_owned(),
        "down" | "arrowdown" => "Down".to_owned(),
        "left" | "arrowleft" => "Left".to_owned(),
        "right" | "arrowright" => "Right".to_owned(),
        "plus" => "+".to_owned(),
        "minus" => "-".to_owned(),
        _ => {
            if let Some(rest) = lower.strip_prefix('f')
                && !rest.is_empty()
                && rest.bytes().all(|b| b.is_ascii_digit())
            {
                return format!("F{rest}");
            }
            let mut chars = trimmed.chars();
            if let (Some(ch), None) = (chars.next(), chars.next())
                && ch.is_ascii_alphabetic()
            {
                return ch.to_ascii_uppercase().to_string();
            }
            trimmed.to_owned()
        }
    }
}
