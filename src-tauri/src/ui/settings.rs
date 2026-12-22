//! IPC commands for the settings store (T 0.3).
//!
//! Commands are thin, type-safe wrappers around
//! [`SettingsStore`](crate::storage::settings::SettingsStore). SQLite work
//! is blocking, so every command moves the store handle into a
//! `spawn_blocking` task and awaits it — the database I/O never runs on
//! the render thread (AGENTS.md red line).
//!
//! Errors are rendered as plain readable strings: Tauri IPC serializes
//! command errors for the frontend, and the user-facing message is the
//! `Display` text of the underlying `DbError`.
//!
//! T 2.3 adds the concurrency pair ([`set_concurrency_limit`] /
//! [`get_concurrency_limit`]): the one knob that is not a pure settings
//! row — it moves the engine's live gate at the same time as it
//! persists (TSK-05: 闸门调整即时生效不重启).
//!
//! T 2.5 adds the boolean pair ([`get_setting_bool`] /
//! [`set_setting_bool`]) — the typed face of `"1"`/`"0"` rows; the
//! `download.redownload_missing` toggle (TSK-14's fork) is its first
//! consumer.
//!
//! T U.14 adds the paste-history pair ([`get_paste_history`] /
//! [`record_paste_history`], UX-R1-08 / IA §3): the smart bar's
//! recognized-URL history, stored as one JSON value in one settings row
//! (see `storage::paste_history` for the shape decision). The record
//! carries the recognition timestamp (the command is the clock's only
//! home — the storage layer stays pure and table-testable).
//!
//! T U.15 adds the read-only [`get_library_directory`] — the settings
//! page's download section displays the library location, and the
//! renderer cannot know the resolved root (the `library.root` setting
//! or the data-dir default; the engine holds the answer for the whole
//! process lifetime). The same shape as `ui::logging::get_log_directory`.
//!
//! T 6.3 (FR-MD-03-A2) adds the shell's **capability declaration** —
//! [`get_shell_capabilities`], the DTO the frontend trims its
//! desktop-only UI options against (updater / UpdateBanner, the autostart
//! switch, the tray-close option, the library-root picker). The
//! declaration is the one cross-platform channel for those differences:
//! the *values* come from the assembly layer's `cfg(desktop)` gates (the
//! desktop-only plugins' compile surface — T 6.2 / FR-MD-02-A3), the
//! frontend never branches on the platform itself (Phase 5's
//! capability-declaration discipline), and the desktop build answers
//! all-capable so its UI renders byte-identically to the pre-declaration
//! layout.

use serde::Serialize;
use tauri::Manager;

use crate::core::acquisition::throttle::CONCURRENCY_SETTING_KEY;
use crate::core::scheduler::BATTERY_IDLE_PROTECTION_SETTING_KEY;
use crate::storage::database::DbError;
use crate::storage::paste_history::{self, PasteHistoryEntry};
use crate::storage::settings::SettingsStore;

/// Reads one setting as text; `null` when the key has no stored value.
///
/// Generic over the runtime so tests can direct-call the command with the
/// mock runtime while the app registers it with the default Wry runtime.
#[tauri::command]
pub async fn get_setting<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    key: String,
) -> Result<Option<String>, String> {
    run_db_task(app, move |store| store.get_string(&key)).await
}

/// Writes one setting, creating the key or overwriting its value.
#[tauri::command]
pub async fn set_setting<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    key: String,
    value: String,
) -> Result<(), String> {
    run_db_task(app, move |store| store.set_string(&key, &value)).await
}

/// Reads one setting as an integer; `null` when the key has no stored value.
///
/// The typed variant for numeric settings (T 0.8, per the T 0.3 review
/// suggestion): values are stored as decimal text and parsed strictly, so
/// a corrupted value surfaces as a readable type-mismatch error instead
/// of silently reaching the UI as text.
#[tauri::command]
pub async fn get_setting_i64<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    key: String,
) -> Result<Option<i64>, String> {
    run_db_task(app, move |store| store.get_i64(&key)).await
}

/// Writes one setting as an integer (decimal text), typed companion of
/// [`get_setting_i64`].
///
/// Range validation is the caller's (UI) concern — e.g. the settings page
/// clamps `log.retention_days` to 1..365 before saving; downstream
/// consumers already tolerate out-of-range values defensively.
#[tauri::command]
pub async fn set_setting_i64<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    key: String,
    value: i64,
) -> Result<(), String> {
    run_db_task(app, move |store| store.set_i64(&key, value)).await
}

