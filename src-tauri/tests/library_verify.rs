//! L2/L3 suite for the library verify / reconcile (T 3.9 / FR-LB-08,
//! 库与账号模型 §1.3) — SQLite ↔ disk.
//!
//! Every acceptance scenario of FR-LB-08 runs here, offline, over an
//! in-memory SQLite plus a temp library root whose directory tree the
//! fixture builds with real registrations, real deletions, real
//! tampered bytes, and real unregistered files (the task's 对账
//! fixture: a missing/orphan mixed directory tree):
//!
//! * **A1** — two hand-deleted files mark their two entries missing,
//!   and a tampered file's size difference is reported (listed vs
//!   found).
//! * **A2** — an unregistered file in the tree marks an orphan group.
//! * **H1's storage half** — the 补下 cycle: a deleted file re-lands
//!   at its deterministic path (what the next task execution's
//!   redownload does, driven by the `redownload_missing` switch the
//!   report page's action enables — the IPC-level command test pins
//!   the switch write), and the re-verify clears the missing count.
//!
//! Plus the scan's exemptions (the Manifest and `.part` files are not
//! orphans), the import's size-`0` sentinel (a present file with a
//! never-observed size is not a mismatch), and the 登记孤儿 disposal
//! (a real `register_work` with the metadata recovered from the
//! directory shape — the Manifest line lands, the orphan group
//! clears, and a repeat registration is `Skipped`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{LibraryStore, RegisterFile, RegisterInput, RegisterOutcome};
use lumicatch_lib::storage::manifest::MANIFEST_FILE_NAME;
use lumicatch_lib::storage::naming::{ListMode, WorkKind};
use lumicatch_lib::storage::verify::{register_orphan, verify_library, OrphanError, OrphanOutcome};

