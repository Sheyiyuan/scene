use std::collections::{HashMap, HashSet};

use super::*;

#[test]
fn action_id_roundtrip_and_uniqueness() {
    let mut seen = HashSet::new();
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
fn default_keymap_has_no_conflicts_within_any_scope() {
    let km = Keymap::default_map();
    let mut seen: HashMap<(ActionScope, KeyStroke), Action> = HashMap::new();
    for &action in Action::all() {
        let scope = action.scope();
        for stroke in km.shortcuts_for(action) {
            let norm = stroke.normalized();
            if let Some(prev) = seen.insert((scope, norm.clone()), action) {
                panic!(
                    "keystroke conflict in scope {scope:?}: {norm} bound to both {} and {}",
                    prev.id(),
                    action.id()
                );
            }
        }
    }
}

#[test]
fn ocr_and_qr_actions_defaults_and_ime_guard() {
    let km = Keymap::default_map();

    assert_eq!(Action::OverlayOcr.id(), "overlay.ocr");
    assert_eq!(Action::OverlayOcr.scope(), ActionScope::Overlay);
    assert_eq!(Action::OverlayOcr.description(), "提取文字");
    assert_eq!(
        km.display_shortcut(Action::OverlayOcr).as_deref(),
        Some("O")
    );
    assert_eq!(
        km.resolve(ActionScope::Overlay, &KeyStroke::new("O"), false),
        Some(Action::OverlayOcr)
    );
    assert_eq!(
        km.resolve(ActionScope::Overlay, &KeyStroke::new("O"), true),
        None
    );

    assert_eq!(Action::OverlayQr.id(), "overlay.qr");
    assert_eq!(Action::OverlayQr.scope(), ActionScope::Overlay);
    assert_eq!(Action::OverlayQr.description(), "识别二维码");
    assert_eq!(km.display_shortcut(Action::OverlayQr).as_deref(), Some("Q"));
    assert_eq!(
        km.resolve(ActionScope::Overlay, &KeyStroke::new("Q"), false),
        Some(Action::OverlayQr)
    );
    assert_eq!(
        km.resolve(ActionScope::Overlay, &KeyStroke::new("Q"), true),
        None
    );

    assert_eq!(Action::PinOcr.id(), "pin.ocr");
    assert_eq!(Action::PinOcr.scope(), ActionScope::Pin);
    assert_eq!(Action::PinOcr.description(), "识别文字");
    assert_eq!(km.display_shortcut(Action::PinOcr).as_deref(), Some("O"));
    assert_eq!(
        km.resolve(ActionScope::Pin, &KeyStroke::new("O"), false),
        Some(Action::PinOcr)
    );
    assert_eq!(
        km.resolve(ActionScope::Pin, &KeyStroke::new("O"), true),
        None
    );

    assert_eq!(Action::PinQr.id(), "pin.qr");
    assert_eq!(Action::PinQr.scope(), ActionScope::Pin);
    assert_eq!(Action::PinQr.description(), "识别二维码");
    assert_eq!(km.display_shortcut(Action::PinQr).as_deref(), Some("Q"));
    assert_eq!(
        km.resolve(ActionScope::Pin, &KeyStroke::new("Q"), false),
        Some(Action::PinQr)
    );
    assert_eq!(
        km.resolve(ActionScope::Pin, &KeyStroke::new("Q"), true),
        None
    );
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
    for key in [
        "P", "C", "O", "Q", "Up", "Down", "Left", "Right", "Space", "Return",
    ] {
        assert_eq!(
            km.resolve(ActionScope::Overlay, &KeyStroke::new(key), true),
            None,
            "expected {key} to be blocked during text editing"
        );
    }
    for key in ["T", "H", "0", "O", "Q", "Space"] {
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
