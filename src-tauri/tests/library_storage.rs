//! Library storage suite (T 1.7 / FR-LB-01 + FR-LB-03).
//!
//! Drives the register API through its public surface only, against the
//! FR acceptance scenarios plus the INV-LIB-01/02/03/05 rules:
//!
//! * **FR-LB-01-A1** — one completed download ⇒ one SQLite entry, one
//!   Manifest line, files on disk; the `(platform, work_id)` key unique.
//! * **FR-LB-01-A2** — crash between the atomic rename and the
//!   registration leaves no half registration; the re-run registers.
//! * **FR-LB-03-A1** — N registered works ⇒ N appended lines, each
//!   parses (UTF-8, CJK, mixed platforms/types/modes).
//! * **FR-LB-03-A2** — two concurrent `register_work` on the same work
//!   ⇒ exactly one `Created`, the loser `Skipped`/`Conflict`; one
//!   entry; one Manifest line.
//! * **FR-LB-03-A3** — a torn Manifest tail (crash mid-append) is
//!   swept by `rebuild_manifest`, which regenerates the complete
//!   list from SQLite.
//!
//! # Crash-injection techniques (写明手法)
//!
//! Every injected "断电" stops the process at a chosen point of the
//! INV-LIB-05 order — simulated in-process at the matching seam, which
//! is equivalent to a kill at that instant because the steps left
//! un-executed are exactly the ones a dead process would not run:
//!
//! | injection point | technique |
//! |-----------------|-----------|
//! | after `.part`, before rename | only the `.part` is placed; the target file does not exist |
//! | after rename, before register | files complete on disk; `register_work` never called |
//! | after registration, before the Manifest append | `register_work` with the Manifest file marked read-only — the SQLite commit succeeds, the append fails with an I/O error, and the call returns `Err` (the entry stays committed: the defined crash state). Platform premise: Windows denies the append open with ACCESS_DENIED on a read-only attribute, which always holds on the target platform; on Unix the same holds for a non-root user, but a *root* run would see 0444 files as writable and the injection would not fire — a known limitation of the technique outside the target platform |
//! | mid Manifest line | a raw fragment without the trailing newline is pre-written into `manifest.jsonl` |
//!
//! SQLite's own atomicity (a torn *registration* can never leave half
//! an entry) is covered by the single-statement transaction plus the
//! failed-writer paths of the inline unit tests — every path that
//! errors before the commit writes neither the row nor a Manifest
//! line.

use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::library::{
    resolve_library_root, LibraryError, LibraryStore, RegisterFile, RegisterInput, RegisterOutcome,
    DEFAULT_LIBRARY_DIR_NAME, LIBRARY_ROOT_SETTING_KEY,
};
use lumicatch_lib::storage::manifest::ManifestRecord;
use lumicatch_lib::storage::naming::{ListMode, NameInput, NamingConfig, NamingEngine, WorkKind};
use lumicatch_lib::storage::settings::SettingsStore;

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

