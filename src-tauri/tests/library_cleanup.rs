//! L2/L3 suite for the library cleanup (T 4.8 / FR-LB-09 库条目清理)
//! and the two disposal actions the FR-LB-08 report gains with it —
//! every acceptance scenario offline, over a file-backed SQLite database
//! plus a temp library root whose tree the fixtures build with real
//! registrations:
//!
//! * **FR-LB-09-A1** — removing an entry *with* its files: the SQLite
//!   row, its tag / group assignments, and the files all go; the
//!   Manifest line stays (INV-LIB-03).
//! * **FR-LB-09-A2** — fifty entries removed by one call: the whole
//!   batch lands in one transaction.
//! * **FR-LB-09-H1's storage half** — re-importing the same Manifest
//!   after a removal restores the entry (the backup semantics).
//! * **The files-kept variant** — the default keeps the files, which
//!   the next verify then reports as orphans.
//! * **The rollback tests** (the task's 清理事务回滚测试) — a failing
//!   row delete and a locked file each leave every row, every
//!   assignment, and every file exactly where it was.
//! * **清理后对账复跑无残留标记** — missing records removed and
//!   orphans deleted, a re-verify is clean.
//! * **The orphan deletion** — only the unregistered files go, never a
//!   recorded one; escaping paths are refused.
//! * **The staging sweep** — what the index still records goes back,
//!   what nothing records is destroyed.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use lumicatch_lib::storage::cleanup::{
    delete_orphan, remove_entries, sweep_staging, CleanupError, CleanupOutcome, OrphanDeletion,
    STAGING_DIR_NAME,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{LibraryStore, RegisterFile, RegisterInput, RegisterOutcome};
use lumicatch_lib::storage::manifest::MANIFEST_FILE_NAME;
use lumicatch_lib::storage::naming::{ListMode, WorkKind};
use lumicatch_lib::storage::organize::{
    add_entries_to_group, create_group, list_groups, list_tags, tag_entries, EntryKey,
};
use lumicatch_lib::storage::verify::verify_library;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// Unique scratch directory guard (the sibling suites' pattern).
struct TempRoot {
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-cleanup-{}-{}-{}",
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

