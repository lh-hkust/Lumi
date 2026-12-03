//! Startup initialization sequence — the fixed order every launch follows.
//!
//! Early boot work converges here instead of being scattered through
//! `main` and builder callbacks. Each step is a placeholder (doc-comment
//! only) until its phase-0 task lands:
//!
//! 1. [`init_logging`] — tracing subscriber + daily file appender (T 0.5)
//! 2. [`init_config`] — SQLite settings store, open + migrate (T 0.3)
//! 3. [`init_tray`] — system tray icon + menu (T 0.4)
//!
//! The order is deliberate: logging runs first so every later step is
//! traceable; config runs second so the tray (and windows) can read user
//! preferences. The Tauri builder in [`super::run`] is assembled *after*
//! the sequence so config results can be injected as managed state.

/// Run the fixed startup sequence: logging → config → tray.
///
/// Invoked exactly once per process, before the Tauri builder runs. The
/// step bodies are no-ops for now; each task fills in its own step without
/// touching this wiring, which keeps the order reviewable in one place.
pub fn run_startup_sequence() {
    init_logging();
    init_config();
    init_tray();
}

/// Step 1 — logging (T 0.5, placeholder).
///
/// Will install the tracing subscriber: console output in dev, daily
/// rolling files with redaction in release. Everything downstream becomes
/// traceable from this point on, which is why it runs first.
fn init_logging() {}

/// Step 2 — config (T 0.3, placeholder).
///
/// Will open (and migrate) the SQLite settings store and hand the handle
/// to the builder as managed state, so commands and the tray can read
/// user preferences.
fn init_config() {}

/// Step 3 — tray (T 0.4, placeholder).
///
/// Will create the system tray icon and menu; close-to-tray window
/// behavior also lands there.
fn init_tray() {}

#[cfg(test)]
mod tests {
    use super::*;

    /// The sequence must be directly callable without a WebView or IPC
    /// layer; placeholder steps are no-ops until their tasks land, so a
    /// plain call proves the wiring exists and never panics.
    #[test]
    fn startup_sequence_runs_without_panicking() {
        run_startup_sequence();
    }
}
