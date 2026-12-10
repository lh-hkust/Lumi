//! L2/L3 suite for the manifest import (T 3.9 / FR-LB-06, J6 steps
//! 2–3) — the recovery direction manifest → SQLite.
//!
//! Every acceptance scenario of FR-LB-06 runs here, offline, over an
//! in-memory SQLite plus a temp library root with a real manifest
//! file and real files (the `library_storage` suite's fixture style):
//!
//! * **A1** — the same manifest imported twice leaves the entry count
//!   unchanged (INV-LIB-04).
//! * **A2** — a manifest with damaged lines skips them, reports their
//!   1-based line numbers, and imports the rest.
//! * **A3** — a manifest that grew imports exactly the new works.
//!
//! Plus the restore report's file-check half (matched / missing /
//! observed sizes), the `external: true` marker and field mapping of
//! imported entries, the first-writer-wins arbitration against a live
//! registration, and the projection round-trip (import → rebuild →
//! byte-identical lines) that keeps INV-LIB-03 whole.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::import::{import_manifest, ImportReport};
use lumicatch_lib::storage::library::{LibraryQuery, LibraryStore, RegisterFile, RegisterInput};
use lumicatch_lib::storage::manifest::{ManifestRecord, MANIFEST_FILE_NAME};
use lumicatch_lib::storage::naming::{ListMode, WorkKind};