/// Reads one setting as a boolean; `null` when the key has no stored
/// value.
///
/// The typed variant for boolean settings (T 2.5): values are stored as
/// `"1"`/`"0"` and parsed strictly, so a corrupted value surfaces as a
/// readable type-mismatch error instead of silently reaching the UI as
/// text. First consumer: the `download.redownload_missing` toggle
/// (TSK-14's fork, FR-LB-07-H1) — the settings page (T 2.7) renders it.
#[tauri::command]
pub async fn get_setting_bool<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    key: String,
) -> Result<Option<bool>, String> {
    run_db_task(app, move |store| store.get_bool(&key)).await
}

/// Writes one setting as a boolean (`"1"`/`"0"`), typed companion of
/// [`get_setting_bool`]. Invalid input is impossible by shape (the IPC
/// payload is already a boolean); downstream consumers tolerate a
/// missing row with their documented defaults.
#[tauri::command]
pub async fn set_setting_bool<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    key: String,
    value: bool,
) -> Result<(), String> {
    run_db_task(app, move |store| store.set_bool(&key, value)).await
}

/// Moves the global run-concurrency limit (T 2.3, TSK-05 设置页可调 +
/// 闸门调整即时生效不重启): validates the 1–8 range, persists the value
/// under [`CONCURRENCY_SETTING_KEY`], then resizes the engine's live
/// gate — parked executors wake or queue at the new limit the moment
/// the resize lands; in-flight runs are never killed. Persistence
/// precedes the resize so a failed write leaves both the stored and
/// the live value untouched (they can never diverge through this
/// command).
#[tauri::command]
pub async fn set_concurrency_limit<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    value: i64,
) -> Result<(), String> {
    use tauri::Manager;

    let limit = u32::try_from(value)
        .map_err(|_| format!("the concurrency limit {value} is not a valid positive integer"))?;
    // The engine's own range authority (1..=8): a rejected value never
    // reaches the store either.
    crate::core::acquisition::validate_concurrency(limit).map_err(|error| error.to_string())?;
    let store_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let store = store_app.state::<SettingsStore>();
        store.set_i64(CONCURRENCY_SETTING_KEY, i64::from(limit))
    })
    .await
    .map_err(|error| format!("the settings storage task could not run: {error}"))?
    .map_err(|error| error.to_string())?;
    // The live resize (post-persistence, pre-invalidation impossible:
    // the engine's setter only validates the range again).
    let engine = app.state::<std::sync::Arc<crate::core::acquisition::WorkEngine>>();
    engine
        .set_concurrency(limit)
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Reads the current run-concurrency limit: the value the engine is
/// actually running with (the persisted value applied at startup and
/// kept in sync by [`set_concurrency_limit`]); `null` only when the
/// engine state is somehow absent (a wiring fault, not a user state).
#[tauri::command]
pub fn get_concurrency_limit<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<Option<i64>, String> {
    use tauri::Manager;

    let engine = app.state::<std::sync::Arc<crate::core::acquisition::WorkEngine>>();
    Ok(Some(i64::from(engine.concurrency())))
}

/// Flips the battery idle protection (T B2-02 / TSK-10 可配置关闭,
/// TODO-B2-02): **persist-then-flip** — the row lands first (a failed
/// write leaves both the stored bit and the live guard untouched), then
/// the managed guard's live bit moves, which the scheduler's
/// idle-predicate wrapper reads on its next evaluation (a shared flag —
/// no restart, and never a per-judgment SQLite read).
#[tauri::command]
pub async fn set_battery_idle_protection<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    value: bool,
) -> Result<(), String> {
    use tauri::Manager;

    let store_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let store = store_app.state::<SettingsStore>();
        store.set_bool(BATTERY_IDLE_PROTECTION_SETTING_KEY, value)
    })
    .await
    .map_err(|error| format!("the settings storage task could not run: {error}"))?
    .map_err(|error| error.to_string())?;
    if let Some(guard) = app.try_state::<crate::app::scheduler_lifecycle::BatteryIdleGuard>() {
        guard.set_enabled(value);
    }
    Ok(())
}