    /// The file-backed database (a second connection reads the raw
    /// junction rows the public listings intentionally hide).
    fn database(&self) -> Database {
        Database::open(self.base.join("library.db")).expect("the database opens")
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

/// The key of work `n`.
fn key(n: u64) -> EntryKey {
    EntryKey {
        platform: "douyin".to_owned(),
        work_id: n.to_string(),
    }
}

/// Places one file under the root and answers its path.
fn place(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
    fs::write(&path, bytes).unwrap();
    path
}

/// Registers work `n` with the given `(relative path, bytes)` files —
/// the real `register_work`, so the entry and its Manifest line are the
/// production shapes.
fn register(store: &LibraryStore, root: &Path, n: u64, files: &[(&str, &[u8])]) {
    let mut registered = Vec::new();
    for (relative, bytes) in files {
        let path = place(
            root,
            &format!("douyin/作者甲_sec-1/post/w{n}/{relative}"),
            bytes,
        );
        registered.push(RegisterFile {
            size: fs::metadata(&path).unwrap().len(),
            path,
        });
    }
    let outcome = store
        .register_work(&RegisterInput {
            platform: "douyin".to_owned(),
            work_id: n.to_string(),
            author_name: "作者甲".to_owned(),
            author_id: Some("sec-1".to_owned()),
            title: Some(format!("作品 {n}")),
            description: None,
            published_at: Some(1_700_000_000 + n as i64),
            media_type: WorkKind::Video,
            mode: Some(ListMode::Post),
            account_id: None,
            run_id: None,
            raw_json: None,
            actual_quality: None,
            watermarked: false,
            files: registered,
        })
        .expect("the fixture registers");
    assert_eq!(outcome, RegisterOutcome::Created);
}

/// One video file for work `n`, under its own work directory.
fn video(n: u64) -> String {
    format!("douyin/作者甲_sec-1/post/w{n}/v{n}.mp4")
}

/// A raw row count over the same database file (a second connection —
/// the listings join `library_entry`, so a dangling junction row is
/// invisible to them and only a raw read can prove its absence).
fn raw_count(tmp: &TempRoot, sql: &str) -> i64 {
    let conn = rusqlite::Connection::open(tmp.base.join("library.db")).expect("the raw reader");
    conn.query_row(sql, [], |row| row.get(0))
        .expect("the count reads")
}

/// The staging root's operation directories (a torn operation's leftovers).
fn staged_operations(tmp: &TempRoot) -> Vec<String> {
    let staging = tmp.root().join(STAGING_DIR_NAME);
    let Ok(entries) = fs::read_dir(&staging) else {
        return Vec::new();
    };
    entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect()
}

// ---------------------------------------------------------------------------
// FR-LB-09-A1 — remove an entry with its files
// ---------------------------------------------------------------------------

/// A1 [自动]: Given 删除条目（含文件） Then SQLite 记录与磁盘文件均移除，
/// Manifest 行保留. The entry's tag / group assignments leave with it —
/// no dangling junction row survives the removal.
#[test]
fn fr_lb_09_a1_removing_with_files_clears_the_row_assignments_and_files() {
    let tmp = TempRoot::new("a1");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(
        &store,
        &root,
        1,
        &[("v1.mp4", b"video one"), ("v1_cover.jpg", b"cover")],
    );
    register(&store, &root, 2, &[("v2.mp4", b"video two")]);
    register(&store, &root, 3, &[("v3.mp4", b"video three")]);
    tag_entries(&store, "灵感", &[key(1), key(2)]).unwrap();
    let group = create_group(&store, "旅行合集").unwrap();
    add_entries_to_group(&store, group.id, &[key(1), key(3)]).unwrap();

    let outcome = remove_entries(&store, &[key(1)], true).unwrap();
    assert_eq!(
        outcome,
        CleanupOutcome {
            removed: 1,
            links_removed: 2,
            files_deleted: 2,
        }
    );

    // The SQLite record is gone; the others stay.
    assert_eq!(store.lookup("douyin", "1").unwrap(), None);
    assert!(store.lookup("douyin", "2").unwrap().is_some());
    assert!(store.lookup("douyin", "3").unwrap().is_some());

    // The disk files are gone, and the emptied work directory with them.
    assert!(!root.join(video(1)).exists());
    assert!(
        !root.join("douyin/作者甲_sec-1/post/w1").exists(),
        "the emptied work directory is pruned"
    );
    // A sibling's files are untouched (the shared parents stay).
    assert!(root.join(video(2)).exists());
    assert!(root.join(video(3)).exists());

    // The assignments left with the entry — no dangling junction row.
    assert_eq!(
        raw_count(&tmp, "SELECT COUNT(*) FROM tag_entry WHERE work_id = '1'"),
        0
    );
    assert_eq!(
        raw_count(&tmp, "SELECT COUNT(*) FROM group_entry WHERE work_id = '1'"),
        0
    );
    let tags = list_tags(&store).unwrap();
    assert_eq!(tags[0].name, "灵感");
    assert_eq!(tags[0].entry_count, 1, "only work 2 still carries the tag");
    let groups = list_groups(&store).unwrap();
    assert_eq!(groups[0].entry_count, 1, "only work 3 is still a member");

    // The Manifest history is untouched (INV-LIB-03): the line stays.
    let manifest = fs::read_to_string(root.join(MANIFEST_FILE_NAME)).unwrap();
    assert!(
        manifest.contains("\"work_id\":\"1\""),
        "the Manifest line stays"
    );
    assert!(manifest.contains("\"work_id\":\"2\""));

    // Nothing was left staged, and the library verifies clean.
    assert!(staged_operations(&tmp).is_empty());
    assert!(verify_library(&store).unwrap().is_clean());
}

// ---------------------------------------------------------------------------
// The files-kept variant (FR-LB-09's default)
// ---------------------------------------------------------------------------

/// Removing an entry while keeping its files (the default): the record
/// and its assignments go, the files stay exactly where they were — and
/// the next verify reports them as orphans, which is where the kept
/// files can be registered again or deleted.
#[test]
fn removing_while_keeping_the_files_leaves_them_as_orphans() {
    let tmp = TempRoot::new("keep-files");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    register(&store, &root, 2, &[("v2.mp4", b"video two")]);
    tag_entries(&store, "灵感", &[key(1)]).unwrap();

    let outcome = remove_entries(&store, &[key(1)], false).unwrap();
    assert_eq!(
        outcome,
        CleanupOutcome {
            removed: 1,
            links_removed: 1,
            files_deleted: 0,
        }
    );

    assert_eq!(store.lookup("douyin", "1").unwrap(), None);
    assert!(root.join(video(1)).exists(), "the file was kept");
    assert!(
        list_tags(&store).unwrap().is_empty(),
        "the tag left with its last entry"
    );
    assert_eq!(raw_count(&tmp, "SELECT COUNT(*) FROM tag_entry"), 0);

    // The kept file is now unregistered: the reconcile reports it as an
    // orphan (有文件无记录), not as anything missing.
    let report = verify_library(&store).unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(report.orphans.len(), 1);
    assert_eq!(report.orphans[0].directory, "douyin/作者甲_sec-1/post/w1");
    let manifest = fs::read_to_string(root.join(MANIFEST_FILE_NAME)).unwrap();
    assert!(manifest.contains("\"work_id\":\"1\""));
}

// ---------------------------------------------------------------------------
// FR-LB-09-A2 — a fifty-entry batch in one call
// ---------------------------------------------------------------------------

/// A2 [自动] (the storage half): Given 批量选择 50 条 When 删除 Then the
/// whole batch completes in one call — every row, every assignment, and
/// (chosen here) every file is gone, the entry beside them untouched.
#[test]
fn fr_lb_09_a2_fifty_entries_remove_in_one_call() {
    let tmp = TempRoot::new("a2");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    let mut batch = Vec::new();
    for n in 1..=50 {
        register(&store, &root, n, &[(&format!("v{n}.mp4"), b"video")]);
        batch.push(key(n));
    }
    tag_entries(&store, "灵感", &batch).unwrap();
    let group = create_group(&store, "旅行合集").unwrap();
    add_entries_to_group(&store, group.id, &batch).unwrap();
    // The survivor lives beside the batch, under the same parents.
    register(&store, &root, 51, &[("v51.mp4", b"survivor")]);

    let outcome = remove_entries(&store, &batch, true).unwrap();
    assert_eq!(
        outcome,
        CleanupOutcome {
            removed: 50,
            links_removed: 100,
            files_deleted: 50,
        }
    );

    for n in 1..=50 {
        assert_eq!(store.lookup("douyin", &n.to_string()).unwrap(), None);
        assert!(!root.join(video(n)).exists());
    }
    // The survivor keeps its row, its files, and its directories.
    assert!(store.lookup("douyin", "51").unwrap().is_some());
    assert!(root.join(video(51)).exists());
    assert!(list_tags(&store).unwrap().is_empty());
    assert_eq!(raw_count(&tmp, "SELECT COUNT(*) FROM group_entry"), 0);
    assert_eq!(raw_count(&tmp, "SELECT COUNT(*) FROM tag_entry"), 0);
    assert_eq!(raw_count(&tmp, "SELECT COUNT(*) FROM library_entry"), 1);
    // Every Manifest line survived the removal (INV-LIB-03).
    let manifest = fs::read_to_string(root.join(MANIFEST_FILE_NAME)).unwrap();
    assert_eq!(manifest.lines().count(), 51);
    assert!(staged_operations(&tmp).is_empty());
    let report = verify_library(&store).unwrap();
    assert_eq!(report.entries_checked, 1);
    assert!(report.is_clean());
}

// ---------------------------------------------------------------------------
// FR-LB-09-H1's storage half — the Manifest restores the entry
// ---------------------------------------------------------------------------

/// H1 [手动] 的存储半部: after a removal the same Manifest still carries
/// the work's line, so re-importing it restores the entry — with its
/// files when they were kept, as a missing record when they were not.
#[test]
fn fr_lb_09_h1_reimporting_the_manifest_restores_the_removed_entry() {
    let tmp = TempRoot::new("h1");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    register(&store, &root, 2, &[("v2.mp4", b"video two")]);

    // Kept files: the restored entry is whole again.
    remove_entries(&store, &[key(1)], false).unwrap();
    let report = lumicatch_lib::storage::import::import_manifest(&store, &root).unwrap();
    assert_eq!(report.imported, 1, "the removed entry is restored");
    assert_eq!(
        report.skipped, 1,
        "the entry that stayed is skipped (INV-LIB-04)"
    );
    assert!(store.lookup("douyin", "1").unwrap().is_some());
    assert!(verify_library(&store).unwrap().is_clean());

    // Deleted files: the line still restores the *record*, which the
    // reconcile then reports as missing — the backup keeps the history.
    remove_entries(&store, &[key(2)], true).unwrap();
    let report = lumicatch_lib::storage::import::import_manifest(&store, &root).unwrap();
    assert_eq!(report.imported, 1);
    assert_eq!(report.missing_files.len(), 1);
    let restored = store
        .lookup("douyin", "2")
        .unwrap()
        .expect("the record is restored");
    assert!(
        restored.external,
        "an imported entry carries the external marker"
    );
    let verified = verify_library(&store).unwrap();
    assert_eq!(verified.missing.len(), 1);
    assert_eq!(verified.missing[0].work_id, "2");
}

// ---------------------------------------------------------------------------
// The refusals — a stale selection and an empty one
// ---------------------------------------------------------------------------

/// A stale key refuses the whole removal: an entry the library no longer
/// has (removed after the UI captured its selection) stops the batch
/// before anything is touched — never a partial apply.
#[test]
fn a_stale_key_refuses_the_whole_removal() {
    let tmp = TempRoot::new("stale");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    register(&store, &root, 2, &[("v2.mp4", b"video two")]);
    let stale = EntryKey {
        platform: "douyin".to_owned(),
        work_id: "404".to_owned(),
    };

    let error = remove_entries(&store, &[key(1), stale, key(2)], true).unwrap_err();
    assert_eq!(error.code(), "entry_not_found");
    assert!(matches!(error, CleanupError::EntryNotFound { work_id, .. } if work_id == "404"));

    // Nothing was applied: rows, assignments, files, Manifest.
    for n in [1, 2] {
        assert!(store.lookup("douyin", &n.to_string()).unwrap().is_some());
        assert!(root.join(video(n)).exists());
    }
    assert!(staged_operations(&tmp).is_empty());
}

#[test]
fn an_empty_selection_is_refused() {
    let tmp = TempRoot::new("empty");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    let error = remove_entries(&store, &[], true).unwrap_err();
    assert_eq!(error.code(), "empty_selection");
    assert!(store.lookup("douyin", "1").unwrap().is_some());
}

/// A recorded file path that would resolve outside the library root
/// (a damaged row) refuses the removal before anything is touched —
/// INV-LIB-02 holds for deletion too.
#[test]
fn a_recorded_path_outside_the_root_refuses_the_removal() {
    let tmp = TempRoot::new("outside");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    // Tamper the stored file list the way a damaged row would read.
    rusqlite::Connection::open(tmp.base.join("library.db"))
        .unwrap()
        .execute(
            "UPDATE library_entry SET files = '[{\"path\":\"../escape.mp4\",\"size\":1}]' \
             WHERE work_id = '1'",
            [],
        )
        .unwrap();

    let error = remove_entries(&store, &[key(1)], true).unwrap_err();
    assert_eq!(error.code(), "disk_error");
    assert!(matches!(error, CleanupError::FileOutsideRoot { .. }));
    assert!(
        store.lookup("douyin", "1").unwrap().is_some(),
        "the entry stays"
    );
    assert!(root.join(video(1)).exists());
}

// ---------------------------------------------------------------------------
// The rollback tests (清理事务回滚测试)
// ---------------------------------------------------------------------------

/// A row delete that fails mid-transaction (a trigger aborts the second
/// entry's delete, after the first entry's files were staged and its
/// rows deleted) rolls everything back: both entries, their
/// assignments, and every file are exactly where they were.
#[test]
fn the_transaction_rolls_back_when_a_row_delete_fails() {
    let tmp = TempRoot::new("rollback-db");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    register(&store, &root, 2, &[("v2.mp4", b"video two")]);
    register(&store, &root, 3, &[("v3.mp4", b"video three")]);
    tag_entries(&store, "灵感", &[key(1), key(2)]).unwrap();
    let group = create_group(&store, "旅行合集").unwrap();
    add_entries_to_group(&store, group.id, &[key(1), key(2)]).unwrap();
    let manifest_before = fs::read_to_string(root.join(MANIFEST_FILE_NAME)).unwrap();

    // The injection: deleting work 2's row aborts the statement.
    rusqlite::Connection::open(tmp.base.join("library.db"))
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER block_w2 BEFORE DELETE ON library_entry \
             WHEN old.work_id = '2' BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
        )
        .unwrap();

    let error = remove_entries(&store, &[key(1), key(2)], true).unwrap_err();
    assert!(matches!(error, CleanupError::Db(_)), "{error}");

    // Every row is back: the entries and both assignment tables.
    for n in [1, 2, 3] {
        assert!(
            store.lookup("douyin", &n.to_string()).unwrap().is_some(),
            "work {n} survived the rollback"
        );
    }
    assert_eq!(list_tags(&store).unwrap()[0].entry_count, 2);
    assert_eq!(list_groups(&store).unwrap()[0].entry_count, 2);
    assert_eq!(raw_count(&tmp, "SELECT COUNT(*) FROM tag_entry"), 2);
    assert_eq!(raw_count(&tmp, "SELECT COUNT(*) FROM group_entry"), 2);
    // Every file is back at its original path — the staged ones too.
    for n in [1, 2, 3] {
        assert!(
            root.join(video(n)).exists(),
            "work {n}'s file is back after the rollback"
        );
    }
    assert!(
        staged_operations(&tmp).is_empty(),
        "the rollback left nothing staged"
    );
    // The Manifest was never touched.
    assert_eq!(
        fs::read_to_string(root.join(MANIFEST_FILE_NAME)).unwrap(),
        manifest_before
    );
    assert!(verify_library(&store).unwrap().is_clean());
}

/// A file that cannot be moved (open in another program without share
/// delete — the "video still playing" case) rolls the whole removal
/// back: the entries staged before it are put back, nothing is removed,
/// and the refusal names the locked-file reason.
#[cfg(windows)]
#[test]
fn a_locked_file_rolls_the_whole_removal_back() {
    use std::os::windows::fs::OpenOptionsExt;

    let tmp = TempRoot::new("rollback-locked");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    register(&store, &root, 2, &[("v2.mp4", b"video two")]);
    register(&store, &root, 3, &[("v3.mp4", b"video three")]);
    tag_entries(&store, "灵感", &[key(1), key(2), key(3)]).unwrap();

    // The injection: work 2's file is open for reading without
    // FILE_SHARE_DELETE, so it cannot be renamed away.
    const FILE_SHARE_READ: u32 = 1;
    let locked = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(root.join(video(2)))
        .expect("open the file the way a player would");

    let error = remove_entries(&store, &[key(1), key(2), key(3)], true).unwrap_err();
    assert_eq!(error.code(), "file_locked", "{error}");
    assert!(matches!(error, CleanupError::FileStage { .. }));

    // Everything is where it was — rows, assignments, and files.
    for n in [1, 2, 3] {
        assert!(store.lookup("douyin", &n.to_string()).unwrap().is_some());
        assert!(root.join(video(n)).exists());
    }
    assert_eq!(list_tags(&store).unwrap()[0].entry_count, 3);
    assert_eq!(raw_count(&tmp, "SELECT COUNT(*) FROM tag_entry"), 3);
    assert!(staged_operations(&tmp).is_empty());
    drop(locked);
    assert!(verify_library(&store).unwrap().is_clean());

    // With the lock gone the same removal goes through.
    let outcome = remove_entries(&store, &[key(1), key(2), key(3)], true).unwrap();
    assert_eq!(outcome.files_deleted, 3);
    assert!(verify_library(&store).unwrap().is_clean());
}

// ---------------------------------------------------------------------------
// 清理后对账复跑无残留标记 (the phase's supplementary acceptance)
// ---------------------------------------------------------------------------

/// After the cleanup disposals — a missing record removed, a partially
/// missing record removed (its leftover file then deleted as an
/// orphan), an orphan group deleted — a re-run of the reconcile reports
/// nothing missing and nothing orphaned: no residual mark survives.
#[test]
fn after_the_cleanup_a_rerun_verify_reports_no_residual_marks() {
    let tmp = TempRoot::new("rerun");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    // Work 1: its file disappears. Work 2: complete. Work 3: one of two
    // files disappears (partially missing). Plus one orphan directory.
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    register(&store, &root, 2, &[("v2.mp4", b"video two")]);
    register(
        &store,
        &root,
        3,
        &[("v3.mp4", b"video three"), ("v3_cover.jpg", b"cover")],
    );
    let orphan_dir = "douyin/作者乙_sec-2/post/2024-01-02_孤儿作品_999";
    place(
        &root,
        &format!("{orphan_dir}/2024-01-02_孤儿作品_999.mp4"),
        b"orphan bytes",
    );
    fs::remove_file(root.join(video(1))).unwrap();
    fs::remove_file(root.join("douyin/作者甲_sec-1/post/w3/v3_cover.jpg")).unwrap();

    let before = verify_library(&store).unwrap();
    assert_eq!(before.missing.len(), 2, "works 1 and 3 are marked missing");
    assert_eq!(
        before.orphans.len(),
        1,
        "the unregistered directory is marked orphan"
    );

    // The disposals: remove the two missing records (keeping files — the
    // default), then delete the two orphan groups (work 3's leftover
    // file and the unregistered directory).
    let missing: Vec<EntryKey> = before
        .missing
        .iter()
        .map(|entry| EntryKey {
            platform: entry.platform.clone(),
            work_id: entry.work_id.clone(),
        })
        .collect();
    let outcome = remove_entries(&store, &missing, false).unwrap();
    assert_eq!(outcome.removed, 2);
    assert_eq!(outcome.files_deleted, 0, "the leftover file was kept");

    // The kept leftover is now an orphan — the reconcile says so.
    let between = verify_library(&store).unwrap();
    assert!(between.missing.is_empty(), "no record is missing any more");
    let mut directories: Vec<&str> = between
        .orphans
        .iter()
        .map(|orphan| orphan.directory.as_str())
        .collect();
    directories.sort();
    let mut expected = vec!["douyin/作者甲_sec-1/post/w3", orphan_dir];
    expected.sort();
    assert_eq!(directories, expected);
    for directory in directories {
        let deletion = delete_orphan(&store, directory).unwrap();
        assert_eq!(deletion, OrphanDeletion { files_deleted: 1 }, "{directory}");
    }

    // The re-run: nothing missing, nothing orphaned, no size difference.
    let after = verify_library(&store).unwrap();
    assert!(after.missing.is_empty());
    assert!(after.orphans.is_empty());
    assert!(after.size_mismatches.is_empty());
    assert!(after.is_clean());
    assert_eq!(after.entries_checked, 1, "only the complete work 2 remains");
    assert!(staged_operations(&tmp).is_empty());
}

// ---------------------------------------------------------------------------
// The orphan deletion
// ---------------------------------------------------------------------------

/// Deleting an orphan group removes only the files no entry records —
/// a stray file inside a registered work directory goes, the registered
/// file beside it and its entry stay.
#[test]
fn orphan_deletion_removes_only_the_unregistered_files() {
    let tmp = TempRoot::new("orphan-only");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    // A stray, unregistered file inside work 1's own directory.
    let work_dir = "douyin/作者甲_sec-1/post/w1";
    place(&root, &format!("{work_dir}/stray.txt"), b"stray");
    let report = verify_library(&store).unwrap();
    assert_eq!(report.orphans.len(), 1);
    assert_eq!(report.orphans[0].directory, work_dir);

    let deletion = delete_orphan(&store, work_dir).unwrap();
    assert_eq!(deletion, OrphanDeletion { files_deleted: 1 });
    assert!(!root.join(work_dir).join("stray.txt").exists());
    assert!(root.join(video(1)).exists(), "the registered file stays");
    assert!(store.lookup("douyin", "1").unwrap().is_some());
    assert!(verify_library(&store).unwrap().is_clean());
}

/// An orphan group at the root level (a stray file next to the
/// Manifest) is addressed by the empty directory and never takes the
/// Manifest with it; the emptied directory chain is pruned.
#[test]
fn a_root_level_orphan_is_deleted_without_the_manifest() {
    let tmp = TempRoot::new("orphan-root");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    place(&root, "README.txt", b"notes");
    let orphan_dir = "douyin/作者乙_sec-2/post/2024-01-02_孤儿作品_999";
    place(
        &root,
        &format!("{orphan_dir}/2024-01-02_孤儿作品_999.mp4"),
        b"orphan bytes",
    );
    // A `.part` file beside the orphan is not the group's to delete.
    place(&root, &format!("{orphan_dir}/half.mp4.part"), b"half");

    let report = verify_library(&store).unwrap();
    let mut directories: Vec<String> = report
        .orphans
        .iter()
        .map(|orphan| orphan.directory.clone())
        .collect();
    directories.sort();
    assert_eq!(directories, vec![String::new(), orphan_dir.to_owned()]);

    assert_eq!(
        delete_orphan(&store, "").unwrap(),
        OrphanDeletion { files_deleted: 1 }
    );
    assert!(!root.join("README.txt").exists());
    assert!(
        root.join(MANIFEST_FILE_NAME).is_file(),
        "the Manifest stays"
    );

    assert_eq!(
        delete_orphan(&store, orphan_dir).unwrap(),
        OrphanDeletion { files_deleted: 1 }
    );
    assert!(
        root.join(format!("{orphan_dir}/half.mp4.part")).exists(),
        "a .part file is never the orphan deletion's"
    );
    assert!(
        root.join(orphan_dir).exists(),
        "the directory still holds the .part file, so it is not pruned"
    );
    assert!(verify_library(&store).unwrap().is_clean());
}

/// Escaping or unusable orphan paths are refused before anything is
/// read.
#[test]
fn orphan_deletion_refuses_paths_outside_the_root() {
    let tmp = TempRoot::new("orphan-invalid");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);

