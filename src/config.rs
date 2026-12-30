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
    pub capture: CaptureConfig,
    pub record: RecordConfig,
    pub ui: UiConfig,
    pub ocr: OcrConfig,
}

/// Offline OCR and QR code recognition preferences (`[ocr]` in `config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OcrConfig {
    /// Optional override directory containing PP-OCR ONNX models.
    pub model_dir: Option<String>,
    /// Whether to automatically download verified PP-OCRv5 ONNX models when missing (default `false`).
    pub auto_download: bool,
    /// Whether to automatically scan selections and pins for QR codes (default `true`).
    pub auto_detect_qr: bool,
}

impl Default for OcrConfig {
    fn default() -> Self {
        Self {
            model_dir: None,
            auto_download: false,
            auto_detect_qr: true,
        }
    }
}

impl OcrConfig {
    /// Configured model directory override, normalizing empty or whitespace-only values to `None`.
    pub fn model_dir_str(&self) -> Option<&str> {
        normalize_opt_str(self.model_dir.as_deref())
    }
}

/// User interface appearance preferences (`[ui]` in `config.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// Theme preference: `"auto"` (default), `"dark"`, or `"light"`.
    pub theme: ThemePreference,
}

/// Preferred UI color theme (`"auto"` tracks the XDG Desktop Portal `color-scheme`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    #[default]
    Auto,
    Dark,
    Light,
}

/// Preferred static screenshot capture backend (`"auto"`, `"ext"`, `"wlr"`, `"kwin"`, or `"portal"`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaptureBackendPreference {
    /// Automatic priority routing: `ext_image_copy_capture_manager_v1` -> `zwlr_screencopy_manager_v1` -> `org.kde.KWin.ScreenShot2` -> `ScreenCast`.
    #[default]
    Auto,
    /// Prefer `ext_image_copy_capture_manager_v1`, falling back to `ScreenCast` if unavailable.
    Ext,
    /// Prefer `zwlr_screencopy_manager_v1`, falling back to `ScreenCast` if unavailable.
    Wlr,
    /// Prefer `org.kde.KWin.ScreenShot2`, falling back to `ScreenCast` if unavailable.
    Kwin,
    /// Always use the XDG Desktop Portal `ScreenCast` PipeWire session.
    Portal,
}

/// Static screenshot capture preferences.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureConfig {
    /// Whether static screenshots include the system mouse cursor (default `false`).
    pub show_cursor: bool,
    /// Static capture backend preference (`"auto"`, `"ext"`, `"wlr"`, `"kwin"`, or `"portal"`).
    pub backend: CaptureBackendPreference,
}

/// Screen recording preferences.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RecordConfig {
    /// Output format (`"mp4"`, `"gif"`, `"webp"`, `"webm"`).
    pub format: Option<String>,
    /// Target frame rate (default `60`, clamped to `5..=120`).
    pub fps: Option<u32>,
    /// Audio capture mode (`"none"`, `"system"`, `"mic"`, `"both"`).
    pub audio: Option<String>,
    /// Whether recordings include the system mouse cursor (default `true`).
    pub show_cursor: Option<bool>,
    /// Custom directory where recordings are saved.
    pub save_dir: Option<String>,
    /// Preferred H.264 encoder (`"auto"`, `"h264_nvenc"`, `"libx264"`).
    pub encoder: Option<String>,
}

impl RecordConfig {
    /// Default recording frame rate when unspecified.
    pub const DEFAULT_FPS: u32 = 60;
    /// Minimum allowed recording frame rate.
    pub const MIN_FPS: u32 = 5;
    /// Maximum allowed recording frame rate.
    pub const MAX_FPS: u32 = 120;

    /// Configured output format string, normalizing empty or whitespace-only values to `None`.
    pub fn format_str(&self) -> Option<&str> {
        normalize_opt_str(self.format.as_deref())
    }

    /// Configured FPS clamped to `5..=120`, or `None` when unspecified.
    pub fn clamped_fps(&self) -> Option<u32> {
        self.fps.map(|f| f.clamp(Self::MIN_FPS, Self::MAX_FPS))
    }

    /// Effective FPS clamped to `5..=120`, defaulting to `60`.
    pub fn fps_or_default(&self) -> u32 {
        self.clamped_fps().unwrap_or(Self::DEFAULT_FPS)
    }

    /// Configured audio mode string, normalizing empty or whitespace-only values to `None`.
    pub fn audio_str(&self) -> Option<&str> {
        normalize_opt_str(self.audio.as_deref())
    }

    /// Whether recordings should include the system cursor (defaults to `true`).
    pub fn show_cursor_or_default(&self) -> bool {
        self.show_cursor.unwrap_or(true)
    }

    /// Configured recording save directory, normalizing empty or whitespace-only values to `None`.
    pub fn save_dir_str(&self) -> Option<&str> {
        normalize_opt_str(self.save_dir.as_deref())
    }

    /// Configured encoder hint, normalizing empty or whitespace-only values to `None`.
    pub fn encoder_str(&self) -> Option<&str> {
        normalize_opt_str(self.encoder.as_deref())
    }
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

    #[test]
    fn parse_capture_and_record_config_from_toml() {
        let cfg = AppConfig::from_toml_str(
            r#"
            [capture]
            show_cursor = true

            [record]
            format = "  webm  "
            fps = 30
            audio = "both"
            show_cursor = false
            save_dir = "  ~/Videos/Captures  "
            encoder = "h264_nvenc"
            "#,
        )
        .unwrap();

        assert!(cfg.capture.show_cursor);
        assert_eq!(cfg.record.format_str(), Some("webm"));
        assert_eq!(cfg.record.clamped_fps(), Some(30));
        assert_eq!(cfg.record.fps_or_default(), 30);
        assert_eq!(cfg.record.audio_str(), Some("both"));
        assert!(!cfg.record.show_cursor_or_default());
        assert_eq!(cfg.record.save_dir_str(), Some("~/Videos/Captures"));
        assert_eq!(cfg.record.encoder_str(), Some("h264_nvenc"));
    }

