//! Window-theme synchronization (T U.8 / trial feedback #1): the native
//! title bar must agree with the app content's theme.
//!
//! # The mismatch
//!
//! `tauri.conf.json`'s main window sets no `theme`, so the *title bar*
//! follows the OS theme while the *content* follows `src/theme.ts`'s
//! ResolvedTheme (the class strategy). With an explicit light/dark
//! preference those two disagree — a light title bar over dark content,
//! or the reverse, whenever the OS sits on the other side.
//!
//! # The rule
//!
//! The window's forced theme mirrors the persisted preference's forcing
//! ([`forced_theme_for_preference`]):
//!
//! * `light` / `dark` — the window chrome is forced to match, so the
//!   title bar and the content agree regardless of the OS;
//! * `system` — the chrome is explicitly un-forced ([`set_theme`] with
//!   `None`), so both sides track the OS together.
//!
//! # The wiring (three application points, one source of truth)
//!
//! The `ui.theme` settings row stays the only source of truth — the same
//! row `src/theme.ts` reads at boot and writes on switch. The window
//! side is derived at the three moments the content applies theme:
//!
//! 1. **startup** — `theme.ts`'s `applyPersistedTheme` (pre-render)
//!    dispatches [`sync_window_theme`], so the main window's chrome is
//!    aligned before the shell paints;
//! 2. **switch** — `setTheme` dispatches the same command after the
//!    class toggle; the persistence write itself stays on the generic
//!    `set_setting` path, so the seam composes with the existing
//!    pipeline instead of replacing it;
//! 3. **login window creation** — `account::login` builds the child
//!    window with `.theme([`login_window_theme`])`, reading the same row
//!    via the one-shot sync-read pattern `app::tray::language_at_startup`
//!    established for `ui.language`.
//!
//! `tauri.conf.json` deliberately gains no `theme` field: a static
//! config value cannot follow the persisted preference, so it would
//! either re-introduce the mismatch (a fixed theme) or add a second
//! source of truth next to the settings row.
//!
//! # Testability
//!
//! [`WindowThemeSink`] is the seam (the `CookieSource` pattern of
//! `account::login`): production wraps each managed webview window's
//! `set_theme`; the table-driven suite drives the mapping and the
//! dispatch with recording sinks and the mock runtime — no WebView
//! involved.

use tauri::{Manager, Runtime, Theme, WebviewWindow};

use crate::storage::settings::SettingsStore;

/// Settings-table key holding the persisted UI theme — the same row
/// `src/theme.ts` reads at boot and writes on switch (mirrors the tray
/// module's `UI_LANGUAGE_KEY` stance for `ui.language`).
const THEME_SETTING_KEY: &str = "ui.theme";

/// Maps one persisted `ui.theme` preference onto the native window theme
/// to force: `Some(Light/Dark)` for an explicit preference, `None`
/// (follow the OS) for `system` — the rule that keeps the title bar and
/// the content on the same side.
///
/// Mirrors `theme.ts`'s `SUPPORTED_THEMES` domain; anything else is a
/// readable error (the corrupted-value stance of the typed settings
/// commands: fail loudly, never coerce).
pub fn forced_theme_for_preference(preference: &str) -> Result<Option<Theme>, String> {
    match preference {
        "light" => Ok(Some(Theme::Light)),
        "dark" => Ok(Some(Theme::Dark)),
        "system" => Ok(None),
        other => Err(format!(
            "unknown ui.theme value {other:?}; the window theme keeps its current state"
        )),
    }
}

/// The per-window effect of one theme sync — the seam the table-driven
/// suite drives (production: a managed webview window's `set_theme`;
/// tests: a recorder). The `CookieSource` seam-ization pattern of
/// `account::login`, applied to the window side.
pub trait WindowThemeSink: Send + Sync {
    /// Applies one forced-theme decision to this window.
    fn set_theme(&self, forced: Option<Theme>) -> Result<(), String>;
}

/// The production sink: one managed webview window.
struct WebviewThemeSink<R: Runtime> {
    window: WebviewWindow<R>,
}

impl<R: Runtime> WindowThemeSink for WebviewThemeSink<R> {
    fn set_theme(&self, forced: Option<Theme>) -> Result<(), String> {
        self.window
            .set_theme(forced)
            .map_err(|error| error.to_string())
    }
}

