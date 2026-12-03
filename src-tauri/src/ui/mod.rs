//! Tauri IPC commands — the UI-facing API surface.
//!
//! Commands are type-safe thin wrappers around the engine; heavy work is
//! dispatched to tokio blocking/async tasks and progress is reported via
//! events so the UI never blocks. T 0.3 lands the first commands
//! (`get_setting` / `set_setting`); more arrive with their features.

pub mod settings;