    for directory in ["../escape", "douyin/../../escape", "douyin/absent"] {
        let error = delete_orphan(&store, directory).unwrap_err();
        assert_eq!(error.code(), "orphan_invalid", "{directory}");
    }
    // A file (not a directory) is refused the same way.
    let error = delete_orphan(&store, &video(1)).unwrap_err();
    assert_eq!(error.code(), "orphan_invalid");
    assert!(root.join(video(1)).exists());
}

// ---------------------------------------------------------------------------
// The staging sweep — healing an operation a crash tore
// ---------------------------------------------------------------------------

/// A staging a crash left behind is settled against the index: a staged
/// file some entry still records goes back where it was, a staged file
/// nothing records is destroyed — and the verify runs that sweep first,
/// so the report classifies the restored library.
#[test]
fn the_staging_sweep_restores_what_the_index_records_and_destroys_the_rest() {
    let tmp = TempRoot::new("sweep");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);

    // A torn operation: work 1's file was staged (its row still exists —
    // the transaction never committed) beside a file no entry records
    // (an orphan deletion that committed), in two operation directories.
    let staging = root.join(STAGING_DIR_NAME);
    let torn = staging.join("torn-op/douyin/作者甲_sec-1/post/w1");
    fs::create_dir_all(&torn).unwrap();
    fs::rename(root.join(video(1)), torn.join("v1.mp4")).unwrap();
    let committed = staging.join("committed-op/douyin/作者乙_sec-2/post/x_9");
    fs::create_dir_all(&committed).unwrap();
    fs::write(committed.join("gone.mp4"), b"already forgotten").unwrap();
    // Before the sweep the recorded file is away from its place.
    assert!(!root.join(video(1)).exists());

    // The verify sweeps first, then classifies: the file is back.
    let report = verify_library(&store).unwrap();
    assert!(report.missing.is_empty(), "the recorded file was restored");
    assert!(
        report.orphans.is_empty(),
        "the unrecorded file was destroyed"
    );
    assert!(report.is_clean());
    assert!(root.join(video(1)).exists());
    assert!(!staging.exists(), "an empty staging root is removed");
}