/// Reads the battery idle protection's live value (the guard the
/// scheduler's idle predicate reads — the persisted row and the live bit
/// move together through [`set_battery_idle_protection`] and the startup
/// initialization); `null` only when the guard state is somehow absent
/// (a wiring fault, not a user state).
#[tauri::command]
pub fn get_battery_idle_protection<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<Option<bool>, String> {
    use tauri::Manager;

    Ok(app
        .try_state::<crate::app::scheduler_lifecycle::BatteryIdleGuard>()
        .map(|guard| guard.enabled()))
}

/// The library root as display text (T U.15): the directory the engine
/// resolved at startup (the `library.root` setting, else the data-dir
/// default) — read-only, the answer the reveal commands resolve against.
///
/// `Ok(None)` only when the engine state is absent (a wiring fault, not
/// a user state); the frontend then shows an "unavailable" note instead
/// of a made-up path. Pure path reading, no blocking I/O: the command is
/// synchronous on purpose, like `get_log_directory`. Changing the root
/// is not offered — it takes a library migration (recorded as deferred).
#[tauri::command]
pub fn get_library_directory<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<Option<String>, String> {
    use tauri::Manager;

    Ok(app
        .try_state::<std::sync::Arc<crate::core::acquisition::WorkEngine>>()
        .map(|engine| engine.library_root().display().to_string()))
}

/// Opens the native OS directory picker (J6-H1). Returns None on cancel.
///
/// T 6.2 (FR-MD-02): desktop-only — `rfd` has no Android backend and
/// the mobile shell fixes the library root inside the app sandbox (the
/// T 6.3 mobile capability ruling crops the picker from the mobile
/// settings UI); the command is not registered on a mobile target.
#[cfg(desktop)]
#[tauri::command]
pub async fn pick_library_directory() -> Result<Option<String>, String> {
    let result = tauri::async_runtime::spawn_blocking(|| rfd::FileDialog::new().pick_folder())
        .await
        .map_err(|error| format!("the directory picker task could not run: {error}"))?;
    Ok(result.map(|path_buf| path_buf.display().to_string()))
}

// ---------------------------------------------------------------------------
// The shell capability declaration (T 6.3 / FR-MD-03-A2)
// ---------------------------------------------------------------------------

/// The shell's capability declaration: which desktop-exclusive surfaces
/// exist on this build (T 6.3 / FR-MD-03-A2).
///
/// Every flag mirrors an assembly-layer `cfg(desktop)` gate (T 6.2's
/// compile surface for the desktop-only plugins and commands): the
/// declaration *reports* what was assembled, it does not decide it — the
/// frontend trims its options against the answer (never a platform
/// branch of its own), and the desktop build's all-true answer keeps its
/// UI byte-identical.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ShellCapabilities {
    /// The in-app updater lane: the `check_for_updates` /
    /// `download_update` / `install_update` commands and the
    /// UpdateBanner that drives them (the updater plugin's compile
    /// surface, T 6.2 / FR-MD-02-A3).
    pub updater: bool,
    /// The tray: its settings entries (the close-to-tray behavior
    /// option) and the `refresh_tray_menu` command (the language
    /// switch's tray rebuild).
    pub tray: bool,
    /// The OS login entry: the autostart registration command and the
    /// settings switch that drives it.
    pub autostart: bool,
    /// The native library-root directory picker (`rfd` — no mobile
    /// backend; the mobile shell fixes the library root inside the app
    /// sandbox, T 6.3's mobile data-dir ruling).
    pub library_root_picker: bool,
}

/// The declaration over a shell's desktop-ness — the pure, table-tested
/// core: a desktop shell declares every surface, a mobile shell none of
/// them (each is an assembly-layer `cfg(desktop)` gate). The wiring
/// ([`get_shell_capabilities`]) passes `cfg!(desktop)`; the tests drive
/// both arms, so the mobile row is pinned on the desktop host too.
pub fn shell_capabilities_for(desktop: bool) -> ShellCapabilities {
    ShellCapabilities {
        updater: desktop,
        tray: desktop,
        autostart: desktop,
        library_root_picker: desktop,
    }
}

/// The shell's capability declaration as this build assembled it (the
/// assembly gate `cfg!(desktop)` — the same alias tauri-build defines
/// per target; the desktop-only crates' compile surface, T 6.2's
/// FR-MD-02-A3, is the ground truth this reports).
pub fn shell_capabilities() -> ShellCapabilities {
    shell_capabilities_for(cfg!(desktop))
}

