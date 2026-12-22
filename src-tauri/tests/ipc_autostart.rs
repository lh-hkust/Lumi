//! IPC-level tests for the autostart commands (T 4.4, FR-SH-07-A1).
//!
//! The `#[tauri::command]` wrappers themselves are exercised — direct
//! call against tauri's mock runtime, no WebView involved (the
//! `ipc_settings.rs` pattern). The mock app manages the two states the
//! commands read: an in-memory `SettingsStore` and an
//! `AutoLaunchManager`.
//!
//! The manager is the real plugin state object (the mock runtime can
//! build the plugin through `tauri::test::mock_builder`), so the command
//! layer's whole path runs — state acquisition on the blocking pool,
//! the lockstep order (registration first, row after), the readable
//! failure surface. What the real manager would do to the OS is
//! platform state; the registration truth-value assertion
//! (HKCU `...\CurrentVersion\Run` carrying the exe path with the
//! `--lumicatch-autostart` argument) is the L3 manual lane (the phase's
//! test strategy) — recorded in the task's evidence README.
//!
//! On Windows the mock runtime links `muda`, whose dialog code requires
//! comctl32 v6; `build.rs` embeds the Common-Controls manifest into test
//! executables for exactly this reason.

// T 6.3 (FR-MD-03-A4): the autostart commands are desktop-only
// (T 6.2's cfg(desktop) gates); the suite compiles only where the
// registration write does.

#![cfg(desktop)]

use lumicatch_lib::storage::settings::SettingsStore;
use lumicatch_lib::ui::autostart::{get_autostart_enabled, set_autostart_enabled};
use tauri::Manager;

/// The settings key the switch persists (the module's own constant is
/// crate-private; the spelling here is the documented contract, the
/// same pin the clipboard key uses).
const AUTOSTART_ENABLED_KEY: &str = "autostart.enabled";

/// One mock app carrying the autostart plugin and a settings store.
fn autostart_app() -> tauri::App<tauri::test::MockRuntime> {
    let app = tauri::test::mock_builder()
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--lumicatch-autostart"]),
        ))
        .build(tauri::test::mock_context(tauri::test::noop_assets()))
        .expect("the mock app builds");
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    app
}

#[test]
fn ipc_autostart_reads_off_by_default_and_persists_the_row() {
    // FR-SH-07-A1 [自动]: 开关切换 → 自启注册状态持久化. The read answers
    // the documented default (off) for an unset row, and the write lands
    // the row the switch claims — the persisted state the settings page
    // shows back after a restart (the same in-memory store answers the
    // read-back here; the file-backed restart half is the row's own
    // persistence, pinned by the settings store's own tests).
    let app = autostart_app();
    let handle = app.handle().clone();

    let before = tauri::async_runtime::block_on(get_autostart_enabled(handle.clone()))
        .expect("the read succeeds");
    assert!(!before, "an unset row reads off (FR-SH-07 默认关)");

    tauri::async_runtime::block_on(set_autostart_enabled(handle.clone(), true))
        .expect("the on switch lands");
    let after_on = tauri::async_runtime::block_on(get_autostart_enabled(handle.clone()))
        .expect("the read succeeds");
    assert!(after_on, "the row carries the switch's own value");

    tauri::async_runtime::block_on(set_autostart_enabled(handle.clone(), false))
        .expect("the off switch lands");
    let after_off = tauri::async_runtime::block_on(get_autostart_enabled(handle.clone()))
        .expect("the read succeeds");
    assert!(!after_off, "turning it off clears the state again");

    // The row itself is the settings store's row — the same one the
    // engine-side reader answers (the frontend pins the spelling).
    let store = app.state::<SettingsStore>();
    assert_eq!(
        store
            .get_bool(AUTOSTART_ENABLED_KEY)
            .expect("the row reads"),
        Some(false)
    );
}

#[test]
fn ipc_a_drifted_row_reads_off_through_the_command() {
    // A corrupted row (not a boolean) surfaces as off — the strict
    // stance every settings switch shares; the typed command rejects
    // loudly at write time, and the read never renders half-initialized.
    let app = autostart_app();
    let handle = app.handle().clone();
    app.state::<SettingsStore>()
        .set_string(AUTOSTART_ENABLED_KEY, "drifted")
        .expect("the drifted row lands");

    let value = tauri::async_runtime::block_on(get_autostart_enabled(handle.clone()))
        .expect("the read succeeds");
    assert!(!value, "a drifted row reads as off");
}

#[test]
fn the_registered_command_surface_is_exactly_the_pair() {
    // The generate_handler! registration is source-pinned: the app's
    // builder must name both commands (the mock app here is built the
    // same way, but the production registration is what this pin
    // guards — the compile-time include of mod.rs's handler list).
    const MOD_RS: &str = include_str!("../src/app/mod.rs");
    for command in ["get_autostart_enabled", "set_autostart_enabled"] {
        assert!(
            MOD_RS.contains(&format!("crate::ui::autostart::{command}")),
            "the builder must register the {command} command"
        );
    }
    // The silent-tray launch's argument is the same constant the plugin
    // registration carries — the two spellings cannot drift.
    assert!(
        MOD_RS.contains("autostart::AUTOSTART_ARG"),
        "the builder passes the AUTOSTART_ARG constant to the plugin"
    );
}