/// Unique temporary directory plus recursive cleanup guard (the
/// integration-suite twin of the storage crate's `test_support`).
struct TempDir {
    path: PathBuf,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-{}-{}-{}",
            label,
            std::process::id(),
            unique
        ));
        fs::create_dir_all(&path).expect("create the temp library root");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A douyin-shaped metadata input, T 1.1 vocabulary (the T 1.8 pipeline
/// owns the real `WorkMeta` mapping; this suite uses the same values).
fn sample_input(files: Vec<RegisterFile>) -> RegisterInput {
    RegisterInput {
        platform: "douyin".to_string(),
        work_id: "7331203341890049058".to_string(),
        author_name: "创作者昵称".to_string(),
        author_id: Some("MS4wLjABAAAA".to_string()),
        title: Some("作品标题".to_string()),
        description: Some("作品描述 😀".to_string()),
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

/// Places one file under `root` and returns its path and size.
fn place_file(root: &Path, relative: &str, bytes: &[u8]) -> RegisterFile {
    let path = root.join(relative);
    fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
    fs::write(&path, bytes).unwrap();
    let size = fs::metadata(&path).unwrap().len();
    RegisterFile { path, size }
}

/// A store over an in-memory database and a fresh temp root.
fn store_in(label: &str) -> (TempDir, LibraryStore) {
    let tmp = TempDir::new(label);
    let store = LibraryStore::new(Database::open_in_memory().unwrap(), tmp.path.clone()).unwrap();
    (tmp, store)
}

/// Reads the Manifest's lines (empty when the file does not exist).
fn manifest_lines(store: &LibraryStore) -> Vec<String> {
    match fs::read_to_string(store.manifest_path()) {
        Ok(text) => text.lines().map(str::to_string).collect(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(err) => panic!("read the manifest: {err}"),
    }
}

/// Parses every Manifest line; panics with the line number on a bad
/// line (the format acceptance: every line parses).
fn parse_manifest(store: &LibraryStore) -> Vec<ManifestRecord> {
    manifest_lines(store)
        .iter()
        .enumerate()
        .map(|(index, line)| {
            ManifestRecord::from_line(line)
                .unwrap_or_else(|error| panic!("manifest line {}: {error}", index + 1))
        })
        .collect()
}

/// Marks a file read-only and back — the crash-injection switch of
/// the technique table in the module docs. Windows premise: a read-only
/// attribute makes every open-for-write fail with ACCESS_DENIED; the
/// same holds on Unix for non-root users (a root run sees 0444 files
/// as writable, where the injection would not fire).
fn set_readonly(path: &Path, readonly: bool) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    permissions.set_readonly(readonly);
    fs::set_permissions(path, permissions).unwrap();
}

/// The naming engine over the given root, for the T 1.6 → T 1.7
/// handoff (the register input's file paths come from the naming
/// engine's computed placement).
fn naming_engine(root: &Path) -> NamingEngine {
    NamingEngine::new(NamingConfig {
        library_root: root.to_path_buf(),
        ..NamingConfig::default()
    })
    .unwrap()
}

/// A douyin-shaped naming input of one work (the default template
/// `{date}_{title}_{id}` — the domain example's layout).
fn sample_name_input() -> NameInput {
    NameInput {
        platform: "抖音".to_string(),
        work_id: "7331203341890049058".to_string(),
        title: Some("作品标题".to_string()),
        author_nickname: "创作者昵称".to_string(),
        author_id: "MS4wLjABAAAA".to_string(),
        published_at: Some(1_707_292_800),
        fallback_date: None,
        work_kind: WorkKind::Video,
        mode: ListMode::Post,
    }
}

// ---------------------------------------------------------------------------
// FR-LB-01-A1 — three layers, one record each
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_01_a1_one_download_leaves_one_record_per_layer() {
    let (tmp, store) = store_in("fr-lb-01-a1");

    // The T 1.5→1.7 handoff: the naming engine computes the placement,
    // the downloader renames the files there, register_work takes over.
    let engine = naming_engine(&tmp.path);
    let dir = engine.work_dir(&sample_name_input()).unwrap();
    fs::create_dir_all(&dir.full_path).unwrap();
    let files = vec![
        place_file(
            &dir.full_path,
            "2024-02-07_作品标题_7331203341890049058.mp4",
            b"video",
        ),
        place_file(
            &dir.full_path,
            "2024-02-07_作品标题_7331203341890049058_cover.jpg",
            b"cover",
        ),
        place_file(
            &dir.full_path,
            "2024-02-07_作品标题_7331203341890049058_data.json",
            b"{}",
        ),
    ];

    let outcome = store.register_work(&sample_input(files)).unwrap();
    assert_eq!(outcome, RegisterOutcome::Created);

    // Layer 1 — disk: every file sits inside the root.
    for file in store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .unwrap()
        .files
    {
        assert!(
            tmp.path.join(Path::new(&file.path)).is_file(),
            "the recorded file exists on disk: {}",
            file.path
        );
    }

    // Layer 2 — SQLite: exactly the one entry, with the file list.
    let entry = store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .unwrap();
    assert_eq!(entry.files.len(), 3);
    assert_eq!(
        entry.files[0].path,
        format!(
            "{}/2024-02-07_作品标题_7331203341890049058.mp4",
            dir.relative_path.display()
        )
        .replace('\\', "/")
    );

    // Layer 3 — Manifest: exactly one line, projecting the entry.
    let records = parse_manifest(&store);
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!(record.work_id, "7331203341890049058");
    assert_eq!(record.platform, "douyin");
    assert_eq!(record.media_type, "video");
    assert_eq!(record.file_names.len(), 3);
    assert_eq!(
        record.file_names[0],
        "2024-02-07_作品标题_7331203341890049058.mp4"
    );
    assert_eq!(
        record.file_paths,
        vec![format!("{}/", dir.relative_path.display()).replace('\\', "/")]
    );
}

// ---------------------------------------------------------------------------
// FR-LB-01-A2 — crash between rename and registration
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_01_a2_crash_after_rename_before_register_leaves_no_half_state() {
    let (tmp, store) = store_in("fr-lb-01-a2");

    // Crash point: files renamed into place, registration never ran —
    // the process died between INV-LIB-05 steps 3 and 4.
    let engine = naming_engine(&tmp.path);
    let dir = engine.work_dir(&sample_name_input()).unwrap();
    let files = vec![place_file(&dir.full_path, "video.mp4", b"video")];

    // No half state: neither layer heard of the work.
    assert!(store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .is_none());
    assert!(manifest_lines(&store).is_empty());

    // Recovery: the re-run registers cleanly.
    assert_eq!(
        store.register_work(&sample_input(files)).unwrap(),
        RegisterOutcome::Created
    );
    assert!(store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .is_some());
    assert_eq!(manifest_lines(&store).len(), 1);
}

#[test]
fn crash_between_registration_and_manifest_is_healed_by_rebuild() {
    // Injection (see the module docs): the Manifest file is read-only
    // during register_work, so the SQLite commit lands and the append
    // fails — exactly the crash state after step 4. The recovery is
    // rebuild_manifest (re-registering is Skipped, by design).
    // Platform premise of the read-only switch: the module docs' table.
    let (tmp, store) = store_in("crash-after-commit");
    fs::write(store.manifest_path(), b"").unwrap();
    set_readonly(store.manifest_path(), true);

    let files = vec![place_file(
        &tmp.path,
        "抖音/作者/post/w/video.mp4",
        b"video",
    )];
    let result = store.register_work(&sample_input(files));

    let error = result.expect_err("the read-only manifest must fail the append");
    assert!(
        matches!(error, LibraryError::Manifest(_)),
        "a manifest error: {error}"
    );
    // Restore writability before any assertion can fail and leave the
    // temp root behind.
    set_readonly(store.manifest_path(), false);

    // SQLite carries the complete entry; the Manifest stayed empty —
    // the committed-entry-without-line crash state.
    let entry = store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .expect("the registration committed before the append failed");
    assert_eq!(entry.files.len(), 1);
    assert!(manifest_lines(&store).is_empty());

    // Re-registering is Skipped and never re-appends (INV-LIB-01: the
    // entry exists — the recovery path is the rebuild).
    let files = vec![place_file(
        &tmp.path,
        "抖音/作者/post/w/video.mp4",
        b"video",
    )];
    assert_eq!(
        store.register_work(&sample_input(files)).unwrap(),
        RegisterOutcome::Skipped
    );
    assert!(manifest_lines(&store).is_empty());

    // The rebuild closes the gap: one complete, consistent line.
    let report = store.rebuild_manifest().unwrap();
    assert_eq!(report.entries, 1);
    assert_eq!(report.missing_files, 0);
    let records = parse_manifest(&store);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].work_id, "7331203341890049058");
    assert_eq!(records[0].recorded_at, entry.recorded_at);
}

// ---------------------------------------------------------------------------
// FR-LB-03-A1 — N works, N parseable appended lines
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_03_a1_n_works_append_n_parseable_lines() {
    let (tmp, store) = store_in("fr-lb-03-a1");

    // Five works across platforms, types, and modes — CJK and emoji in
    // every text field.
    let table = [
        (
            "douyin",
            "7331203341890049058",
            WorkKind::Video,
            ListMode::Post,
        ),
        (
            "douyin",
            "7331203341890049059",
            WorkKind::ImageGallery,
            ListMode::Like,
        ),
        (
            "tiktok",
            "7331203341890049060",
            WorkKind::Image,
            ListMode::Collect,
        ),
        (
            "tiktok",
            "7331203341890049061",
            WorkKind::Video,
            ListMode::Post,
        ),
        (
            "douyin",
            "7331203341890049062",
            WorkKind::Video,
            ListMode::Collect,
        ),
    ];
    for (platform, work_id, kind, mode) in table {
        let mut input = sample_input(vec![place_file(
            &tmp.path,
            &format!("{platform}/作者/post/{work_id}/video.mp4"),
            b"video",
        )]);
        input.platform = platform.to_string();
        input.work_id = work_id.to_string();
        input.media_type = kind;
        input.mode = Some(mode);
        input.description = Some(format!("描述 {work_id} 😀"));
        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Created
        );
    }

    // N lines, in registration order, every one parses.
    let records = parse_manifest(&store);
    assert_eq!(records.len(), 5);
    for (record, (platform, work_id, ..)) in records.iter().zip(table) {
        assert_eq!(record.platform, platform);
        assert_eq!(record.work_id, work_id);
    }
    // The line format's mapped vocabulary: work_id (not aweme_id),
    // date at the home-market clock, publish timestamp.
    assert_eq!(records[0].date.as_deref(), Some("2024-02-07"));
    assert_eq!(records[0].publish_timestamp, Some(1_707_292_800));
}

