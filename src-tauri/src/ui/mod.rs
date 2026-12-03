//! Tauri IPC commands — the UI-facing API surface.
//!
//! Commands are type-safe thin wrappers around the engine; heavy work is
//! dispatched to tokio blocking/async tasks and progress is reported via
//! events so the UI never blocks. T 0.3 lands the first commands
//! (`get_setting` / `set_setting`); T 0.4 adds `refresh_tray_menu` for
//! the language-switch tray rebuild; T 0.8 adds the typed settings
//! variants (`get_setting_i64` / `set_setting_i64`) and the read-only
//! `get_log_directory` for the settings page; more arrive with their
//! features.

pub mod logging;
pub mod settings;
pub mod tray;
