//! The account store (T 1.9 / FR-AC-01): the `account` table on the
//! app's SQLite database, holding **only ciphertext** — the sealed
//! cookie set (`nonce` + `ciphertext`), never plaintext (INV-ACC-01).
//!
//! # Why the table lives here, not in `storage`'s migration list
//!
//! The Account aggregate owns its persistence shape (context map), and
//! this phase's scope pins `src-tauri/src/storage/**` untouched — the
//! table is therefore created by this module, with the same idempotent
//! `CREATE TABLE IF NOT EXISTS` discipline the migration runner's
//! baseline scripts use. A later phase that opens the storage layer
//! may fold this DDL into a numbered migration unchanged (the table
//! shape is already final here).
//!
//! # Row shape
//!
//! * `account_id` — a UUID v4 string, the aggregate root id;
//! * `platform` + `label` — the display identity (M1 label defaults to
//!   the platform name; custom labels land in Phase 3);
//! * `status` — the login state machine's stored state. M1 persists
//!   only `active` (the one stable state); `logging_in`/`aborted` are
//!   transient window-scoped states that never reach the database — an
//!   aborted login writes **no row at all** (J4-E: no ghost account);
//! * `cookie_ciphertext` + `cookie_nonce` — the sealed cookie set
//!   (see `crypto`), sealed per record (INV-ACC-02);
//! * timestamps: `created_at` / `last_validated_at` / `last_used_at`
//!   (RFC3339 UTC, matching the rest of the schema's convention).

use std::path::Path;

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::account::crypto::SealedCookies;
use crate::storage::database::{Database, DbError};

/// The account context's own DDL (see the module docs for why it is
/// not a numbered `storage` migration).
const ACCOUNT_DDL: &str = "
CREATE TABLE IF NOT EXISTS account (
    account_id        TEXT PRIMARY KEY,
    platform          TEXT NOT NULL,
    label             TEXT NOT NULL,
    status            TEXT NOT NULL,
    cookie_ciphertext BLOB NOT NULL,
    cookie_nonce      BLOB NOT NULL,
    created_at        TEXT NOT NULL,
    last_validated_at TEXT,
    last_used_at      TEXT
);
";

/// The account table's write failure.
#[derive(Debug, thiserror::Error)]
pub enum AccountStoreError {
    /// The SQLite write or read failed.
    #[error("the account store query failed")]
    Query(#[from] DbError),
}

/// One account row as the IPC-facing projection: identity and status
/// only — the sealed cookie set stays inside the store (it crosses no
/// boundary; a session is unsealed in memory only when a platform
/// request needs it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountRecord {
    /// The aggregate root's UUID.
    pub account_id: String,
    /// The platform this account logs into (e.g. `douyin`).
    pub platform: String,
    /// The user-visible label (M1: the platform name).
    pub label: String,
    /// The persisted login state — `active` in M1.
    pub status: String,
    /// When the account was created (RFC3339 UTC).
    pub created_at: String,
}

/// Read/write access to the `account` table.
pub struct AccountStore {
    db: Database,
}

impl AccountStore {
    /// Wraps an already-opened database, ensuring the account table.
    pub fn new(db: Database) -> Result<Self, AccountStoreError> {
        let store = Self { db };
        store.ensure_table()?;
        Ok(store)
    }