#[test]
fn inv_lb_03_manifest_only_ever_grows() {
    // INV-LIB-03: appends only extend the file; Skipped and Conflict
    // rewrite nothing.
    let (tmp, store) = store_in("inv-lb-03-append-only");

    let files = vec![place_file(
        &tmp.path,
        "抖音/作者/post/w1/video.mp4",
        b"video",
    )];
    assert_eq!(
        store.register_work(&sample_input(files)).unwrap(),
        RegisterOutcome::Created
    );
    let after_first = fs::read(store.manifest_path()).unwrap();

    // A second work appends — the file begins with the exact previous
    // bytes and only grew.
    let mut second = sample_input(vec![place_file(
        &tmp.path,
        "抖音/作者/post/w2/video.mp4",
        b"video",
    )]);
    second.work_id = "7331203341890049059".to_string();
    assert_eq!(
        store.register_work(&second).unwrap(),
        RegisterOutcome::Created
    );
    let after_second = fs::read(store.manifest_path()).unwrap();
    assert!(after_second.starts_with(&after_first));
    assert!(after_second.len() > after_first.len());

    // Skipped (an identical re-registration) leaves the bytes alone.
    assert_eq!(
        store.register_work(&second.clone()).unwrap(),
        RegisterOutcome::Skipped
    );
    assert_eq!(fs::read(store.manifest_path()).unwrap(), after_second);

    // Conflict (a divergent payload, same key) leaves the bytes alone.
    let mut divergent = second;
    divergent.author_id = Some("MS4wLjABBBBB".to_string());
    assert_eq!(
        store.register_work(&divergent).unwrap(),
        RegisterOutcome::Conflict
    );
    assert_eq!(fs::read(store.manifest_path()).unwrap(), after_second);
}

