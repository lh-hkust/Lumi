//! IPC-level tests for the library browse commands (T 2.8).
//!
//! The `#[tauri::command]` wrappers themselves are exercised — direct
//! call against tauri's mock runtime, no WebView involved (the
//! `ipc_settings` suite's pattern): the mock app manages an in-memory
//! `Arc<LibraryStore>` over a temp root, `tauri::async_runtime::block_on`
//! drives each command future. The store side's own behavior (filters,
//! search, pagination, counts) is pinned in `library_browse`; this suite
//! pins the command surface: the DTO shapes crossing the boundary, the
//! spawn_blocking plumbing, and the thumbnail read's INV-LIB-02 guard.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use base64::Engine as _;
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{LibraryQuery, LibraryStore, RegisterFile, RegisterInput};
use lumicatch_lib::storage::naming::{ListMode, WorkKind};
use lumicatch_lib::ui::library::{library_facets, query_library, read_library_file};
use tauri::Manager;

/// Unique temp directory guard (the sibling suites' pattern), plus a
/// sibling file OUTSIDE the root for the boundary test.
struct TempRoot {
    /// The scratch directory (the library root lives inside it).
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-ipc-lib-{}-{}-{}",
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

/// One seeded entry's spec.
struct Spec {
    platform: &'static str,
    author_id: &'static str,
    author_name: &'static str,
    mode: ListMode,
    media_type: WorkKind,
    title: &'static str,
}

/// Registers one entry (work id `w{index}`) from the spec.
fn register(store: &LibraryStore, index: usize, spec: &Spec, files: Vec<RegisterFile>) {
    let input = RegisterInput {
        platform: spec.platform.to_owned(),
        work_id: format!("w{index}"),
        author_name: spec.author_name.to_owned(),
        author_id: Some(spec.author_id.to_owned()),
        title: Some(spec.title.to_owned()),
        description: Some(format!("{} description", spec.title)),
        published_at: Some(1_700_000_000 + index as i64),
        media_type: spec.media_type,
        mode: Some(spec.mode),
        account_id: None,
        run_id: None,
        raw_json: None,
        actual_quality: None,
        watermarked: false,
        files,
    };
    store.register_work(&input).expect("the fixture registers");
}

/// The mock app managing an in-memory store over a temp root, seeded
/// with three entries and a cover file on the first.
fn app_with_library(label: &str) -> (tauri::App<tauri::test::MockRuntime>, TempRoot) {
    let tmp = TempRoot::new(label);
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    let cover = place(
        &root,
        "douyin/作者甲_a-1/post/w0/w0_cover.jpg",
        b"jpeg bytes",
    );
    let video = place(&root, "douyin/作者甲_a-1/post/w0/w0.mp4", b"video bytes");
    register(
        &store,
        0,
        &Spec {
            platform: "douyin",
            author_id: "a-1",
            author_name: "作者甲",
            mode: ListMode::Post,
            media_type: WorkKind::Video,
            title: "旅行日记",
        },
        vec![video, cover],
    );
    register(
        &store,
        1,
        &Spec {
            platform: "douyin",
            author_id: "a-1",
            author_name: "作者甲",
            mode: ListMode::Post,
            media_type: WorkKind::ImageGallery,
            title: "城市漫步",
        },
        vec![place(&root, "douyin/作者甲_a-1/post/w1/w1_1.jpg", b"img")],
    );
    register(
        &store,
        2,
        &Spec {
            platform: "tiktok",
            author_id: "a-2",
            author_name: "作者乙",
            mode: ListMode::Collect,
            media_type: WorkKind::Image,
            title: "Cooking",
        },
        vec![place(&root, "tiktok/作者乙_a-2/collect/w2/w2.jpg", b"img")],
    );

    let app = tauri::test::mock_app();
    app.manage(Arc::new(store));
    (app, tmp)
}

/// The "no filters" query shape.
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
        limit: 60,
    }
}

