//! Single-instance ownership (FR-SH-13).
//!
//! A second launch must never spawn a competing instance: the plugin sees
//! the lock of the running instance, notifies it, and exits the new
//! process. The callback below then raises the main window so the user
//! sees the app they expected. `show` also restores a hidden window,
//! which keeps this path correct after "close to tray" (T 0.4) starts
//! hiding the window instead of destroying it.

use tauri::{AppHandle, Manager, Runtime};

/// Label of the main window — must match `tauri.conf.json`.
pub const MAIN_WINDOW_LABEL: &str = "main";

/// Build the single-instance plugin with the secondary-launch callback.
///
/// Upstream requires this plugin to be registered **first** in the builder
/// so a second launch exits before other plugins initialize — that matters
/// once Phase-4 plugins (deep-link, notification) join the builder.
///
/// T 6.2 (FR-MD-02-A3): desktop-only. The plugin crate is empty on
/// android/ios (`#![cfg(not(any(target_os = "android", target_os = "ios")))]`
/// at its root) and sits under the desktop target table in Cargo.toml; the
/// mobile shell never registers a lock. The rest of this module — the
/// main-window label and the raise sequence — stays cross-platform: every
/// window lookup and the notification dispatcher's raise path read them
/// on mobile too.
#[cfg(desktop)]
pub fn plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri_plugin_single_instance::init(|app, _argv, _cwd| {
        // Best-effort by design: a failure while raising the window must
        // never panic the *running* instance. The callback runs in the
        // PRIMARY instance (the second process exits during plugin init,
        // before setup), so logging is already live here — the failure is
        // logged, not silently swallowed (T 0.2 left this for T 0.5).
        if let Err(error) = focus_main_window(app) {
            tracing::warn!(
                error = %error,
                "failed to raise the main window for a secondary launch"
            );
        }
    })
}

/// Raise the main window: show → unminimize → focus.
///
/// * `show` restores a window hidden to the tray (future T 0.4 state);
/// * `unminimize` restores a taskbar-minimized window;
/// * `set_focus` brings it to the foreground (FR-SH-13-A1).
///
/// T 6.2: `unminimize` is a desktop-only window API — a mobile window has
/// no minimized state to restore, so the raise is show → focus there.
///
/// Returns an error when the main window is missing or the platform
/// rejects a step; the caller decides how loudly to surface it.
pub fn focus_main_window<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let window = app
        .get_webview_window(MAIN_WINDOW_LABEL)
        .ok_or(tauri::Error::WindowNotFound)?;

    window.show()?;
    #[cfg(desktop)]
    window.unminimize()?;
    window.set_focus()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The label constant is the single source of truth for which window
    /// the secondary-launch callback raises; it must stay in sync with
    /// the window declared in tauri.conf.json.
    #[test]
    fn main_window_label_is_declared_in_tauri_conf() {
        let conf = include_str!("../../tauri.conf.json");
        let compact = format!("\"label\":\"{MAIN_WINDOW_LABEL}\"");
        let spaced = format!("\"label\": \"{MAIN_WINDOW_LABEL}\"");
        assert!(
            conf.contains(&compact) || conf.contains(&spaced),
            "main window label `{MAIN_WINDOW_LABEL}` not found in tauri.conf.json"
        );
    }

    /// A missing main window is an error, not a silent no-op — the
    /// secondary-launch callback must notice when the window it is asked
    /// to raise is gone.
    #[test]
    fn focus_main_window_errors_without_window() {
        let app = tauri::test::mock_app();
        assert!(matches!(
            focus_main_window(app.handle()),
            Err(tauri::Error::WindowNotFound)
        ));
    }

    /// With the main window present, the raise sequence succeeds on the
    /// mock runtime (window commands are recorded, never panic).
    #[test]
    fn focus_main_window_succeeds_with_window() {
        let app = tauri::test::mock_app();
        tauri::WebviewWindowBuilder::new(&app, MAIN_WINDOW_LABEL, Default::default())
            .build()
            .expect("mock main window should build");
        assert!(focus_main_window(app.handle()).is_ok());
    }
}
