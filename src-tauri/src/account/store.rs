//! The account store (T 1.9 / FR-AC-04): the `account` table on the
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
//! # Row shape (the Account aggregate, §2.1)
//!
//! * `account_id` — a UUID v4 string, the aggregate root id;
//! * `platform` + `label` — the display identity: same-platform
//!   accounts coexist (INV-ACC-02), distinguished by the user's label
//!   (“个人号”/“工作号”; T 3.1's rename writes it);
//! * `status` — the login state machine's stored state (see
//!   [`SessionStatus`]; logins insert `active`, and the guarded
//!   [`AccountStore::set_status`] is the transition machine's storage
//!   half — the `expired` edges' writer is T 3.3's maintenance lane);
//! * `cookie_ciphertext` + `cookie_nonce` — the sealed cookie set
//!   (see `crypto`), sealed **per record** so same-platform accounts
//!   never share keys or ciphertexts (INV-ACC-02);
//! * timestamps: `created_at` / `last_validated_at` / `last_used_at`
//!   (RFC3339 UTC, matching the rest of the schema's convention) —
//!   the audit triple. `insert_active` stamps the first two; the last
//!   stays `NULL` until a task actually uses the session (T 3.4).
//!
//! The M1 single-account DDL already carried this full shape, so
//! T 3.1's multi-account support is behavior, not schema: no new
//! columns, no migration.

use std::path::Path;

use rusqlite::{params, OptionalExtension};
use serde::Serialize;

use crate::account::crypto::SealedCookies;
use crate::account::session::{SessionStatus, UnknownSessionStatus};
use crate::storage::database::{Database, DbError};

/// The account context's own DDL (see the module docs for why it is
/// not a numbered `storage` migration).
pub(crate) const ACCOUNT_DDL: &str = "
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
    /// A row's `status` cell is not a known [`SessionStatus`] code —
    /// refused rather than mapped (fail closed; see `session`).
    #[error(transparent)]
    CorruptStatus(#[from] UnknownSessionStatus),
}

/// The guarded status write's outcome ([`AccountStore::set_status`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusWrite {
    /// The row moved `from → to`.
    Changed,
    /// No row carries the account id.
    Missing,
    /// The row exists but did not hold `from` — the guard refused the
    /// write (the state moved concurrently; the caller re-reads).
    Guarded {
        /// The row's actual current state.
        actual: SessionStatus,
    },
}

/// One account row as the IPC-facing projection: identity, status, and
/// the audit triple — the sealed cookie set stays inside the store (it
/// crosses no boundary; a session is unsealed in memory only when a
/// platform request needs it). No session material, ever.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AccountRecord {
    /// The aggregate root's UUID.
    pub account_id: String,
    /// The platform this account logs into (e.g. `douyin`).
    pub platform: String,
    /// The user-visible label (“个人号”/“工作号”; defaults to the
    /// platform name until renamed).
    pub label: String,
    /// The persisted login state (see [`SessionStatus`]).
    pub status: SessionStatus,
    /// When the account was created (RFC3339 UTC).
    pub created_at: String,
    /// When the session was last validated (RFC3339 UTC). Stamped at
    /// the login landing — `insert_active` writes the creation time,
    /// the login itself being the first validation — and re-stamped
    /// by every later successful validation (T 3.3's lane) and by the
    /// `expired → active` recovery ([`AccountStore::set_status`]'s
    /// `validated_at` parameter).
    pub last_validated_at: Option<String>,
    /// When a task last used the session (RFC3339 UTC); `NULL` until
    /// the task-binding lane lands (T 3.4).
    pub last_used_at: Option<String>,
}

/// Reads one row's projection columns; `Ok(None)` when the account id
/// is unknown, an error when the row's `status` cell is foreign.
fn read_record(row: &rusqlite::Row<'_>) -> Result<AccountRecord, rusqlite::Error> {
    let status_code: String = row.get(3)?;
    let status = SessionStatus::try_from(status_code.as_str()).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            Box::new(UnknownSessionStatus { found: status_code }),
        )
    })?;
    Ok(AccountRecord {
        account_id: row.get(0)?,
        platform: row.get(1)?,
        label: row.get(2)?,
        status,
        created_at: row.get(4)?,
        last_validated_at: row.get(5)?,
        last_used_at: row.get(6)?,
    })
}