#[test]
fn ipc_query_library_answers_page_and_total() {
    let (app, _tmp) = app_with_library("query");

    // The douyin filter: total 2, the DTO fields the cards render.
    let page = tauri::async_runtime::block_on(query_library(
        app.handle().clone(),
        LibraryQuery {
            platform: Some("douyin".to_owned()),
            ..all()
        },
    ))
    .expect("the query command succeeds");
    assert_eq!(page.total, 2);
    assert_eq!(page.entries.len(), 2);
    let first = &page.entries[0]; // rowid DESC: w1 is the newest douyin entry
    assert_eq!(first.work_id, "w1");
    assert_eq!(first.title.as_deref(), Some("城市漫步"));
    assert_eq!(first.author_name, "作者甲");
    assert_eq!(first.media_type, "image_gallery");
    assert_eq!(first.mode.as_deref(), Some("post"));
    assert_eq!(first.files.len(), 1);

    // The search + filter stack crosses the boundary intact.
    let page = tauri::async_runtime::block_on(query_library(
        app.handle().clone(),
        LibraryQuery {
            search: Some("Cooking".to_owned()),
            ..all()
        },
    ))
    .expect("the query command succeeds");
    assert_eq!(page.total, 1);
    assert_eq!(page.entries[0].platform, "tiktok");
}

#[test]
fn ipc_library_facets_lists_filter_options() {
    let (app, _tmp) = app_with_library("facets");
    let facets = tauri::async_runtime::block_on(library_facets(app.handle().clone()))
        .expect("the facets command succeeds");
    assert_eq!(
        facets.platforms,
        vec!["douyin".to_owned(), "tiktok".to_owned()]
    );
    assert_eq!(facets.authors.len(), 2);
    assert!(facets
        .authors
        .iter()
        .any(|author| author.author_id == "a-1" && author.author_name == "作者甲"));
}

#[test]
fn ipc_read_library_file_serves_the_thumbnail_bytes() {
    let (app, tmp) = app_with_library("read");
    let root = tmp.root();

    // The cover of w0, read through the command.
    let answer = tauri::async_runtime::block_on(read_library_file(
        app.handle().clone(),
        "douyin/作者甲_a-1/post/w0/w0_cover.jpg".to_owned(),
    ))
    .expect("the file read succeeds");
    assert_eq!(answer.mime, "image/jpeg");
    assert_eq!(answer.path, "douyin/作者甲_a-1/post/w0/w0_cover.jpg");
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(answer.data.as_bytes())
        .expect("the payload is base64");
    assert_eq!(
        decoded,
        fs::read(root.join("douyin/作者甲_a-1/post/w0/w0_cover.jpg")).unwrap()
    );
}

#[test]
fn ipc_read_library_file_refuses_paths_outside_the_root() {
    let (app, tmp) = app_with_library("boundary");
    // A file that exists OUTSIDE the library root (INV-LIB-02).
    let outside = tmp.base.join("outside.jpg");
    fs::write(&outside, b"outside bytes").unwrap();

    let error = tauri::async_runtime::block_on(read_library_file(
        app.handle().clone(),
        "../outside.jpg".to_owned(),
    ))
    .expect_err("the escape must be refused");
    assert_eq!(error.code, "disk_error");
    assert!(
        error.message.contains("outside the library root"),
        "the refusal names the INV-LIB-02 rule: {}",
        error.message
    );

    // An absolute path smuggling attempt: joins replace the base, the
    // guard still refuses (or the file simply does not exist — either
    // way no bytes leave the root).
    let outcome = tauri::async_runtime::block_on(read_library_file(
        app.handle().clone(),
        "C:/Windows/notepad.exe".to_owned(),
    ));
    assert!(outcome.is_err(), "an absolute path must never serve bytes");
}

#[test]
fn ipc_read_library_file_missing_file_answers_readable_error() {
    let (app, _tmp) = app_with_library("missing");
    let error = tauri::async_runtime::block_on(read_library_file(
        app.handle().clone(),
        "douyin/作者甲_a-1/post/w0/nope.jpg".to_owned(),
    ))
    .expect_err("the missing file must be refused");
    assert_eq!(error.code, "disk_error");
    assert!(
        error.message.contains("missing on disk"),
        "the refusal names the missing file: {}",
        error.message
    );
}
