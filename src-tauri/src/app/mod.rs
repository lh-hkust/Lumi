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

use tauri::Runtime;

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
        // Close-to-tray (FR-SH-02): the app owns the window-close outcome.
        .on_window_event(route_window_event)
        .invoke_handler(tauri::generate_handler![
            crate::ui::settings::get_setting,
            crate::ui::settings::set_setting,
            crate::ui::settings::get_setting_i64,
            crate::ui::settings::set_setting_i64,
            crate::ui::logging::get_log_directory,
            crate::ui::tray::refresh_tray_menu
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
/// runs between config and tray.
fn init_app_state(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    startup::run_startup_sequence(app.handle())
}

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
