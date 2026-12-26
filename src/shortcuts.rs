//! XDG `GlobalShortcuts` Portal registration and activation listener.

use std::thread;

use ashpd::desktop::CreateSessionOptions;
use ashpd::desktop::global_shortcuts::{BindShortcutsOptions, GlobalShortcuts, NewShortcut};
use futures_util::StreamExt;

use crate::action::Action;

/// Build the list of `GlobalShortcuts` descriptors for all global [`Action`]s.
pub fn build_portal_shortcuts() -> Vec<NewShortcut> {
    Action::global_actions()
        .into_iter()
        .map(|action| {
            let shortcut = NewShortcut::new(action.id(), action.description());
            if let Some(trigger) = action.default_portal_trigger() {
                shortcut.preferred_trigger(trigger)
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
pub fn spawn_global_shortcuts(tx: calloop::channel::Sender<Action>) {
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
                if let Err(err) = run_global_shortcuts(tx).await {
                    eprintln!("scene: GlobalShortcuts portal unavailable ({err}); continuing without portal shortcuts");
                }
            });
        });
}

async fn run_global_shortcuts(tx: calloop::channel::Sender<Action>) -> ashpd::Result<()> {
    let portal = GlobalShortcuts::new().await?;
    let session = portal
        .create_session(CreateSessionOptions::default())
        .await?;

    let shortcuts = build_portal_shortcuts();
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
    fn portal_shortcuts_cover_all_global_actions() {
        let shortcuts = build_portal_shortcuts();
        assert_eq!(shortcuts.len(), Action::global_actions().len());
        assert!(!shortcuts.is_empty());
    }
}
