//! Tauri IPC commands — the UI-facing API surface.
//!
//! Commands are type-safe thin wrappers around the engine; heavy work is
//! dispatched to tokio tasks and progress is reported via events so the
//! UI never blocks. No commands are exposed in this scaffold; they land
//! from T 0.2 onward.
