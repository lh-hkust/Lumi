//! SQLite database bootstrap and the minimal versioned migration runner.
//!
//! Design constraints (Phase 0 / T 0.3):
//!
//! - **No general migration engine.** [`MIGRATIONS`] is a hand-maintained
//!   list of numbered, pure-SQL scripts under `migrations/`, embedded at
//!   compile time with `include_str!`. The runner applies every script
//!   whose number is above the highest applied version — one transaction
//!   per script, fail-fast on the first error. Already-applied scripts are
//!   skipped, so reopening a database is a no-op (idempotent replay).
//! - **Bookkeeping** lives in `schema_migrations (version, name,
//!   applied_at)`. The applied set is always a contiguous prefix of
//!   [`MIGRATIONS`], and its maximum doubles as the schema version field
//!   the settings spec requires (FR-SH-11-A2).
//! - **Errors** are [`DbError`] values with user-readable messages; the
//!   underlying rusqlite failure stays in the `source` chain. Opening a
//!   damaged or non-SQLite file never panics — it returns
//!   [`DbError::Corrupt`].
//!
//! SQLite work is blocking by nature: runtime access from async contexts
//! must be wrapped in a blocking task (see `ui::settings`, which uses
//! `tauri::async_runtime::spawn_blocking`) and never run on the render
//! thread.

use std::{
    error::Error as StdError,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    time::Duration,
};

use rusqlite::{Connection, ErrorCode};

/// DDL for the migration bookkeeping table. Executed by the runner before
/// the first script is applied; plain `CREATE TABLE IF NOT EXISTS` so a
/// database created before any migration and one migrated from scratch
/// agree on the table shape.
const SCHEMA_MIGRATIONS_DDL: &str = "
CREATE TABLE IF NOT EXISTS schema_migrations (
    version    INTEGER PRIMARY KEY,
    name       TEXT NOT NULL,
    applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
";

/// How long a database operation waits when the file is locked by another
/// connection before giving up. Five seconds is far beyond what the
/// single-process app should ever need.
const BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

/// A single numbered migration: pure SQL, embedded at compile time.
///
/// Adding a migration means dropping a new `NNN_name.sql` file under
/// `migrations/` and appending one entry to [`MIGRATIONS`]. Scripts must
/// not manage transactions or pragmas themselves — the runner wraps each
/// script in its own transaction and stamps `schema_migrations` after it
/// succeeds, so a failed script is rolled back completely and never
/// recorded.
pub struct Migration {
    /// Monotonic schema version; must equal the script's number.
    pub version: i64,
    /// Human-readable script name, recorded in `schema_migrations`.
    pub name: &'static str,
    /// Raw SQL executed as one batch inside a transaction.
    pub sql: &'static str,
}

/// Every migration ever shipped, ascending from version 1 with no gaps.
/// The runner validates this shape before touching the database.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "init",
        sql: include_str!("migrations/001_init.sql"),
    },
    Migration {
        version: 2,
        name: "library_entry",
        sql: include_str!("migrations/002_library_entry.sql"),
    },
    Migration {
        version: 3,
        name: "library_entry_download_facts",
        sql: include_str!("migrations/003_library_entry.sql"),
    },
    Migration {
        version: 4,
        name: "task_model",
        sql: include_str!("migrations/004_task_model.sql"),
    },
    Migration {
        version: 5,
        name: "library_entry_browse",
        sql: include_str!("migrations/005_library_entry_browse.sql"),
    },
    Migration {
        version: 6,
        name: "task_display_name",
        sql: include_str!("migrations/006_task_display_name.sql"),
    },
    Migration {
        version: 7,
        name: "task_schedule_next_run",
        sql: include_str!("migrations/007_task_schedule_next_run.sql"),
    },
    Migration {
        version: 8,
        name: "task_account_binding",
        sql: include_str!("migrations/008_task_account_binding.sql"),
    },
    Migration {
        version: 9,
        name: "library_organize",
        sql: include_str!("migrations/009_library_organize.sql"),
    },
];

