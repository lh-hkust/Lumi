//! IPC-level tests for the library entry detail command (T U.17b /
//! FR-LB-12, the detail panel's data).
//!
//! The `#[tauri::command]` wrapper is exercised the way `ipc_library`
//! exercises the browse trio: a direct call against tauri's mock runtime,
//! no WebView, `tauri::async_runtime::block_on` driving the command
//! future over an in-memory store and a temp library root seeded through
//! the real `register_work` contract.
//!
//! Scenarios pinned here (the detail panel's data side):
//!
//! * **FR-LB-12 (J8 step 2b)** — the answer carries the entry's fresh
//!   projection (metadata, tags, groups) and each registered file's
//!   presence, in the recorded order.
//! * **FR-LB-12-A3 (data side)** — a file deleted after registration
//!   answers `on_disk_size: None`; the entry and its other files still
//!   answer — the panel has everything it needs to name what is missing.
//! * **Hostile** — a key nothing is registered under answers the stable
//!   `entry_not_found` code (the entry left the library behind the UI).
//! * **FR-LB-12-N1** — on a 1000-entry library the command answers in
//!   under 100 ms wherever the entry sits: it reads one entry and probes
//!   that entry's files, never the library.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{LibraryStore, RegisterFile, RegisterInput};
use lumicatch_lib::storage::naming::{ListMode, WorkKind};
use lumicatch_lib::storage::organize::{add_entries_to_group, create_group, tag_entries, EntryKey};
use lumicatch_lib::ui::library::library_entry_detail;
use tauri::Manager;

/// The panel's response budget (NFR-FLW-01, the browse suites'
/// `RESPONSE_BUDGET`): the Rust read must answer inside this.
const RESPONSE_BUDGET: Duration = Duration::from_millis(100);

/// Unique temp directory guard (the sibling suites' pattern).
struct TempRoot {
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-ipc-lib-detail-{}-{}-{}",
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

/// One placed file under `root`, as a registration file.
fn place(root: &std::path::Path, relative: &str, bytes: &[u8]) -> RegisterFile {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
    fs::write(&path, bytes).unwrap();
    RegisterFile {
        size: bytes.len() as u64,
        path,
    }
}

/// Registers one entry (work id `w{index}`) carrying `files`.
fn register(store: &LibraryStore, index: usize, kind: WorkKind, files: Vec<RegisterFile>) {
    let input = RegisterInput {
        platform: "douyin".to_owned(),
        work_id: format!("w{index}"),
        author_name: "阿澈".to_owned(),
        author_id: Some("a-1".to_owned()),
        title: Some(format!("旅行日记 {index}")),
        description: Some("一条收藏描述".to_owned()),
        published_at: Some(1_700_000_000 + index as i64),
        media_type: kind,
        mode: Some(ListMode::Post),
        account_id: None,
        run_id: None,
        raw_json: None,
        actual_quality: None,
        watermarked: false,
        files,
    };
    store.register_work(&input).expect("the fixture registers");
}

/// The mock app managing an in-memory store over a temp root holding one
/// video entry (a video and a cover) and one gallery entry (three
/// pictures).
fn app_with_library(label: &str) -> (tauri::App<tauri::test::MockRuntime>, TempRoot) {
    let tmp = TempRoot::new(label);
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();
    register(
        &store,
        0,
        WorkKind::Video,
        vec![
            place(&root, "douyin/阿澈_a-1/post/w0/w0.mp4", b"video bytes"),
            place(
                &root,
                "douyin/阿澈_a-1/post/w0/w0_cover.jpg",
                b"cover bytes",
            ),
        ],
    );
    register(
        &store,
        1,
        WorkKind::ImageGallery,
        vec![
            place(&root, "douyin/阿澈_a-1/post/w1/w1_1.jpg", b"page one"),
            place(&root, "douyin/阿澈_a-1/post/w1/w1_2.jpg", b"page two"),
            place(&root, "douyin/阿澈_a-1/post/w1/w1_3.jpg", b"page three"),
        ],
    );
    let app = tauri::test::mock_app();
    app.manage(Arc::new(store));
    (app, tmp)
}

/// Asks the command for one entry.
fn detail(
    app: &tauri::App<tauri::test::MockRuntime>,
    platform: &str,
    work_id: &str,
) -> Result<
    lumicatch_lib::storage::library::LibraryEntryDetail,
    lumicatch_lib::ui::acquisition::CommandError,
> {
    tauri::async_runtime::block_on(library_entry_detail(
        app.handle().clone(),
        platform.to_owned(),
        work_id.to_owned(),
    ))
}

#[test]
fn ipc_entry_detail_answers_the_entry_its_tags_and_groups_and_each_file() {
    let (app, _tmp) = app_with_library("detail");

    // The entry carries a tag and sits in a group (the organize surface's
    // own writes — this suite only reads them back).
    let store = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    let key = EntryKey {
        platform: "douyin".to_owned(),
        work_id: "w0".to_owned(),
    };
    tag_entries(&store, "灵感", std::slice::from_ref(&key)).unwrap();
    let group = create_group(&store, "旅行合集").unwrap();
    add_entries_to_group(&store, group.id, &[key]).unwrap();

    let answer = detail(&app, "douyin", "w0").expect("the detail command succeeds");

    // The entry: the browse DTO's own fields, read fresh.
    assert_eq!(answer.entry.work_id, "w0");
    assert_eq!(answer.entry.title.as_deref(), Some("旅行日记 0"));
    assert_eq!(answer.entry.media_type, "video");
    assert_eq!(answer.entry.tags, vec!["灵感".to_owned()]);
    assert_eq!(answer.entry.groups, vec![group.id]);

    // The files, in the recorded order, each present with its size.
    assert_eq!(answer.files.len(), 2);
    assert_eq!(answer.files[0].path, "douyin/阿澈_a-1/post/w0/w0.mp4");
    assert_eq!(answer.files[0].listed_size, 11);
    assert_eq!(answer.files[0].on_disk_size, Some(11));
    assert_eq!(answer.files[1].path, "douyin/阿澈_a-1/post/w0/w0_cover.jpg");
    assert_eq!(answer.files[1].on_disk_size, Some(11));

    // The gallery entry lists its three pages in order.
    let gallery = detail(&app, "douyin", "w1").expect("the gallery answers");
    let paths: Vec<&str> = gallery
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "douyin/阿澈_a-1/post/w1/w1_1.jpg",
            "douyin/阿澈_a-1/post/w1/w1_2.jpg",
            "douyin/阿澈_a-1/post/w1/w1_3.jpg",
        ]
    );
    assert!(gallery.files.iter().all(|file| file.on_disk_size.is_some()));
}

