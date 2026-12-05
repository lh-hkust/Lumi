//! IPC-level tests for the J6 recovery commands (T 3.9): the
//! `#[tauri::command]` wrappers themselves, direct-called against
//! tauri's mock runtime, no WebView involved (the `ipc_library` /
//! `ipc_settings` suites' pattern). The store side's own behavior
//! (idempotency, bad lines, classification, disposal) is pinned in
//! `library_import` / `library_verify`; this suite pins the command
//! surface: the DTO shapes crossing the boundary, the
//! `spawn_blocking` plumbing, the detection offer's three inputs
//! (manifest present / library empty / dismissal marker), the
//! 补下 switch write, and the error codes the report dialog keys its
//! copy on.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use lumicatch_lib::core::acquisition::options::setting_keys::REDOWNLOAD_MISSING;
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{LibraryStore, RegisterFile, RegisterInput};
use lumicatch_lib::storage::manifest::{ManifestRecord, MANIFEST_FILE_NAME};
use lumicatch_lib::storage::naming::{ListMode, WorkKind};
use lumicatch_lib::storage::settings::SettingsStore;
use lumicatch_lib::ui::recovery::{
    detect_restore_offer, import_manifest, redownload_missing, register_orphan, verify_library,
    RESTORE_DISMISSED_SETTING_KEY,
};
use tauri::Manager;

/// Unique temp directory guard (the sibling suites' pattern).
struct TempRoot {
    /// The scratch directory (the library root lives inside it).
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-ipc-recovery-{}-{}-{}",
            label,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&base).expect("create the scratch directory");
        Self { base }
    }

    /// The library root (inside the scratch directory).
    fn root(&self) -> PathBuf {
        let root = self.base.join("collections");
        fs::create_dir_all(&root).expect("create the library root");
        root
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// One hand-written manifest record (the import suites' shape).
fn record_of(n: u64) -> ManifestRecord {
    ManifestRecord {
        date: Some("2024-02-07".to_string()),
        platform: "douyin".to_string(),
        work_id: n.to_string(),
        author_name: "作者甲".to_string(),
        author_id: Some("sec-1".to_string()),
        desc: Some("描述".to_string()),
        media_type: "video".to_string(),
        actual_quality: None,
        watermarked: Some(false),
        tags: Vec::new(),
        file_names: vec![format!("v{n}.mp4")],
        file_paths: vec![format!("douyin/作者甲_sec-1/post/w{n}/")],
        publish_timestamp: Some(1_707_292_800),
        recorded_at: format!("2026-12-0{n}T10:00:00Z"),
    }
}

/// Places one file under the root.
fn place(root: &Path, relative: &str, bytes: &[u8]) {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
    fs::write(&path, bytes).unwrap();
}

/// Registers one work through the store (the fixture's live entry).
fn register(store: &LibraryStore, root: &Path, n: u64) {
    let path = place_back(root, n);
    let size = fs::metadata(&path).unwrap().len();
    let input = RegisterInput {
        platform: "douyin".to_string(),
        work_id: n.to_string(),
        author_name: "作者甲".to_string(),
        author_id: Some("sec-1".to_string()),
        title: Some("标题".to_string()),
        description: None,
        published_at: Some(1_707_292_800),
        media_type: WorkKind::Video,
        mode: Some(ListMode::Post),
        account_id: None,
        run_id: None,
        raw_json: None,
        actual_quality: None,
        watermarked: false,
        files: vec![RegisterFile { path, size }],
    };
    store.register_work(&input).expect("the fixture registers");
}

/// Places work n's file, returning its path.
fn place_back(root: &Path, n: u64) -> PathBuf {
    let relative = format!("douyin/作者甲_sec-1/post/w{n}/v{n}.mp4");
    let path = root.join(&relative);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, format!("video {n}").as_bytes()).unwrap();
    path
}

