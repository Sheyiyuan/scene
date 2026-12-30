//! XDG Desktop Portal `org.freedesktop.portal.Settings` `color-scheme` resolution and live watcher.

use std::thread;
use std::time::Duration;

use ashpd::desktop::settings::{ColorScheme, Settings};
use futures_util::StreamExt;

use crate::config::ThemePreference;
use crate::theme::{self, ThemeMode};

/// Upper bound on synchronous startup portal probing so CLI/daemon startup never stalls if
/// `xdg-desktop-portal` is unavailable or slow to respond.
const PORTAL_PROBE_TIMEOUT: Duration = Duration::from_millis(150);

/// Map an XDG Desktop Portal [`ColorScheme`] to Scene's [`ThemeMode`].
///
/// `PreferLight` selects [`ThemeMode::Light`]; `PreferDark` and `NoPreference` fall back to
/// [`ThemeMode::Dark`].
#[inline]
pub const fn map_color_scheme(scheme: ColorScheme) -> ThemeMode {
    match scheme {
        ColorScheme::PreferLight => ThemeMode::Light,
        ColorScheme::PreferDark | ColorScheme::NoPreference => ThemeMode::Dark,
    }
}

/// Resolve the initial [`ThemeMode`] from a user [`ThemePreference`].
///
/// - [`ThemePreference::Dark`] -> [`ThemeMode::Dark`] (no D-Bus I/O)
/// - [`ThemePreference::Light`] -> [`ThemeMode::Light`] (no D-Bus I/O)
/// - [`ThemePreference::Auto`] -> probes `org.freedesktop.appearance / color-scheme` with a
///   bounded 150ms timeout, falling back to [`ThemeMode::Dark`] if the portal is unavailable.
pub fn resolve_initial_theme(pref: ThemePreference) -> ThemeMode {
    match pref {
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::Auto => probe_portal_color_scheme_bounded(PORTAL_PROBE_TIMEOUT),
    }
}

/// Resolve the initial [`ThemeMode`] for `pref`, install it globally via
/// [`theme::set_theme_mode`], and return the resolved mode.
pub fn init_theme_from_config(pref: ThemePreference) -> ThemeMode {
    let mode = resolve_initial_theme(pref);
    theme::set_theme_mode(mode);
    mode
}

/// Spawn a detached background thread watching XDG Desktop Portal `color-scheme` changes and
/// forwarding resolved [`ThemeMode`] updates over `tx`.
///
/// On startup, the watcher reads the current portal `color-scheme` once (in case an earlier
/// bounded startup probe timed out) and then streams all subsequent live changes until the
/// receiver channel closes or the portal disconnects.
pub fn spawn_portal_theme_watcher(tx: calloop::channel::Sender<ThemeMode>) {
    let _ = thread::Builder::new()
        .name("scene-portal-theme".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                eprintln!("scene: failed to start runtime for Settings portal theme watcher");
                return;
            };
            rt.block_on(async move {
                if let Err(err) = run_portal_theme_watcher(tx).await {
                    eprintln!(
                        "scene: Settings portal color-scheme watcher unavailable ({err}); keeping current theme"
                    );
                }
            });
        });
}

fn probe_portal_color_scheme_bounded(timeout: Duration) -> ThemeMode {
    let Ok(rt) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return ThemeMode::Dark;
    };
    rt.block_on(async move {
        let probe = async {
            let settings = Settings::new().await?;
            settings.color_scheme().await
        };
        match tokio::time::timeout(timeout, probe).await {
            Ok(Ok(scheme)) => map_color_scheme(scheme),
            Ok(Err(_)) | Err(_) => ThemeMode::Dark,
        }
    })
}

async fn run_portal_theme_watcher(tx: calloop::channel::Sender<ThemeMode>) -> ashpd::Result<()> {
    let settings = Settings::new().await?;

    let mut last_sent = None;
    if let Ok(initial) = settings.color_scheme().await {
        let mode = map_color_scheme(initial);
        if tx.send(mode).is_err() {
            return Ok(());
        }
        last_sent = Some(mode);
    }

    let mut stream = settings.receive_color_scheme_changed().await?;
    while let Some(scheme) = stream.next().await {
        let mode = map_color_scheme(scheme);
        if last_sent == Some(mode) {
            continue;
        }
        if tx.send(mode).is_err() {
            break;
        }
        last_sent = Some(mode);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_preferences_resolve_without_portal_io() {
        assert_eq!(
            resolve_initial_theme(ThemePreference::Dark),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_initial_theme(ThemePreference::Light),
            ThemeMode::Light
        );
    }

    #[test]
    fn portal_color_scheme_maps_prefer_light_to_light_and_others_to_dark() {
        assert_eq!(map_color_scheme(ColorScheme::PreferLight), ThemeMode::Light);
        assert_eq!(map_color_scheme(ColorScheme::PreferDark), ThemeMode::Dark);
        assert_eq!(map_color_scheme(ColorScheme::NoPreference), ThemeMode::Dark);
    }
}