// ---------------------------------------------------------------------------
// FR-LB-03-A2 — concurrent registration of the same work
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_03_a2_concurrent_same_work_registers_exactly_once() {
    let (tmp, store) = store_in("fr-lb-03-a2");
    let store = Arc::new(store);
    let files = vec![place_file(
        &tmp.path,
        "抖音/作者/post/w/video.mp4",
        b"video",
    )];
    let input = Arc::new(sample_input(files));

    // Two "runs" race on the same (platform, work_id).
    let outcomes = std::thread::scope(|scope| {
        (0..2)
            .map(|_| {
                let store = Arc::clone(&store);
                let input = Arc::clone(&input);
                scope.spawn(move || store.register_work(&input).unwrap())
            })
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });

    assert_eq!(
        outcomes
            .iter()
            .filter(|o| **o == RegisterOutcome::Created)
            .count(),
        1,
        "exactly one Created: {outcomes:?}"
    );
    assert!(outcomes.iter().all(|o| matches!(
        o,
        RegisterOutcome::Created | RegisterOutcome::Skipped | RegisterOutcome::Conflict
    )),);
    assert!(
        outcomes.contains(&RegisterOutcome::Skipped)
            || outcomes.contains(&RegisterOutcome::Conflict),
        "the loser is Skipped or Conflict: {outcomes:?}"
    );

    // One entry, one Manifest line.
    assert!(store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .is_some());
    assert_eq!(manifest_lines(&store).len(), 1);
}

