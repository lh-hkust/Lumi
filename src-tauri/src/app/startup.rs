//! Startup initialization sequence — the fixed order every launch follows.
//!
//! Early boot work converges here instead of being scattered through
//! `main` and builder callbacks:
//!
//! 1. [`init_logging`] — tracing subscriber + daily file appender (T 0.5)
//! 2. [`init_config`] — SQLite settings store, open + migrate (T 0.3)
//! 3. [`init_tray`] — system tray icon + menu (T 0.4)
//!
//! The order is deliberate: logging runs first so every later step is
//! traceable; config runs second so the tray (and windows) can read user
//! preferences.
//!
//! ## Why the sequence runs inside the Tauri `setup` callback
//!
//! The sequence is invoked as the *first action* of the builder's setup
//! callback (see [`super::init_app_state`]), not before the builder —
//! the trade-off was made explicitly when T 0.5 filled in logging:
//!
//! * the logs directory comes from `app.path().app_data_dir()`, the same
//!   authoritative resolver the rest of the app uses — deriving the path
//!   by hand before the builder would mean a second, drifting copy of
//!   the platform data-dir logic;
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

use tauri::{AppHandle, Runtime};

/// Run the fixed startup sequence: logging → config → tray.
///
/// Invoked exactly once per process, as the first action inside the
/// Tauri setup callback (see the module docs for the positioning
/// trade-off). Each step degrades instead of panicking — a startup step
/// must never take the app down (AGENTS.md).
pub fn run_startup_sequence<R: Runtime>(app: &AppHandle<R>) {
    init_logging(app);
    init_config();
    init_tray();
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

/// Step 2 — config (T 0.3, wiring lives in `super::init_storage_state`).
///
/// The settings store is opened, migrated, and injected as managed state
/// by [`super::init_storage_state`](super::init_app_state) right after
/// this sequence runs, inside the same setup callback. This step stays
/// as the sequence's documentation anchor; consolidating the open here
/// is a later cleanup once more steps land.
fn init_config() {}

/// Step 3 — tray (T 0.4, placeholder).
///
/// Will create the system tray icon and menu; close-to-tray window
/// behavior also lands there. Needs the `AppHandle` the sequence now
/// receives.
fn init_tray() {}
