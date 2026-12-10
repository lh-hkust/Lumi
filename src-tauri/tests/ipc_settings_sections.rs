//! IPC-level tests for the settings the lit-up settings sections write
//! (T U.15, UX-R1-09).
//!
//! The settings page rests on one contract: **the keys the UI writes over
//! IPC are the keys the engine reads**. `tests/ipc_settings.rs` pins the
//! generic command round trips; this suite pins the section-level ones —
//! every write goes through the exact `#[tauri::command]` the renderer
//! calls, and every read goes through the engine's own read path (a
//! fresh connection on the same database file, so each case is also the
//! "survives a restart" half of FR-SH-11-A1):
//!
//! * the content section's `download.*` rows → `SettingsOptionsSource`
//!   (the global defaults a task samples at creation);
//! * the download section's `download.concurrency` → `throttle::persisted_limit`
//!   (the startup apply) and the live gate;
//! * `download.redownload_missing` → the per-run `redownload_missing` read;
//! * the general section's `shell.close_behavior` row (the close-time
//!   reader is `app::tray`, whose parse table its own unit tests pin);
//! * the read-only `get_library_directory` (the engine's resolved root).
//!
//! Direct calls against tauri's mock runtime, no WebView involved — the
//! `ipc_settings.rs` pattern. On Windows the mock runtime links `muda`,
//! whose dialog code requires comctl32 v6; `build.rs` embeds the
//! Common-Controls manifest into test executables for exactly this reason.

use lumicatch_lib::core::acquisition::options::setting_keys;
use lumicatch_lib::core::acquisition::task::TaskModelStore;
use lumicatch_lib::core::acquisition::throttle::{persisted_limit, CONCURRENCY_SETTING_KEY};
use lumicatch_lib::core::acquisition::{
    ContentSwitches, DownloadOptions, OptionsSource, QualityChoice, SettingsOptionsSource,
    WorkEngine,
};
use lumicatch_lib::platform::AdapterRegistry;
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use lumicatch_lib::storage::naming::DEFAULT_TEMPLATE;
use lumicatch_lib::storage::settings::SettingsStore;
use lumicatch_lib::ui::settings::{
    get_concurrency_limit, get_library_directory, get_setting, set_concurrency_limit, set_setting,
    set_setting_bool,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::Manager;

// ---------------------------------------------------------------------------
// The engine-side keys the frontend mirrors (compile-time agreement)
// ---------------------------------------------------------------------------

/// The frontend's download-defaults bindings (T U.15) — the TS twin of
/// `options::setting_keys`, read as text so a renamed key on either side
/// fails this suite instead of silently disconnecting a settings switch
/// from the engine (the same compile-time pin the tray puts on the
/// locale files). Path anchor: moving `src/lib/download-defaults.ts`
/// without updating this include fails the build.
const TS_DOWNLOAD_DEFAULTS: &str = include_str!("../../src/lib/download-defaults.ts");

/// The frontend's settings-page model — the TS twin of the concurrency
/// and close-behavior keys.
const TS_SETTINGS_MODEL: &str = include_str!("../../src/settings.ts");

/// The recovery bindings — the download section's redownload switch reuses
/// the report page's existing pair, so that key's frontend home is here.
const TS_RECOVERY: &str = include_str!("../../src/lib/recovery.ts");

/// The general section's close-behavior key (`app::tray::CLOSE_BEHAVIOR_KEY`
/// is crate-private; the spelling here is the documented contract).
const CLOSE_BEHAVIOR_KEY: &str = "shell.close_behavior";

/// Every `download.*` key the content and download sections write must be
/// spelled identically in the frontend bindings and the engine: the
/// settings switches are only real because both sides address one row.
#[test]
fn frontend_setting_keys_match_the_engine_constants() {
    for key in [
        setting_keys::VIDEO,
        setting_keys::COVER,
        setting_keys::MUSIC,
        setting_keys::AVATAR,
        setting_keys::METADATA_JSON,
        setting_keys::QUALITY,
        setting_keys::NAMING_TEMPLATE,
    ] {
        assert!(
            TS_DOWNLOAD_DEFAULTS.contains(&format!("\"{key}\"")),
            "the frontend bindings must spell the engine key `{key}` verbatim"
        );
    }
    assert!(
        TS_RECOVERY.contains(&format!("\"{}\"", setting_keys::REDOWNLOAD_MISSING)),
        "the recovery bindings must spell the engine key `{}` verbatim",
        setting_keys::REDOWNLOAD_MISSING
    );
    assert!(
        TS_SETTINGS_MODEL.contains(&format!("\"{CONCURRENCY_SETTING_KEY}\"")),
        "the frontend model must spell the engine key `{CONCURRENCY_SETTING_KEY}` verbatim"
    );
    assert!(
        TS_SETTINGS_MODEL.contains(&format!("\"{CLOSE_BEHAVIOR_KEY}\"")),
        "the frontend model must spell the close-behavior key `{CLOSE_BEHAVIOR_KEY}` verbatim"
    );
}

// ---------------------------------------------------------------------------
// Helpers (the `ipc_settings.rs` shapes, private to this suite)
// ---------------------------------------------------------------------------

static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A unique temp database path (parallel tests never share a file).
fn temp_db_path(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!(
        "lumicatch-ipc-sections-{label}-{}-{}.db",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ))
}