#[test]
fn concurrent_distinct_works_keep_every_line_intact() {
    // The other side of concurrency: distinct works racing must not
    // interleave their appended lines.
    let (tmp, store) = store_in("concurrent-distinct");
    let store = Arc::new(store);

    let root = tmp.path.as_path();
    let outcomes = std::thread::scope(|scope| {
        (0..6)
            .map(|index| {
                let store = Arc::clone(&store);
                let relative = format!("抖音/作者/post/w{index}/video.mp4");
                scope.spawn(move || {
                    let mut input = sample_input(vec![place_file(root, &relative, b"video")]);
                    input.work_id = format!("73312033418900490{index}");
                    store.register_work(&input).unwrap()
                })
            })
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });

    assert!(
        outcomes.iter().all(|o| *o == RegisterOutcome::Created),
        "{outcomes:?}"
    );
    let records = parse_manifest(&store);
    assert_eq!(records.len(), 6);
    let mut registered: Vec<&str> = records.iter().map(|r| r.work_id.as_str()).collect();
    registered.sort_unstable();
    assert_eq!(
        registered,
        vec![
            "733120334189004900",
            "733120334189004901",
            "733120334189004902",
            "733120334189004903",
            "733120334189004904",
            "733120334189004905",
        ]
    );
}

#[test]
fn concurrent_register_and_rebuild_never_lose_lines() {
    // Regression for the rebuild lost-update window: rebuild_manifest
    // must take the manifest lock for its *snapshot*, not only its
    // write. The racy shape — snapshot (list_entries + the stat loop)
    // first, lock only around the write — lets a registration that
    // commits and appends inside the window have its legitimate line
    // overwritten by the rebuild's stale view, which INV-LIB-03's
    // recovery exception does not sanction (it may only sweep crash
    // debris). The fix is the lock-order argument in rebuild_manifest's
    // comments; this test is its executable witness.
    //
    // 手法 (handshaken race + last-round-decisive invariant): a corpus
    // of 12 works × 10 files is registered first (it makes the rebuild's
    // stat loop — and therefore its snapshot-to-write gap — several
    // milliseconds wide). Each racing round then handshakes: the
    // rebuilder sets a flag and *immediately* calls rebuild_manifest
    // (its snapshot is microseconds away); the registrar waits for that
    // flag, sleeps 1ms (the snapshot is comfortably in the past), and
    // registers one more work (its commit and append land ~1.5ms into
    // the round, far inside the rebuild's multi-millisecond gap).
    // Both margins are milliseconds wide, so the interleave is not a
    // scheduler lottery. Rounds after the first would re-heal a loss
    // (their rebuilds snapshot the healed set), so the final round is
    // the decisive one: nothing runs after it, and its raced work must
    // still have its line. No deterministic production seam exists
    // (injecting one would need a pause hook inside rebuild_manifest);
    // the handshaken margins stand in for it.
    const CORPUS: usize = 12;
    const FILES_PER_WORK: usize = 10;
    const ROUNDS: usize = 3;
    let (tmp, store) = store_in("concurrent-register-rebuild");
    let store = Arc::new(store);

    // The corpus: wide file lists stretch the rebuild's middle phase.
    for index in 0..CORPUS {
        let files: Vec<RegisterFile> = (0..FILES_PER_WORK)
            .map(|file| {
                place_file(
                    &tmp.path,
                    &format!("抖音/作者/post/c{index}/f{file}.dat"),
                    b"v",
                )
            })
            .collect();
        let mut input = sample_input(files);
        input.work_id = format!("73312033418900490{index:02}");
        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Created
        );
    }

    for round in 0..ROUNDS {
        let raced = {
            let store = Arc::clone(&store);
            let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let registrar = {
                let store = Arc::clone(&store);
                let root = tmp.path.clone();
                let started = Arc::clone(&started);
                std::thread::spawn(move || {
                    while !started.load(std::sync::atomic::Ordering::Acquire) {
                        std::thread::yield_now();
                    }
                    // Give the rebuild's snapshot a 1ms head start.
                    std::thread::sleep(std::time::Duration::from_millis(1));
                    let mut input = sample_input(vec![place_file(
                        &root,
                        &format!("抖音/作者/post/r{round}/video.mp4"),
                        b"video",
                    )]);
                    input.work_id = format!("7331203341890049r{round}");
                    store.register_work(&input).unwrap()
                })
            };
            // The rebuilder: flag first, snapshot microseconds later.
            started.store(true, std::sync::atomic::Ordering::Release);
            let report = store.rebuild_manifest().unwrap();
            let outcome = registrar.join().unwrap();
            assert_eq!(report.entries, CORPUS + round);
            assert_eq!(outcome, RegisterOutcome::Created);
            format!("7331203341890049r{round}")
        };

        // After every round — and decisively after the last, with no
        // later rebuild to heal a loss — the raced work keeps its line.
        let records = parse_manifest(&store);
        assert!(
            records.iter().any(|record| record.work_id == raced),
            "round {round}: the raced registration must keep its Manifest line"
        );
    }

    // And the whole set is intact: corpus + every raced work, on the
    // manifest exactly as the threads left it.
    let records = parse_manifest(&store);
    let mut ids: Vec<&str> = records.iter().map(|r| r.work_id.as_str()).collect();
    ids.sort_unstable();
    // Duplicate detection (T 1.7 review, round 2): every work exactly
    // one line. A transient duplicate would need a rebuild to snapshot
    // a committed-but-unappended entry and then the pending append to
    // write the same line again — the ε window register_work closes by
    // holding the manifest lock across its insert and append (its
    // deterministic witness is the inline unit test
    // register_commits_and_appends_under_one_manifest_lock_hold); this
    // assertion is the same invariant asserted on the raced manifest,
    // and the sorted multiset equality below subsumes it as well.
    assert!(
        ids.windows(2).all(|pair| pair[0] != pair[1]),
        "no work may carry two Manifest lines: {ids:?}"
    );
    let mut expected: Vec<String> = (0..CORPUS)
        .map(|index| format!("73312033418900490{index:02}"))
        .collect();
    expected.extend((0..ROUNDS).map(|round| format!("7331203341890049r{round}")));
    expected.sort_unstable();
    assert_eq!(ids, expected.iter().map(String::as_str).collect::<Vec<_>>());
}

