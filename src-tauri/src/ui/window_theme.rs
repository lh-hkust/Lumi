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
//! # Two read paths, two contracts (M6-001 / DR-4)
//!
//! The IPC command and the login builder read different shapes of the
//! same row, so they keep deliberately different contracts:
//!
//! * `sync_window_theme` receives the **resolved mode** from `theme.ts`
//!   (`light` / `dark` / `system`, themes.md §4.3) and stays strict —
//!   [`forced_theme_for_preference`] rejects anything else as a readable
//!   IPC type error;
//! * `login_window_theme` reads the **raw persisted row**, whose domain
//!   grew to `warm` / `night` / `stream` / `custom:<id>` (themes.md §4.1)
//!   and whose External-URL page never runs the app's JS boot — so
//!   `resolve_persisted_theme` resolves the full domain leniently, and
//!   an unresolvable row degrades to follow-the-OS (warn, never block
//!   the login flow).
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

/// Settings-table key holding the custom-theme definition set — the
/// JSON map `{ [id]: CustomTheme }` `src/theme.ts` owns (themes.md §4.1),
/// read only by the login builder's `custom:<id>` resolution.
const CUSTOM_THEMES_SETTING_KEY: &str = "ui.theme.custom";

/// Maps one persisted `ui.theme` preference onto the native window theme
/// to force: `Some(Light/Dark)` for an explicit preference, `None`
/// (follow the OS) for `system` — the rule that keeps the title bar and
/// the content on the same side.
///
/// This is the IPC command's **resolved-mode** contract: `theme.ts`
/// always passes the resolved `light` / `dark` / `system` (themes.md
/// §4.3), never the raw persisted row — the wider persisted domain
/// (`warm` / `night` / `stream` / `custom:<id>`) is the login builder's
/// `resolve_persisted_theme`'s job. Anything else is a readable error
/// (the corrupted-value stance of the typed settings commands: fail
/// loudly, never coerce).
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

/// The login builder's resolver for the **raw persisted** `ui.theme`
/// row (M6-001 / DR-4): the full themes.md §4.1 domain, resolved to the
/// chrome forcing the content will show —
///
/// * legacy `light` / `dark` / `system` keep their exact meaning;
/// * `warm` / `stream` force light, `night` forces dark (the presets'
///   mode base, themes.md §1);
/// * `custom:<id>` resolves against the `ui.theme.custom` definition
///   set (`resolve_custom_theme`);
/// * anything unresolvable degrades to `None` (follow the OS) with a
///   warn — the login window's chrome must never block the login flow.
///
/// Deliberately lenient where [`forced_theme_for_preference`] is strict:
/// that one guards the IPC's resolved-mode input, this one reads the
/// row the frontend persists.
///
/// M7 T7.3: `pub(crate)` — the vibrancy boot path reads the same raw row
/// through this resolver (one theme authority; the boot runs before the
/// frontend's resolved-mode sync, so it needs the lenient raw-row lane).
pub(crate) fn resolve_persisted_theme<R: Runtime>(
    app: &tauri::AppHandle<R>,
    preference: &str,
) -> Option<Theme> {
    if let Some(id) = preference.strip_prefix("custom:") {
        return resolve_custom_theme(app, id);
    }
    match preference {
        "light" | "warm" | "stream" => Some(Theme::Light),
        "dark" | "night" => Some(Theme::Dark),
        "system" => None,
        other => {
            tracing::warn!(
                preference = other,
                "unknown ui.theme value; the login window's theme degrades to follow-the-OS"
            );
            None
        }
    }
}

/// Resolves one `custom:<id>` reference against the persisted
/// `ui.theme.custom` definition set: the definition's `overrides.mode`
/// wins; a missing mode falls back to the base preset's mode
/// (`warm`/`stream` → light, `night` → dark). Every unresolvable lane
/// (no store / unreadable row / missing set / corrupt JSON / missing
/// definition / illegal mode / missing or unknown base) degrades to
/// follow-the-OS with a warn — the same never-block posture as
/// [`persisted_preference`].
fn resolve_custom_theme<R: Runtime>(app: &tauri::AppHandle<R>, id: &str) -> Option<Theme> {
    let Some(store) = app.try_state::<SettingsStore>() else {
        tracing::warn!(
            id,
            "no settings store for ui.theme.custom; the login window's theme degrades to follow-the-OS"
        );
        return None;
    };
    let stored = match store.get_string(CUSTOM_THEMES_SETTING_KEY) {
        Ok(stored) => stored,
        Err(error) => {
            tracing::warn!(
                error = %error,
                "could not read ui.theme.custom; the login window's theme degrades to follow-the-OS"
            );
            return None;
        }
    };
    let Some(json) = stored else {
        tracing::warn!(
            id,
            "the ui.theme.custom definition set is missing; the login window's theme degrades to follow-the-OS"
        );
        return None;
    };
    custom_theme_mode(&json, id)
}

