//! IPC-level tests for the settings commands (T 0.3).
//!
//! The `#[tauri::command]` wrappers themselves are exercised — direct call
//! against tauri's mock runtime, no WebView involved. The mock app manages
//! an in-memory `SettingsStore`, and `tauri::async_runtime::block_on`
//! drives each command future.
//!
//! On Windows the mock runtime links `muda`, whose dialog code requires
//! comctl32 v6; `build.rs` embeds the Common-Controls manifest into test
//! executables for exactly this reason.

use lumicatch_lib::storage::settings::SettingsStore;
use lumicatch_lib::ui::settings::{get_setting, set_setting};
use tauri::Manager;

#[test]
fn ipc_commands_roundtrip_settings() {
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));

    let handle = app.handle().clone();
    tauri::async_runtime::block_on(set_setting(
        handle.clone(),
        "ui.language".to_owned(),
        "zh-CN".to_owned(),
    ))
    .expect("set_setting should succeed");

    let value =
        tauri::async_runtime::block_on(get_setting(handle.clone(), "ui.language".to_owned()))
            .expect("get_setting should succeed");
    assert_eq!(value.as_deref(), Some("zh-CN"));

    // Overwrite through IPC and read the new value back.
    tauri::async_runtime::block_on(set_setting(
        handle.clone(),
        "ui.language".to_owned(),
        "en-US".to_owned(),
    ))
    .expect("set_setting should succeed");
    let value = tauri::async_runtime::block_on(get_setting(handle, "ui.language".to_owned()))
        .expect("get_setting should succeed");
    assert_eq!(value.as_deref(), Some("en-US"));
}

#[test]
fn ipc_commands_persist_across_store_instances() {
    // The IPC layer writes through the managed store; reopening the same
    // database behind a fresh mock app reads the same values back.
    let db_path =
        std::env::temp_dir().join(format!("lumicatch-ipc-persist-{}.db", std::process::id()));
    let _cleanup = Guard(db_path.clone());

    {
        let app = tauri::test::mock_app();
        app.manage(SettingsStore::open(&db_path).expect("file-backed store"));
        tauri::async_runtime::block_on(set_setting(
            app.handle().clone(),
            "ui.language".to_owned(),
            "zh-CN".to_owned(),
        ))
        .expect("set_setting should succeed");
    }

    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open(&db_path).expect("reopen store"));
    let value =
        tauri::async_runtime::block_on(get_setting(app.handle().clone(), "ui.language".to_owned()))
            .expect("get_setting should succeed");
    assert_eq!(value.as_deref(), Some("zh-CN"));
}

#[test]
fn ipc_get_setting_returns_none_for_missing_key() {
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));

    let value =
        tauri::async_runtime::block_on(get_setting(app.handle().clone(), "never.set".to_owned()))
            .expect("get_setting should succeed");
    assert_eq!(value, None);
}

/// Removes the test database and its WAL sidecars on drop.
struct Guard(std::path::PathBuf);

impl Drop for Guard {
    fn drop(&mut self) {
        let base = &self.0;
        let mut wal = base.clone().into_os_string();
        wal.push("-wal");
        let mut shm = base.clone().into_os_string();
        shm.push("-shm");
        let _ = std::fs::remove_file(base);
        let _ = std::fs::remove_file(wal);
        let _ = std::fs::remove_file(shm);
    }
}