// ---------------------------------------------------------------------------
// FR-LB-03-A3 — torn tail and the rebuild
// ---------------------------------------------------------------------------

#[test]
fn fr_lb_03_a3_torn_tail_is_terminated_then_swept_by_rebuild() {
    let (tmp, store) = store_in("fr-lb-03-a3");

    // Two healthy registrations.
    for work in ["7331203341890049058", "7331203341890049059"] {
        let mut input = sample_input(vec![place_file(
            &tmp.path,
            &format!("抖音/作者/post/{work}/video.mp4"),
            b"video",
        )]);
        input.work_id = work.to_string();
        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Created
        );
    }
    let healthy = fs::read(store.manifest_path()).unwrap();

    // The third work: committed, then "killed" mid-append — the
    // read-only manifest takes the registration through its commit and
    // fails the append (platform premise: the module docs' table); the
    // fragment below then stands in for the bytes the dying process
    // half-wrote.
    set_readonly(store.manifest_path(), true);
    let mut third = sample_input(vec![place_file(
        &tmp.path,
        "抖音/作者/post/7331203341890049060/video.mp4",
        b"video",
    )]);
    third.work_id = "7331203341890049060".to_string();
    let third_error = store
        .register_work(&third)
        .expect_err("the read-only manifest must fail the append");
    assert!(matches!(third_error, LibraryError::Manifest(_)));
    set_readonly(store.manifest_path(), false);

    let torn = r#"{"date":"2024-02-07","platfo"#;
    {
        let mut file = OpenOptions::new()
            .append(true)
            .open(store.manifest_path())
            .unwrap();
        file.write_all(torn.as_bytes()).unwrap();
    }

    // The next append terminates the fragment first — the healthy
    // bytes are untouched and the new line parses.
    let mut fourth = sample_input(vec![place_file(
        &tmp.path,
        "抖音/作者/post/7331203341890049061/video.mp4",
        b"video",
    )]);
    fourth.work_id = "7331203341890049061".to_string();
    assert_eq!(
        store.register_work(&fourth).unwrap(),
        RegisterOutcome::Created
    );
    let text = fs::read_to_string(store.manifest_path()).unwrap();
    assert!(text.starts_with(String::from_utf8_lossy(&healthy).as_ref()));
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 4, "2 healthy + the fragment + the new line");
    assert_eq!(lines[2], torn, "the fragment stays, terminated");
    assert!(ManifestRecord::from_line(lines[3]).is_ok());

    // Rebuild sweeps the debris: every committed work, complete lines,
    // nothing else.
    let report = store.rebuild_manifest().unwrap();
    assert_eq!(report.entries, 4);
    assert_eq!(report.missing_files, 0);
    let records = parse_manifest(&store);
    let mut ids: Vec<&str> = records.iter().map(|r| r.work_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        vec![
            "7331203341890049058",
            "7331203341890049059",
            "7331203341890049060",
            "7331203341890049061",
        ]
    );
}