/// Unique temp directory guard (the sibling suites' pattern).
struct TempRoot {
    /// The scratch directory (the library root lives inside it).
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-verify-{}-{}-{}",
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

/// Places one file under the root.
fn place(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

/// Registers one work (work id `n`, one file at the given path) — the
/// real `register_work`, so the entry and its Manifest line are the
/// production shapes.
fn register(store: &LibraryStore, n: u64, relative: &str, bytes: &[u8], root: &Path) {
    let path = place(root, relative, bytes);
    let size = fs::metadata(&path).unwrap().len();
    let input = RegisterInput {
        platform: "douyin".to_string(),
        work_id: n.to_string(),
        author_name: "作者甲".to_string(),
        author_id: Some("sec-1".to_string()),
        title: Some(format!("标题 {n}")),
        description: Some("描述".to_string()),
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
    assert_eq!(
        store.register_work(&input).unwrap(),
        RegisterOutcome::Created
    );
}

// ---------------------------------------------------------------------------
// FR-LB-08-A1 — missing entries + size differences
// ---------------------------------------------------------------------------

#[test]
fn deleted_files_mark_their_entries_missing_and_sizes_report() {
    let tmp = TempRoot::new("a1");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    register(
        &store,
        1,
        "douyin/作者甲_sec-1/post/w1/v1.mp4",
        b"video one",
        &root,
    );
    register(
        &store,
        2,
        "douyin/作者甲_sec-1/post/w2/v2.mp4",
        b"video two",
        &root,
    );
    register(
        &store,
        3,
        "douyin/作者甲_sec-1/post/w3/v3.mp4",
        b"video three!!",
        &root,
    );

    // A clean pass first: everything agrees.
    let clean = verify_library(&store).unwrap();
    assert!(clean.is_clean());
    assert_eq!(clean.entries_checked, 3);
    assert_eq!(clean.files_checked, 3);

    // 手工删除 2 个文件 → 2 条目标记 missing。
    fs::remove_file(root.join("douyin/作者甲_sec-1/post/w1/v1.mp4")).unwrap();
    fs::remove_file(root.join("douyin/作者甲_sec-1/post/w2/v2.mp4")).unwrap();
    // The third file is tampered: fewer bytes than recorded.
    fs::write(root.join("douyin/作者甲_sec-1/post/w3/v3.mp4"), b"short").unwrap();

    let report = verify_library(&store).unwrap();
    assert_eq!(report.missing.len(), 2, "A1: 2 条目标记 missing");
    let missing_keys: Vec<(&str, &str)> = report
        .missing
        .iter()
        .map(|entry| (entry.platform.as_str(), entry.work_id.as_str()))
        .collect();
    assert_eq!(missing_keys, vec![("douyin", "1"), ("douyin", "2")]);
    assert_eq!(
        report.missing[0].files,
        vec!["douyin/作者甲_sec-1/post/w1/v1.mp4".to_string()]
    );
    assert_eq!(
        report.missing[1].files,
        vec!["douyin/作者甲_sec-1/post/w2/v2.mp4".to_string()]
    );
    assert_eq!(report.missing[0].author_name, "作者甲");

    // 大小差异可报: the tampered file, listed vs found.
    assert_eq!(report.size_mismatches.len(), 1);
    let mismatch = &report.size_mismatches[0];
    assert_eq!(mismatch.work_id, "3");
    assert_eq!(mismatch.path, "douyin/作者甲_sec-1/post/w3/v3.mp4");
    assert_eq!(mismatch.listed, 13, "\"video three!!\".len()");
    assert_eq!(mismatch.found, 5, "\"short\".len()");
    assert!(report.orphans.is_empty());
}

// ---------------------------------------------------------------------------
// FR-LB-08-A2 — orphan files
// ---------------------------------------------------------------------------

#[test]
fn unregistered_files_mark_orphan_groups() {
    let tmp = TempRoot::new("a2");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    register(
        &store,
        1,
        "douyin/作者甲_sec-1/post/w1/v1.mp4",
        b"video",
        &root,
    );

    // 目录放入 1 个未登记文件 — a work-directory-shaped tree no entry
    // records.
    place(
        &root,
        "douyin/作者乙_sec-2/post/2024-01-02_孤儿作品_999/2024-01-02_孤儿作品_999.mp4",
        b"orphan bytes",
    );

    let report = verify_library(&store).unwrap();
    assert_eq!(report.orphans.len(), 1, "A2: 标记 orphan");
    assert_eq!(
        report.orphans[0].directory,
        "douyin/作者乙_sec-2/post/2024-01-02_孤儿作品_999"
    );
    assert_eq!(
        report.orphans[0].files,
        vec![
            "douyin/作者乙_sec-2/post/2024-01-02_孤儿作品_999/2024-01-02_孤儿作品_999.mp4"
                .to_string()
        ]
    );
    assert!(report.missing.is_empty());
}

// ---------------------------------------------------------------------------
// The scan's exemptions: manifest.jsonl and .part files
// ---------------------------------------------------------------------------

#[test]
fn the_manifest_and_part_files_are_not_orphans() {
    let tmp = TempRoot::new("exemptions");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    register(
        &store,
        1,
        "douyin/作者甲_sec-1/post/w1/v1.mp4",
        b"video",
        &root,
    );
    // register_work wrote the root's manifest; a crashed download left
    // a .part behind.
    place(&root, "douyin/作者甲_sec-1/post/w1/v2.mp4.part", b"partial");

    let report = verify_library(&store).unwrap();
    assert!(report.orphans.is_empty(), "manifest 与 .part 均不计入孤儿");
    assert!(report.is_clean());
}

// ---------------------------------------------------------------------------
// The imported size-0 sentinel: present + never observed ≠ mismatch
// ---------------------------------------------------------------------------

#[test]
fn a_present_file_with_the_zero_sentinel_is_not_a_size_mismatch() {
    let tmp = TempRoot::new("sentinel");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    // Import a manifest whose file is missing (size 0 recorded), then
    // the file appears — the redownload's landing, or the file simply
    // being restored: present, size never claimed, no mismatch.
    let manifest = concat!(
        "{\"date\":\"2024-02-07\",\"platform\":\"douyin\",\"work_id\":\"7\",",
        "\"author_name\":\"作者甲\",\"author_id\":\"sec-1\",\"desc\":\"d\",",
        "\"media_type\":\"video\",\"file_names\":[\"v7.mp4\"],",
        "\"file_paths\":[\"douyin/作者甲_sec-1/post/w7/\"],",
        "\"publish_timestamp\":1707292800,\"recorded_at\":\"2026-12-01T10:00:00Z\"}\n"
    );
    fs::write(root.join(MANIFEST_FILE_NAME), manifest).unwrap();
    lumicatch_lib::storage::import::import_manifest(&store, &root).unwrap();
    place(
        &root,
        "douyin/作者甲_sec-1/post/w7/v7.mp4",
        b"re-landed bytes",
    );

    let report = verify_library(&store).unwrap();
    assert!(report.missing.is_empty(), "the file is present");
    assert!(
        report.size_mismatches.is_empty(),
        "recorded 0 = never observed, not a claim"
    );
}

// ---------------------------------------------------------------------------
// 登记孤儿 disposal (FR-LB-08's register action)
// ---------------------------------------------------------------------------

#[test]
fn register_orphan_creates_the_entry_and_clears_the_group() {
    let tmp = TempRoot::new("register-orphan");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    let directory = "douyin/作者乙_sec-2/post/2024-01-02_孤儿作品_999";
    place(
        &root,
        &format!("{directory}/2024-01-02_孤儿作品_999.mp4"),
        b"orphan video",
    );
    place(
        &root,
        &format!("{directory}/2024-01-02_孤儿作品_999_cover.jpg"),
        b"jpeg",
    );

    let outcome = register_orphan(&store, directory).unwrap();
    assert_eq!(outcome, OrphanOutcome::Created);

    // The entry: the metadata recovered from the directory shape, the
    // files it actually holds, external=false (the files are inside
    // the root — INV-LIB-02 plain), the Manifest line landed.
    let entry = store.lookup("douyin", "999").unwrap().expect("registered");
    assert_eq!(entry.author_name, "作者乙");
    assert_eq!(entry.author_id.as_deref(), Some("sec-2"));
    assert_eq!(entry.mode, Some(ListMode::Post));
    assert_eq!(entry.title.as_deref(), Some("孤儿作品"));
    assert_eq!(entry.published_at, Some(1_704_124_800)); // 2024-01-02T00:00 UTC+8
    assert_eq!(entry.media_type, WorkKind::Video);
    assert!(!entry.external);
    assert_eq!(entry.files.len(), 2);
    let manifest = fs::read_to_string(root.join(MANIFEST_FILE_NAME)).unwrap();
    assert!(
        manifest.contains("\"work_id\":\"999\""),
        "INV-LIB-05: the Manifest line landed"
    );

    // The re-verify: the orphan group is gone, nothing is missing.
    let report = verify_library(&store).unwrap();
    assert!(report.orphans.is_empty());
    assert!(report.missing.is_empty());
    assert!(report.is_clean());

    // Idempotent: the repeat registration skips.
    let repeat = register_orphan(&store, directory).unwrap();
    assert_eq!(repeat, OrphanOutcome::Skipped);
}

#[test]
fn register_orphan_rejects_unusable_paths() {
    let tmp = TempRoot::new("orphan-errors");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    // Wrong depth / a `..` escape / a nonexistent directory / an empty
    // directory.
    let shallow = register_orphan(&store, "douyin/作者乙").unwrap_err();
    assert!(matches!(shallow, OrphanError::NotWorkDirectory { .. }));

    let escape = register_orphan(&store, "../outside/x/y").unwrap_err();
    assert!(matches!(escape, OrphanError::NotWorkDirectory { .. }));

    let missing = register_orphan(&store, "douyin/作者乙_sec-2/post/2024-01-02_x_404").unwrap_err();
    assert!(matches!(missing, OrphanError::NotWorkDirectory { .. }));

    let empty_dir = "douyin/作者乙_sec-2/post/2024-01-02_空_500";
    fs::create_dir_all(root.join(empty_dir)).unwrap();
    let empty = register_orphan(&store, empty_dir).unwrap_err();
    assert!(matches!(empty, OrphanError::NoFiles { .. }));
}

// ---------------------------------------------------------------------------
// The mixed fixture (missing / orphan / size tamper in one tree)
// ---------------------------------------------------------------------------

#[test]
fn the_mixed_fixture_classifies_all_three_findings() {
    let tmp = TempRoot::new("mixed");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    // Work 1: complete. Work 2: missing. Work 3: tampered size. Plus
    // one orphan work directory.
    register(
        &store,
        1,
        "douyin/作者甲_sec-1/post/w1/v1.mp4",
        b"video one",
        &root,
    );
    register(
        &store,
        2,
        "douyin/作者甲_sec-1/post/w2/v2.mp4",
        b"video two",
        &root,
    );
    register(
        &store,
        3,
        "douyin/作者甲_sec-1/post/w3/v3.mp4",
        b"video three!!",
        &root,
    );
    fs::remove_file(root.join("douyin/作者甲_sec-1/post/w2/v2.mp4")).unwrap();
    fs::write(root.join("douyin/作者甲_sec-1/post/w3/v3.mp4"), b"short").unwrap();
    place(
        &root,
        "douyin/作者乙_sec-2/like/2024-03-05_点赞作品_777/2024-03-05_点赞作品_777.mp4",
        b"orphan bytes",
    );

    let report = verify_library(&store).unwrap();
    assert_eq!(report.entries_checked, 3);
    assert_eq!(report.files_checked, 3);
    assert_eq!(report.missing.len(), 1);
    assert_eq!(report.missing[0].work_id, "2");
    assert_eq!(report.size_mismatches.len(), 1);
    assert_eq!(report.size_mismatches[0].work_id, "3");
    assert_eq!(report.orphans.len(), 1);
    assert_eq!(
        report.orphans[0].directory,
        "douyin/作者乙_sec-2/like/2024-03-05_点赞作品_777"
    );

    // The like-mode orphan registers with its mode recovered.
    let outcome =
        register_orphan(&store, "douyin/作者乙_sec-2/like/2024-03-05_点赞作品_777").unwrap();
    assert_eq!(outcome, OrphanOutcome::Created);
    let entry = store.lookup("douyin", "777").unwrap().unwrap();
    assert_eq!(entry.mode, Some(ListMode::Like));
}

// ---------------------------------------------------------------------------
// FR-LB-08-H1's storage half — the 补下 cycle clears the missing count
// ---------------------------------------------------------------------------

#[test]
fn the_redownload_cycle_clears_the_missing_count() {
    let tmp = TempRoot::new("h1");
    let root = tmp.root();
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), root.clone()).unwrap();

    register(
        &store,
        1,
        "douyin/作者甲_sec-1/post/w1/v1.mp4",
        b"video bytes",
        &root,
    );

    // The file disappears (the H1 premise).
    fs::remove_file(root.join("douyin/作者甲_sec-1/post/w1/v1.mp4")).unwrap();
    let before = verify_library(&store).unwrap();
    assert_eq!(before.missing.len(), 1, "对账报告：1 条 missing");

    // 补下 = the report page's switch (the IPC test pins the setting
    // write) + the next task execution's re-collection. What that
    // execution does to disk: the file re-lands at the same
    // deterministic path (LIB-DIR-03) with the same content — here,
    // the storage-level simulation of the redownload's landing.
    place(&root, "douyin/作者甲_sec-1/post/w1/v1.mp4", b"video bytes");

    // The registration half of that execution: the key exists, the
    // payload matches → Skipped, nothing rewritten (FR-LB-07-A2's
    // atomic-replace + skip semantics).
    let size = fs::metadata(root.join("douyin/作者甲_sec-1/post/w1/v1.mp4"))
        .unwrap()
        .len();
    let input = RegisterInput {
        platform: "douyin".to_string(),
        work_id: "1".to_string(),
        author_name: "作者甲".to_string(),
        author_id: Some("sec-1".to_string()),
        title: Some("标题 1".to_string()),
        description: Some("描述".to_string()),
        published_at: Some(1_707_292_800),
        media_type: WorkKind::Video,
        mode: Some(ListMode::Post),
        account_id: None,
        run_id: None,
        raw_json: None,
        actual_quality: None,
        watermarked: false,
        files: vec![RegisterFile {
            path: root.join("douyin/作者甲_sec-1/post/w1/v1.mp4"),
            size,
        }],
    };
    assert_eq!(
        store.register_work(&input).unwrap(),
        RegisterOutcome::Skipped
    );

    // H1: 补下完成后 missing 清零.
    let after = verify_library(&store).unwrap();
    assert!(after.missing.is_empty(), "missing 清零");
    assert!(after.is_clean());
}
