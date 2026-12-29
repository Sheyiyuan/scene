//! XDG `GlobalShortcuts` Portal registration and activation listener.

use std::thread;

use ashpd::desktop::CreateSessionOptions;
use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;

use crate::action::{Action, Keymap};

/// Resolve the XDG `GlobalShortcuts` Portal `preferred_trigger` hint for a global [`Action`]
/// from the active [`Keymap`] (reflecting any overrides or empty-string disables in `keymap.toml`).
pub fn resolve_portal_trigger(keymap: &Keymap, action: Action) -> Option<String> {
    keymap
        .shortcuts_for(action)
        .first()
        .map(|stroke| stroke.to_portal_trigger())
}

/// Build the list of `GlobalShortcuts` descriptors for all global [`Action`]s using the
/// configured [`Keymap`].
pub fn build_portal_shortcuts(keymap: &Keymap) -> Vec<NewShortcut> {
    Action::global_actions()
        .into_iter()
        .map(|action| {
            let shortcut = NewShortcut::new(action.id(), action.description());
            if let Some(trigger) = resolve_portal_trigger(keymap, action) {
                shortcut.preferred_trigger(trigger.as_str())
            } else {
                shortcut
            }
        })
        .collect()
}

/// Spawn a detached background thread running a single-threaded Tokio runtime that registers
/// global actions with the XDG `GlobalShortcuts` portal and forwards activations to `tx`.
///
/// If the desktop environment does not support the `GlobalShortcuts` portal or registration fails,
/// logs a single informational message and exits the thread gracefully without affecting startup.
pub fn spawn_global_shortcuts(keymap: Keymap, tx: calloop::channel::Sender<Action>) {
    let _ = thread::Builder::new()
        .name("scene-global-shortcuts".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                eprintln!("scene: failed to start runtime for GlobalShortcuts portal");
                return;
            };
            rt.block_on(async move {
                if let Err(err) = run_global_shortcuts(keymap, tx).await {
                    eprintln!("scene: GlobalShortcuts portal unavailable ({err}); continuing without portal shortcuts");
                }
            });
        });
}

async fn run_global_shortcuts(
    keymap: Keymap,
    tx: calloop::channel::Sender<Action>,
) -> ashpd::Result<()> {
    let portal = GlobalShortcuts::new().await?;
    let session = portal
        .create_session(CreateSessionOptions::default())
        .await?;

    let shortcuts = build_portal_shortcuts(&keymap);
    let bind_req = portal
        .bind_shortcuts(&session, &shortcuts, None, BindShortcutsOptions::default())
        .await?;
    let _bound = bind_req.response()?;

    let mut activated = portal.receive_activated().await?;
    while let Some(event) = activated.next().await {
        if let Some(action) = Action::from_id(event.shortcut_id())
            && tx.send(action).is_err()
        {
            break;
        }
    }

    let _ = session.close().await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_shortcuts_cover_all_global_actions_and_match_defaults() {
        let keymap = Keymap::default_map();
        let shortcuts = build_portal_shortcuts(&keymap);
        assert_eq!(shortcuts.len(), Action::global_actions().len());
        assert!(!shortcuts.is_empty());

        for action in Action::global_actions() {
            assert_eq!(
                resolve_portal_trigger(&keymap, action).as_deref(),
                action.default_portal_trigger(),
                "default portal trigger mismatch for {}",
                action.id()
            );
        }
    }

    #[test]
    fn portal_triggers_respect_keymap_toml_overrides_and_disables() {
        let mut keymap = Keymap::default_map();
        keymap
            .apply_toml_str(
                r#"
"capture.region" = "Super+Shift+A"
"record.region" = ""
"capture.cursor_toggle" = "Ctrl+Alt+C"
"#,
            )
            .unwrap();

        assert_eq!(
            resolve_portal_trigger(&keymap, Action::CaptureRegion).as_deref(),
            Some("Shift+Super+A")
        );
        assert_eq!(resolve_portal_trigger(&keymap, Action::RecordRegion), None);
        assert_eq!(
            resolve_portal_trigger(&keymap, Action::CaptureCursorToggle).as_deref(),
            Some("Ctrl+Alt+C")
        );
        // Unchanged defaults stay intact.
        assert_eq!(
            resolve_portal_trigger(&keymap, Action::PinClipboard).as_deref(),
            Some("F3")
        );
    }
}