/// The mock app managing an in-memory store over a temp root plus an
/// in-memory settings store.
fn app_with_library(label: &str) -> (tauri::App<tauri::test::MockRuntime>, TempRoot) {
    let tmp = TempRoot::new(label);
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();
    let app = tauri::test::mock_app();
    app.manage(Arc::new(store));
    app.manage(SettingsStore::open_in_memory().expect("in-memory settings"));
    (app, tmp)
}

// ---------------------------------------------------------------------------
// detect_restore_offer — J6 step 1
// ---------------------------------------------------------------------------

#[test]
fn the_offer_needs_a_manifest_an_empty_library_and_no_dismissal() {
    // Empty root, no manifest: nothing to offer.
    let (app, tmp) = app_with_library("offer-none");
    let offer = tauri::async_runtime::block_on(detect_restore_offer(app.handle().clone())).unwrap();
    assert!(!offer.available);
    assert_eq!(offer.manifest_path, None);

    // The manifest appears (the old machine's root) → the fork offers.
    fs::write(tmp.root().join(MANIFEST_FILE_NAME), record_of(1).to_line()).unwrap();
    let offer = tauri::async_runtime::block_on(detect_restore_offer(app.handle().clone())).unwrap();
    assert!(offer.available, "J6 step 1: 首启空库检测到 manifest");
    let path = offer.manifest_path.expect("the detected path echoes");
    assert!(path.ends_with("manifest.jsonl"));

    // The library stops being empty (a live registration) → no offer.
    register(app.state::<Arc<LibraryStore>>().inner(), &tmp.root(), 42);
    let offer = tauri::async_runtime::block_on(detect_restore_offer(app.handle().clone())).unwrap();
    assert!(!offer.available, "a non-empty library never re-offers");
}

#[test]
fn the_fresh_start_choice_dismisses_the_offer_until_reset() {
    let (app, tmp) = app_with_library("offer-dismissed");
    fs::write(tmp.root().join(MANIFEST_FILE_NAME), record_of(1).to_line()).unwrap();

    // The 全新开始 marker persists (the settings pair's own command
    // writes it — the page's fresh-start action).
    let settings = app.state::<SettingsStore>();
    settings
        .set_bool(RESTORE_DISMISSED_SETTING_KEY, true)
        .unwrap();
    let offer = tauri::async_runtime::block_on(detect_restore_offer(app.handle().clone())).unwrap();
    assert!(!offer.available, "全新开始后不再主动引导");

    // The manifest is still there (echoed), the entry point stays.
    assert!(offer.manifest_path.is_some());

    // Resetting the marker re-arms the offer (a still-empty library).
    settings
        .set_bool(RESTORE_DISMISSED_SETTING_KEY, false)
        .unwrap();
    let offer = tauri::async_runtime::block_on(detect_restore_offer(app.handle().clone())).unwrap();
    assert!(offer.available);
}

// ---------------------------------------------------------------------------
// import_manifest — J6 steps 2–3
// ---------------------------------------------------------------------------

#[test]
fn the_import_command_reports_over_the_boundary() {
    let (app, tmp) = app_with_library("import-cmd");
    let root = tmp.root();
    place(&root, "douyin/作者甲_sec-1/post/w1/v1.mp4", b"video 1");
    let manifest = root.join(MANIFEST_FILE_NAME);
    fs::write(
        &manifest,
        format!("{}{}\n", record_of(1).to_line(), "{\"torn"),
    )
    .unwrap();

    // `manifest_path: None` → the library root's own manifest.
    let report = tauri::async_runtime::block_on(import_manifest(app.handle().clone(), None))
        .expect("the import succeeds");
    assert_eq!(report.imported, 1);
    assert_eq!(report.bad_lines, vec![2]);
    assert_eq!(report.matched_files, 1);
    assert!(report.manifest_path.ends_with("manifest.jsonl"));

    // An explicit path (the file itself) answers the same report.
    let report = tauri::async_runtime::block_on(import_manifest(
        app.handle().clone(),
        Some(manifest.to_string_lossy().to_string()),
    ))
    .unwrap();
    assert_eq!(report.imported, 0, "INV-LIB-04 over IPC: the repeat skips");
    assert_eq!(report.skipped, 1);
}