/// Errors surfaced by the SQLite storage layer.
///
/// Every variant renders a user-readable message; technical detail stays
/// in the `source` chain so logs and error dialogs can show both.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// The database file cannot be opened at all (bad path, permissions).
    #[error("cannot open the database at {path}")]
    Open {
        path: PathBuf,
        #[source]
        source: rusqlite::Error,
    },

    /// The file exists but is not a usable SQLite database.
    #[error(
        "the database file {path} is damaged or is not a valid SQLite \
         database; move it aside or delete it to start with a fresh database"
    )]
    Corrupt {
        path: PathBuf,
        #[source]
        source: Box<DbError>,
    },

    /// A migration script failed; its transaction was rolled back.
    #[error(
        "migration {version} ({name}) failed and was fully rolled back; \
         fix or restore the database file before starting the app again"
    )]
    MigrationFailed {
        version: i64,
        name: &'static str,
        #[source]
        source: rusqlite::Error,
    },

    /// The database was created by a newer build of the app.
    #[error(
        "the database uses schema version {found}, which is newer than \
         this build supports ({known}); update the app before opening it"
    )]
    SchemaNewerThanBuild { found: i64, known: i64 },

    /// The compiled-in migration list violates the numbering rules.
    #[error("the compiled-in migration list is invalid: {reason}")]
    InvalidMigrationList { reason: &'static str },

    /// A stored value does not parse as the requested type.
    #[error("the setting {key:?} stores {found:?}, which is not a {expected}")]
    TypeMismatch {
        key: String,
        expected: &'static str,
        found: String,
    },

    /// Another holder of the connection panicked; the lock is poisoned.
    #[error("the database connection lock was poisoned by an earlier failure")]
    Poisoned,

    /// Any other SQLite failure during a query or schema operation.
    #[error("database query failed")]
    Query(#[from] rusqlite::Error),
}

/// An owned SQLite connection guarded by a mutex.
///
/// `rusqlite`'s `Connection` methods take `&self`, so one connection can be
/// shared by every store module; the mutex serializes access and keeps the
/// holder `Send + Sync` for `tauri::State`. Runtime access must still go
/// through a blocking task (see the module docs).
#[derive(Debug)]
pub struct Database {
    conn: Mutex<Connection>,
}

impl Database {
    /// Opens (or creates) the database file at `path`, applies pragmas and
    /// pending migrations, and returns the ready connection holder.
    ///
    /// Fails fast on the first error. A file that exists but is not a
    /// usable SQLite database (truncated, encrypted, renamed) surfaces as
    /// [`DbError::Corrupt`] with a user-readable message instead of a
    /// panic.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        let path = path.as_ref();
        let conn = Connection::open(path).map_err(|source| DbError::Open {
            path: path.to_path_buf(),
            source,
        })?;
        bootstrap(&conn).map_err(|error| mark_corrupt(error, path))?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Opens an in-memory database with all migrations applied.
    ///
    /// Test entry point: cheap, isolated, and shared by the table-driven
    /// settings and migration tests.
    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        bootstrap(&conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    /// Current schema version: the highest applied migration number, or 0
    /// on a database that predates the runner.
    pub fn schema_version(&self) -> Result<i64, DbError> {
        self.with_conn(applied_version)
    }

    /// Runs `f` with the shared connection, holding the mutex for the
    /// duration of the call.
    ///
    /// Generic over the error so sibling stores can surface their own
    /// error enums through the same shared connection (a lock failure
    /// converts into `E` via `From<DbError>`). Callers returning
    /// `Result<_, DbError>` keep working unchanged.
    pub(crate) fn with_conn<T, E, F>(&self, f: F) -> Result<T, E>
    where
        E: From<DbError>,
        F: FnOnce(&Connection) -> Result<T, E>,
    {
        let conn = self.lock().map_err(E::from)?;
        f(&conn)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, DbError> {
        self.conn.lock().map_err(|_| DbError::Poisoned)
    }
}

/// Pragmas + migrations applied when a connection is opened.
fn bootstrap(conn: &Connection) -> Result<(), DbError> {
    apply_pragmas(conn)?;
    migrate_with(conn, MIGRATIONS)
}

/// Applies the connection pragmas.
///
/// WAL keeps writes crash-safe without paying full-fsync costs on every
/// commit, and tolerates a killed process without a hot-journal recovery
/// pass. On an in-memory database SQLite keeps the `memory` journal mode,
/// so setting WAL there is a harmless no-op.
fn apply_pragmas(conn: &Connection) -> Result<(), DbError> {
    // `journal_mode` reports the resulting mode as a row, so consume it
    // through `query_row` instead of `execute`.
    conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
    conn.busy_timeout(BUSY_TIMEOUT)?;
    Ok(())
}

/// Applies every migration above the database's current version.
///
/// Validates the list shape first, then reads the applied version and runs
/// each pending script in its own transaction. Re-running against a fully
/// migrated database applies nothing.
fn migrate_with(conn: &Connection, migrations: &[Migration]) -> Result<(), DbError> {
    validate_migrations(migrations)?;
    conn.execute_batch(SCHEMA_MIGRATIONS_DDL)?;
    let applied = applied_version(conn)?;
    let known = migrations
        .last()
        .map(|migration| migration.version)
        .unwrap_or(0);
    if applied > known {
        return Err(DbError::SchemaNewerThanBuild {
            found: applied,
            known,
        });
    }
    for migration in migrations
        .iter()
        .filter(|migration| migration.version > applied)
    {
        apply_one(conn, migration)?;
    }
    Ok(())
}

/// Rejects a migration list that does not start at 1 and ascend by one.
///
/// Gaps would make "highest applied version" ambiguous (a prefix with a
/// hole would silently skip a script), so they are a configuration bug and
/// fail fast — before any statement runs.
fn validate_migrations(migrations: &[Migration]) -> Result<(), DbError> {
    let mut expected = 1;
    for migration in migrations {
        if migration.version != expected {
            return Err(DbError::InvalidMigrationList {
                reason: "versions must start at 1 and ascend by one with no gaps",
            });
        }
        expected += 1;
    }
    Ok(())
}

/// Applies one migration: script + bookkeeping insert in a transaction.
///
/// The insert happens inside the same transaction as the script, so a
/// database either has both the schema change and its recorded version, or
/// neither. A failure rolls back both — fail fast, no partial state.
fn apply_one(conn: &Connection, migration: &Migration) -> Result<(), DbError> {
    let fail = |source: rusqlite::Error| DbError::MigrationFailed {
        version: migration.version,
        name: migration.name,
        source,
    };
    let transaction = conn.unchecked_transaction()?;
    transaction.execute_batch(migration.sql).map_err(fail)?;
    transaction
        .execute(
            "INSERT INTO schema_migrations (version, name) VALUES (?1, ?2)",
            rusqlite::params![migration.version, migration.name],
        )
        .map_err(fail)?;
    transaction.commit().map_err(fail)
}

/// Highest version recorded in `schema_migrations` (0 when empty).
fn applied_version(conn: &Connection) -> Result<i64, DbError> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
        [],
        |row| row.get(0),
    )?)
}

