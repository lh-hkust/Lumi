//! IPC-level tests for the settings commands (T 0.3; typed i64 variants
//! added in T 0.8; the boolean pair added in T 2.5 — the
//! `download.redownload_missing` toggle's face, TSK-14's fork).
//!
//! The `#[tauri::command]` wrappers themselves are exercised — direct call
//! against tauri's mock runtime, no WebView involved. The mock app manages
//! an in-memory `SettingsStore`, and `tauri::async_runtime::block_on`
//! drives each command future.
//!
//! On Windows the mock runtime links `muda`, whose dialog code requires
//! comctl32 v6; `build.rs` embeds the Common-Controls manifest into test
//! executables for exactly this reason.

use lumicatch_lib::core::acquisition::task::TaskModelStore;
use lumicatch_lib::core::acquisition::throttle::CONCURRENCY_SETTING_KEY;
use lumicatch_lib::core::acquisition::OptionsSource;
use lumicatch_lib::core::acquisition::WorkEngine;
use lumicatch_lib::platform::AdapterRegistry;
use lumicatch_lib::storage::database::{Database, DbError};
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use lumicatch_lib::storage::paste_history::PasteHistoryEntry;
use lumicatch_lib::storage::settings::SettingsStore;
use lumicatch_lib::ui::settings::{
    get_concurrency_limit, get_paste_history, get_setting, get_setting_bool, get_setting_i64,
    record_paste_history, set_concurrency_limit, set_setting, set_setting_bool, set_setting_i64,
};
use std::sync::Arc;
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

// ---------------------------------------------------------------------------
// T 2.3 — the concurrency commands (TSK-05: 设置页可调, 闸门调整即时生效)
// ---------------------------------------------------------------------------

/// A defaults source that always answers the default options — the
/// engine needs one, this suite never samples it.
struct FixedSource;

impl OptionsSource for FixedSource {
    fn defaults(&self) -> Result<lumicatch_lib::core::acquisition::DownloadOptions, DbError> {
        Ok(lumicatch_lib::core::acquisition::DownloadOptions::default())
    }
}

