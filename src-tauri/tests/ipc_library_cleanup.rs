//! IPC-level tests for the library cleanup commands (T 4.8 / FR-LB-09).
//!
//! The `#[tauri::command]` wrappers themselves are exercised — direct
//! call against tauri's mock runtime, no WebView involved (the
//! `ipc_library_organize` suite's pattern): the mock app manages an
//! in-memory `Arc<LibraryStore>` over a temp root, and
//! `tauri::async_runtime::block_on` drives each command future. The
//! store side's behavior is pinned in `library_cleanup`; this suite pins
//! the command surface: the DTO shapes crossing the boundary (the
//! frontend normalizers' contract), the stable error codes a refusal
//! answers with, and the async + `spawn_blocking` plumbing — the command
//! future completes on the async runtime with the SQLite and file work
//! off it, which is what keeps a fifty-entry removal from freezing the
//! UI (FR-LB-09-A2).

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{LibraryQuery, LibraryStore, RegisterFile, RegisterInput};
use lumicatch_lib::storage::manifest::MANIFEST_FILE_NAME;
use lumicatch_lib::storage::naming::{ListMode, WorkKind};
use lumicatch_lib::storage::organize::{tag_entries, EntryKey};
use lumicatch_lib::ui::cleanup::{delete_library_orphan, remove_library_entries};
use lumicatch_lib::ui::library::query_library;
use tauri::Manager;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Unique scratch directory guard (the sibling suites' pattern).
struct TempRoot {
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-ipc-cleanup-{}-{}-{}",
            label,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&base).expect("create the scratch directory");
        Self { base }
    }

    fn root(&self) -> PathBuf {
        self.base.join("collections")
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

/// Registers entry `w{index}` with one real file under the root.
fn register(store: &LibraryStore, root: &std::path::Path, index: usize) {
    let path = root.join(format!("douyin/a-1/post/w{index}/w{index}.mp4"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"video bytes").unwrap();
    store
        .register_work(&RegisterInput {
            platform: "douyin".to_owned(),
            work_id: format!("w{index}"),
            author_name: "甲作者".to_owned(),
            author_id: Some("a-1".to_owned()),
            title: Some(format!("作品 {index}")),
            description: None,
            published_at: Some(1_700_000_000 + index as i64),
            media_type: WorkKind::Video,
            mode: Some(ListMode::Post),
            account_id: None,
            run_id: None,
            raw_json: None,
            actual_quality: None,
            watermarked: false,
            files: vec![RegisterFile { size: 11, path }],
        })
        .expect("the fixture registers");
}

/// The mock app managing an in-memory store over a temp root with
/// `count` entries; answers the app handle and the directory guard.
fn app_with_library(
    label: &str,
    count: usize,
) -> (tauri::AppHandle<tauri::test::MockRuntime>, TempRoot) {
    let tmp = TempRoot::new(label);
    let root = tmp.root();
    fs::create_dir_all(&root).unwrap();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();
    for index in 0..count {
        register(&store, &root, index);
    }
    let app = tauri::test::mock_app();
    app.manage(Arc::new(store));
    (app.handle().clone(), tmp)
}

/// The key of entry `w{index}`.
fn key(index: usize) -> EntryKey {
    EntryKey {
        platform: "douyin".to_owned(),
        work_id: format!("w{index}"),
    }
}

/// A query over no filters.
fn all() -> LibraryQuery {
    LibraryQuery {
        platform: None,
        author_id: None,
        mode: None,
        media_type: None,
        search: None,
        tags: Vec::new(),
        tag_match: None,
        group_id: None,
        offset: 0,
        limit: 200,
    }
}

#[test]
fn ipc_removal_crosses_the_boundary_with_its_outcome_dto() {
    let (app, tmp) = app_with_library("removal", 3);
    let store = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    tag_entries(&store, "灵感", &[key(0), key(1)]).unwrap();

    // Remove two entries with their files: the outcome DTO carries the
    // three counts (the frontend normalizer's contract).
    let outcome = tauri::async_runtime::block_on(remove_library_entries(
        app.clone(),
        vec![key(0), key(1)],
        true,
    ))
    .unwrap();
    assert_eq!(outcome.removed, 2);
    assert_eq!(outcome.links_removed, 2);
    assert_eq!(outcome.files_deleted, 2);
    let json = serde_json::to_value(outcome).unwrap();
    assert_eq!(json["removed"], 2);
    assert_eq!(json["links_removed"], 2);
    assert_eq!(json["files_deleted"], 2);
    assert_eq!(json.as_object().map(|object| object.len()), Some(3));

    // The browse reflects the removal; the files and the work
    // directories are gone; the Manifest keeps every line.
    let page = tauri::async_runtime::block_on(query_library(app.clone(), all())).unwrap();
    assert_eq!(page.total, 1);
    assert_eq!(page.entries[0].work_id, "w2");
    assert!(!tmp.root().join("douyin/a-1/post/w0").exists());
    assert!(!tmp.root().join("douyin/a-1/post/w1").exists());
    assert!(tmp.root().join("douyin/a-1/post/w2/w2.mp4").is_file());
    let manifest = fs::read_to_string(tmp.root().join(MANIFEST_FILE_NAME)).unwrap();
    assert_eq!(manifest.lines().count(), 3);

    // The files-kept variant: the record goes, the file stays.
    let outcome =
        tauri::async_runtime::block_on(remove_library_entries(app.clone(), vec![key(2)], false))
            .unwrap();
    assert_eq!(outcome.files_deleted, 0);
    assert!(tmp.root().join("douyin/a-1/post/w2/w2.mp4").is_file());
    let page = tauri::async_runtime::block_on(query_library(app.clone(), all())).unwrap();
    assert_eq!(page.total, 0);
}

/// FR-LB-09-A2's command half: fifty entries removed through one async
/// command call — the future completes on the async runtime with the
/// blocking SQLite and file work dispatched off it.
#[test]
fn ipc_fifty_entries_remove_through_one_async_command() {
    let (app, tmp) = app_with_library("fifty", 50);
    let keys: Vec<EntryKey> = (0..50).map(key).collect();

    let outcome =
        tauri::async_runtime::block_on(remove_library_entries(app.clone(), keys, true)).unwrap();
    assert_eq!(outcome.removed, 50);
    assert_eq!(outcome.files_deleted, 50);
    let page = tauri::async_runtime::block_on(query_library(app.clone(), all())).unwrap();
    assert_eq!(page.total, 0);
    assert!(!tmp.root().join("douyin/a-1/post").exists());
    let manifest = fs::read_to_string(tmp.root().join(MANIFEST_FILE_NAME)).unwrap();
    assert_eq!(manifest.lines().count(), 50);
}

#[test]
fn ipc_removal_refusals_answer_their_stable_codes() {
    let (app, _tmp) = app_with_library("refusals", 2);
    let stale = EntryKey {
        platform: "douyin".to_owned(),
        work_id: "w-missing".to_owned(),
    };

    // A stale key refuses the whole call.
    let error = tauri::async_runtime::block_on(remove_library_entries(
        app.clone(),
        vec![key(0), stale],
        true,
    ))
    .expect_err("a stale key must be refused");
    assert_eq!(error.code, "entry_not_found");
    assert!(
        error.message.contains("w-missing"),
        "the log side names the key: {}",
        error.message
    );
    // An empty selection is refused.
    let error =
        tauri::async_runtime::block_on(remove_library_entries(app.clone(), Vec::new(), false))
            .expect_err("an empty selection must be refused");
    assert_eq!(error.code, "empty_selection");
    // Nothing was applied by either refusal.
    let page = tauri::async_runtime::block_on(query_library(app.clone(), all())).unwrap();
    assert_eq!(page.total, 2);
}

#[test]
fn ipc_orphan_deletion_crosses_the_boundary_and_refuses_bad_paths() {
    let (app, tmp) = app_with_library("orphan", 1);
    // A stray, unregistered file beside the registered one.
    let stray = "douyin/a-1/post/w0/notes.txt";
    fs::write(tmp.root().join(stray), b"stray").unwrap();

    let outcome = tauri::async_runtime::block_on(delete_library_orphan(
        app.clone(),
        "douyin/a-1/post/w0".to_owned(),
    ))
    .unwrap();
    assert_eq!(outcome.files_deleted, 1);
    assert_eq!(serde_json::to_value(outcome).unwrap()["files_deleted"], 1);
    assert!(!tmp.root().join(stray).exists());
    assert!(tmp.root().join("douyin/a-1/post/w0/w0.mp4").is_file());
    let page = tauri::async_runtime::block_on(query_library(app.clone(), all())).unwrap();
    assert_eq!(page.total, 1, "the registered entry survives");

    // Escaping and unknown paths answer the stable code.
    for directory in ["../escape", "douyin/absent"] {
        let error = tauri::async_runtime::block_on(delete_library_orphan(
            app.clone(),
            directory.to_owned(),
        ))
        .expect_err("an unusable path must be refused");
        assert_eq!(error.code, "orphan_invalid", "{directory}");
    }
}