/// Applies one forced-theme decision to every sink, warn-logging each
/// failure and never failing the sync — a window-API hiccup must not
/// roll the UI back (theme.ts's own persistence-failure stance; a
/// degraded window still shows the correct *content* theme, the half
/// users stare at).
fn apply_theme_to_sinks(sinks: &[Box<dyn WindowThemeSink>], forced: Option<Theme>) {
    for sink in sinks {
        if let Err(error) = sink.set_theme(forced) {
            tracing::warn!(error = %error, "one window's theme sync failed; the others continue");
        }
    }
}

/// The production sinks: every managed webview window (main + login when
/// open) — the sync reaches all of them so no window's chrome drifts.
fn production_sinks<R: Runtime>(app: &tauri::AppHandle<R>) -> Vec<Box<dyn WindowThemeSink>> {
    app.webview_windows()
        .into_values()
        .map(|window| Box::new(WebviewThemeSink { window }) as Box<dyn WindowThemeSink>)
        .collect()
}

/// Applies the persisted `ui.theme` preference's forcing to every
/// managed webview window (main + login when open): explicit light/dark
/// forces the native chrome to match the content; `system` un-forces it
/// so both track the OS.
///
/// The frontend dispatches this at the three points its content applies
/// theme (boot / switch / system realignment — `theme.ts`); persistence
/// itself stays on the generic `set_setting` path. `preference` is the
/// preference string (`light` / `dark` / `system`), so an unknown value
/// is a readable IPC type error, never a silent default.
#[tauri::command]
pub async fn sync_window_theme<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    preference: String,
) -> Result<(), String> {
    let forced = forced_theme_for_preference(&preference)?;
    apply_theme_to_sinks(&production_sinks(&app), forced);
    Ok(())
}

/// The login window's builder theme: the persisted preference's forcing
/// read from the managed settings row — the same row `theme.ts` owns,
/// read the way `app::tray::language_at_startup` reads `ui.language`
/// (one synchronous row-read on a worker thread; the tray does the same
/// read on the setup thread).
///
/// Degrades to follow-the-OS (the builder default) when the store is
/// missing (the mock runtime of the test suite) or the row is unreadable
/// or corrupted — the login window's chrome must never block the login
/// flow itself.
pub fn login_window_theme<R: Runtime>(app: &tauri::AppHandle<R>) -> Option<Theme> {
    let preference = persisted_preference(app).unwrap_or_else(|| "system".to_owned());
    match forced_theme_for_preference(&preference) {
        Ok(forced) => forced,
        Err(error) => {
            tracing::warn!(
                error = %error,
                "the login window's theme degrades to follow-the-OS"
            );
            None
        }
    }
}

