//! Application lifecycle, configuration, and single-instance ownership.
//!
//! The startup flow converges here. Later phases extend `run` with the
//! initialization order: logging (T 0.5) → config (T 0.3) → tray (T 0.4),
//! followed by single-instance locking (T 0.2).

/// Build and run the Tauri application shell.
///
/// Startup failure is unrecoverable, so the error is surfaced via `expect`
/// instead of being swallowed; once the logging layer exists it will also
/// be reported there.
pub fn run() {
    tauri::Builder::default()
        .run(tauri::generate_context!())
        .expect("error while running the LumiCatch application");
}
