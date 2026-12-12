//! Release-startup fixture purge test (audit r1, channel 1).
//!
//! Seeds a fixture-platform account row, runs the purge, and asserts the
//! row is deleted — proving the idempotent release-startup cleanup that
//! removes `platform = 'fixture'` rows from the production database.
//!
//! The foreign-key regression (cross-review B2, `fix/purge-fk-order`)
//! lives here as well: a fixture task referenced by a leftover run is
//! the residual shape a pre-isolation dev run wrote into the real
//! `app_data_dir`; the purge must delete the run subtree children-first
//! instead of failing the task delete on `run.task_id`'s reference.
//!
//! The test follows the temp-file convention from `tests/common/mod.rs`
//! (unique path under `std::env::temp_dir`, cleaned up on drop).

use std::sync::atomic::{AtomicU64, Ordering};

use lumicatch_lib::account::{AccountCipher, AccountStore, NewAccount, StaticKeyProvider};
use lumicatch_lib::app::purge_fixture_rows;
use lumicatch_lib::core::acquisition::{DownloadOptions, TaskModelError, TaskModelStore};
use lumicatch_lib::platform::contract::{
    AuthorId, ParsedTarget, PlatformId, TargetKind, TargetRef,
};
use lumicatch_lib::storage::database::Database;

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique temp database path, cleaned up on drop.
struct TempDb {
    path: std::path::PathBuf,
}

impl TempDb {
    fn new() -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-purge-test-{}-{}.db",
            std::process::id(),
            unique
        ));
        let _ = std::fs::remove_file(&path);
        Self { path }
    }
}