/// The sweep puts a file back only where nothing newer sits: when the
/// original location holds a file again (a re-download racing a torn
/// rollback), the older staged copy is dropped instead of overwriting it.
#[test]
fn the_sweep_never_overwrites_a_newer_file_at_the_original_location() {
    let tmp = TempRoot::new("sweep-newer");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    let staging = root.join(STAGING_DIR_NAME);
    let torn = staging.join("torn-op/douyin/作者甲_sec-1/post/w1");
    fs::create_dir_all(&torn).unwrap();
    fs::write(torn.join("v1.mp4"), b"the older bytes").unwrap();
    // The original location already holds the re-landed file.
    assert!(root.join(video(1)).exists());

    sweep_staging(&store);

    assert_eq!(
        fs::read(root.join(video(1))).unwrap(),
        b"video one",
        "the newer file at the original location is untouched"
    );
    assert!(!staging.exists(), "the older staged copy was dropped");
    assert!(verify_library(&store).unwrap().is_clean());
}

/// An explicit sweep over an empty staging root is a no-op, and a
/// library that never staged anything has no staging directory at all.
#[test]
fn sweeping_a_library_with_no_staging_is_a_noop() {
    let tmp = TempRoot::new("sweep-none");
    let root = tmp.root();
    let store = LibraryStore::new(tmp.database(), root.clone()).unwrap();
    register(&store, &root, 1, &[("v1.mp4", b"video one")]);
    sweep_staging(&store);
    assert!(!root.join(STAGING_DIR_NAME).exists());
    assert!(verify_library(&store).unwrap().is_clean());
}