/// Removes a test database and its WAL sidecars on drop.
struct Guard(PathBuf);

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

/// A mock app whose managed store is a file-backed database — what the
/// renderer's IPC calls land on.
fn file_app(db_path: &Path) -> tauri::App<tauri::test::MockRuntime> {
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open(db_path).expect("file-backed store"));
    app
}

/// Reads the global defaults through the engine's own read path over a
/// **second connection** on the same file — the next process's view.
fn engine_defaults(db_path: &Path) -> DownloadOptions {
    let source = SettingsOptionsSource::new(SettingsStore::open(db_path).expect("reopen store"));
    source.defaults().expect("the engine reads its defaults")
}

/// The per-run `redownload_missing` read over a fresh connection.
fn engine_redownload_missing(db_path: &Path) -> bool {
    let source = SettingsStore::open(db_path).expect("reopen store");
    SettingsOptionsSource::new(source)
        .redownload_missing()
        .expect("the engine reads the redownload switch")
}

/// A defaults source that always answers the default options — the
/// engine needs one, this suite never samples it.
struct FixedSource;

impl OptionsSource for FixedSource {
    fn defaults(&self) -> Result<DownloadOptions, lumicatch_lib::storage::database::DbError> {
        Ok(DownloadOptions::default())
    }
}

/// A minimal real engine over in-memory stores (no adapters registered —
/// these commands never run a download), rooted at a temp library
/// directory the returned guard removes on drop.
fn minimal_engine() -> (Arc<WorkEngine>, PathBuf, TempDirGuard) {
    let downloader =
        StreamingDownloader::with_client(loopback_client(), DownloaderConfig::default());
    let library_dir = std::env::temp_dir().join(format!(
        "lumicatch-ipc-sections-lib-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&library_dir).expect("the temp library dir creates");
    let guard = TempDirGuard(library_dir.clone());
    let library = LibraryStore::new(
        Database::open_in_memory().expect("in-memory db"),
        library_dir.clone(),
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
    (engine, library_dir, guard)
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

/// Removes the engine's temp library root on drop.
struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// ---------------------------------------------------------------------------
// The content section: the five switches, the quality, the template
// ---------------------------------------------------------------------------

/// A fresh install stores no `download.*` row: the engine's defaults are
/// exactly the documented fresh-install snapshot (FR-DL-08-A1), read
/// through the engine's own path.
#[test]
fn ipc_fresh_store_gives_the_engine_the_fresh_install_defaults() {
    let db_path = temp_db_path("fresh");
    let _cleanup = Guard(db_path.clone());
    let app = file_app(&db_path);
    let handle = app.handle().clone();

    for key in [
        setting_keys::VIDEO,
        setting_keys::COVER,
        setting_keys::QUALITY,
        setting_keys::NAMING_TEMPLATE,
    ] {
        let stored = tauri::async_runtime::block_on(get_setting(handle.clone(), key.to_owned()))
            .expect("get_setting should succeed");
        assert_eq!(stored, None, "a fresh install stores no `{key}` row");
    }

    assert_eq!(engine_defaults(&db_path), DownloadOptions::fresh_install());
}

/// Every content switch the settings page writes through
/// `set_setting_bool` is the value the engine's global defaults answer —
/// the next task created without explicit options samples exactly it.
#[test]
fn ipc_content_switches_reach_the_engine_defaults() {
    let db_path = temp_db_path("switches");
    let _cleanup = Guard(db_path.clone());
    {
        let app = file_app(&db_path);
        let handle = app.handle().clone();
        for (key, value) in [
            (setting_keys::VIDEO, false),
            (setting_keys::COVER, true),
            (setting_keys::MUSIC, true),
            (setting_keys::AVATAR, true),
            (setting_keys::METADATA_JSON, true),
        ] {
            tauri::async_runtime::block_on(set_setting_bool(handle.clone(), key.to_owned(), value))
                .expect("set_setting_bool should succeed");
        }
    }

    let defaults = engine_defaults(&db_path);
    assert_eq!(
        defaults.switches,
        ContentSwitches {
            video: false,
            cover: true,
            music: true,
            avatar: true,
            metadata_json: true,
        },
        "the engine reads back every switch the UI wrote"
    );
    // The write takes effect both ways: flipping one back lands too.
    let app = file_app(&db_path);
    tauri::async_runtime::block_on(set_setting_bool(
        app.handle().clone(),
        setting_keys::COVER.to_owned(),
        false,
    ))
    .expect("set_setting_bool should succeed");
    assert!(!engine_defaults(&db_path).switches.cover);
}

/// The quality tier and the naming template the content section writes
/// through `set_setting` reach the engine's defaults verbatim.
#[test]
fn ipc_quality_and_template_reach_the_engine_defaults() {
    let db_path = temp_db_path("quality-template");
    let _cleanup = Guard(db_path.clone());
    let app = file_app(&db_path);
    let handle = app.handle().clone();

    tauri::async_runtime::block_on(set_setting(
        handle.clone(),
        setting_keys::QUALITY.to_owned(),
        "720p".to_owned(),
    ))
    .expect("set_setting should succeed");
    tauri::async_runtime::block_on(set_setting(
        handle.clone(),
        setting_keys::NAMING_TEMPLATE.to_owned(),
        "{date}_{author}_{id}".to_owned(),
    ))
    .expect("set_setting should succeed");

    let defaults = engine_defaults(&db_path);
    assert_eq!(
        defaults.quality,
        QualityChoice::Preferred("720p".to_owned())
    );
    assert_eq!(defaults.naming_template, "{date}_{author}_{id}");
    // The switches are untouched by the string writes.
    assert_eq!(defaults.switches, ContentSwitches::default());
}

/// A corrupted row (hand-edited text) must not break task creation: the
/// engine's read path falls back to the documented default for that one
/// key, exactly as before the settings UI existed.
#[test]
fn ipc_corrupted_content_rows_fall_back_in_the_engine() {
    let db_path = temp_db_path("corrupted");
    let _cleanup = Guard(db_path.clone());
    let app = file_app(&db_path);
    let handle = app.handle().clone();

    tauri::async_runtime::block_on(set_setting(
        handle.clone(),
        setting_keys::COVER.to_owned(),
        "maybe".to_owned(),
    ))
    .expect("set_setting should succeed");
    // A blank template degrades to the default template, and the
    // case-insensitive "Highest" spelling means the highest tier.
    tauri::async_runtime::block_on(set_setting(
        handle.clone(),
        setting_keys::NAMING_TEMPLATE.to_owned(),
        "   ".to_owned(),
    ))
    .expect("set_setting should succeed");
    tauri::async_runtime::block_on(set_setting(
        handle.clone(),
        setting_keys::QUALITY.to_owned(),
        "Highest".to_owned(),
    ))
    .expect("set_setting should succeed");

    let defaults = engine_defaults(&db_path);
    assert!(
        !defaults.switches.cover,
        "the corrupted switch reads as its default"
    );
    assert_eq!(defaults.naming_template, DEFAULT_TEMPLATE);
    assert_eq!(defaults.quality, QualityChoice::Highest);
}

// ---------------------------------------------------------------------------
// The download section: concurrency, redownload-missing, the library root
// ---------------------------------------------------------------------------

/// The `redownload_missing` switch the download section writes is the
/// value the engine's **per-run** read answers — over a fresh connection,
/// so the flip survives a restart (FR-LB-07-H1's "flip the setting, the
/// behavior follows").
#[test]
fn ipc_redownload_missing_reaches_the_engine_read() {
    let db_path = temp_db_path("redownload");
    let _cleanup = Guard(db_path.clone());
    assert!(
        !engine_redownload_missing(&db_path),
        "a fresh install answers the documented default (off)"
    );

    let app = file_app(&db_path);
    let handle = app.handle().clone();
    tauri::async_runtime::block_on(set_setting_bool(
        handle.clone(),
        setting_keys::REDOWNLOAD_MISSING.to_owned(),
        true,
    ))
    .expect("set_setting_bool should succeed");
    assert!(engine_redownload_missing(&db_path));

    tauri::async_runtime::block_on(set_setting_bool(
        handle,
        setting_keys::REDOWNLOAD_MISSING.to_owned(),
        false,
    ))
    .expect("set_setting_bool should succeed");
    assert!(!engine_redownload_missing(&db_path));
}

/// The concurrency the download section sets through
/// `set_concurrency_limit` lands in a file-backed store and is the value
/// the **startup apply** reads back (`persisted_limit`) — a restart runs
/// with the limit the user chose.
#[test]
fn ipc_concurrency_limit_persists_for_the_startup_apply() {
    let db_path = temp_db_path("concurrency");
    let _cleanup = Guard(db_path.clone());
    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open(&db_path).expect("file-backed store"));
    let (engine, _library_dir, _guard) = minimal_engine();
    app.manage(engine);
    let handle = app.handle().clone();

    assert_eq!(
        get_concurrency_limit(handle.clone()).expect("the current limit reads"),
        Some(3),
        "the fresh engine runs the spec default"
    );
    tauri::async_runtime::block_on(set_concurrency_limit(handle.clone(), 5))
        .expect("the legal limit lands");
    assert_eq!(
        get_concurrency_limit(handle.clone()).expect("the current limit reads"),
        Some(5),
        "the live gate moved"
    );

    let reopened = SettingsStore::open(&db_path).expect("reopen store");
    assert_eq!(
        persisted_limit(&reopened),
        Some(5),
        "the startup apply reads the stored limit"
    );
}

/// The read-only library-location command answers the engine's resolved
/// root — the same directory the reveal commands resolve against — and
/// `None` only when no engine is managed (the frontend's "unavailable"
/// note; a wiring fault, never a made-up path).
#[test]
fn ipc_library_directory_answers_the_engine_root() {
    let bare = tauri::test::mock_app();
    bare.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    assert_eq!(
        get_library_directory(bare.handle().clone()).expect("the command answers"),
        None,
        "without an engine there is no root to report"
    );

    let app = tauri::test::mock_app();
    app.manage(SettingsStore::open_in_memory().expect("in-memory store"));
    let (engine, library_dir, _guard) = minimal_engine();
    app.manage(engine);
    assert_eq!(
        get_library_directory(app.handle().clone()).expect("the command answers"),
        Some(library_dir.display().to_string()),
        "the command answers the engine's own root, verbatim"
    );
}

// ---------------------------------------------------------------------------
// The general section: the close-behavior row
// ---------------------------------------------------------------------------

/// The close behavior the general section writes through the generic
/// string command survives a restart: a fresh install stores no row (the
/// close-time reader's documented default, hide), and a stored `exit` /
/// `hide` reads back verbatim over a new connection.
#[test]
fn ipc_close_behavior_persists_across_store_instances() {
    let db_path = temp_db_path("close-behavior");
    let _cleanup = Guard(db_path.clone());

    let app = file_app(&db_path);
    let fresh = tauri::async_runtime::block_on(get_setting(
        app.handle().clone(),
        CLOSE_BEHAVIOR_KEY.to_owned(),
    ))
    .expect("get_setting should succeed");
    assert_eq!(fresh, None, "a fresh install stores no close-behavior row");

    for value in ["exit", "hide"] {
        let app = file_app(&db_path);
        tauri::async_runtime::block_on(set_setting(
            app.handle().clone(),
            CLOSE_BEHAVIOR_KEY.to_owned(),
            value.to_owned(),
        ))
        .expect("set_setting should succeed");

        let reopened = file_app(&db_path);
        let stored = tauri::async_runtime::block_on(get_setting(
            reopened.handle().clone(),
            CLOSE_BEHAVIOR_KEY.to_owned(),
        ))
        .expect("get_setting should succeed");
        assert_eq!(
            stored.as_deref(),
            Some(value),
            "the choice survives a restart"
        );
    }
}
