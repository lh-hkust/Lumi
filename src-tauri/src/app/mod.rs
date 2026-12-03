//! Application lifecycle, configuration, and single-instance ownership.
//!
//! The startup flow converges here: [`startup::run_startup_sequence`]
//! runs the fixed init order (logging → config → tray) as the *first
//! action of the Tauri setup callback* — see `startup` for why that
//! position is the clean one — then the builder is assembled with
//! single-instance first and run. Window close keeps Tauri's default
//! behavior for now (direct exit); the exit-guard interface that later
//! phases will consult lives in [`shutdown`].

pub mod logging;
pub mod shutdown;
pub mod single_instance;
pub mod startup;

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
/// instead of being swallowed; it is also reported through the tracing
/// layer once that exists (T 0.5).
pub fn run() {
    tauri::Builder::default()
        // Single-instance must be the FIRST registered plugin so a second
        // launch exits before other plugins initialize (FR-SH-13).
        .plugin(single_instance::plugin())
        // Fixed init order inside setup: logging → config → tray (see
        // startup.rs), then settings-driven logging tuning.
        .setup(init_app_state)
        .invoke_handler(tauri::generate_handler![
            crate::ui::settings::get_setting,
            crate::ui::settings::set_setting
        ])
        .run(tauri::generate_context!())
        .expect("error while running the LumiCatch application");
}

/// First action of the setup callback: the fixed startup sequence, then
/// the managed settings store (T 0.3 wiring), then settings-driven
/// logging tuning.
///
/// The order logging → config → tray is preserved (the sequence runs
/// before the storage open); `logging::finalize` is *post-config logging
/// work* — applying `log.level` and spawning the retention sweep — and
/// runs after the store exists but before any window/tray work.
fn init_app_state(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    startup::run_startup_sequence(app.handle());
    init_storage_state(app)?;
    logging::finalize(app.handle());
    Ok(())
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
