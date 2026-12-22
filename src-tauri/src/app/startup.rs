//! Startup initialization sequence — the fixed order every launch follows.
//!
//! Early boot work converges here instead of being scattered through
//! `main` and builder callbacks:
//!
//! 1. [`init_logging`] — tracing subscriber + daily file appender (T 0.5)
//! 2. [`init_config`] — SQLite settings store, open + migrate (T 0.3)
//! 3. [`logging::finalize`] — settings-driven tuning (`log.level`, the
//!    retention sweep): post-config logging work, before any tray/window
//!    work (T 0.5's positioning, kept)
//! 4. [`init_tray`] — system tray icon + menu (T 0.4)
//!
//! The order is deliberate: logging runs first so every later step is
//! traceable; config runs second so the tray (and windows) can read user
//! preferences; the tray reads `ui.language` for its menu copy.
//!
//! Failure semantics differ per step, on purpose: logging and tray
//! degrade (a startup step must never take the app down, AGENTS.md), but
//! a settings store that cannot open aborts startup — every later phase
//! builds on that database, and T 0.3 defined the damaged-file behavior
//! as a readable startup failure, which the sequence's `Result` preserves.
//!
//! ## Why the sequence runs inside the Tauri `setup` callback
//!
//! The sequence is invoked as the *first action* of the builder's setup
//! callback (see [`super::run`]), not before the builder — the trade-off
//! was made explicitly when T 0.5 filled in logging:
//!
//! * the logs directory comes from `app.path().app_data_dir()`, the same
//!   authoritative resolver the rest of the app uses — deriving the path
//!   by hand before the builder would mean a second, drifting copy of the
//!   platform data-dir logic;
//! * the tray step (T 0.4) needs an `AppHandle` anyway, so this is the
//!   shape the sequence converges to regardless;
//! * a second launch exits during single-instance plugin init, *before*
//!   `setup` runs — the doomed process never touches the log files, and
//!   the focus callback fires in the primary instance where logging is
//!   already live.
//!
//! The acknowledged cost: panics in the pre-setup window (builder
//! assembly — static code only) are not captured by the crash hook.
//!
//! Note on testability: the logging body delegates to `super::logging`,
//! whose pieces (subscriber assembly, retention, crash log) are unit
//! tested against temp directories directly; calling the sequence with a
//! mock `AppHandle` would install real logging into the mock runtime's
//! data directory, so the wiring itself is verified by the real app run
//! instead of a test.

use std::fs;

use tauri::{AppHandle, Manager, Runtime};

use crate::storage::settings::SettingsStore;

/// SQLite database file name inside the app data directory
/// (`%APPDATA%/com.lumicatch.app/` on Windows). One database holds the
/// settings table today and the Phase 1+ business tables later.
const DB_FILE_NAME: &str = "lumicatch.db";

/// Run the fixed startup sequence: logging → config → tray.
///
/// Invoked exactly once per process, as the first action inside the
/// Tauri setup callback (see the module docs for the positioning
/// trade-off). Only the config step can fail the startup (see the module
/// docs); logging and the tray degrade with a trace record instead.
pub fn run_startup_sequence<R: Runtime>(
    app: &AppHandle<R>,
) -> Result<(), Box<dyn std::error::Error>> {
    init_logging(app);
    init_config(app)?;
    super::logging::finalize(app);
    // T 6.2 (FR-MD-02-A3): the tray is a desktop surface — the step (and
    // the `tray` module it calls) exists only on desktop targets.
    #[cfg(desktop)]
    init_tray(app);
    Ok(())
}

/// Step 1 — logging (T 0.5).
///
/// Installs the tracing subscriber rooted at `<app data dir>/logs`:
/// daily rolling files with redaction, console output in dev builds, a
/// `crash.log` panic hook, and the reloadable level filter at its
/// default. Everything downstream becomes traceable from this point on,
/// which is why it runs first. Settings-driven tuning (`log.level`,
/// retention sweep) follows after the config step in
/// `super::logging::finalize`.
fn init_logging<R: Runtime>(app: &AppHandle<R>) {
    super::logging::init(app);
}

/// Step 2 — config (T 0.3): open the settings database in the app data
/// directory and inject it as managed state for the IPC commands and the
/// tray.
///
/// This is the sequence's one hard failure: a damaged database file
/// aborts startup with the readable `DbError` chain (the behavior T 0.3
/// defined and its tests pin). Runtime database access goes through the
/// blocking pool (see `ui::settings`); this one-shot open plus migration
/// is the only storage work that happens synchronously.
fn init_config<R: Runtime>(app: &AppHandle<R>) -> Result<(), Box<dyn std::error::Error>> {
    let data_dir = super::resolve_data_dir(app)?;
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

/// Step 4 — tray (T 0.4).
///
/// Creates the system tray icon and menu (IA §4), reading the menu
/// language from the settings store the config step just injected. See
/// `super::tray` for the menu, close-to-tray, and Linux degradation
/// design.
#[cfg(desktop)]
fn init_tray<R: Runtime>(app: &AppHandle<R>) {
    super::tray::init(app);
}