    /// Opens (or creates) the database at `path` and returns a store.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AccountStoreError> {
        Self::new(Database::open(path)?)
    }

    /// Opens an in-memory store; test entry point.
    pub fn open_in_memory() -> Result<Self, AccountStoreError> {
        Self::new(Database::open_in_memory()?)
    }

    /// Applies the account DDL (idempotent).
    fn ensure_table(&self) -> Result<(), AccountStoreError> {
        self.db
            .with_conn(|conn| conn.execute_batch(ACCOUNT_DDL).map_err(DbError::from))
            .map_err(AccountStoreError::Query)
    }

    /// Inserts one `active` account with its sealed cookie set.
    ///
    /// The sealed set is passed through unchanged: this store never
    /// sees plaintext (INV-ACC-01) and never re-derives keys — the
    /// cipher owns sealing (INV-ACC-02).
    pub fn insert_active(
        &self,
        record: &NewAccount,
        sealed: &SealedCookies,
    ) -> Result<(), AccountStoreError> {
        self.db
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO account (account_id, platform, label, status, \
                     cookie_ciphertext, cookie_nonce, created_at, last_validated_at) \
                     VALUES (?1, ?2, ?3, 'active', ?4, ?5, ?6, ?6)",
                    params![
                        record.account_id,
                        record.platform,
                        record.label,
                        sealed.ciphertext,
                        &sealed.nonce[..],
                        record.created_at,
                    ],
                )
                .map_err(DbError::from)?;
                Ok(())
            })
            .map_err(AccountStoreError::Query)
    }

    /// Every account row, newest first — the accounts page's list.
    pub fn list(&self) -> Result<Vec<AccountRecord>, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(
                        "SELECT account_id, platform, label, status, created_at \
                         FROM account ORDER BY created_at DESC, account_id",
                    )
                    .map_err(DbError::from)?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok(AccountRecord {
                            account_id: row.get(0)?,
                            platform: row.get(1)?,
                            label: row.get(2)?,
                            status: row.get(3)?,
                            created_at: row.get(4)?,
                        })
                    })
                    .map_err(DbError::from)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
    }

    /// How many account rows exist — the ghost-account assertion's
    /// query (an aborted login leaves zero).
    pub fn count(&self) -> Result<u64, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                conn.query_row("SELECT COUNT(*) FROM account", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
            .map(|count| count as u64)
    }

    /// Reads one record's sealed cookie set straight off the row — for
    /// the unsealing path (Phase 3 adapters) and the ciphertext
    /// assertions. Ciphertext only; never plaintext.
    pub fn sealed_cookies(
        &self,
        account_id: &str,
    ) -> Result<Option<SealedCookies>, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                conn.query_row(
                    "SELECT cookie_ciphertext, cookie_nonce FROM account WHERE account_id = ?1",
                    params![account_id],
                    |row| {
                        let ciphertext: Vec<u8> = row.get(0)?;
                        let nonce: Vec<u8> = row.get(1)?;
                        let nonce: [u8; crate::account::crypto::NONCE_LEN] = match nonce.try_into()
                        {
                            Ok(nonce) => nonce,
                            Err(_) => {
                                return Err(rusqlite::Error::InvalidColumnType(
                                    0,
                                    "cookie_nonce".to_owned(),
                                    rusqlite::types::Type::Blob,
                                ))
                            }
                        };
                        Ok(SealedCookies { nonce, ciphertext })
                    },
                )
                .optional()
                .map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
    }

    /// Runs an arbitrary SQL statement against the store's connection —
    /// the raw-column inspection point the FR-AC-01-A1 ciphertext
    /// assertion reads through (what actually landed in the file).
    #[cfg(test)]
    pub(crate) fn raw_column(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> Result<Vec<Vec<u8>>, AccountStoreError> {
        use rusqlite::Connection;
        self.db
            .with_conn(|conn: &Connection| {
                let mut stmt = conn.prepare(sql).map_err(DbError::from)?;
                let rows = stmt
                    .query_map(params, |row| row.get::<_, Vec<u8>>(0))
                    .map_err(DbError::from)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
    }
}

/// One new account row's identity half (the sealed set arrives beside
/// it in `insert_active`).
pub struct NewAccount {
    /// The aggregate root's UUID.
    pub account_id: String,
    /// The platform (e.g. `douyin`).
    pub platform: String,
    /// The user-visible label (M1: the platform's display name).
    pub label: String,
    /// RFC3339 UTC creation time.
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::crypto::{AccountCipher, StaticMasterKey};

    /// A helper sealing one account's cookie header.
    fn sealed_for(cipher: &AccountCipher, account_id: &str) -> SealedCookies {
        cipher
            .seal(account_id, "douyin", "sessionid=abc; ttwid=device")
            .expect("seal")
    }

    /// Rows round-trip through list(), in newest-first order.
    #[test]
    fn rows_round_trip_newest_first() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticMasterKey::zero()).expect("cipher");
        for (id, created) in [
            ("acc-1", "2026-12-04T01:00:00Z"),
            ("acc-2", "2026-12-04T02:00:00Z"),
        ] {
            store
                .insert_active(
                    &NewAccount {
                        account_id: id.to_owned(),
                        platform: "douyin".to_owned(),
                        label: "douyin".to_owned(),
                        created_at: created.to_owned(),
                    },
                    &sealed_for(&cipher, id),
                )
                .expect("insert");
        }
        let rows = store.list().expect("list");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].account_id, "acc-2", "newest first");
        assert_eq!(rows[0].status, "active");
        assert_eq!(store.count().expect("count"), 2);
    }

    /// The sealed set reads back off the row and opens with the same
    /// record identity.
    #[test]
    fn sealed_cookies_read_back() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticMasterKey::zero()).expect("cipher");
        let sealed = sealed_for(&cipher, "acc-1");
        store
            .insert_active(
                &NewAccount {
                    account_id: "acc-1".to_owned(),
                    platform: "douyin".to_owned(),
                    label: "douyin".to_owned(),
                    created_at: "2026-12-04T01:00:00Z".to_owned(),
                },
                &sealed,
            )
            .expect("insert");
        let read_back = store.sealed_cookies("acc-1").expect("read").expect("row");
        assert_eq!(read_back, sealed);
        let opened = cipher.open("acc-1", "douyin", &read_back).expect("open");
        assert_eq!(opened, "sessionid=abc; ttwid=device");
    }

    /// What actually landed in the file: the raw cookie_ciphertext
    /// column bytes contain no plaintext fragments.
    #[test]
    fn raw_column_holds_no_plaintext() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticMasterKey::zero()).expect("cipher");
        let sealed = sealed_for(&cipher, "acc-1");
        store
            .insert_active(
                &NewAccount {
                    account_id: "acc-1".to_owned(),
                    platform: "douyin".to_owned(),
                    label: "douyin".to_owned(),
                    created_at: "2026-12-04T01:00:00Z".to_owned(),
                },
                &sealed,
            )
            .expect("insert");
        let raw = store
            .raw_column(
                "SELECT cookie_ciphertext FROM account WHERE account_id = ?1",
                &[&"acc-1"],
            )
            .expect("raw column");
        assert_eq!(raw.len(), 1);
        let as_text = String::from_utf8_lossy(&raw[0]);
        assert!(!as_text.contains("sessionid"));
        assert!(!as_text.contains("ttwid"));
        assert!(!as_text.contains("abc"));
    }
}
