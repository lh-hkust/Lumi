//! IPC commands for the autostart switch (T 4.4, FR-SH-07).
//!
//! Two thin commands over [`app::autostart`]'s consistency contract:
//!
//! * `get_autostart_enabled` — the row as the value in effect (default
//!   off, drifted rows off), the same read shape every settings switch
//!   has;
//! * `set_autostart_enabled` — the lockstep write: the OS registration
//!   moves first, the row lands only when it succeeded. A refused
//!   registration answers the readable error and the settings page
//!   reverts the control (the "no fake switch" rule).
//!
//! The registration work itself (the plugin manager's enable/disable)
//! is registry/file I/O measured in microseconds, and the settings row
//! is SQLite — the whole write runs on the blocking pool like every
//! other settings command (AGENTS.md red line), so neither layer touches
//! the render thread.

use tauri::Manager;

use crate::app::autostart::read_autostart_switch;
#[cfg(desktop)]
use crate::app::autostart::{apply_autostart_switch, AutostartRegistration};
use crate::storage::database::DbError;
use crate::storage::settings::SettingsStore;

/// Reads the autostart switch as the value in effect — the stored row,
/// default off (FR-SH-07 默认关).
///
/// Generic over the runtime so tests can direct-call the command with the
/// mock runtime while the app registers it with the default Wry runtime.
#[tauri::command]
pub async fn get_autostart_enabled<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<bool, String> {
    run_db_task(app, |store| Ok(read_autostart_switch(store))).await
}

/// Applies the autostart switch — the registration first, the row after
/// it landed ([`app::autostart::apply_autostart_switch`]'s consistency
/// contract, FR-SH-07-A1).
///
/// T 6.2 (FR-MD-02-A3): desktop-only — the write drives the plugin's
/// OS registration manager, which the mobile shell does not register
/// (the read command above stays: the stored switch is plain settings).
#[cfg(desktop)]
#[tauri::command]
pub async fn set_autostart_enabled<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    value: bool,
) -> Result<(), String> {
    // The registration handle and the settings row are both acquired
    // inside the blocking task: `State<'_, T>` borrows the app (not
    // `'static`), while the `AppHandle` itself moves across the await.
    run_registration_task(app, move |registration, store| {
        apply_autostart_switch(registration, store, value)
    })
    .await
}

/// Runs one (registration, settings) operation on the blocking pool.
///
/// Same shape as `ui::settings::run_db_task` (the settings commands'
/// helper), with the plugin manager's state acquired alongside the
/// settings store — the task's result yields the operation's outcome
/// with both failure layers readable (the task join and the operation).
#[cfg(desktop)]
async fn run_registration_task<T, F, R>(app: tauri::AppHandle<R>, operation: F) -> Result<T, String>
where
    R: tauri::Runtime,
    T: Send + 'static,
    F: FnOnce(&'_ dyn AutostartRegistration, &'_ SettingsStore) -> Result<T, String>
        + Send
        + 'static,
{
    tauri::async_runtime::spawn_blocking(move || {
        let registration = app
            .state::<tauri_plugin_autostart::AutoLaunchManager>()
            .inner();
        let store = app.state::<SettingsStore>().inner();
        operation(registration, store)
    })
    .await
    .map_err(|error| format!("the autostart task could not run: {error}"))?
}

/// Runs one settings read on the blocking pool (the `run_db_task` shape).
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