/// The pure half of the custom resolution (the table-driven suite's
/// seam): parse the definition-set JSON, look the id up, and take
/// `overrides.mode` — falling back to the base preset's mode when the
/// override is absent. A present-but-illegal mode degrades (never
/// coerced); a missing or unknown base leaves no mode to fall back to,
/// so it degrades too.
fn custom_theme_mode(definitions_json: &str, id: &str) -> Option<Theme> {
    let definitions: serde_json::Value = match serde_json::from_str(definitions_json) {
        Ok(definitions) => definitions,
        Err(error) => {
            tracing::warn!(
                error = %error,
                "the ui.theme.custom definition set is corrupt JSON; the login window's theme degrades to follow-the-OS"
            );
            return None;
        }
    };
    let Some(definition) = definitions.get(id) else {
        tracing::warn!(
            id,
            "the ui.theme.custom definition set has no such theme; the login window's theme degrades to follow-the-OS"
        );
        return None;
    };
    if let Some(mode) = definition.pointer("/overrides/mode") {
        return match mode.as_str() {
            Some("light") => Some(Theme::Light),
            Some("dark") => Some(Theme::Dark),
            other => {
                tracing::warn!(
                    id,
                    mode = ?other,
                    "the custom theme's overrides.mode is illegal; the login window's theme degrades to follow-the-OS"
                );
                None
            }
        };
    }
    match definition.get("base").and_then(serde_json::Value::as_str) {
        Some("warm" | "stream") => Some(Theme::Light),
        Some("night") => Some(Theme::Dark),
        other => {
            tracing::warn!(
                id,
                base = ?other,
                "the custom theme's base preset is missing or unknown; the login window's theme degrades to follow-the-OS"
            );
            None
        }
    }
}

/// The login window's builder theme: the persisted preference's forcing
/// read from the managed settings row — the same row `theme.ts` owns,
/// read the way `app::tray::language_at_startup` reads `ui.language`
/// (one synchronous row-read on a worker thread; the tray does the same
/// read on the setup thread).
///
/// The raw row goes through `resolve_persisted_theme` (the full
/// themes.md §4.1 domain — the External-URL login page never runs the
/// app's JS boot, so no `sync_window_theme` correction follows).
/// Degrades to follow-the-OS (the builder default) when the store is
/// missing (the mock runtime of the test suite), the row is unreadable,
/// or the preference cannot be resolved to a mode — the login window's
/// chrome must never block the login flow itself.
pub fn login_window_theme<R: Runtime>(app: &tauri::AppHandle<R>) -> Option<Theme> {
    let preference = persisted_preference(app).unwrap_or_else(|| "system".to_owned());
    resolve_persisted_theme(app, &preference)
}