/// Unique temp directory guard (the sibling suites' pattern).
struct TempRoot {
    /// The scratch directory (the library root lives inside it).
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-import-{}-{}-{}",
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

/// One hand-written record for work `n` under `douyin`, its files in
/// the work directory `w{n}`.
fn record_of(n: u64, names: &[&str]) -> ManifestRecord {
    ManifestRecord {
        date: Some("2024-02-07".to_string()),
        platform: "douyin".to_string(),
        work_id: n.to_string(),
        author_name: "作者甲".to_string(),
        author_id: Some("sec-1".to_string()),
        desc: Some(format!("作品 {n} 的描述")),
        media_type: "video".to_string(),
        actual_quality: Some("1080p".to_string()),
        watermarked: Some(false),
        tags: Vec::new(),
        file_names: names.iter().map(|name| (*name).to_string()).collect(),
        file_paths: vec![format!("douyin/作者甲_sec-1/post/w{n}/")],
        publish_timestamp: Some(1_707_292_800 + n as i64),
        recorded_at: format!("2026-12-0{n}T10:00:00Z"),
    }
}

/// Places one file under the root; returns its root-relative path.
fn place(root: &Path, relative: &str, bytes: &[u8]) -> String {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
    fs::write(&path, bytes).unwrap();
    relative.to_string()
}

/// Writes the manifest file with the given line texts.
fn write_manifest(root: &Path, lines: &[String]) {
    let text = lines.concat();
    fs::write(root.join(MANIFEST_FILE_NAME), text).unwrap();
}

/// The library page's empty-probe (entry count).
fn total(store: &LibraryStore) -> i64 {
    store
        .query_library(&LibraryQuery {
            platform: None,
            author_id: None,
            mode: None,
            media_type: None,
            search: None,
            tags: Vec::new(),
            tag_match: None,
            group_id: None,
            offset: 0,
            limit: 1,
        })
        .unwrap()
        .total
}

/// A registration input for the same key space as the fixture records
/// (for the first-writer-wins test).
fn registration(n: u64, files: Vec<RegisterFile>) -> RegisterInput {
    RegisterInput {
        platform: "douyin".to_string(),
        work_id: n.to_string(),
        author_name: "作者甲".to_string(),
        author_id: Some("sec-1".to_string()),
        title: Some("注册标题".to_string()),
        description: Some("注册描述".to_string()),
        published_at: Some(1_707_292_800),
        media_type: WorkKind::Video,
        mode: Some(ListMode::Post),
        account_id: None,
        run_id: None,
        raw_json: None,
        actual_quality: None,
        watermarked: false,
        files,
    }
}

// ---------------------------------------------------------------------------
// FR-LB-06-A1 — idempotent import (INV-LIB-04)
// ---------------------------------------------------------------------------

#[test]
fn importing_the_same_manifest_twice_keeps_the_entry_count() {
    let tmp = TempRoot::new("a1");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    for n in 1..=3 {
        place(
            &root,
            &format!("douyin/作者甲_sec-1/post/w{n}/v{n}.mp4"),
            b"video",
        );
        place(
            &root,
            &format!("douyin/作者甲_sec-1/post/w{n}/v{n}_cover.jpg"),
            b"cover",
        );
    }
    let lines: Vec<String> = (1..=3)
        .map(|n| record_of(n, &[&format!("v{n}.mp4"), &format!("v{n}_cover.jpg")]).to_line())
        .collect();
    write_manifest(&root, &lines);

    let first = import_manifest(&store, &root).unwrap();
    assert_eq!(first.imported, 3);
    assert_eq!(first.skipped, 0);
    assert_eq!(first.matched_files, 6);
    assert!(first.missing_files.is_empty());
    assert_eq!(total(&store), 3);

    // INV-LIB-04: the second pass creates nothing — entry count stays.
    let second = import_manifest(&store, &root).unwrap();
    assert_eq!(second.imported, 0);
    assert_eq!(second.skipped, 3);
    assert_eq!(total(&store), 3, "A1: 库条目数不变");
}

// ---------------------------------------------------------------------------
// FR-LB-06-A2 — damaged lines skipped with line numbers (J6-E)
// ---------------------------------------------------------------------------

#[test]
fn damaged_lines_are_skipped_and_reported_by_line_number() {
    let tmp = TempRoot::new("a2");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    for n in 1..=5 {
        place(
            &root,
            &format!("douyin/作者甲_sec-1/post/w{n}/v{n}.mp4"),
            b"video",
        );
    }
    // 7 lines: the 3rd and the 6th are damaged (JSONL damage only
    // affects its own line).
    let lines: Vec<String> = vec![
        record_of(1, &["v1.mp4"]).to_line(),
        record_of(2, &["v2.mp4"]).to_line(),
        "{\"date\": \"2024-02-07\", \"platform\": \"do\n".to_string(), // torn line
        record_of(3, &["v3.mp4"]).to_line(),
        record_of(4, &["v4.mp4"]).to_line(),
        "not json at all\n".to_string(),
        record_of(5, &["v5.mp4"]).to_line(),
    ];
    write_manifest(&root, &lines);

    let report = import_manifest(&store, &root).unwrap();
    assert_eq!(report.imported, 5, "the intact lines all import");
    assert_eq!(report.bad_lines, vec![3, 6], "A2: 坏行行号出现在报告");
    assert_eq!(report.skipped, 0);

    // The works around the damage imported successfully.
    assert!(store.lookup("douyin", "3").unwrap().is_some());
    assert!(store.lookup("douyin", "5").unwrap().is_some());
    assert_eq!(total(&store), 5);
}

// ---------------------------------------------------------------------------
// FR-LB-06-A3 — incremental import
// ---------------------------------------------------------------------------

#[test]
fn a_manifest_that_grew_imports_only_the_new_works() {
    let tmp = TempRoot::new("a3");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    for n in 1..=5 {
        place(
            &root,
            &format!("douyin/作者甲_sec-1/post/w{n}/v{n}.mp4"),
            b"video",
        );
    }
    write_manifest(
        &root,
        &(1..=3)
            .map(|n| record_of(n, &[&format!("v{n}.mp4")]).to_line())
            .collect::<Vec<_>>(),
    );
    let first = import_manifest(&store, &root).unwrap();
    assert_eq!(first.imported, 3);

    // The manifest gains 2 lines (the append-only projection of two
    // more registrations on the old machine).
    write_manifest(
        &root,
        &(1..=5)
            .map(|n| record_of(n, &[&format!("v{n}.mp4")]).to_line())
            .collect::<Vec<_>>(),
    );
    let second = import_manifest(&store, &root).unwrap();
    assert_eq!(second.imported, 2, "A3: 仅新增 10 条（此处 2 条）");
    assert_eq!(second.skipped, 3);
    assert_eq!(total(&store), 5);
}

// ---------------------------------------------------------------------------
// The imported entry's shape (external marker, field mapping)
// ---------------------------------------------------------------------------

#[test]
fn imported_entries_carry_the_external_marker_and_the_line_facts() {
    let tmp = TempRoot::new("a1-fields");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();
    place(&root, "douyin/作者甲_sec-1/post/w7/v7.mp4", b"video");
    write_manifest(&root, &[record_of(7, &["v7.mp4"]).to_line()]);

    import_manifest(&store, &root).unwrap();

    let entry = store.lookup("douyin", "7").unwrap().expect("imported");
    assert!(entry.external, "INV-LIB-02 的导入标记（external: true）");
    assert_eq!(
        entry.recorded_at, "2026-12-07T10:00:00Z",
        "recorded_at 原样保留"
    );
    assert_eq!(entry.author_name, "作者甲");
    assert_eq!(entry.author_id.as_deref(), Some("sec-1"));
    assert_eq!(entry.description.as_deref(), Some("作品 7 的描述"));
    assert_eq!(entry.title, None, "行格式不含标题——浏览回退到描述");
    assert_eq!(entry.media_type, WorkKind::Video);
    assert_eq!(entry.mode, Some(ListMode::Post));
    assert_eq!(entry.published_at, Some(1_707_292_807));
    assert_eq!(entry.actual_quality.as_deref(), Some("1080p"));
    assert!(!entry.watermarked);
    assert_eq!(
        entry.files,
        vec![lumicatch_lib::storage::library::StoredFile {
            path: "douyin/作者甲_sec-1/post/w7/v7.mp4".to_string(),
            size: 5, // "video".len() — the observed disk size
        }]
    );
}

// ---------------------------------------------------------------------------
// The restore report's file check (matched / missing / sizes)
// ---------------------------------------------------------------------------

#[test]
fn missing_files_are_listed_and_recorded_with_the_zero_sentinel() {
    let tmp = TempRoot::new("missing");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    // Work 1 complete; work 2 lost its cover; work 3 lost everything.
    place(&root, "douyin/作者甲_sec-1/post/w1/v1.mp4", b"video");
    place(&root, "douyin/作者甲_sec-1/post/w1/v1_cover.jpg", b"cover");
    place(&root, "douyin/作者甲_sec-1/post/w2/v2.mp4", b"video");
    write_manifest(
        &root,
        &[
            record_of(1, &["v1.mp4", "v1_cover.jpg"]).to_line(),
            record_of(2, &["v2.mp4", "v2_cover.jpg"]).to_line(),
            record_of(3, &["v3.mp4"]).to_line(),
        ],
    );

    let report: ImportReport = import_manifest(&store, &root).unwrap();
    assert_eq!(report.imported, 3, "the index recovers regardless");
    assert_eq!(report.matched_files, 3);
    let missing: Vec<&str> = report
        .missing_files
        .iter()
        .map(|file| file.path.as_str())
        .collect();
    assert_eq!(
        missing,
        vec![
            "douyin/作者甲_sec-1/post/w2/v2_cover.jpg",
            "douyin/作者甲_sec-1/post/w3/v3.mp4",
        ],
        "J6 step 3 的缺失清单（含作品归属）"
    );
    assert_eq!(report.missing_files[0].work_id, "2");
    assert_eq!(report.missing_files[0].author_name, "作者甲");

    // Missing files record the zero sentinel ("never observed").
    let two = store.lookup("douyin", "2").unwrap().unwrap();
    assert_eq!(two.files[0].size, 5, "the present file keeps its size");
    assert_eq!(two.files[1].size, 0, "the missing file was never observed");
}

// ---------------------------------------------------------------------------
// First writer wins against a live registration
// ---------------------------------------------------------------------------

#[test]
fn an_existing_live_registration_wins_over_the_imported_line() {
    let tmp = TempRoot::new("first-writer");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    // The fresh-install state before import: the root's manifest (from
    // the old machine) carries its line, SQLite is still empty, and a
    // new collection has already registered the same key live (its own
    // line appended after the old one).
    let file = root.join("douyin/作者甲_sec-1/post/w1/live.mp4");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"live bytes").unwrap();
    place(&root, "douyin/作者甲_sec-1/post/w1/v1.mp4", b"video");
    write_manifest(&root, &[record_of(1, &["v1.mp4"]).to_line()]);

