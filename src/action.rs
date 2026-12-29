//! Unified semantic actions and configurable keymap with IME guard.

use std::collections::HashMap;
use std::env;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Interaction scope where an [`Action`] is dispatched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionScope {
    Global,
    Overlay,
    Pin,
    Annotate,
    Scroll,
}

/// Stable semantic actions across global shortcuts, overlay, pin windows, and scroll capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    // Global
    CaptureRegion,
    CaptureWindow,
    CaptureScreen,
    CaptureDelay3s,
    CaptureCursorToggle,
    RecordRegion,
    RecordScreen,
    RecordStop,
    RecordPauseToggle,
    RecordCancel,
    PinClipboard,
    PinReopenLast,
    PinsToggle,
    PinsHide,
    PinsShow,
    PinsUnghost,
    PinsClear,
    ReauthDisplays,
    Quit,

    // Overlay
    OverlayCopy,
    OverlayPin,
    OverlaySave,
    OverlaySaveAs,
    OverlayColorCopy,
    OverlayColorFormatToggle,
    OverlayCancel,
    OverlayNudgeUp,
    OverlayNudgeDown,
    OverlayNudgeLeft,
    OverlayNudgeRight,

    // Pin
    PinCopy,
    PinSave,
    PinSaveAs,
    PinGhostToggle,
    PinResetZoom,
    PinFlipH,
    PinCollapseToggle,
    PinAnnotateToggle,
    PinClose,

    // Annotate (shared across Overlay & Pin annotation mode)
    AnnotateToolSelect,
    AnnotateToolRect,
    AnnotateToolEllipse,
    AnnotateToolLine,
    AnnotateToolArrow,
    AnnotateToolPen,
    AnnotateToolHighlighter,
    AnnotateToolStep,
    AnnotateToolMosaic,
    AnnotateToolLoupe,
    AnnotateToolText,
    AnnotateUndo,
    AnnotateRedo,
    AnnotateDelete,

    // Scroll (reserved for M3)
    ScrollFinish,
    ScrollCancel,
}

const ALL_ACTIONS: &[Action] = &[
    Action::CaptureRegion,
    Action::CaptureWindow,
    Action::CaptureScreen,
    Action::CaptureDelay3s,
    Action::CaptureCursorToggle,
    Action::RecordRegion,
    Action::RecordScreen,
    Action::RecordStop,
    Action::RecordPauseToggle,
    Action::RecordCancel,
    Action::PinClipboard,
    Action::PinReopenLast,
    Action::PinsToggle,
    Action::PinsHide,
    Action::PinsShow,
    Action::PinsUnghost,
    Action::PinsClear,
    Action::ReauthDisplays,
    Action::Quit,
    Action::OverlayCopy,
    Action::OverlayPin,
    Action::OverlaySave,
    Action::OverlaySaveAs,
    Action::OverlayColorCopy,
    Action::OverlayColorFormatToggle,
    Action::OverlayCancel,
    Action::OverlayNudgeUp,
    Action::OverlayNudgeDown,
    Action::OverlayNudgeLeft,
    Action::OverlayNudgeRight,
    Action::PinCopy,
    Action::PinSave,
    Action::PinSaveAs,
    Action::PinGhostToggle,
    Action::PinResetZoom,
    Action::PinFlipH,
    Action::PinCollapseToggle,
    Action::PinAnnotateToggle,
    Action::PinClose,
    Action::AnnotateToolSelect,
    Action::AnnotateToolRect,
    Action::AnnotateToolEllipse,
    Action::AnnotateToolLine,
    Action::AnnotateToolArrow,
    Action::AnnotateToolPen,
    Action::AnnotateToolHighlighter,
    Action::AnnotateToolStep,
    Action::AnnotateToolMosaic,
    Action::AnnotateToolLoupe,
    Action::AnnotateToolText,
    Action::AnnotateUndo,
    Action::AnnotateRedo,
    Action::AnnotateDelete,
    Action::ScrollFinish,
    Action::ScrollCancel,
];

