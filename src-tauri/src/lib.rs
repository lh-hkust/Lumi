//! LumiCatch (拾光) — collector for social platform works.
//!
//! Pure-Rust single process: a Tauri v2 shell around the Rust core engine.
//! One engine, three shells (T 6.2 / FR-MD-02): the desktop binary
//! (`main.rs` over this crate's `rlib`), and the Tauri mobile shells that
//! link this crate as a `staticlib` (iOS) or load it as a `cdylib`
//! (Android) — the mobile entry point is the same [`run`] below, reached
//! through the `mobile_entry_point` attribute the `cfg(mobile)` alias
//! selects (the alias comes from tauri-build, which reads the target OS).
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

// T 6.3 (FR-MD-03, F-4 narrowing): the T 6.2 crate-root mobile dead-code
// waiver is RETIRED. The mobile surfaces T 6.3 wires back (the lifecycle
// foreground fact, the notification gates' mobile fact source, the
// capability declaration) removed the biggest dead-code classes, and the
// remaining mobile-unreachable helpers now carry module-scoped waivers at
// their own homes — the desktop build keeps dead-code a hard warning
// under `-D warnings` everywhere, and the mobile build warns everywhere
// except the modules listed below (each naming its desktop-only caller).

pub mod account;
pub mod app;
pub mod core;
pub mod platform;
pub mod storage;
pub mod ui;
pub mod utils;

/// Application entry point: delegates to the `app` module, which owns the
/// lifecycle (it runs logging → config → tray init).
///
/// On a mobile target this is also the symbol the framework shell calls:
/// the attribute generates the `#[no_mangle] extern "C"` JNI/objc bridge
/// in front of `run` (the official mobile-entry shape — `main.rs` is not
/// compiled into the mobile libraries). On desktop the attribute expands
/// to nothing, so the desktop entry is byte-for-byte the same function.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    app::run();
}
