//! Application lifecycle, configuration, and single-instance ownership.
//!
//! The startup flow converges here: [`startup::run_startup_sequence`]
//! runs the fixed init order (logging → config → tray) as the *first
//! action of the Tauri setup callback* — see `startup` for why that
//! position is the clean one — then the builder is assembled with
//! single-instance first and run. Closing the main window no longer
//! exits: the window-event router below prevents the default close and
//! hands the decision to the tray module (hide / minimize / exit per
//! `shell.close_behavior`, FR-SH-02); the exit-guard every quit path
//! consults lives in [`shutdown`].

pub mod logging;
pub mod shutdown;
pub mod single_instance;
pub mod startup;
pub mod tray;

use std::sync::Arc;

use tauri::{Emitter, Manager, Runtime};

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
        // startup.rs), then settings-driven logging tuning, then the
        // acquisition engine (T 1.8).
        .setup(init_app_state)
        // Close-to-tray (FR-SH-02): the app owns the window-close outcome.
        .on_window_event(route_window_event)
        .invoke_handler(tauri::generate_handler![
            crate::ui::settings::get_setting,
            crate::ui::settings::set_setting,
            crate::ui::settings::get_setting_i64,
            crate::ui::settings::set_setting_i64,
            crate::ui::logging::get_log_directory,
            crate::ui::tray::refresh_tray_menu,
            crate::ui::acquisition::start_single_work,
            crate::ui::acquisition::get_work_status,
            crate::ui::acquisition::list_work_runs
        ])
        .run(tauri::generate_context!())
        .expect("error while running the LumiCatch application");
}

/// First action of the setup callback: the fixed startup sequence.
///
/// The sequence owns everything from logging to the tray (the settings
/// store open moved inside it with T 0.4 so the tray step can read
/// `ui.language` — see `startup` for the order rationale), including the
/// settings-driven logging tuning (`log.level`, retention sweep) that
/// runs between config and tray. T 1.8 appends the acquisition engine
/// as the last step (see [`init_engine_state`]) — it needs the settings
/// store the config step just injected.
fn init_app_state(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    startup::run_startup_sequence(app.handle())?;
    init_engine_state(app)
}

/// The T 1.8 engine wiring: assembles the acquisition engine (the
/// single-work pipeline's collaborators) and injects it as managed
/// state for the IPC commands.
///
/// * the **adapter registry** registers the douyin adapter — its first
///   real registration (the "the first real adapter adds its `register`
///   call in the wiring that builds the app's registry" note of
///   `platform/mod.rs`);
/// * the **library store** opens its own SQLite connection on the same
///   database file the startup sequence opened (WAL — concurrent
///   connections are the mode; `SettingsStore` owns its connection
///   privately, so sharing one connection is not an option), rooted at
///   the resolved library root (`library.root` setting, else the
///   documented default);
/// * the **options source** reads the `download.*` global defaults over
///   a second connection (same reason);
/// * the **downloader** is the one pooled client for the app's
///   lifetime (T 1.5's cost note), production timeouts.
///
/// The one-shot opens and the directory creation are the only
/// synchronous storage work here, mirroring `init_config`'s stance. A
/// failure aborts startup with the readable chain — after `init_config`
/// validated the database file, what can still fail here is the
/// user-configured library root (rejected with a readable error rather
/// than silently archiving elsewhere).
fn init_engine_state(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle();
    let data_dir = handle
        .path()
        .app_data_dir()
        .map_err(|error| format!("failed to resolve the application data directory: {error}"))?;
    let db_path = data_dir.join(ENGINE_DB_FILE_NAME);
    let default_root = data_dir.join(crate::storage::library::DEFAULT_LIBRARY_DIR_NAME);

    let settings = crate::storage::settings::SettingsStore::open(&db_path)?;
    let library_root = crate::storage::library::resolve_library_root(&settings, &default_root)?;
    let library = crate::storage::library::LibraryStore::new(
        crate::storage::database::Database::open(&db_path)?,
        library_root,
    )?;
    let options_source = crate::core::acquisition::SettingsOptionsSource::new(settings);

    let mut registry = crate::platform::AdapterRegistry::new();
    registry.register(Box::new(crate::platform::douyin::DouyinAdapter::new()));
    let downloader = crate::storage::download::StreamingDownloader::new(Default::default())?;

    let engine = Arc::new(crate::core::acquisition::WorkEngine::new(
        Arc::new(registry),
        Arc::new(downloader),
        Arc::new(library),
        Arc::new(options_source),
    ));
    spawn_progress_forwarder(handle.clone(), Arc::clone(&engine));
    app.manage(engine);
    Ok(())
}

/// Relays the engine's progress snapshots into `run_progress` Tauri
/// events (the feedback spec's domain event name) — the single bridge
/// between the acquisition context and the UI's event listener.
///
/// The snapshots arrive already FB-01-throttled (the downloader merges
/// byte progress to ≥100ms spacing), so the relay forwards as-is. A
/// consumer falling behind on the broadcast channel skips the missed
/// snapshots and carries on from the next (progress is cumulative);
/// only the channel's close ends the relay.
fn spawn_progress_forwarder<R: Runtime>(
    app: tauri::AppHandle<R>,
    engine: Arc<crate::core::acquisition::WorkEngine>,
) {
    tauri::async_runtime::spawn(async move {
        let mut snapshots = engine.subscribe();
        loop {
            match snapshots.recv().await {
                Ok(snapshot) => {
                    let _ = app.emit("run_progress", &snapshot);
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// The engine's SQLite database file — the same file the startup
/// sequence's config step opens. `startup` owns the canonical constant
/// (private there); this mirror exists because the engine wiring opens
/// its own connections on the same file. Keep the two in sync — the
/// file name is part of the on-disk contract.
const ENGINE_DB_FILE_NAME: &str = "lumicatch.db";

/// Window-event router: close-to-tray for the main window.
///
/// Only `CloseRequested` on the main window is intercepted. The default
/// close (destroy the window, then exit with no windows left) is always
/// prevented — the outcome is the tray module's decision, read from the
/// `shell.close_behavior` setting at close time. Every other window (and
/// every other event) keeps Tauri's default behavior.
fn route_window_event<R: Runtime>(window: &tauri::Window<R>, event: &tauri::WindowEvent) {
    if window.label() != single_instance::MAIN_WINDOW_LABEL {
        return;
    }
    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
        api.prevent_close();
        tray::handle_main_window_close(window);
    }
}