/// Reads the persisted `ui.theme` row; `None` when the store or the row
/// is unavailable (warn-logged — the degradation is visible in the
/// trace without being a user-facing failure).
///
/// M7 T7.3: `pub(crate)` — the vibrancy boot path reads the same raw row
/// (one theme authority) before resolving it through
/// [`resolve_persisted_theme`].
pub(crate) fn persisted_preference<R: Runtime>(app: &tauri::AppHandle<R>) -> Option<String> {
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

    /// A mock app whose managed in-memory store carries the `ui.theme`
    /// row (and optionally the `ui.theme.custom` definition set) — the
    /// stored-row injection lane of the login-resolution matrices below
    /// (the same mock-runtime paradigm as the stored-row test above).
    fn app_with_theme_rows(
        preference: &str,
        custom_definitions: Option<&str>,
    ) -> tauri::App<tauri::test::MockRuntime> {
        let app = tauri::test::mock_app();
        app.manage(SettingsStore::open_in_memory().expect("the in-memory settings store opens"));
        let store = app.state::<SettingsStore>();
        store
            .set_string(THEME_SETTING_KEY, preference)
            .expect("the theme row writes");
        if let Some(definitions) = custom_definitions {
            store
                .set_string(CUSTOM_THEMES_SETTING_KEY, definitions)
                .expect("the custom definition set writes");
        }
        app
    }

    /// M6-001's core matrix: the login builder resolves the **full
    /// persisted domain** — legacy rows keep their exact forcing, the
    /// M6 presets resolve to their mode base (themes.md §1), and an
    /// unknown row keeps the graceful follow-the-OS degradation (never
    /// a block, never a panic).
    #[test]
    fn the_login_window_theme_resolves_the_full_persisted_domain() {
        let table: &[(&str, Option<Theme>)] = &[
            // legacy rows (pre-M6 users) keep their exact meaning
            ("light", Some(Theme::Light)),
            ("dark", Some(Theme::Dark)),
            ("system", None),
            // M6 presets resolve to their mode base
            ("warm", Some(Theme::Light)),
            ("night", Some(Theme::Dark)),
            ("stream", Some(Theme::Light)),
            // unknown values keep the graceful degradation
            ("neon", None),
            ("", None),
        ];
        for (preference, expected) in table {
            let app = app_with_theme_rows(preference, None);
            assert_eq!(
                login_window_theme(app.handle()),
                *expected,
                "the {preference:?} row must resolve to {expected:?}"
            );
        }
    }

    /// M6-001's custom-reference matrix: `custom:<id>` resolves against
    /// the persisted definition set — `overrides.mode` wins directly, a
    /// missing mode falls back to the base preset's mode, and every
    /// unresolvable lane (missing definition / missing set / corrupt
    /// JSON / non-object shapes / illegal mode / missing or unknown
    /// base) degrades to follow-the-OS.
    #[test]
    fn the_login_window_theme_resolves_custom_references_against_the_definition_set() {
        let table: &[(&str, Option<&str>, Option<Theme>)] = &[
            // overrides.mode wins directly, regardless of the base
            (
                "custom:sunset",
                Some(r#"{"sunset":{"base":"warm","overrides":{"mode":"dark"}}}"#),
                Some(Theme::Dark),
            ),
            (
                "custom:sunset",
                Some(r#"{"sunset":{"base":"night","overrides":{"mode":"light"}}}"#),
                Some(Theme::Light),
            ),
            // a missing mode falls back to the base preset's mode
            (
                "custom:sunset",
                Some(r#"{"sunset":{"base":"night","overrides":{}}}"#),
                Some(Theme::Dark),
            ),
            (
                "custom:sunset",
                Some(r#"{"sunset":{"base":"warm"}}"#),
                Some(Theme::Light),
            ),
            (
                "custom:sunset",
                Some(r#"{"sunset":{"base":"stream"}}"#),
                Some(Theme::Light),
            ),
            // the definition is missing from the set
            ("custom:ghost", Some(r#"{"sunset":{"base":"warm"}}"#), None),
            // an empty id names no definition either
            ("custom:", Some(r#"{"sunset":{"base":"warm"}}"#), None),
            // the definition-set row itself is absent
            ("custom:sunset", None, None),
            // corrupt JSON (truncated)
            ("custom:sunset", Some(r#"{"sunset":{"base":"warm"#), None),
            // the top level is not an object
            ("custom:sunset", Some(r#"["sunset"]"#), None),
            // the definition is not an object
            ("custom:sunset", Some(r#"{"sunset":42}"#), None),
            // overrides.mode is present but illegal (not light/dark)
            (
                "custom:sunset",
                Some(r#"{"sunset":{"base":"warm","overrides":{"mode":"neon"}}}"#),
                None,
            ),
            (
                "custom:sunset",
                Some(r#"{"sunset":{"base":"warm","overrides":{"mode":null}}}"#),
                None,
            ),
            // mode absent and the base is missing or unknown
            (
                "custom:sunset",
                Some(r#"{"sunset":{"overrides":{}}}"#),
                None,
            ),
            (
                "custom:sunset",
                Some(r#"{"sunset":{"base":"neon","overrides":{}}}"#),
                None,
            ),
        ];
        for (preference, definitions, expected) in table {
            let app = app_with_theme_rows(preference, *definitions);
            assert_eq!(
                login_window_theme(app.handle()),
                *expected,
                "the {preference:?} row with definitions {definitions:?} must resolve to {expected:?}"
            );
        }
    }

    /// DR-4's asymmetry pin: `sync_window_theme` keeps its strict
    /// resolved-mode domain — the raw persisted-domain values are the
    /// login resolver's input, not the IPC command's (the frontend
    /// always passes the resolved mode, themes.md §4.3).
    #[test]
    fn the_ipc_command_keeps_its_strict_resolved_mode_domain() {
        let app = tauri::test::mock_app();
        for raw in ["warm", "night", "stream", "custom:sunset"] {
            let error = tauri::async_runtime::block_on(sync_window_theme(
                app.handle().clone(),
                raw.to_owned(),
            ))
            .expect_err("the IPC command keeps rejecting raw persisted-domain values");
            assert!(
                error.contains(raw),
                "the error names the offending value: {error}"
            );
        }
    }
}