    let size = fs::metadata(&file).unwrap().len();
    store
        .register_work(&registration(1, vec![RegisterFile { path: file, size }]))
        .unwrap();
    let before = store.lookup("douyin", "1").unwrap().unwrap();
    let manifest_before = fs::read(root.join(MANIFEST_FILE_NAME)).unwrap();

    let report = import_manifest(&store, &root).unwrap();
    assert_eq!(report.imported, 0);
    // Both lines for the key skip: the old machine's and the live
    // registration's own (the reinstall debris rebuild sweeps; the
    // import's INV-LIB-04 arbitration absorbs it either way).
    assert_eq!(report.skipped, 2, "the stored entry wins — nothing written");

    let after = store.lookup("douyin", "1").unwrap().unwrap();
    assert_eq!(after, before, "the stored entry is untouched");
    assert_eq!(
        fs::read(root.join(MANIFEST_FILE_NAME)).unwrap(),
        manifest_before,
        "the manifest is untouched (INV-LIB-03)"
    );
}

// ---------------------------------------------------------------------------
// The projection round-trip: import → rebuild → byte-identical lines
// ---------------------------------------------------------------------------

#[test]
fn rebuild_after_import_regenerates_the_original_lines() {
    let tmp = TempRoot::new("round-trip");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    for n in 1..=3 {
        place(
            &root,
            &format!("douyin/作者甲_sec-1/post/w{n}/v{n}.mp4"),
            b"video",
        );
        place(
            &root,
            &format!("douyin/作者甲_sec-1/post/w{n}/v{n}_cover.jpg"),
            b"cover",
        );
    }
    let original: String = (1..=3)
        .map(|n| record_of(n, &[&format!("v{n}.mp4"), &format!("v{n}_cover.jpg")]).to_line())
        .collect();
    fs::write(root.join(MANIFEST_FILE_NAME), &original).unwrap();

    import_manifest(&store, &root).unwrap();
    let rebuild = store.rebuild_manifest().unwrap();
    assert_eq!(rebuild.entries, 3);

    // The projection of the imported index is byte-identical to the
    // manifest the import consumed (INV-LIB-03/04 coherence: import
    // preserved `recorded_at` and the file list, so the projection
    // round-trips).
    let after = fs::read_to_string(root.join(MANIFEST_FILE_NAME)).unwrap();
    assert_eq!(after, original);
}