#[test]
fn ipc_entry_detail_flags_a_file_deleted_after_registration() {
    // FR-LB-12-A3's data side (J8-E): the user deletes a file outside the
    // app, then opens the card.
    let (app, tmp) = app_with_library("missing");
    fs::remove_file(tmp.root().join("douyin/阿澈_a-1/post/w0/w0.mp4")).unwrap();

    let answer = detail(&app, "douyin", "w0").expect("a missing file is not a command failure");

    // The entry and its file list still answer: the panel can name the
    // missing file. Only the deleted file reads as absent.
    assert_eq!(answer.entry.work_id, "w0");
    assert_eq!(answer.files.len(), 2);
    assert_eq!(answer.files[0].path, "douyin/阿澈_a-1/post/w0/w0.mp4");
    assert_eq!(
        answer.files[0].on_disk_size, None,
        "the deleted video is absent"
    );
    assert_eq!(answer.files[0].listed_size, 11, "the recorded size is kept");
    assert_eq!(
        answer.files[1].on_disk_size,
        Some(11),
        "the cover is still there"
    );
}

#[test]
fn ipc_entry_detail_of_an_unregistered_key_answers_entry_not_found() {
    let (app, _tmp) = app_with_library("not-found");
    let error = detail(&app, "douyin", "w404").expect_err("an unknown key is refused");
    assert_eq!(error.code, "entry_not_found");
    // Another platform's namespace is a different key.
    let error = detail(&app, "tiktok", "w0").expect_err("the key is platform-scoped");
    assert_eq!(error.code, "entry_not_found");
}

// ---------------------------------------------------------------------------
// FR-LB-12-N1 — the 1000-entry library + the ≤100ms budget
// ---------------------------------------------------------------------------

/// Seeds `count` entries the way the browse suites do (two files each),
/// through the real registration contract.
fn seed_thousand(store: &LibraryStore, root: &std::path::Path, count: usize) {
    for index in 0..count {
        let directory = format!("douyin/author_a-{}/post/w{index}", index % 8);
        register(
            store,
            index,
            if index % 2 == 0 {
                WorkKind::Video
            } else {
                WorkKind::ImageGallery
            },
            vec![
                place(root, &format!("{directory}/w{index}.mp4"), b"video bytes"),
                place(
                    root,
                    &format!("{directory}/w{index}_cover.jpg"),
                    b"cover bytes",
                ),
            ],
        );
    }
}

#[test]
fn ipc_entry_detail_on_a_thousand_entry_library_is_under_budget() {
    // FR-LB-12-N1: 1000 entries, then the detail of entries at the top,
    // the middle and the bottom of the registration order — each inside
    // the budget, measured on the command call itself.
    let tmp = TempRoot::new("thousand");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();
    seed_thousand(&store, &root, 1000);
    let app = tauri::test::mock_app();
    app.manage(Arc::new(store));

    for work_id in ["w0", "w500", "w999"] {
        let start = Instant::now();
        let answer = detail(&app, "douyin", work_id).expect("the detail command succeeds");
        let elapsed = start.elapsed();
        assert_eq!(answer.entry.work_id, work_id);
        assert_eq!(answer.files.len(), 2);
        assert!(
            elapsed < RESPONSE_BUDGET,
            "the detail of {work_id} took {elapsed:?}, over the {RESPONSE_BUDGET:?} budget"
        );
    }
}
