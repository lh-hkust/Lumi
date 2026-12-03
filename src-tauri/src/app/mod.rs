//! Application lifecycle, configuration, and single-instance ownership.
//!
//! The startup flow converges here. Later phases extend `run` with the
//! initialization order: logging (T 0.5) → config (T 0.3) → tray (T 0.4),
//! followed by single-instance locking (T 0.2).

use std::fs;

use tauri::Manager;

use crate::storage::settings::SettingsStore;

/// SQLite database file name inside the app data directory
/// (`%APPDATA%/com.lumicatch.app/` on Windows). One database holds the
/// settings table today and the Phase 1+ business tables later.
const DB_FILE_NAME: &str = "lumicatch.db";

/// Build and run the Tauri application shell.
///
/// Startup failure is unrecoverable, so the error is surfaced via `expect`
/// instead of being swallowed; once the logging layer exists it will also
/// be reported there.
pub fn run() {
    tauri::Builder::default()
        // T 0.3: settings storage as managed state. Keep this wiring
        // minimal — T 0.2 owns the startup sequence and later phases
        // extend the init order (logging → config → tray).
        .setup(init_storage_state)
        .invoke_handler(tauri::generate_handler![
            crate::ui::settings::get_setting,
            crate::ui::settings::set_setting
        ])
        .run(tauri::generate_context!())
        .expect("error while running the LumiCatch application");
}

/// Opens the settings database in the app data directory and injects it as
/// managed state for the IPC commands.
///
/// Runs once at startup, before the window loads. Runtime database access
/// goes through the blocking pool (see `ui::settings`); this one-shot open
/// plus migration is the only storage work that happens synchronously.
/// A damaged database file fails here with the readable `DbError` chain.
fn init_storage_state(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = app
        .path()
        .app_data_dir()
        .map_err(|error| format!("failed to resolve the application data directory: {error}"))?;
    fs::create_dir_all(&data_dir).map_err(|error| {
        format!(
            "failed to create the application data directory {}: {error}",
            data_dir.display()
        )
    })?;

    let store = SettingsStore::open(data_dir.join(DB_FILE_NAME))?;
    app.manage(store);
    Ok(())
}