// ---------------------------------------------------------------------------
// The import never appends manifest lines of its own
// ---------------------------------------------------------------------------

#[test]
fn importing_writes_sqlite_only_never_appends() {
    let tmp = TempRoot::new("no-append");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();
    place(&root, "douyin/作者甲_sec-1/post/w9/v9.mp4", b"video");
    let original = record_of(9, &["v9.mp4"]).to_line();
    fs::write(root.join(MANIFEST_FILE_NAME), &original).unwrap();

    import_manifest(&store, &root).unwrap();

    // Still exactly the one line the manifest carried — the import
    // must not duplicate it (INV-LIB-03's one-line-per-work shape).
    assert_eq!(
        fs::read_to_string(root.join(MANIFEST_FILE_NAME)).unwrap(),
        original
    );
    assert_eq!(total(&store), 1);
}

// ---------------------------------------------------------------------------
// The import of a manifest from another directory (外部库)
// ---------------------------------------------------------------------------

#[test]
fn an_external_manifest_imports_with_missing_files_reported() {
    let tmp = TempRoot::new("external");
    let root = tmp.root();
    // The manifest lives in a sibling directory (an external library
    // copied from another machine), its files NOT under this root.
    let external = tmp.base.join("old-library");
    fs::create_dir_all(external.join("douyin/作者甲_sec-1/post/w1")).unwrap();
    fs::write(
        external.join("douyin/作者甲_sec-1/post/w1/v1.mp4"),
        b"video",
    )
    .unwrap();
    let manifest_path = external.join(MANIFEST_FILE_NAME);
    fs::write(&manifest_path, record_of(1, &["v1.mp4"]).to_line()).unwrap();

    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();
    let report = import_manifest(&store, &manifest_path).unwrap();
    assert_eq!(report.imported, 1);
    assert_eq!(
        report.matched_files, 1,
        "the files exist next to the manifest"
    );
    assert!(report.missing_files.is_empty());

    // The entry is external (INV-LIB-02's exception): its files live
    // outside the current library root, so the verify half reports
    // them missing — the report the import's own file check gave,
    // relative to the manifest's library.
    let entry = store.lookup("douyin", "1").unwrap().unwrap();
    assert!(entry.external);
    assert!(!root.join(&entry.files[0].path).is_file());
}