impl Action {
    /// Stable dot-separated identifier used in RPC, Portal registration, and `keymap.toml`.
    pub fn id(self) -> &'static str {
        match self {
            Self::CaptureRegion => "capture.region",
            Self::CaptureWindow => "capture.window",
            Self::CaptureScreen => "capture.screen",
            Self::CaptureDelay3s => "capture.delay_3s",
            Self::CaptureCursorToggle => "capture.cursor_toggle",
            Self::RecordRegion => "record.region",
            Self::RecordScreen => "record.screen",
            Self::RecordStop => "record.stop",
            Self::RecordPauseToggle => "record.pause_toggle",
            Self::RecordCancel => "record.cancel",
            Self::PinClipboard => "pin.clipboard",
            Self::PinReopenLast => "pin.reopen_last",
            Self::PinsToggle => "pins.toggle",
            Self::PinsHide => "pins.hide",
            Self::PinsShow => "pins.show",
            Self::PinsUnghost => "pins.unghost",
            Self::PinsClear => "pins.clear",
            Self::ReauthDisplays => "session.reauth_displays",
            Self::Quit => "app.quit",
            Self::OverlayCopy => "overlay.copy",
            Self::OverlayPin => "overlay.pin",
            Self::OverlaySave => "overlay.save",
            Self::OverlaySaveAs => "overlay.save_as",
            Self::OverlayColorCopy => "overlay.color_copy",
            Self::OverlayColorFormatToggle => "overlay.color_format_toggle",
            Self::OverlayCancel => "overlay.cancel",
            Self::OverlayNudgeUp => "overlay.nudge_up",
            Self::OverlayNudgeDown => "overlay.nudge_down",
            Self::OverlayNudgeLeft => "overlay.nudge_left",
            Self::OverlayNudgeRight => "overlay.nudge_right",
            Self::PinCopy => "pin.copy",
            Self::PinSave => "pin.save",
            Self::PinSaveAs => "pin.save_as",
            Self::PinGhostToggle => "pin.ghost_toggle",
            Self::PinResetZoom => "pin.reset_zoom",
            Self::PinFlipH => "pin.flip_h",
            Self::PinCollapseToggle => "pin.collapse_toggle",
            Self::PinAnnotateToggle => "pin.annotate_toggle",
            Self::PinClose => "pin.close",
            Self::AnnotateToolSelect => "annotate.tool_select",
            Self::AnnotateToolRect => "annotate.tool_rect",
            Self::AnnotateToolEllipse => "annotate.tool_ellipse",
            Self::AnnotateToolLine => "annotate.tool_line",
            Self::AnnotateToolArrow => "annotate.tool_arrow",
            Self::AnnotateToolPen => "annotate.tool_pen",
            Self::AnnotateToolHighlighter => "annotate.tool_highlighter",
            Self::AnnotateToolStep => "annotate.tool_step",
            Self::AnnotateToolMosaic => "annotate.tool_mosaic",
            Self::AnnotateToolLoupe => "annotate.tool_loupe",
            Self::AnnotateToolText => "annotate.tool_text",
            Self::AnnotateUndo => "annotate.undo",
            Self::AnnotateRedo => "annotate.redo",
            Self::AnnotateDelete => "annotate.delete",
            Self::ScrollFinish => "scroll.finish",
            Self::ScrollCancel => "scroll.cancel",
        }
    }

    /// Look up an action by its stable identifier.
    pub fn from_id(s: &str) -> Option<Self> {
        let key = s.trim();
        ALL_ACTIONS.iter().copied().find(|a| a.id() == key)
    }

    /// Scope to which this action belongs.
    pub fn scope(self) -> ActionScope {
        match self {
            Self::CaptureRegion
            | Self::CaptureWindow
            | Self::CaptureScreen
            | Self::CaptureDelay3s
            | Self::CaptureCursorToggle
            | Self::RecordRegion
            | Self::RecordScreen
            | Self::RecordStop
            | Self::RecordPauseToggle
            | Self::RecordCancel
            | Self::PinClipboard
            | Self::PinReopenLast
            | Self::PinsToggle
            | Self::PinsHide
            | Self::PinsShow
            | Self::PinsUnghost
            | Self::PinsClear
            | Self::ReauthDisplays
            | Self::Quit => ActionScope::Global,

            Self::OverlayCopy
            | Self::OverlayPin
            | Self::OverlaySave
            | Self::OverlaySaveAs
            | Self::OverlayColorCopy
            | Self::OverlayColorFormatToggle
            | Self::OverlayCancel
            | Self::OverlayNudgeUp
            | Self::OverlayNudgeDown
            | Self::OverlayNudgeLeft
            | Self::OverlayNudgeRight => ActionScope::Overlay,

            Self::PinCopy
            | Self::PinSave
            | Self::PinSaveAs
            | Self::PinGhostToggle
            | Self::PinResetZoom
            | Self::PinFlipH
            | Self::PinCollapseToggle
            | Self::PinAnnotateToggle
            | Self::PinClose => ActionScope::Pin,

            Self::AnnotateToolSelect
            | Self::AnnotateToolRect
            | Self::AnnotateToolEllipse
            | Self::AnnotateToolLine
            | Self::AnnotateToolArrow
            | Self::AnnotateToolPen
            | Self::AnnotateToolHighlighter
            | Self::AnnotateToolStep
            | Self::AnnotateToolMosaic
            | Self::AnnotateToolLoupe
            | Self::AnnotateToolText
            | Self::AnnotateUndo
            | Self::AnnotateRedo
            | Self::AnnotateDelete => ActionScope::Annotate,

            Self::ScrollFinish | Self::ScrollCancel => ActionScope::Scroll,
        }
    }

    /// Human-readable description for Portal shortcut dialogs and action listings.
    pub fn description(self) -> &'static str {
        match self {
            Self::CaptureRegion => "区域截图",
            Self::CaptureWindow => "窗口截图",
            Self::CaptureScreen => "全屏截图",
            Self::CaptureDelay3s => "延时 3 秒截图",
            Self::CaptureCursorToggle => "切换截图包含光标",
            Self::RecordRegion => "区域录屏",
            Self::RecordScreen => "全屏录屏",
            Self::RecordStop => "停止录屏",
            Self::RecordPauseToggle => "暂停/继续录屏",
            Self::RecordCancel => "取消录屏",
            Self::PinClipboard => "剪贴板贴图",
            Self::PinReopenLast => "恢复上一张截图/贴图",
            Self::PinsToggle => "隐藏/显示全部贴图",
            Self::PinsHide => "隐藏全部贴图",
            Self::PinsShow => "显示全部贴图",
            Self::PinsUnghost => "解除全部鼠标穿透",
            Self::PinsClear => "清空全部贴图",
            Self::ReauthDisplays => "重新选择截屏显示器",
            Self::Quit => "退出 Scene",
            Self::OverlayCopy => "复制选区到剪贴板",
            Self::OverlayPin => "将选区贴到桌面",
            Self::OverlaySave => "保存选区",
            Self::OverlaySaveAs => "选区另存为",
            Self::OverlayColorCopy => "复制取色值",
            Self::OverlayColorFormatToggle => "切换取色格式",
            Self::OverlayCancel => "取消截图",
            Self::OverlayNudgeUp => "微调选区向上",
            Self::OverlayNudgeDown => "微调选区向下",
            Self::OverlayNudgeLeft => "微调选区向左",
            Self::OverlayNudgeRight => "微调选区向右",
            Self::PinCopy => "复制贴图",
            Self::PinSave => "保存贴图",
            Self::PinSaveAs => "贴图另存为",
            Self::PinGhostToggle => "切换鼠标穿透",
            Self::PinResetZoom => "重置贴图缩放",
            Self::PinFlipH => "水平翻转贴图",
            Self::PinCollapseToggle => "折叠/展开贴图",
            Self::PinAnnotateToggle => "切换批注模式",
            Self::PinClose => "关闭当前贴图",
            Self::AnnotateToolSelect => "选择批注",
            Self::AnnotateToolRect => "矩形批注",
            Self::AnnotateToolEllipse => "椭圆批注",
            Self::AnnotateToolLine => "直线批注",
            Self::AnnotateToolArrow => "箭头批注",
            Self::AnnotateToolPen => "画笔批注",
            Self::AnnotateToolHighlighter => "荧光笔批注",
            Self::AnnotateToolStep => "序号批注",
            Self::AnnotateToolMosaic => "马赛克批注",
            Self::AnnotateToolLoupe => "放大镜批注",
            Self::AnnotateToolText => "文字批注",
            Self::AnnotateUndo => "撤销批注",
            Self::AnnotateRedo => "重做批注",
            Self::AnnotateDelete => "删除选中批注",
            Self::ScrollFinish => "完成滚动长截图",
            Self::ScrollCancel => "取消滚动长截图",
        }
    }

    /// Every defined action in canonical order.
    pub fn all() -> &'static [Action] {
        ALL_ACTIONS
    }

    /// All actions belonging to [`ActionScope::Global`].
    pub fn global_actions() -> Vec<Action> {
        ALL_ACTIONS
            .iter()
            .copied()
            .filter(|a| a.scope() == ActionScope::Global)
            .collect()
    }

    /// Preferred XDG GlobalShortcuts Portal trigger hint, if any.
    pub fn default_portal_trigger(self) -> Option<&'static str> {
        match self {
            Self::CaptureRegion => Some("F1"),
            Self::CaptureWindow => Some("Ctrl+F1"),
            Self::CaptureScreen => Some("Shift+F1"),
            Self::CaptureDelay3s => Some("Alt+F1"),
            Self::RecordRegion => Some("Ctrl+Shift+R"),
            Self::PinClipboard => Some("F3"),
            Self::PinReopenLast => Some("Ctrl+Alt+F3"),
            Self::PinsToggle => Some("Shift+F3"),
            Self::PinsUnghost => Some("Ctrl+Shift+F3"),
            _ => None,
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_id_roundtrip_and_uniqueness() {
        let mut seen = std::collections::HashSet::new();
        for &action in Action::all() {
            let id = action.id();
            assert!(seen.insert(id), "duplicate action id: {id}");
            assert_eq!(Action::from_id(id), Some(action));
            assert!(!action.description().is_empty());
        }
        assert_eq!(Action::from_id("nonexistent.action"), None);
        assert!(
            Action::global_actions()
                .iter()
                .all(|a| a.scope() == ActionScope::Global)
        );
        assert!(Action::global_actions().contains(&Action::CaptureRegion));
        assert!(Action::global_actions().contains(&Action::Quit));
    }

    #[test]
    fn keystroke_parse_and_format() {
        let cases = [
            ("ctrl+shift+s", "Ctrl+Shift+S"),
            ("Control+Alt+Delete", "Ctrl+Alt+Del"),
            ("Control+Alt+Del", "Ctrl+Alt+Del"),
            ("BackSpace", "Backspace"),
            ("backspace", "Backspace"),
            ("return", "Enter"),
            ("Enter", "Enter"),
            ("esc", "Esc"),
            ("Escape", "Esc"),
            ("f1", "F1"),
            ("f3", "F3"),
            ("0", "0"),
            ("t", "T"),
            ("p", "P"),
            ("h", "H"),
            ("c", "C"),
            ("up", "Up"),
            ("down", "Down"),
            ("left", "Left"),
            ("right", "Right"),
            ("space", "Space"),
            ("super+Shift+f3", "Shift+Super+F3"),
            ("logo+Shift+f3", "Shift+Super+F3"),
            ("meta+Shift+f3", "Shift+Super+F3"),
            ("win+Shift+f3", "Shift+Super+F3"),
        ];
        for (input, expected) in cases {
            let parsed = KeyStroke::parse(input).unwrap();
            assert_eq!(parsed.to_string(), expected);
            let reparsed = KeyStroke::parse(&parsed.to_string()).unwrap();
            assert_eq!(parsed, reparsed);
        }

        // Canonical key names stay aligned with Wayland keysym matching.
        assert_eq!(KeyStroke::parse("Enter").unwrap().key, "Return");
        assert_eq!(KeyStroke::parse("Esc").unwrap().key, "Escape");
        assert_eq!(KeyStroke::parse("Backspace").unwrap().key, "BackSpace");
        assert_eq!(KeyStroke::parse("Del").unwrap().key, "Delete");

        assert!(KeyStroke::parse("").is_err());
        assert!(KeyStroke::parse("Ctrl+Shift").is_err());
    }

    #[test]
    fn toml_partial_override_and_disable() {
        let mut km = Keymap::default_map();
        let original_save = km.display_shortcut(Action::OverlaySave);
        assert_eq!(original_save.as_deref(), Some("Ctrl+S"));
        assert_eq!(
            km.display_shortcut(Action::OverlayCopy).as_deref(),
            Some("Ctrl+C")
        );
        assert_eq!(
            km.display_shortcut(Action::OverlayPin).as_deref(),
            Some("P")
        );

        let overrides = r#"
            "overlay.pin" = ["Ctrl+P", "F2"]
            "overlay.color_copy" = ""
            [pin]
            flip_h = []
            ghost_toggle = "Ctrl+G"
        "#;
        km.apply_toml_str(overrides).unwrap();

        // Overridden entries updated.
        assert_eq!(
            km.display_shortcut(Action::OverlayPin).as_deref(),
            Some("Ctrl+P")
        );
        assert_eq!(
            km.resolve(
                ActionScope::Overlay,
                &KeyStroke::parse("F2").unwrap(),
                false
            ),
            Some(Action::OverlayPin)
        );
        assert_eq!(
            km.resolve(ActionScope::Overlay, &KeyStroke::new("P"), false),
            None
        );

        // Disabled via empty string or empty list.
        assert_eq!(km.display_shortcut(Action::OverlayColorCopy), None);
        assert_eq!(
            km.resolve(ActionScope::Overlay, &KeyStroke::new("C"), false),
            None
        );
        assert_eq!(km.display_shortcut(Action::PinFlipH), None);
        assert_eq!(
            km.resolve(ActionScope::Pin, &KeyStroke::new("H"), false),
            None
        );

        // Nested table override works.
        assert_eq!(
            km.display_shortcut(Action::PinGhostToggle).as_deref(),
            Some("Ctrl+G")
        );

        // Unspecified defaults remain intact.
        assert_eq!(
            km.display_shortcut(Action::OverlaySave).as_deref(),
            Some("Ctrl+S")
        );
        assert_eq!(
            km.display_shortcut(Action::PinResetZoom).as_deref(),
            Some("0")
        );
    }

    #[test]
    fn ime_guard_blocks_unmodified_hotkeys_during_text_editing() {
        let km = Keymap::default_map();

        // Normal mode resolves single-key and arrow bindings.
        assert_eq!(
            km.resolve(ActionScope::Overlay, &KeyStroke::new("P"), false),
            Some(Action::OverlayPin)
        );
        assert_eq!(
            km.resolve(ActionScope::Overlay, &KeyStroke::new("C"), false),
            Some(Action::OverlayColorCopy)
        );
        assert_eq!(
            km.resolve(ActionScope::Overlay, &KeyStroke::new("Up"), false),
            Some(Action::OverlayNudgeUp)
        );
        assert_eq!(
            km.resolve(ActionScope::Overlay, &KeyStroke::new("Space"), false),
            Some(Action::OverlayColorFormatToggle)
        );
        assert_eq!(
            km.resolve(ActionScope::Pin, &KeyStroke::new("0"), false),
            Some(Action::PinResetZoom)
        );

        // During text editing, unmodified single keys / digits / arrows / Space / Return are blocked.
        for key in ["P", "C", "Up", "Down", "Left", "Right", "Space", "Return"] {
            assert_eq!(
                km.resolve(ActionScope::Overlay, &KeyStroke::new(key), true),
                None,
                "expected {key} to be blocked during text editing"
            );
        }
        for key in ["T", "H", "0", "Space"] {
            assert_eq!(
                km.resolve(ActionScope::Pin, &KeyStroke::new(key), true),
                None,
                "expected pin hotkey {key} to be blocked during text editing"
            );
        }

        // Escape and Ctrl/Alt chords MUST pass through during text editing.
        assert_eq!(
            km.resolve(ActionScope::Overlay, &KeyStroke::new("Escape"), true),
            Some(Action::OverlayCancel)
        );
        assert_eq!(
            km.resolve(
                ActionScope::Overlay,
                &KeyStroke::parse("Ctrl+C").unwrap(),
                true
            ),
            Some(Action::OverlayCopy)
        );
        assert_eq!(
            km.resolve(
                ActionScope::Overlay,
                &KeyStroke::parse("Ctrl+Shift+S").unwrap(),
                true
            ),
            Some(Action::OverlaySaveAs)
        );
        assert_eq!(
            km.resolve(
                ActionScope::Global,
                &KeyStroke::parse("Alt+F1").unwrap(),
                true
            ),
            Some(Action::CaptureDelay3s)
        );
    }

    #[test]
    fn scope_isolation_prevents_cross_scope_hits() {
        let km = Keymap::default_map();
        assert_eq!(
            km.resolve(
                ActionScope::Overlay,
                &KeyStroke::parse("Ctrl+C").unwrap(),
                false
            ),
            Some(Action::OverlayCopy)
        );
        assert_eq!(
            km.resolve(
                ActionScope::Pin,
                &KeyStroke::parse("Ctrl+C").unwrap(),
                false
            ),
            Some(Action::PinCopy)
        );
        assert_eq!(
            km.resolve(ActionScope::Pin, &KeyStroke::new("P"), false),
            None
        );
    }

    #[test]
    fn m2_annotate_actions_and_ime_guard() {
        let km = Keymap::default_map();
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("V"), false),
            Some(Action::AnnotateToolSelect)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("1"), false),
            Some(Action::AnnotateToolRect)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("2"), false),
            Some(Action::AnnotateToolEllipse)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("3"), false),
            Some(Action::AnnotateToolLine)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("4"), false),
            Some(Action::AnnotateToolArrow)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("5"), false),
            Some(Action::AnnotateToolPen)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("6"), false),
            Some(Action::AnnotateToolHighlighter)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("7"), false),
            Some(Action::AnnotateToolStep)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("8"), false),
            Some(Action::AnnotateToolMosaic)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("9"), false),
            Some(Action::AnnotateToolLoupe)
        );
        assert_eq!(
            km.resolve(ActionScope::Annotate, &KeyStroke::new("T"), false),
            Some(Action::AnnotateToolText)
        );
        assert_eq!(
            km.resolve(ActionScope::Pin, &KeyStroke::new("T"), false),
            Some(Action::PinGhostToggle)
        );
        assert_eq!(
            km.resolve(ActionScope::Pin, &KeyStroke::new("E"), false),
            Some(Action::PinAnnotateToggle)
        );
        assert_eq!(
            km.resolve(
                ActionScope::Global,
                &KeyStroke::parse("Ctrl+Alt+F3").unwrap(),
                false
            ),
            Some(Action::PinReopenLast)
        );
        assert_eq!(
            km.resolve(
                ActionScope::Annotate,
                &KeyStroke::parse("Ctrl+Z").unwrap(),
                false
            ),
            Some(Action::AnnotateUndo)
        );
        assert_eq!(
            km.resolve(
                ActionScope::Annotate,
                &KeyStroke::parse("Ctrl+Shift+Z").unwrap(),
                false
            ),
            Some(Action::AnnotateRedo)
        );
        assert_eq!(
            km.resolve(
                ActionScope::Annotate,
                &KeyStroke::parse("Ctrl+Y").unwrap(),
                false
            ),
            Some(Action::AnnotateRedo)
        );

        // Display labels use clean human-friendly key names.
        assert_eq!(
            km.display_shortcut(Action::OverlayCancel).as_deref(),
            Some("Esc")
        );
        assert_eq!(
            km.display_shortcut(Action::ScrollFinish).as_deref(),
            Some("Enter")
        );
        assert_eq!(
            km.display_shortcut(Action::AnnotateDelete).as_deref(),
            Some("Del")
        );
        assert_eq!(
            km.display_shortcut(Action::AnnotateToolText).as_deref(),
            Some("T")
        );

        // During text editing, single-char annotation tool keys & E must be suppressed for Fcitx5.
        for key in [
            "1",
            "2",
            "3",
            "4",
            "5",
            "6",
            "7",
            "8",
            "9",
            "T",
            "V",
            "Delete",
            "BackSpace",
        ] {
            assert_eq!(
                km.resolve(ActionScope::Annotate, &KeyStroke::new(key), true),
                None,
                "expected {key} to be suppressed during text editing"
            );
        }
        assert_eq!(
            km.resolve(ActionScope::Pin, &KeyStroke::new("E"), true),
            None
        );
    }
}