    #[test]
    fn record_and_capture_defaults_and_fps_clamping() {
        let def = AppConfig::from_toml_str("").unwrap();
        assert!(!def.capture.show_cursor);
        assert_eq!(def.record.format_str(), None);
        assert_eq!(def.record.clamped_fps(), None);
        assert_eq!(def.record.fps_or_default(), 60);
        assert_eq!(def.record.audio_str(), None);
        assert!(def.record.show_cursor_or_default());
        assert_eq!(def.record.save_dir_str(), None);
        assert_eq!(def.record.encoder_str(), None);

        let low = AppConfig::from_toml_str("[record]\nfps = 1\nformat = \"  \"\n").unwrap();
        assert_eq!(low.record.clamped_fps(), Some(5));
        assert_eq!(low.record.fps_or_default(), 5);
        assert_eq!(low.record.format_str(), None);

        let high = AppConfig::from_toml_str("[record]\nfps = 500\n").unwrap();
        assert_eq!(high.record.clamped_fps(), Some(120));
        assert_eq!(high.record.fps_or_default(), 120);
    }

    #[test]
    fn parse_ui_theme_preference_and_defaults() {
        let missing = AppConfig::from_toml_str("").unwrap();
        assert_eq!(missing.ui.theme, ThemePreference::Auto);

        let empty_section = AppConfig::from_toml_str("[ui]\n").unwrap();
        assert_eq!(empty_section.ui.theme, ThemePreference::Auto);

        let explicit_auto = AppConfig::from_toml_str("[ui]\ntheme = \"auto\"\n").unwrap();
        assert_eq!(explicit_auto.ui.theme, ThemePreference::Auto);

        let dark = AppConfig::from_toml_str("[ui]\ntheme = \"dark\"\n").unwrap();
        assert_eq!(dark.ui.theme, ThemePreference::Dark);

        let light = AppConfig::from_toml_str("[ui]\ntheme = \"light\"\n").unwrap();
        assert_eq!(light.ui.theme, ThemePreference::Light);

        // Existing configs without [ui] remain backward compatible.
        let legacy = AppConfig::from_toml_str("[capture]\nshow_cursor = true\n").unwrap();
        assert!(legacy.capture.show_cursor);
        assert_eq!(legacy.ui.theme, ThemePreference::Auto);

        // Invalid theme string produces a TOML parse error.
        assert!(AppConfig::from_toml_str("[ui]\ntheme = \"sepia\"\n").is_err());
    }

    #[test]
    fn parse_ocr_config_and_defaults() {
        let def = AppConfig::from_toml_str("").unwrap();
        assert_eq!(def.ocr, OcrConfig::default());
        assert_eq!(def.ocr.model_dir_str(), None);
        assert!(!def.ocr.auto_download);
        assert!(def.ocr.auto_detect_qr);

        let partial = AppConfig::from_toml_str(
            r#"
            [ocr]
            model_dir = "  /opt/scene/ocr-models  "
            "#,
        )
        .unwrap();
        assert_eq!(partial.ocr.model_dir_str(), Some("/opt/scene/ocr-models"));
        assert!(!partial.ocr.auto_download);
        assert!(partial.ocr.auto_detect_qr);

        let custom = AppConfig::from_toml_str(
            r#"
            [ocr]
            model_dir = "   "
            auto_download = true
            auto_detect_qr = false
            "#,
        )
        .unwrap();
        assert_eq!(custom.ocr.model_dir_str(), None);
        assert!(custom.ocr.auto_download);
        assert!(!custom.ocr.auto_detect_qr);
    }

    #[test]
    fn parse_capture_backend_preference_and_defaults() {
        let def = AppConfig::from_toml_str("").unwrap();
        assert_eq!(def.capture.backend, CaptureBackendPreference::Auto);

        let ext = AppConfig::from_toml_str("[capture]\nbackend = \"ext\"\n").unwrap();
        assert_eq!(ext.capture.backend, CaptureBackendPreference::Ext);

        let wlr = AppConfig::from_toml_str("[capture]\nbackend = \"wlr\"\n").unwrap();
        assert_eq!(wlr.capture.backend, CaptureBackendPreference::Wlr);

        let kwin = AppConfig::from_toml_str("[capture]\nbackend = \"kwin\"\n").unwrap();
        assert_eq!(kwin.capture.backend, CaptureBackendPreference::Kwin);

        let portal = AppConfig::from_toml_str("[capture]\nbackend = \"portal\"\n").unwrap();
        assert_eq!(portal.capture.backend, CaptureBackendPreference::Portal);

        let auto = AppConfig::from_toml_str("[capture]\nbackend = \"auto\"\n").unwrap();
        assert_eq!(auto.capture.backend, CaptureBackendPreference::Auto);

        // Legacy configs without `backend` remain backward compatible.
        let legacy = AppConfig::from_toml_str("[capture]\nshow_cursor = true\n").unwrap();
        assert!(legacy.capture.show_cursor);
        assert_eq!(legacy.capture.backend, CaptureBackendPreference::Auto);

        assert!(AppConfig::from_toml_str("[capture]\nbackend = \"x11\"\n").is_err());
    }
}