/// The row-projection column list, shared by `list` and `get` (the
/// index contract `read_record` reads through).
const RECORD_COLUMNS: &str =
    "account_id, platform, label, status, created_at, last_validated_at, last_used_at";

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
    /// Same-platform rows coexist (INV-ACC-02) ordered by creation,
    /// so the freshest login heads the card list.
    pub fn list(&self) -> Result<Vec<AccountRecord>, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                let mut stmt = conn
                    .prepare(&format!(
                        "SELECT {RECORD_COLUMNS} FROM account ORDER BY created_at DESC, account_id"
                    ))
                    .map_err(DbError::from)?;
                let rows = stmt.query_map([], read_record).map_err(DbError::from)?;
                rows.collect::<Result<Vec<_>, _>>().map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
    }

    /// One account row, when the id exists — the delete-preview's and
    /// the rename's read half.
    pub fn get(&self, account_id: &str) -> Result<Option<AccountRecord>, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                conn.query_row(
                    &format!("SELECT {RECORD_COLUMNS} FROM account WHERE account_id = ?1"),
                    params![account_id],
                    read_record,
                )
                .optional()
                .map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
    }

    /// Rewrites one account's label (H1's row edit). The label's
    /// *rules* (trimmed, non-empty, bounded) belong to the aggregate's
    /// use-case layer (`manage`); this store executes the write.
    ///
    /// Returns whether a row changed — `false` means the account id
    /// is unknown (the caller maps that onto its not-found error).
    pub fn rename_label(&self, account_id: &str, label: &str) -> Result<bool, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE account SET label = ?2 WHERE account_id = ?1",
                    params![account_id, label],
                )
                .map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
            .map(|changed| changed > 0)
    }

    /// Deletes one account row — the sealed cookie set leaves with the
    /// row (the ciphertext is destroyed, not orphaned).
    ///
    /// Returns whether a row was removed — `false` means the account
    /// id is unknown. Task unbinding (FR-AC-04-A2) is **not** this
    /// store's concern: the deletion orchestration in `manage` unbinds
    /// through the binding seam before removing the row.
    pub fn delete(&self, account_id: &str) -> Result<bool, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                conn.execute(
                    "DELETE FROM account WHERE account_id = ?1",
                    params![account_id],
                )
                .map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
            .map(|removed| removed > 0)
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

    /// A guarded status write (the state machine's storage half,
    /// T 3.2): the row moves `from → to` **only if it currently holds
    /// `from`** — the compare-and-set that makes an illegal
    /// transition impossible to write even under a race.
    ///
    /// The transition *decision* is the caller's (the pure machine in
    /// `session`; the use case applies
    /// [`SessionEvent`](crate::account::session::SessionEvent) and
    /// hands the resolved pair here) — this store executes the guard.
    ///
    /// `validated_at` stamps `last_validated_at` when `Some` (the
    /// recovered edge `expired → active` arrives from a passing
    /// validation, so the use case passes the now-stamp; a `None`
    /// leaves the column untouched).
    ///
    /// A zero-row answer is split by a follow-up read: [`StatusWrite::Missing`]
    /// (no such account) vs [`StatusWrite::Guarded`] (the row exists
    /// but its state moved on — the caller re-reads and re-applies).
    pub fn set_status(
        &self,
        account_id: &str,
        from: SessionStatus,
        to: SessionStatus,
        validated_at: Option<&str>,
    ) -> Result<StatusWrite, AccountStoreError> {
        let changed = self
            .db
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE account SET status = ?3, \
                     last_validated_at = COALESCE(?4, last_validated_at) \
                     WHERE account_id = ?1 AND status = ?2",
                    params![account_id, from.code(), to.code(), validated_at],
                )
                .map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)?;
        if changed > 0 {
            return Ok(StatusWrite::Changed);
        }
        // Zero rows: unknown id, or the guard refused (the row's
        // current state is not `from`). The follow-up read says which.
        match self.get(account_id)? {
            None => Ok(StatusWrite::Missing),
            Some(record) => Ok(StatusWrite::Guarded {
                actual: record.status,
            }),
        }
    }

    /// Stamps `last_validated_at` on one **active** row — the T 3.3
    /// maintenance lane's A1 write (FR-AC-05-A1: 巡检时 Session 实际有效 →
    /// 保持 active 且 last_validated_at 更新). The status guard is the
    /// CAS half: an account that concurrently fell to `expired` is left
    /// alone (a stale stamp must never refresh an expired row's audit),
    /// and an unknown id reports `false` instead of a silent success.
    pub fn touch_validated(
        &self,
        account_id: &str,
        validated_at: &str,
    ) -> Result<bool, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE account SET last_validated_at = ?2 \
                     WHERE account_id = ?1 AND status = 'active'",
                    params![account_id, validated_at],
                )
                .map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
            .map(|changed| changed > 0)
    }

    /// Stamps `last_used_at` (T 3.1's reserved audit column, T 3.4's
    /// writer): the moment a run actually used the session — the
    /// provide_session lane's final step, **after** the before-use
    /// inspection passed, so a refused run never counts as a use. No
    /// status guard (a use is a fact about time, not validity — the
    /// transition writer owns state); best-effort under a concurrent
    /// delete (`false`, the row moved on).
    pub fn touch_used(&self, account_id: &str, used_at: &str) -> Result<bool, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE account SET last_used_at = ?2 WHERE account_id = ?1",
                    params![account_id, used_at],
                )
                .map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
            .map(|changed| changed > 0)
    }

    /// Rewrites one account's sealed cookie set — the FR-AC-06-A2
    /// recovery's credential half (重新登录 → the *same* row keeps its
    /// identity, its session material is replaced). The cipher seals
    /// under the row's own account id, so the per-record key (and
    /// INV-ACC-02's isolation) survives the replacement; the status
    /// transition (`expired → active`) is **not** this write's concern —
    /// the recovery use case applies it through
    /// [`AccountService::apply_session_event`] after the cookies land.
    ///
    /// Returns whether a row changed — `false` means the account id is
    /// unknown (the caller maps that onto its not-found error).
    pub fn replace_cookies(
        &self,
        account_id: &str,
        sealed: &SealedCookies,
    ) -> Result<bool, AccountStoreError> {
        self.db
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE account SET cookie_ciphertext = ?2, cookie_nonce = ?3 \
                     WHERE account_id = ?1",
                    params![account_id, sealed.ciphertext, &sealed.nonce[..]],
                )
                .map_err(DbError::from)
            })
            .map_err(AccountStoreError::Query)
            .map(|changed| changed > 0)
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

    /// Executes an arbitrary SQL statement — the corruption-injection
    /// point for the fail-closed row-shape tests.
    #[cfg(test)]
    pub(crate) fn raw_exec(&self, sql: &str) -> Result<usize, AccountStoreError> {
        self.db
            .with_conn(|conn| conn.execute(sql, []).map_err(DbError::from))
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
    /// The user-visible label (defaults to the platform's display name
    /// at login; the rename use case rewrites it).
    pub label: String,
    /// RFC3339 UTC creation time.
    pub created_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::crypto::{AccountCipher, StaticKeyProvider};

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
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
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
        assert_eq!(rows[0].status, SessionStatus::Active);
        // The audit triple round-trips: creation stamped, the two
        // later stamps still `NULL` (T 3.3/T 3.4 own their writers).
        assert!(rows[0].last_validated_at.is_some());
        assert_eq!(rows[0].last_used_at, None);
        assert_eq!(store.count().expect("count"), 2);
    }

    /// Label rewrite and row deletion round-trip through `get` (H1's
    /// storage half; the label *rules* are `manage`'s).
    #[test]
    fn rename_and_delete_round_trip() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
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

        let renamed = store.rename_label("acc-1", "工作号").expect("rename");
        assert!(renamed, "the row exists, so the write lands");
        assert_eq!(
            store.get("acc-1").expect("get").expect("row").label,
            "工作号"
        );
        // An unknown id changes nothing and reports so.
        assert!(!store.rename_label("acc-x", "标签").expect("rename"));
        assert_eq!(store.get("acc-x").expect("get"), None);

        let removed = store.delete("acc-1").expect("delete");
        assert!(removed, "the row exists, so the delete lands");
        assert_eq!(store.get("acc-1").expect("get"), None);
        assert_eq!(store.count().expect("count"), 0);
        // The sealed set left with the row.
        assert_eq!(store.sealed_cookies("acc-1").expect("read"), None);
        assert!(!store.delete("acc-1").expect("delete"), "already gone");
    }

    /// A foreign `status` cell fails closed: `list`/`get` surface the
    /// store error instead of mapping the code onto a state.
    #[test]
    fn foreign_status_cells_fail_closed() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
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
        store
            .raw_exec("UPDATE account SET status = 'pending' WHERE account_id = 'acc-1'")
            .expect("corrupt the row");
        assert!(store.list().is_err());
        assert!(store.get("acc-1").is_err());
    }

    /// The sealed set reads back off the row and opens with the same
    /// record identity.
    #[test]
    fn sealed_cookies_read_back() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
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
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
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

    /// The guarded status write: the row moves only when it holds the
    /// `from` state; the recovery edge stamps `last_validated_at`
    /// when the caller passes the stamp; a missing id reports
    /// `Missing` instead of a silent no-op.
    #[test]
    fn set_status_moves_only_from_the_guarded_state() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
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

        // Legal edge: active → expired, no stamp (a failed validation
        // does not refresh the audit column).
        let write = store
            .set_status("acc-1", SessionStatus::Active, SessionStatus::Expired, None)
            .expect("the guarded write runs");
        assert_eq!(write, StatusWrite::Changed);
        let expired = store.get("acc-1").expect("get").expect("row");
        assert_eq!(expired.status, SessionStatus::Expired);
        assert_eq!(
            expired.last_validated_at.as_deref(),
            Some("2026-12-04T01:00:00Z")
        );

        // Recovery: expired → active with the validation stamp.
        let write = store
            .set_status(
                "acc-1",
                SessionStatus::Expired,
                SessionStatus::Active,
                Some("2026-12-05T08:00:00Z"),
            )
            .expect("the guarded write runs");
        assert_eq!(write, StatusWrite::Changed);
        let recovered = store.get("acc-1").expect("get").expect("row");
        assert_eq!(recovered.status, SessionStatus::Active);
        assert_eq!(
            recovered.last_validated_at.as_deref(),
            Some("2026-12-05T08:00:00Z")
        );

        // The guard refuses a stale `from`: the row is `active`, the
        // write claims it was `expired`.
        let guarded = store
            .set_status("acc-1", SessionStatus::Expired, SessionStatus::Active, None)
            .expect("the guarded write runs");
        assert_eq!(
            guarded,
            StatusWrite::Guarded {
                actual: SessionStatus::Active
            }
        );
        // The row is untouched by the refused write.
        assert_eq!(
            store.get("acc-1").expect("get").expect("row").status,
            SessionStatus::Active
        );

        // An unknown id reports Missing (never a silent success).
        let missing = store
            .set_status("acc-x", SessionStatus::Active, SessionStatus::Expired, None)
            .expect("the guarded write runs");
        assert_eq!(missing, StatusWrite::Missing);
    }

    /// The A1 stamp (T 3.3 / FR-AC-05-A1): `touch_validated` rewrites
    /// `last_validated_at` only on an **active** row — an expired row
    /// keeps its last stamp (a failed validation never refreshes the
    /// audit column), and an unknown id reports `false`.
    #[test]
    fn touch_validated_stamps_only_active_rows() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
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

        // Active: the stamp lands.
        assert!(store
            .touch_validated("acc-1", "2026-12-05T09:00:00Z")
            .expect("the stamp write runs"));
        assert_eq!(
            store
                .get("acc-1")
                .expect("get")
                .expect("row")
                .last_validated_at
                .as_deref(),
            Some("2026-12-05T09:00:00Z")
        );

        // Expired: the guard refuses — the login-time stamp survives.
        store
            .set_status("acc-1", SessionStatus::Active, SessionStatus::Expired, None)
            .expect("the guarded write runs");
        assert!(!store
            .touch_validated("acc-1", "2026-12-06T09:00:00Z")
            .expect("the stamp write runs"));
        assert_eq!(
            store
                .get("acc-1")
                .expect("get")
                .expect("row")
                .last_validated_at
                .as_deref(),
            Some("2026-12-05T09:00:00Z")
        );

        // Unknown id: false, never a silent success.
        assert!(!store
            .touch_validated("acc-x", "2026-12-06T09:00:00Z")
            .expect("the stamp write runs"));
    }

    /// The A2 credential half (FR-AC-06-A2): `replace_cookies` swaps the
    /// sealed set on the row while the identity (and the per-record key,
    /// which derives from the account id) stays — the new ciphertext
    /// opens under the same record identity and never under another's.
    #[test]
    fn replace_cookies_swaps_the_sealed_set_in_place() {
        let store = AccountStore::open_in_memory().expect("store");
        let cipher = AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher");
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

        // A second account: the replacement must never leak onto it.
        let other = sealed_for(&cipher, "acc-2");
        store
            .insert_active(
                &NewAccount {
                    account_id: "acc-2".to_owned(),
                    platform: "douyin".to_owned(),
                    label: "工作号".to_owned(),
                    created_at: "2026-12-04T02:00:00Z".to_owned(),
                },
                &other,
            )
            .expect("insert");

        let resealed = cipher
            .seal("acc-1", "douyin", "sessionid=fresh; ttwid=fresh-device")
            .expect("re-seal");
        assert!(store
            .replace_cookies("acc-1", &resealed)
            .expect("the replacement write runs"));
        // The new set reads back and opens to the fresh values under the
        // same record identity.
        let read_back = store.sealed_cookies("acc-1").expect("read").expect("row");
        assert_eq!(read_back, resealed);
        assert_eq!(
            cipher.open("acc-1", "douyin", &read_back).expect("open"),
            "sessionid=fresh; ttwid=fresh-device"
        );
        // The neighbor is untouched (INV-ACC-02 isolation).
        assert_eq!(
            store.sealed_cookies("acc-2").expect("read").expect("row"),
            other
        );
        // The row's identity columns survived the replacement.
        let record = store.get("acc-1").expect("get").expect("row");
        assert_eq!(record.platform, "douyin");
        assert_eq!(record.status, SessionStatus::Active);
        // An unknown id reports false.
        assert!(!store
            .replace_cookies("acc-x", &resealed)
            .expect("the replacement write runs"));
    }
}