/// A minimal real engine over in-memory stores (no adapters registered
/// — these commands never run a download), the shape the app wiring
/// manages. The guard removes the engine's temp library root on drop.
fn minimal_engine() -> (Arc<WorkEngine>, TempDirGuard) {
    let downloader =
        StreamingDownloader::with_client(loopback_client(), DownloaderConfig::default());
    let library_dir = std::env::temp_dir().join(format!(
        "lumicatch-ipc-engine-lib-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&library_dir).expect("the temp library dir creates");
    let guard = TempDirGuard(library_dir.clone());
    let library = LibraryStore::new(
        Database::open_in_memory().expect("in-memory db"),
        library_dir,
    )
    .expect("the library store opens");
    let engine = Arc::new(WorkEngine::new(
        Arc::new(AdapterRegistry::new()),
        Arc::new(downloader),
        Arc::new(library),
        Arc::new(FixedSource),
        Arc::new(TaskModelStore::new(
            Database::open_in_memory().expect("in-memory db"),
        )),
    ));
    (engine, guard)
}

/// The loopback-no-proxy client shape the other suites build (a client
/// build needs the process-default rustls provider installed first —
/// mirroring `tests/common`'s `ensure_tls_provider`).
fn loopback_client() -> reqwest::Client {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Deprecated in rustls 0.23.48 for missing post-quantum support;
        // ring stays the choice (rationale at the Cargo.toml rustls pin).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("the loopback client builds")
}

static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Removes the engine's temp library root on drop.
struct TempDirGuard(std::path::PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A mock app managing both states the concurrency commands touch: the
/// settings store and the engine (whose temp root the returned guard
/// owns). The app stays alive as long as the test holds it.
fn concurrency_app() -> (tauri::App<tauri::test::MockRuntime>, TempDirGuard) {
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    let (engine, guard) = minimal_engine();
    app.manage(engine);
    (app, guard)
}

/// The round trip (T 2.3 / TSK-05): `set_concurrency_limit` validates
/// the range, persists under the documented key, and moves the LIVE
/// gate — `get_concurrency_limit` answers the engine's value; the
/// store holds the same value, so a restart re-applies it.
#[test]
fn ipc_concurrency_limit_roundtrips_store_and_live_gate() {
    let (app, _guard) = concurrency_app();
    let handle = app.handle().clone();

    // The fresh engine runs the spec default.
    let initial = get_concurrency_limit(handle.clone()).expect("the current limit reads");
    assert_eq!(initial, Some(3));

    tauri::async_runtime::block_on(set_concurrency_limit(handle.clone(), 5))
        .expect("the legal limit lands");
    let live = get_concurrency_limit(handle.clone()).expect("the current limit reads");
    assert_eq!(live, Some(5), "the live gate moved immediately");
    let stored = tauri::async_runtime::block_on(get_setting_i64(
        handle.clone(),
        CONCURRENCY_SETTING_KEY.to_owned(),
    ))
    .expect("the stored value reads");
    assert_eq!(stored, Some(5), "the value persisted under the key");
}

/// The range authority (TSK-05: 1–8): out-of-range values are rejected
/// with a readable message, and a rejected move leaves both the live
/// gate and the stored value untouched (they can never diverge through
/// the command).
#[test]
fn ipc_concurrency_limit_rejects_out_of_range_values() {
    let (app, _guard) = concurrency_app();
    let handle = app.handle().clone();

    tauri::async_runtime::block_on(set_concurrency_limit(handle.clone(), 2))
        .expect("the legal baseline lands");

    for rejected in [0, 9, -1] {
        let error = tauri::async_runtime::block_on(set_concurrency_limit(handle.clone(), rejected))
            .expect_err("outside 1..=8 is rejected");
        assert!(
            !error.is_empty(),
            "the rejection carries a readable message ({rejected})"
        );
    }
    // Nothing moved: live gate and store keep the last legal value.
    let live = get_concurrency_limit(handle.clone()).expect("the current limit reads");
    assert_eq!(live, Some(2));
    let stored = tauri::async_runtime::block_on(get_setting_i64(
        handle.clone(),
        CONCURRENCY_SETTING_KEY.to_owned(),
    ))
    .expect("the stored value reads");
    assert_eq!(stored, Some(2));
}

// ---------------------------------------------------------------------------
// T 2.5 — the boolean settings pair (the redownload_missing toggle's face)
// ---------------------------------------------------------------------------

/// The typed boolean pair round-trips through the exact IPC call shape:
/// missing key → `null`; written `true`/`false` → read back; overwrite
/// takes effect (the settings page writes on save).
#[test]
fn ipc_typed_bool_commands_roundtrip() {
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    let handle = app.handle().clone();

    let missing = tauri::async_runtime::block_on(get_setting_bool(
        handle.clone(),
        "download.redownload_missing".to_owned(),
    ))
    .expect("get_setting_bool should succeed");
    assert_eq!(missing, None, "a fresh install stores no row");

    tauri::async_runtime::block_on(set_setting_bool(
        handle.clone(),
        "download.redownload_missing".to_owned(),
        true,
    ))
    .expect("set_setting_bool should succeed");
    let stored = tauri::async_runtime::block_on(get_setting_bool(
        handle.clone(),
        "download.redownload_missing".to_owned(),
    ))
    .expect("get_setting_bool should succeed");
    assert_eq!(stored, Some(true));

    tauri::async_runtime::block_on(set_setting_bool(
        handle.clone(),
        "download.redownload_missing".to_owned(),
        false,
    ))
    .expect("set_setting_bool should succeed");
    let overwritten = tauri::async_runtime::block_on(get_setting_bool(
        handle.clone(),
        "download.redownload_missing".to_owned(),
    ))
    .expect("get_setting_bool should succeed");
    assert_eq!(overwritten, Some(false));
}

/// Typed boolean values agree with the string commands (`"1"`/`"0"`, the
/// SettingsStore contract) — the raw-text face and the typed face read
/// the same row.
#[test]
fn ipc_typed_bool_values_agree_with_string_commands() {
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    let handle = app.handle().clone();

    tauri::async_runtime::block_on(set_setting_bool(
        handle.clone(),
        "download.redownload_missing".to_owned(),
        true,
    ))
    .expect("set_setting_bool should succeed");
    let as_text = tauri::async_runtime::block_on(get_setting(
        handle.clone(),
        "download.redownload_missing".to_owned(),
    ))
    .expect("get_setting should succeed");
    assert_eq!(as_text.as_deref(), Some("1"));
}

/// A corrupted boolean row (hand-edited text) fails loudly through the
/// typed read (DbError::TypeMismatch as a readable command error),
/// never coerced to `false` — the consumer decides its fallback.
#[test]
fn ipc_typed_bool_read_rejects_mismatched_text() {
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    let handle = app.handle().clone();

    tauri::async_runtime::block_on(set_setting(
        handle.clone(),
        "download.redownload_missing".to_owned(),
        "maybe".to_owned(),
    ))
    .expect("set_setting should succeed");
    let error = tauri::async_runtime::block_on(get_setting_bool(
        handle,
        "download.redownload_missing".to_owned(),
    ))
    .expect_err("a corrupted row is rejected");
    assert!(
        !error.is_empty(),
        "the rejection carries a readable message"
    );
}

// ---------------------------------------------------------------------------
// T U.14 — the paste-history pair (the smart bar's history face)
// ---------------------------------------------------------------------------

/// The paste-history IPC pair round-trips through the exact command
/// call shape: a fresh install answers an empty list; recorded URLs
/// answer newest-first; a repeated URL floats to the head; the 11th
/// distinct URL caps the list at 10 (LRU truncation); a blank URL
/// records nothing. The `at` timestamps come from the command's clock,
/// so the assertions are over the URL order (the storage layer's own
/// tests pin the `at`-carrying shapes).
#[test]
fn ipc_paste_history_roundtrips_with_dedup_and_limit() {
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    let handle = app.handle().clone();

    let url = |name: &str| format!("https://v.douyin.com/{name}/");

    fn urls(entries: &[PasteHistoryEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.url.as_str()).collect()
    }

    let fresh = tauri::async_runtime::block_on(get_paste_history(handle.clone()))
        .expect("get_paste_history should succeed");
    assert!(fresh.is_empty(), "a fresh install stores no history");

    for name in ["a", "b", "c"] {
        tauri::async_runtime::block_on(record_paste_history(handle.clone(), url(name)))
            .expect("record_paste_history should succeed");
    }
    let stacked = tauri::async_runtime::block_on(get_paste_history(handle.clone()))
        .expect("get_paste_history should succeed");
    assert_eq!(
        urls(&stacked),
        vec![url("c").as_str(), url("b").as_str(), url("a").as_str()],
        "records stack newest-first"
    );

    // The repeated URL floats to the head, and the record's own answer
    // equals the follow-up read (no re-read needed by the renderer).
    let floated = tauri::async_runtime::block_on(record_paste_history(handle.clone(), url("a")))
        .expect("record_paste_history should succeed");
    assert_eq!(
        floated[0].url,
        url("a"),
        "the repeated URL floats to the head"
    );
    assert_eq!(
        urls(&floated),
        vec![url("a").as_str(), url("c").as_str(), url("b").as_str()]
    );
    let read_back = tauri::async_runtime::block_on(get_paste_history(handle.clone()))
        .expect("get_paste_history should succeed");
    assert_eq!(
        read_back, floated,
        "the record's answer equals the read-back"
    );

    // 8 more distinct URLs (11 distinct total) cap the list at 10 —
    // the oldest recorded entry (b) drops off.
    for index in 4..12 {
        tauri::async_runtime::block_on(record_paste_history(
            handle.clone(),
            url(&format!("d{index}")),
        ))
        .expect("record_paste_history should succeed");
    }
    let capped = tauri::async_runtime::block_on(get_paste_history(handle.clone()))
        .expect("get_paste_history should succeed");
    assert_eq!(
        capped.len(),
        lumicatch_lib::storage::paste_history::PASTE_HISTORY_LIMIT
    );
    assert_eq!(
        capped[0].url,
        url("d11"),
        "the newest record heads the list"
    );
    assert!(
        !capped.iter().any(|e| e.url == url("b")),
        "the oldest record dropped off the tail"
    );

    // A blank URL records nothing (the guard), answering the current
    // list unchanged.
    let blank =
        tauri::async_runtime::block_on(record_paste_history(handle.clone(), "   ".to_owned()))
            .expect("record_paste_history should succeed");
    assert_eq!(blank, capped, "a blank URL records nothing");
}
