//! Application-wide user configuration (`config.toml`).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Errors produced while reading or parsing `config.toml`.
#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("failed to parse config TOML: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("failed to read config file: {0}")]
    Io(#[from] std::io::Error),
}

/// Top-level Scene application configuration loaded from `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub font: FontConfig,
}

/// Font family overrides for UI chrome, monospace readouts, and text annotations.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FontConfig {
    /// UI font family override (defaults to embedded `"MiSans"`).
    pub ui: Option<String>,
    /// Monospace font family override for coordinates, hex codes, and shortcut badges.
    pub mono: Option<String>,
    /// Default font family for text annotations (defaults to system sans-serif).
    pub annotation: Option<String>,
}

impl FontConfig {
    /// Configured UI font family, normalizing empty or whitespace-only values to `None`.
    pub fn ui_family(&self) -> Option<&str> {
        normalize_opt_str(self.ui.as_deref())
    }

    /// Configured monospace font family, normalizing empty or whitespace-only values to `None`.
    pub fn mono_family(&self) -> Option<&str> {
        normalize_opt_str(self.mono.as_deref())
    }

    /// Configured default text-annotation font family, normalizing empty or whitespace-only values to `None`.
    pub fn annotation_family(&self) -> Option<&str> {
        normalize_opt_str(self.annotation.as_deref())
    }
}

#[inline]
fn normalize_opt_str(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

impl AppConfig {
    /// Default path `${XDG_CONFIG_HOME:-$HOME/.config}/scene/config.toml`.
    pub fn default_path() -> Option<PathBuf> {
        default_path_from_env(
            env::var_os("XDG_CONFIG_HOME").map(PathBuf::from),
            env::var_os("HOME").map(PathBuf::from),
        )
    }

    /// Parse configuration from a TOML string.
    pub fn from_toml_str(toml_str: &str) -> Result<Self, ConfigError> {
        Ok(toml::from_str(toml_str)?)
    }

    /// Load configuration from an explicit TOML file path.
    pub fn load_file(path: &Path) -> Result<Self, ConfigError> {
        let content = fs::read_to_string(path)?;
        Self::from_toml_str(&content)
    }

    /// Load configuration from `${XDG_CONFIG_HOME:-$HOME/.config}/scene/config.toml`.
    ///
    /// A missing file silently returns [`AppConfig::default()`]. Invalid TOML or read errors log
    /// a warning to stderr and fall back to [`AppConfig::default()`].
    pub fn load_default_path() -> Self {
        let Some(path) = Self::default_path() else {
            return Self::default();
        };
        Self::load_or_default(&path)
    }

    /// Load configuration from `path`, falling back to [`AppConfig::default()`] when missing or invalid.
    pub fn load_or_default(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        match Self::load_file(path) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("scene: failed to load config {}: {err}", path.display());
                Self::default()
            }
        }
    }
}

fn default_path_from_env(
    xdg_config_home: Option<PathBuf>,
    home: Option<PathBuf>,
) -> Option<PathBuf> {
    if let Some(dir) = xdg_config_home.filter(|p| !p.as_os_str().is_empty()) {
        return Some(dir.join("scene").join("config.toml"));
    }
    home.filter(|p| !p.as_os_str().is_empty())
        .map(|h| h.join(".config").join("scene").join("config.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_full_font_config_from_toml() {
        let cfg = AppConfig::from_toml_str(
            r#"
            [font]
            ui = "  Noto Sans CJK SC  "
            mono = "JetBrains Mono"
            annotation = "LXGW WenKai"
            "#,
        )
        .unwrap();

        assert_eq!(cfg.font.ui_family(), Some("Noto Sans CJK SC"));
        assert_eq!(cfg.font.mono_family(), Some("JetBrains Mono"));
        assert_eq!(cfg.font.annotation_family(), Some("LXGW WenKai"));
    }

    #[test]
    fn empty_and_whitespace_font_values_normalize_to_none() {
        let cfg = AppConfig::from_toml_str(
            r#"
            [font]
            ui = ""
            mono = "   \t  "
            annotation = "  MiSans  "
            "#,
        )
        .unwrap();

        assert_eq!(cfg.font.ui_family(), None);
        assert_eq!(cfg.font.mono_family(), None);
        assert_eq!(cfg.font.annotation_family(), Some("MiSans"));
    }

    #[test]
    fn missing_keys_and_empty_toml_use_defaults() {
        let empty = AppConfig::from_toml_str("").unwrap();
        assert_eq!(empty, AppConfig::default());
        assert_eq!(empty.font.ui_family(), None);
        assert_eq!(empty.font.mono_family(), None);
        assert_eq!(empty.font.annotation_family(), None);

        let partial = AppConfig::from_toml_str(
            r#"
            [font]
            mono = "Fira Code"
            "#,
        )
        .unwrap();
        assert_eq!(partial.font.ui_family(), None);
        assert_eq!(partial.font.mono_family(), Some("Fira Code"));
        assert_eq!(partial.font.annotation_family(), None);
    }

    #[test]
    fn default_path_prefers_xdg_config_home_then_home() {
        assert_eq!(
            default_path_from_env(
                Some(PathBuf::from("/tmp/xdg-cfg")),
                Some(PathBuf::from("/home/tester")),
            ),
            Some(PathBuf::from("/tmp/xdg-cfg/scene/config.toml"))
        );
        assert_eq!(
            default_path_from_env(Some(PathBuf::from("")), Some(PathBuf::from("/home/tester")),),
            Some(PathBuf::from("/home/tester/.config/scene/config.toml"))
        );
        assert_eq!(
            default_path_from_env(None, Some(PathBuf::from("/home/tester"))),
            Some(PathBuf::from("/home/tester/.config/scene/config.toml"))
        );
        assert_eq!(default_path_from_env(None, None), None);

        if let Some(path) = AppConfig::default_path() {
            assert!(path.ends_with(Path::new("scene").join("config.toml")));
        }
    }

    #[test]
    fn load_or_default_handles_missing_and_invalid_files() {
        let tmp_dir =
            std::env::temp_dir().join(format!("scene-config-test-{}", std::process::id()));
        let _ = fs::create_dir_all(&tmp_dir);

        let missing = tmp_dir.join("does-not-exist.toml");
        assert_eq!(AppConfig::load_or_default(&missing), AppConfig::default());

        let invalid = tmp_dir.join("invalid.toml");
        fs::write(&invalid, "[font\nui = 123").unwrap();
        assert_eq!(AppConfig::load_or_default(&invalid), AppConfig::default());

        let valid = tmp_dir.join("valid.toml");
        fs::write(&valid, "[font]\nannotation = \"Noto Serif\"\n").unwrap();
        let loaded = AppConfig::load_or_default(&valid);
        assert_eq!(loaded.font.annotation_family(), Some("Noto Serif"));

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