impl Drop for TempDb {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Seeds a fixture-platform account, purges, and asserts the row is gone.
#[test]
fn purge_removes_fixture_platform_account() {
    let temp = TempDb::new();

    // --- Seed: insert a fixture-platform account ---
    {
        let store = AccountStore::open(&temp.path).expect("the store opens");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("the cipher builds");
        let sealed = cipher
            .seal("fixture-test-account", "fixture", "fake-cookie-header")
            .expect("sealing succeeds");
        store
            .insert_active(
                &NewAccount {
                    account_id: "fixture-test-account".to_string(),
                    platform: "fixture".to_string(),
                    label: "Fixture Test".to_string(),
                    created_at: "2024-01-01T00:00:00Z".to_string(),
                },
                &sealed,
            )
            .expect("the fixture account inserts");
        assert_eq!(store.count().expect("count"), 1, "the fixture row exists");
    }

    // --- Purge: run the release-startup cleanup ---
    {
        let db = Database::open(&temp.path).expect("the database opens");
        purge_fixture_rows(&db).expect("the purge succeeds");
    }

    // --- Assert: the fixture row is gone ---
    {
        let store = AccountStore::open(&temp.path).expect("the store reopens");
        assert_eq!(
            store.count().expect("count"),
            0,
            "the fixture account should be purged"
        );
    }

    // --- Idempotent: a second purge finds nothing and is silent ---
    {
        let db = Database::open(&temp.path).expect("the database reopens");
        purge_fixture_rows(&db).expect("the idempotent re-purge succeeds");
    }
}

/// A non-fixture account survives the purge — only `platform = 'fixture'`
/// rows are removed.
#[test]
fn purge_preserves_non_fixture_account() {
    let temp = TempDb::new();

    {
        let store = AccountStore::open(&temp.path).expect("the store opens");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("the cipher builds");
        let sealed = cipher
            .seal("real-account", "douyin", "fake-cookie-header")
            .expect("sealing succeeds");
        store
            .insert_active(
                &NewAccount {
                    account_id: "real-account".to_string(),
                    platform: "douyin".to_string(),
                    label: "Douyin".to_string(),
                    created_at: "2024-01-01T00:00:00Z".to_string(),
                },
                &sealed,
            )
            .expect("the real account inserts");
        assert_eq!(store.count().expect("count"), 1);
    }

    {
        let db = Database::open(&temp.path).expect("the database opens");
        purge_fixture_rows(&db).expect("the purge succeeds");
    }

    {
        let store = AccountStore::open(&temp.path).expect("the store reopens");
        assert_eq!(
            store.count().expect("count"),
            1,
            "the non-fixture account survives the purge"
        );
    }
}

/// The foreign-key regression (cross-review B2, `fix/purge-fk-order`):
/// a fixture task **referenced by a run** — the residual shape a dev
/// run left in the real `app_data_dir` before `LUMICATCH_DATA_DIR`
/// isolation existed (the dev task seed writes task → run → run_item
/// exactly through these store lanes). The bundled SQLite enforces
/// foreign keys on every connection (compile-time default; the engine
/// layer never turns the pragma off), and `run.task_id REFERENCES
/// task(id)` / `run_item.run_id REFERENCES run(id)` /
/// `incremental_cursor.task_id REFERENCES task(id)` carry no CASCADE —
/// so a purge that deletes the task first fails with `FOREIGN KEY
/// constraint failed` and takes the release startup down with it.
/// The purge must delete children first and leave no residue.
#[test]
fn purge_removes_fixture_task_referenced_by_runs() {
    let temp = TempDb::new();

    // --- Seed: the residual shape — fixture task + its run + its item
    // and cursor, plus a non-fixture task subtree as the survivor
    // control (both seeded through the store's public writes, the same
    // lanes the dev seed used) ---
    let (fixture_task_id, fixture_run_id, real_task_id, real_run_id) = {
        let store = TaskModelStore::new(Database::open(&temp.path).expect("the db opens"));
        let options = DownloadOptions::default();

        let fixture_task_id = store
            .insert_manual_task("https://fixture.local/author/leftover", &options, None)
            .expect("the fixture task inserts");
        store
            .resolve_task_target(
                fixture_task_id,
                &ParsedTarget {
                    platform: PlatformId::new("fixture"),
                    kind: TargetKind::AuthorPosts,
                    reference: TargetRef::Author {
                        author_id: AuthorId::new("leftover-author"),
                    },
                },
            )
            .expect("the fixture target resolves");
        let fixture_run_id = store
            .insert_run(fixture_task_id)
            .expect("the run referencing the fixture task inserts");
        store
            .insert_item(fixture_run_id, "fixture", "leftover-work")
            .expect("the fixture run's item inserts");
        store
            .upsert_cursor(fixture_task_id, "leftover-cursor")
            .expect("the fixture task's cursor inserts");

        let real_task_id = store
            .insert_manual_task("https://douyin.local/author/real", &options, None)
            .expect("the real task inserts");
        store
            .resolve_task_target(
                real_task_id,
                &ParsedTarget {
                    platform: PlatformId::new("douyin"),
                    kind: TargetKind::AuthorPosts,
                    reference: TargetRef::Author {
                        author_id: AuthorId::new("real-author"),
                    },
                },
            )
            .expect("the real target resolves");
        let real_run_id = store
            .insert_run(real_task_id)
            .expect("the real task's run inserts");
        store
            .insert_item(real_run_id, "douyin", "real-work")
            .expect("the real run's item inserts");
        store
            .upsert_cursor(real_task_id, "real-cursor")
            .expect("the real task's cursor inserts");

        (fixture_task_id, fixture_run_id, real_task_id, real_run_id)
    };

    // --- Purge: must succeed — under the pre-fix order this returns
    // `FOREIGN KEY constraint failed` on the task delete and, in the
    // release setup hook, panics the startup ---
    {
        let db = Database::open(&temp.path).expect("the db reopens");
        purge_fixture_rows(&db).expect("the purge succeeds despite the run reference");
    }

    // --- Assert: the fixture subtree is gone, the real subtree stands ---
    {
        let store = TaskModelStore::new(Database::open(&temp.path).expect("the db reopens"));

        assert!(
            matches!(
                store.task(fixture_task_id),
                Err(TaskModelError::TaskNotFound { .. })
            ),
            "the fixture task is purged"
        );
        assert!(
            matches!(
                store.run(fixture_run_id),
                Err(TaskModelError::RunNotFound { .. })
            ),
            "the run that referenced the fixture task is purged"
        );
        assert!(
            store
                .items_of_run(fixture_run_id)
                .expect("the items query succeeds")
                .is_empty(),
            "the fixture run's item is purged"
        );
        assert!(
            store
                .cursor(fixture_task_id)
                .expect("the cursor query succeeds")
                .is_none(),
            "the fixture task's incremental cursor is purged"
        );

        let real_task = store.task(real_task_id).expect("the real task survives");
        assert_eq!(
            real_task
                .target
                .as_ref()
                .map(|target| target.platform.as_str()),
            Some("douyin"),
            "the real task keeps its platform"
        );
        assert!(
            store.run(real_run_id).expect("the real run survives").state
                == lumicatch_lib::core::acquisition::RunState::Queued,
            "the real run survives"
        );
        assert_eq!(
            store
                .items_of_run(real_run_id)
                .expect("the real items load")
                .len(),
            1,
            "the real run's item survives"
        );
        assert!(
            store
                .cursor(real_task_id)
                .expect("the cursor loads")
                .is_some(),
            "the real task's cursor survives"
        );
    }

    // --- Idempotent: a second purge over the purged database is a
    // silent no-op ---
    {
        let db = Database::open(&temp.path).expect("the db reopens");
        purge_fixture_rows(&db).expect("the idempotent re-purge succeeds");
    }
}
