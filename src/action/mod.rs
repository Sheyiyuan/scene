//! Unified semantic actions and configurable keymap with IME guard.

mod keymap;
mod keystroke;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use keymap::Keymap;
pub use keystroke::{KeyStroke, KeymapError};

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
    OverlayOcr,
    OverlayQr,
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
    PinOcr,
    PinQr,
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

    // Scroll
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
    Action::OverlayOcr,
    Action::OverlayQr,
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
    Action::PinOcr,
    Action::PinQr,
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
            Self::OverlayOcr => "overlay.ocr",
            Self::OverlayQr => "overlay.qr",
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
            Self::PinOcr => "pin.ocr",
            Self::PinQr => "pin.qr",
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
            | Self::OverlayOcr
            | Self::OverlayQr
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
            | Self::PinOcr
            | Self::PinQr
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
            Self::OverlayOcr => "提取文字",
            Self::OverlayQr => "识别二维码",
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
            Self::PinOcr => "识别文字",
            Self::PinQr => "识别二维码",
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
