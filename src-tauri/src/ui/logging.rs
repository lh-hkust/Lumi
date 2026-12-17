//! IPC command for the settings page's logs section (T 0.8 / FR-SH-11).
//!
//! The frontend cannot know `app_data_dir` — the path resolver lives on
//! the Rust side — so the read-only display of the logs directory goes
//! through IPC. This command is a thin forwarder to
//! [`crate::app::logging::resolve_logs_dir`], the same single source the
//! appender itself uses, so the displayed path always matches the real
//! write location. Pure path computation, no blocking I/O: the command
//! is synchronous on purpose.

/// The directory holding the log files, as display text.
///
/// `Ok(None)` when the application data directory cannot be resolved
/// (the console-only degraded-boot condition); the frontend then shows
/// an "unavailable" note instead of a made-up path.
#[tauri::command]
pub fn get_log_directory<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<Option<String>, String> {
    match crate::app::logging::resolve_logs_dir(&app) {
        Ok(path) => Ok(Some(path.display().to_string())),
        Err(reason) => {
            tracing::warn!(reason = %reason, "the logs directory is unavailable");
            Ok(None)
        }
    }
}