/// Rewrites an open-time failure as [`DbError::Corrupt`] when SQLite says
/// the file itself is unusable, keeping the original error as the source.
fn mark_corrupt(error: DbError, path: &Path) -> DbError {
    if mentions_corrupt_file(&error) {
        DbError::Corrupt {
            path: path.to_path_buf(),
            source: Box::new(error),
        }
    } else {
        error
    }
}

/// Walks the error chain looking for a SQLite "not a database" or
/// "database corrupt" failure code.
fn mentions_corrupt_file(error: &(dyn StdError + 'static)) -> bool {
    if let Some(rusqlite::Error::SqliteFailure(failure, _)) =
        error.downcast_ref::<rusqlite::Error>()
    {
        if matches!(
            failure.code,
            ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt
        ) {
            return true;
        }
    }
    error.source().is_some_and(mentions_corrupt_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::temp_db;

    #[test]
    fn migration_list_is_contiguous_from_one() {
        let mut expected = 1;
        for migration in MIGRATIONS {
            assert_eq!(
                migration.version, expected,
                "MIGRATIONS must ascend from 1 with no gaps"
            );
            expected += 1;
        }
    }

    #[test]
    fn fresh_database_records_baseline_schema_version() {
        // FR-SH-11-A2 (storage side): the database carries a version field
        // the migration runner can identify. The baseline moves with the
        // highest shipped migration (5 since T 2.8's browse columns).
        let db = Database::open_in_memory().unwrap();
        assert_eq!(
            db.schema_version().unwrap(),
            MIGRATIONS
                .last()
                .expect("MIGRATIONS is never empty")
                .version
        );
    }

    #[test]
    fn reapplied_migrations_are_skipped() {
        // Idempotent replay: a second run applies nothing and does not
        // duplicate bookkeeping rows.
        let conn = Connection::open_in_memory().unwrap();
        migrate_with(&conn, MIGRATIONS).unwrap();
        migrate_with(&conn, MIGRATIONS).unwrap();

        let rows: i64 = conn
            .query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(rows, MIGRATIONS.len() as i64);
        assert_eq!(
            applied_version(&conn).unwrap(),
            MIGRATIONS
                .last()
                .expect("MIGRATIONS is never empty")
                .version
        );
    }

    #[test]
    fn failed_migration_is_rolled_back_and_not_recorded() {
        // Fail fast: a script that fails halfway leaves no table and no
        // version row, so the next start can retry it from scratch.
        let conn = Connection::open_in_memory().unwrap();
        let broken = [Migration {
            version: 1,
            name: "broken",
            sql: "CREATE TABLE half_table (id INTEGER PRIMARY KEY);
                  INSERT INTO missing_table (id) VALUES (1);",
        }];

        let error = migrate_with(&conn, &broken).unwrap_err();
        assert!(matches!(error, DbError::MigrationFailed { version: 1, .. }));

        let table_exists = |name: &str| -> bool {
            let count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    rusqlite::params![name],
                    |row| row.get(0),
                )
                .unwrap();
            count > 0
        };
        assert!(
            !table_exists("half_table"),
            "failed script must leave no table"
        );
        assert_eq!(
            applied_version(&conn).unwrap(),
            0,
            "failed script must not be recorded"
        );
    }

    #[test]
    fn gapped_migration_list_is_rejected_before_touching_the_database() {
        let conn = Connection::open_in_memory().unwrap();
        let gapped = [Migration {
            version: 2,
            name: "gap",
            sql: "SELECT 1;",
        }];

        let error = migrate_with(&conn, &gapped).unwrap_err();
        assert!(matches!(error, DbError::InvalidMigrationList { .. }));
        assert!(
            !conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name = 'schema_migrations'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .unwrap()
                .gt(&0),
            "validation must run before any DDL"
        );
    }

    #[test]
    fn reopening_a_migrated_file_skips_applied_migrations() {
        // Acceptance 2: repeated open never re-applies a migration.
        let tmp = temp_db("reopen");
        drop(Database::open(&tmp.path).unwrap());

        let db = Database::open(&tmp.path).unwrap();
        assert_eq!(
            db.schema_version().unwrap(),
            MIGRATIONS
                .last()
                .expect("MIGRATIONS is never empty")
                .version
        );
        let rows: i64 = db
            .with_conn(|conn| -> Result<i64, DbError> {
                Ok(
                    conn.query_row("SELECT COUNT(*) FROM schema_migrations", [], |row| {
                        row.get(0)
                    })?,
                )
            })
            .unwrap();
        assert_eq!(rows, MIGRATIONS.len() as i64);
    }

    #[test]
    fn schema_newer_than_build_is_rejected() {
        // A database written by a newer app must fail loudly instead of
        // silently running with an unknown schema.
        let tmp = temp_db("newer");
        drop(Database::open(&tmp.path).unwrap());

        let known = MIGRATIONS
            .last()
            .expect("MIGRATIONS is never empty")
            .version;
        let future = known + 1;
        let conn = Connection::open(&tmp.path).unwrap();
        conn.execute(
            "INSERT INTO schema_migrations (version, name) VALUES (?1, 'future')",
            rusqlite::params![future],
        )
        .unwrap();
        drop(conn);

        let error = Database::open(&tmp.path).unwrap_err();
        assert!(matches!(
            error,
            DbError::SchemaNewerThanBuild {
                found,
                known: expected_known,
            } if found == future && expected_known == known
        ));
        assert!(error.to_string().contains("newer"));
    }

    #[test]
    fn corrupt_file_returns_readable_error_without_panicking() {
        // Acceptance 3: a damaged DB file produces a user-readable error.
        let tmp = temp_db("corrupt");
        std::fs::write(&tmp.path, b"this is definitely not a sqlite database file").unwrap();

        let error = Database::open(&tmp.path).unwrap_err();
        assert!(matches!(error, DbError::Corrupt { .. }));
        let message = error.to_string();
        assert!(
            message.contains("not a valid SQLite database"),
            "message should explain the file is unusable: {message}"
        );
        assert!(
            message.contains(&tmp.path.display().to_string()),
            "message should name the file: {message}"
        );
    }
}