#[test]
fn a_missing_manifest_answers_its_own_error_code() {
    let (app, _tmp) = app_with_library("import-missing");
    let error = tauri::async_runtime::block_on(import_manifest(app.handle().clone(), None))
        .expect_err("no manifest at the root");
    assert_eq!(error.code, "manifest_missing");
}

// ---------------------------------------------------------------------------
// verify_library — FR-LB-08
// ---------------------------------------------------------------------------

#[test]
fn the_verify_command_reports_missing_and_orphans() {
    let (app, tmp) = app_with_library("verify-cmd");
    let root = tmp.root();
    let store = app.state::<Arc<LibraryStore>>().inner().clone();
    register(&store, &root, 1);
    // The file disappears; an orphan appears.
    fs::remove_file(root.join("douyin/作者甲_sec-1/post/w1/v1.mp4")).unwrap();
    place(
        &root,
        "douyin/作者乙_sec-2/post/2024-01-02_孤儿_999/2024-01-02_孤儿_999.mp4",
        b"orphan",
    );

    let report = tauri::async_runtime::block_on(verify_library(app.handle().clone())).unwrap();
    assert_eq!(report.entries_checked, 1);
    assert_eq!(report.missing.len(), 1);
    assert_eq!(report.missing[0].work_id, "1");
    assert_eq!(report.orphans.len(), 1);
    assert_eq!(
        report.orphans[0].directory,
        "douyin/作者乙_sec-2/post/2024-01-02_孤儿_999"
    );
}

// ---------------------------------------------------------------------------
// redownload_missing — the 补下 switch (FR-LB-08-H1's action half)
// ---------------------------------------------------------------------------

#[test]
fn the_redownload_action_persists_the_setting() {
    let (app, _tmp) = app_with_library("redownload-cmd");
    let settings = app.state::<SettingsStore>();

    // Off by default (the options source's documented default).
    assert_eq!(settings.get_bool(REDOWNLOAD_MISSING).unwrap(), None);

    let outcome = tauri::async_runtime::block_on(redownload_missing(app.handle().clone())).unwrap();
    assert!(outcome.enabled);

    // The T 2.5 fork's own key is what the action wrote — the next
    // spawned run reads exactly this row.
    assert_eq!(
        settings.get_bool(REDOWNLOAD_MISSING).unwrap(),
        Some(true),
        "补下 = redownload_missing 开（T 2.5 判重分叉）"
    );
}

// ---------------------------------------------------------------------------
// register_orphan — the 登记孤儿 disposal
// ---------------------------------------------------------------------------

#[test]
fn the_register_orphan_command_registers_and_answers_the_outcome() {
    let (app, tmp) = app_with_library("orphan-cmd");
    let root = tmp.root();
    let directory = "douyin/作者乙_sec-2/post/2024-01-02_孤儿_999";
    place(
        &root,
        &format!("{directory}/2024-01-02_孤儿_999.mp4"),
        b"orphan",
    );

    let outcome =
        tauri::async_runtime::block_on(register_orphan(app.handle().clone(), directory.to_owned()))
            .unwrap();
    assert_eq!(
        outcome,
        lumicatch_lib::storage::verify::OrphanOutcome::Created
    );
    assert!(app
        .state::<Arc<LibraryStore>>()
        .inner()
        .lookup("douyin", "999")
        .unwrap()
        .is_some());

    // A bad shape answers its own code (the dialog's inline copy).
    let error = tauri::async_runtime::block_on(register_orphan(
        app.handle().clone(),
        "not/a/shape".to_owned(),
    ))
    .expect_err("not a work directory");
    assert_eq!(error.code, "orphan_shape");
}
