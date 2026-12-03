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

use tauri::Manager;

use crate::storage::database::DbError;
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