/// Reads the persisted `ui.theme` row; `None` when the store or the row
/// is unavailable (warn-logged — the degradation is visible in the
/// trace without being a user-facing failure).
fn persisted_preference<R: Runtime>(app: &tauri::AppHandle<R>) -> Option<String> {
    let store = app.try_state::<SettingsStore>()?;
    match store.get_string(THEME_SETTING_KEY) {
        Ok(stored) => stored,
        Err(error) => {
            tracing::warn!(
                error = %error,
                "could not read ui.theme; the login window follows the OS theme"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A recording sink: the forced-theme decisions it received, with an
    /// optional injected failure (the failure arm of the never-fail
    /// contract). The decision log is an `Arc` handle so the test can
    /// still observe it after the sink itself is boxed into the sink
    /// list.
    struct RecordingSink {
        calls: Arc<Mutex<Vec<Option<Theme>>>>,
        fail: bool,
    }

    impl RecordingSink {
        fn recording() -> (Self, Arc<Mutex<Vec<Option<Theme>>>>) {
            let calls = Arc::new(Mutex::new(Vec::new()));
            (
                Self {
                    calls: Arc::clone(&calls),
                    fail: false,
                },
                calls,
            )
        }

        fn failing() -> Self {
            Self {
                calls: Arc::new(Mutex::new(Vec::new())),
                fail: true,
            }
        }
    }

    impl WindowThemeSink for RecordingSink {
        fn set_theme(&self, forced: Option<Theme>) -> Result<(), String> {
            if self.fail {
                return Err("injected window failure".to_owned());
            }
            self.calls
                .lock()
                .expect("the recorder is uncontended")
                .push(forced);
            Ok(())
        }
    }

    /// U8-A2's mapping half: preference → forced window theme, the
    /// Light/Dark ↔ ResolvedTheme table. `system` must map to `None`
    /// (un-forced, both sides track the OS) — that is the row that keeps
    /// the chrome correct when the user has no explicit preference.
    #[test]
    fn preference_maps_onto_the_forced_window_theme() {
        let table: &[(&str, Option<Theme>)] = &[
            ("light", Some(Theme::Light)),
            ("dark", Some(Theme::Dark)),
            ("system", None),
        ];
        for (preference, expected) in table {
            assert_eq!(
                forced_theme_for_preference(preference).expect("a supported preference maps"),
                *expected,
                "the {preference} preference must force {expected:?}"
            );
        }
    }

    /// A corrupted row value is a readable error, never a coercion —
    /// the same stance as the typed settings commands.
    #[test]
    fn an_unknown_preference_is_a_readable_error() {
        let error = forced_theme_for_preference("neon").expect_err("unknown values are rejected");
        assert!(
            error.contains("neon"),
            "the error names the offending value: {error}"
        );
    }

    /// U8-A2's dispatch half: the mapped decision reaches every sink —
    /// the switch path's window contract, driven on the recording seam so
    /// no WebView is needed.
    #[test]
    fn the_dispatch_reaches_every_sink_with_the_mapped_theme() {
        let (first, first_calls) = RecordingSink::recording();
        let (second, second_calls) = RecordingSink::recording();
        apply_theme_to_sinks(&[Box::new(first), Box::new(second)], Some(Theme::Dark));
        assert_eq!(
            *first_calls.lock().expect("the recorder is uncontended"),
            vec![Some(Theme::Dark)],
            "the first sink received the mapped dark decision"
        );
        assert_eq!(
            *second_calls.lock().expect("the recorder is uncontended"),
            vec![Some(Theme::Dark)],
            "the second sink received the same decision"
        );
    }

    /// A failing sink never stops the others: one window's API hiccup
    /// must not leave the rest of the chrome stale (the warn-and-continue
    /// contract of [`apply_theme_to_sinks`]).
    #[test]
    fn a_failing_sink_never_stops_the_dispatch_for_the_others() {
        let failing = RecordingSink::failing();
        let (healthy, healthy_calls) = RecordingSink::recording();
        apply_theme_to_sinks(&[Box::new(failing), Box::new(healthy)], Some(Theme::Light));
        assert_eq!(
            *healthy_calls.lock().expect("the recorder is uncontended"),
            vec![Some(Theme::Light)],
            "the healthy sink still received the decision after the failure"
        );
    }

    /// U8-A2's command half: `sync_window_theme`'s IPC shape, direct call
    /// on the mock runtime (the settings suites' pattern) — a supported
    /// preference succeeds (the mock app manages no windows, so the
    /// dispatch is the zero-sink no-op; the mapping itself is pinned
    /// above), and an unknown value is the readable type error.
    #[test]
    fn the_ipc_command_succeeds_for_supported_preferences() {
        let app = tauri::test::mock_app();
        for preference in ["light", "dark", "system"] {
            tauri::async_runtime::block_on(sync_window_theme(
                app.handle().clone(),
                preference.to_owned(),
            ))
            .unwrap_or_else(|error| panic!("the {preference} preference must sync: {error}"));
        }
    }

    #[test]
    fn the_ipc_command_rejects_an_unknown_preference() {
        let app = tauri::test::mock_app();
        let error = tauri::async_runtime::block_on(sync_window_theme(
            app.handle().clone(),
            "neon".to_owned(),
        ))
        .expect_err("unknown values are rejected by the command too");
        assert!(
            error.contains("neon"),
            "the error names the offending value: {error}"
        );
    }

    /// The login window's theme resolution (U8-A2's third application
    /// point, half-driven): the persisted preference's forcing — the
    /// row the tray pattern reads — lands as the builder's `theme`
    /// value. The mock app carries no settings store, so the degraded
    /// lane (follow-the-OS) is the one observable without a WebView;
    /// the stored-row lanes are covered by the preference mapping
    /// above plus the boot/switch dispatch suites.
    #[test]
    fn the_login_window_theme_degrades_to_follow_the_os_without_a_store() {
        let app = tauri::test::mock_app();
        assert_eq!(
            login_window_theme(app.handle()),
            None,
            "no settings row → the builder default (follow the OS)"
        );
    }

    /// The stored-row lane of [`login_window_theme`]: a managed
    /// in-memory store with `ui.theme` set forces the login window's
    /// chrome the same way the main window's sync does.
    #[test]
    fn the_login_window_theme_reads_the_persisted_preference() {
        let app = tauri::test::mock_app();
        app.manage(SettingsStore::open_in_memory().expect("the in-memory settings store opens"));
        let store = app.state::<SettingsStore>();
        store
            .set_string(THEME_SETTING_KEY, "dark")
            .expect("the theme row writes");
        assert_eq!(
            login_window_theme(app.handle()),
            Some(Theme::Dark),
            "the persisted dark preference forces the login window's chrome"
        );
    }
}
