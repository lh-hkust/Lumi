//! IPC-level tests for the settings commands (T 0.3; typed i64 variants
//! added in T 0.8).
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
use lumicatch_lib::ui::settings::{get_setting, get_setting_i64, set_setting, set_setting_i64};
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

#[test]
fn ipc_typed_i64_commands_roundtrip() {
    // T 0.8: the typed variants the settings page uses for numeric
    // settings — roundtrip through the exact IPC call shape.
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    let handle = app.handle().clone();

    let missing = tauri::async_runtime::block_on(get_setting_i64(
        handle.clone(),
        "log.retention_days".to_owned(),
    ))
    .expect("get_setting_i64 should succeed");
    assert_eq!(missing, None);

    tauri::async_runtime::block_on(set_setting_i64(
        handle.clone(),
        "log.retention_days".to_owned(),
        14,
    ))
    .expect("set_setting_i64 should succeed");

    let stored = tauri::async_runtime::block_on(get_setting_i64(
        handle.clone(),
        "log.retention_days".to_owned(),
    ))
    .expect("get_setting_i64 should succeed");
    assert_eq!(stored, Some(14));

    // Overwrite takes effect — the settings page writes on save.
    tauri::async_runtime::block_on(set_setting_i64(
        handle.clone(),
        "log.retention_days".to_owned(),
        365,
    ))
    .expect("set_setting_i64 should succeed");
    let overwritten = tauri::async_runtime::block_on(get_setting_i64(
        handle.clone(),
        "log.retention_days".to_owned(),
    ))
    .expect("get_setting_i64 should succeed");
    assert_eq!(overwritten, Some(365));
}

#[test]
fn ipc_typed_i64_values_agree_with_string_commands() {
    // Typed setters store decimal text (SettingsStore contract): what the
    // string commands read must agree with what the typed commands wrote.
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    let handle = app.handle().clone();

    tauri::async_runtime::block_on(set_setting_i64(
        handle.clone(),
        "log.retention_days".to_owned(),
        30,
    ))
    .expect("set_setting_i64 should succeed");

    let as_text = tauri::async_runtime::block_on(get_setting(
        handle.clone(),
        "log.retention_days".to_owned(),
    ))
    .expect("get_setting should succeed");
    assert_eq!(as_text.as_deref(), Some("30"));
}

#[test]
fn ipc_typed_i64_read_rejects_mismatched_text() {
    // A corrupted / hand-edited value must fail loudly (DbError::TypeMismatch
    // surfaced as a readable command error), never coerce to a number.
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    let handle = app.handle().clone();

    tauri::async_runtime::block_on(set_setting(
        handle.clone(),
        "log.retention_days".to_owned(),
        "not-a-number".to_owned(),
    ))
    .expect("set_setting should succeed");

    let error = tauri::async_runtime::block_on(get_setting_i64(
        handle.clone(),
        "log.retention_days".to_owned(),
    ))
    .expect_err("get_setting_i64 must reject non-numeric text");
    assert!(
        error.contains("integer"),
        "error should name the expected type, got: {error}"
    );
}

#[test]
fn ipc_typed_i64_values_persist_across_store_instances() {
    // FR-SH-11-A1 (IPC side): a typed write through one app instance is
    // read back by a fresh instance on the same database.
    let db_path = std::env::temp_dir().join(format!(
        "lumicatch-ipc-typed-persist-{}.db",
        std::process::id()
    ));
    let _cleanup = Guard(db_path.clone());

    {
        let app = tauri::test::mock_app();
        app.manage(SettingsStore::open(&db_path).expect("file-backed store"));
        tauri::async_runtime::block_on(set_setting_i64(
            app.handle().clone(),
            "log.retention_days".to_owned(),
            7,
        ))
        .expect("set_setting_i64 should succeed");
    }

    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open(&db_path).expect("reopen store"));
    let value = tauri::async_runtime::block_on(get_setting_i64(
        app.handle().clone(),
        "log.retention_days".to_owned(),
    ))
    .expect("get_setting_i64 should succeed");
    assert_eq!(value, Some(7));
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