/// Answers the shell's capability declaration (T 6.3 / FR-MD-03-A2) —
/// the one DTO the frontend trims its desktop-only UI options against.
/// Pure and synchronous on purpose (no store, no I/O): the answer is a
/// compile-time fact of the build, and the hostile-input half lives in
/// the frontend normalizer.
#[tauri::command]
pub fn get_shell_capabilities() -> Result<ShellCapabilities, String> {
    Ok(shell_capabilities())
}

// ---------------------------------------------------------------------------
// The paste history (T U.14, UX-R1-08 / IA §3)
// ---------------------------------------------------------------------------

/// Reads the smart bar's paste history, newest first (T U.14): the
/// recognized URLs the empty focused bar offers for quick re-paste.
///
/// Strict through the storage layer — a corrupted row rejects with a
/// readable type-mismatch error; the renderer treats a failed read as
/// "no history" (the feature is a convenience, never a blocker).
#[tauri::command]
pub async fn get_paste_history<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<Vec<PasteHistoryEntry>, String> {
    run_db_task(app, paste_history::read_paste_history).await
}

/// Records one recognized URL into the paste history (T U.14): dedup
/// (a repeated URL floats to the head), LRU truncation at
/// [`paste_history::PASTE_HISTORY_LIMIT`]. Called by the renderer at the
/// recognition-success signal — a resolved preview card or author card
/// (E1/E2 refusals never reach this command). A blank URL records
/// nothing and answers the current list unchanged.
///
/// Resolves with the next history so the renderer updates its dropdown
/// data without a re-read. The recognition timestamp is taken here
/// (the storage layer's `at` stays a pure parameter).
#[tauri::command]
pub async fn record_paste_history<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    url: String,
) -> Result<Vec<PasteHistoryEntry>, String> {
    let url = url.trim().to_owned();
    run_db_task(app, move |store| {
        if url.is_empty() {
            return paste_history::read_paste_history(store);
        }
        let at = chrono::Utc::now().timestamp();
        paste_history::record_paste_history(store, &url, at)
    })
    .await
}

/// Runs a settings operation on the blocking pool.
///
/// The `AppHandle` is `Clone + 'static`, so it can move into the blocking
/// task and fetch the managed store there; awaiting the handle yields the
/// task's result. Both failure layers get readable messages: a failed
/// task, and the database error itself.
async fn run_db_task<T, F, R>(app: tauri::AppHandle<R>, operation: F) -> Result<T, String>
where
    R: tauri::Runtime,
    T: Send + 'static,
    F: FnOnce(&SettingsStore) -> Result<T, DbError> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(move || {
        let store = app.state::<SettingsStore>();
        operation(&store)
    })
    .await
    .map_err(|error| format!("the settings storage task could not run: {error}"))?
    .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T 6.3 / FR-MD-03-A2 — the declaration's two rows, table-driven:
    /// a desktop shell declares every desktop-exclusive surface, a
    /// mobile shell none of them (each flag mirrors an assembly-layer
    /// `cfg(desktop)` gate). The pure core is driven on the host so the
    /// mobile row is pinned here too; the wiring's `cfg!(desktop)` pick
    /// is compile-verified per target (the Android cross-build compiles
    /// the false arm).
    #[test]
    fn shell_capability_declaration_table() {
        let desktop = shell_capabilities_for(true);
        assert!(desktop.updater, "desktop carries the updater lane");
        assert!(desktop.tray, "desktop carries the tray");
        assert!(desktop.autostart, "desktop carries the autostart entry");
        assert!(
            desktop.library_root_picker,
            "desktop carries the library-root picker"
        );

        let mobile = shell_capabilities_for(false);
        assert!(!mobile.updater, "mobile has no updater (T 6.2's cfg gate)");
        assert!(!mobile.tray, "mobile has no tray");
        assert!(!mobile.autostart, "mobile has no OS login entry");
        assert!(
            !mobile.library_root_picker,
            "mobile has no native directory picker (rfd has no backend)"
        );

        // The two rows are total inverses (every flag flips together —
        // the assembly gates are one dimension, not per-flag platform
        // conditions).
        assert_ne!(desktop, mobile);
    }

    /// The command surface: the pure declaration crosses IPC unchanged
    /// (the command is a plain read — the normalizer's hostile half is
    /// the frontend's, this pins the Rust arm's answer).
    #[test]
    fn get_shell_capabilities_answers_the_build_declaration() {
        let answered = get_shell_capabilities().expect("the declaration answers");
        assert_eq!(answered, shell_capabilities());
    }
}
