//! LumiCatch (拾光) — desktop collector for social platform works.
//!
//! Pure-Rust single process: a Tauri v2 shell around the Rust core engine.
//! This crate root declares the six context module roots (plus shared
//! utilities) described in `docs/explanation/architecture.md`:
//!
//! - [`app`]     — application lifecycle, configuration, single instance
//! - [`core`]    — core engine: scheduler, rate limiter, retry, incremental
//! - [`storage`] — storage layer: SQLite, Manifest JSONL, file management
//! - [`platform`] — platform plugin layer (the only extension point)
//! - [`account`] — account and session management
//! - [`ui`]      — Tauri IPC commands (UI-facing API)
//! - [`utils`]   — shared utilities
//!
//! Business logic lands in later phases; this scaffold only wires the
//! module skeletons and starts the Tauri shell.

pub mod account;
pub mod app;
pub mod core;
pub mod platform;
pub mod storage;
pub mod ui;
pub mod utils;

/// Application entry point: delegates to the `app` module, which owns the
/// lifecycle (later phases extend it with logging → config → tray init).
pub fn run() {
    app::run();
}