// ---------------------------------------------------------------------------
// INV-LIB-02 + INV-LIB-05 — rejected registrations write nothing
// ---------------------------------------------------------------------------

#[test]
fn inv_lib_02_files_outside_the_root_register_nothing() {
    let (_tmp, store) = store_in("inv-lib-02");
    let foreign_root = TempDir::new("inv-lib-02-foreign");
    let foreign = place_file(&foreign_root.path, "outside.mp4", b"video");

    let error = store
        .register_work(&sample_input(vec![foreign]))
        .unwrap_err();
    assert!(
        matches!(error, LibraryError::FileOutsideRoot { .. }),
        "{error}"
    );

    // No half registration and no orphan Manifest line.
    assert!(store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .is_none());
    assert!(manifest_lines(&store).is_empty());
}

#[test]
fn inv_lib_05_unrenamed_part_files_register_nothing() {
    // Crash windows 1–2: the `.part` exists, the target does not.
    let (tmp, store) = store_in("inv-lib-05-part");
    let work_dir = tmp.path.join("抖音/作者/post/w");
    fs::create_dir_all(&work_dir).unwrap();
    fs::write(work_dir.join("video.mp4.part"), b"partial").unwrap();

    let error = store
        .register_work(&sample_input(vec![RegisterFile {
            path: work_dir.join("video.mp4"),
            size: 7,
        }]))
        .unwrap_err();
    assert!(matches!(error, LibraryError::FileMissing { .. }), "{error}");

    assert!(store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .is_none());
    assert!(manifest_lines(&store).is_empty());
}

#[test]
fn divergent_payload_returns_conflict_and_keeps_the_first_entry() {
    let (tmp, store) = store_in("conflict-public");
    let files = vec![place_file(
        &tmp.path,
        "抖音/作者/post/w/video.mp4",
        b"video",
    )];
    assert_eq!(
        store.register_work(&sample_input(files)).unwrap(),
        RegisterOutcome::Created
    );
    let first = store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .unwrap();

    // Same key, a different file layout — Conflict, first writer wins.
    let divergent = sample_input(vec![
        place_file(&tmp.path, "抖音/作者/post/w/video.mp4", b"video"),
        place_file(&tmp.path, "抖音/作者/post/w/cover.jpg", b"cover"),
    ]);
    assert_eq!(
        store.register_work(&divergent).unwrap(),
        RegisterOutcome::Conflict
    );
    assert_eq!(
        store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .unwrap(),
        first,
        "the stored entry is untouched"
    );
    assert_eq!(manifest_lines(&store).len(), 1);
}

