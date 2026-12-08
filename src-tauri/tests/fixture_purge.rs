//! Release-startup fixture purge test (audit r1, channel 1).
//!
//! Seeds a fixture-platform account row, runs the purge, and asserts the
//! row is deleted — proving the idempotent release-startup cleanup that
//! removes `platform = 'fixture'` rows from the production database.
//!
//! The test follows the temp-file convention from `tests/common/mod.rs`
//! (unique path under `std::env::temp_dir`, cleaned up on drop).

use std::sync::atomic::{AtomicU64, Ordering};

use lumicatch_lib::account::{AccountCipher, AccountStore, NewAccount, StaticKeyProvider};
use lumicatch_lib::app::purge_fixture_rows;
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