// ---------------------------------------------------------------------------
// Library root configurability
// ---------------------------------------------------------------------------

#[test]
fn library_root_follows_the_setting_and_errors_readably() {
    // Unset → the documented default: {app data dir}/collections.
    let settings = SettingsStore::open_in_memory().unwrap();
    let app_data = Path::new("C:/Users/demo/AppData/Roaming/com.lumicatch.app");
    assert_eq!(
        resolve_library_root(&settings, &app_data.join(DEFAULT_LIBRARY_DIR_NAME)).unwrap(),
        app_data.join(DEFAULT_LIBRARY_DIR_NAME)
    );

    // A configured absolute root is what the store lands in.
    let (configured, _guard) = {
        let t = TempDir::new("configured-root");
        let path = t.path.clone();
        (path, t)
    };
    settings
        .set_string(
            LIBRARY_ROOT_SETTING_KEY,
            configured.to_string_lossy().as_ref(),
        )
        .unwrap();
    assert_eq!(
        resolve_library_root(&settings, &app_data.join(DEFAULT_LIBRARY_DIR_NAME)).unwrap(),
        configured
    );

    let store = LibraryStore::new(
        Database::open_in_memory().unwrap(),
        resolve_library_root(&settings, &app_data.join(DEFAULT_LIBRARY_DIR_NAME)).unwrap(),
    )
    .unwrap();
    let files = vec![place_file(
        store.library_root(),
        "抖音/作者/post/w/video.mp4",
        b"v",
    )];
    assert_eq!(
        store.register_work(&sample_input(files)).unwrap(),
        RegisterOutcome::Created
    );
    assert!(store.manifest_path().starts_with(&configured));

    // Ambiguous values fail with readable errors instead of a silent
    // fallback.
    for bad in ["relative/root", "  ", "C:/a/../b"] {
        settings.set_string(LIBRARY_ROOT_SETTING_KEY, bad).unwrap();
        let error =
            resolve_library_root(&settings, &app_data.join(DEFAULT_LIBRARY_DIR_NAME)).unwrap_err();
        assert!(
            matches!(error, LibraryError::InvalidLibraryRoot { .. }),
            "{bad}: {error}"
        );
    }
}

// ---------------------------------------------------------------------------
// Long-path placement (the longPathAware handoff)
// ---------------------------------------------------------------------------

#[test]
fn long_paths_register_and_roundtrip() {
    // The naming engine allows full paths up to 1023 bytes — far past
    // Windows' traditional 260-character MAX_PATH. With the
    // longPathAware manifest (see build.rs) and Rust std's verbatim
    // fallback, a work placed on such a path registers and reads back.
    let (tmp, store) = store_in("long-path");
    let engine = naming_engine(&tmp.path);
    let mut input = sample_name_input();
    // ASCII filler packs UTF-16 units — the fixture must exceed
    // MAX_PATH's 260 *units*, not merely 260 bytes.
    input.title = Some("T".repeat(180));
    input.author_nickname = "A".repeat(60);
    let dir = engine.work_dir(&input).unwrap();

    let full = dir.full_path.display().to_string();
    assert!(
        full.chars().count() > 260,
        "the fixture must exceed MAX_PATH (260 units), got {full} ({} units)",
        full.chars().count()
    );

    let files = vec![place_file(&dir.full_path, "video.mp4", b"video")];
    assert_eq!(
        store.register_work(&sample_input(files)).unwrap(),
        RegisterOutcome::Created
    );

    let entry = store
        .lookup("douyin", "7331203341890049058")
        .unwrap()
        .unwrap();
    assert_eq!(entry.files.len(), 1);
    assert!(
        tmp.path.join(Path::new(&entry.files[0].path)).is_file(),
        "the recorded long path resolves on disk"
    );
    assert_eq!(parse_manifest(&store).len(), 1);
}
