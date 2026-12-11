//! The Library bounded context's storage face (T 1.7 / FR-LB-01 +
//! FR-LB-03): the `register_work` API behind the INV-LIB-05 write order,
//! the double-write into SQLite + Manifest, and the Manifest rebuild.
//!
//! # The register contract (context map: Acquisition → Library)
//!
//! ```text
//! register_work(meta, files) -> RegisterOutcome{Created|Skipped|Conflict}
//! ```
//!
//! 判重 closes inside the library (INV-LIB-01: `(platform, work_id)` is
//! the one and only dedup authority, enforced by the storage engine's
//! composite primary key):
//!
//! * **`Created`** — the entry was inserted and its line appended to the
//!   Manifest; all three layers now agree.
//! * **`Skipped`** — the key exists and the registration carries the
//!   same payload (same author id, media type, and file list with
//!   sizes). Idempotent re-registration: no error, no write — neither
//!   the SQLite row nor a Manifest byte changes.
//! * **`Conflict`** — the key exists but the registration carries a
//!   *different* payload. The stored entry wins (registration is
//!   first-writer-wins and never mutates: refresh flows must not
//!   silently rewrite history the Manifest already projected). Nothing
//!   is written; the caller decides what to do with the divergence.
//!
//! Refreshable metadata (description, publish time, raw audit JSON) is
//! deliberately *not* part of the Skipped/Conflict discrimination: a
//! platform metadata refresh re-registering the same work with the same
//! files stays `Skipped`, and the first registration's metadata is what
//! the library keeps.
//!
//! # INV-LIB-05 — the write order and the crash windows
//!
//! ```text
//! T 1.5 (storage::download)              this module (storage::library)
//! ─────────────────────────────          ──────────────────────────────
//! 1. stream into `<target>.part`          4. register_work: one SQLite
//! 2. verify (size / integrity)               transaction (INSERT …
//! 3. atomic same-directory rename            ON CONFLICT DO NOTHING)
//! └─ files complete on disk ─────────────▶ 5. append the Manifest line
//! ```
//!
//! `register_work` re-verifies step 3's outcome before touching either
//! truth: every file must exist inside the library root (INV-LIB-02)
//! with exactly the listed size — a registration for files that are not
//! complete on disk fails and writes nothing.
//!
//! Every crash window leaves a defined, recoverable state:
//!
//! | crash during | SQLite | Manifest | recovery |
//! |--------------|--------|----------|----------|
//! | steps 1–3 (T 1.5) | empty | empty | re-download resumes the `.part` |
//! | between 3 and 4 | empty | empty | re-run the pipeline; `register_work` reports `Created` |
//! | step 4 (mid transaction) | empty — the transaction is atomic | empty | as above |
//! | between 4 and 5 | complete entry | line missing | [`LibraryStore::rebuild_manifest`] regenerates it; re-registering reports `Skipped` and never re-appends |
//! | step 5 (mid line) | complete entry | torn tail | the next append's torn-tail fixup terminates the fragment; `rebuild_manifest` sweeps it |
//!
//! The invariant that holds at *every* point: **SQLite either has the
//! complete entry or nothing, and a Manifest line implies a committed
//! entry** — no half registration, no orphan Manifest line (a line is
//! only ever appended after the commit of the entry it belongs to).
//!
//! # Three-layer consistency (库与账号模型 §1.3)
//!
//! Disk is the content truth, SQLite is the index truth, the Manifest
//! is their portable projection. [`LibraryStore::rebuild_manifest`] is
//! the projection's recovery verb (FR-LB-03-A3): it re-derives every
//! committed entry's line from SQLite and points its file lists at
//! disk (existence is checked and reported; missing/orphan marking is
//! FR-LB-08's `library verify`, a later phase).
//!
//! # Library root
//!
//! The library root is configurable through the settings store under
//! [`LIBRARY_ROOT_SETTING_KEY`] (default: [`DEFAULT_LIBRARY_DIR_NAME`]
//! under the application data directory — see
//! [`resolve_library_root`]). Paths inside the store are stored
//! relative to the root, which is what makes INV-LIB-02 enforceable and
//! the Manifest portable.
//!
//! All methods are blocking I/O — callers keep storage work off the
//! render thread (AGENTS.md), same as every other storage operation.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, Connection, OptionalExtension};

use crate::storage::database::{Database, DbError};
use crate::storage::manifest::{Manifest, ManifestError, ManifestRecord};
use crate::storage::naming::{publish_date, ListMode, WorkKind};
use crate::storage::settings::SettingsStore;

/// The settings key holding the configured library root (absolute path).
///
/// Unset = the documented default ([`DEFAULT_LIBRARY_DIR_NAME`] under
/// the application data directory); a set value must be absolute
/// ([`resolve_library_root`] rejects anything else with a readable
/// error — a relative root would make the inside-the-root rule,
/// INV-LIB-02, unenforceable).
pub const LIBRARY_ROOT_SETTING_KEY: &str = "library.root";

/// The library root's default directory name inside the application
/// data directory (`%APPDATA%/com.lumicatch.app/` on Windows, the same
/// resolver `app::startup` opens the database in): `collections` —
/// the context map names this context 收藏库 (the Library), and the
/// data model's tree (`{下载根目录}/manifest.jsonl`) places the Manifest
/// at the root of exactly this directory.
pub const DEFAULT_LIBRARY_DIR_NAME: &str = "collections";

// ---------------------------------------------------------------------------
// Registration input
// ---------------------------------------------------------------------------

/// The audit retention copy of the platform's raw response for one work
/// (the T 1.1 `WorkMeta.raw_json` payload).
///
/// Data, never log material: like the platform side's `AuditPayload`,
/// the payload cannot leak through formatting — `Debug` renders a
/// redacted marker, so no log sink can pick the body up. The library
/// stores it alongside the entry for auditing (domain model:
/// LibraryEntry 元数据含原始 JSON) and never interprets it.
#[derive(Clone, PartialEq, Eq)]
pub struct RawAuditJson(String);

impl RawAuditJson {
    /// Wraps the raw response text (already redacted by the adapter).
    pub fn new(payload: impl Into<String>) -> Self {
        Self(payload.into())
    }

    /// The retained text — audit storage only.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

// Audit payloads must not render (mirrors platform::contract::AuditPayload).
impl fmt::Debug for RawAuditJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RawAuditJson([redacted])")
    }
}

/// One file of a registration, as it sits on disk: the absolute path
/// (inside the library root, INV-LIB-02) and its size in bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterFile {
    /// The file's path as placed by the download step (T 1.5 renames
    /// the `.part` here). Must live below the library root.
    pub path: PathBuf,
    /// The file's size in bytes, as the caller's verification
    /// established — `register_work` re-checks it against the disk.
    pub size: u64,
}

/// The registration input of one work: its metadata plus the files
/// already complete on disk. The context-map contract's `meta` +
/// `files` pair; the `WorkMeta` → `RegisterInput` mapping belongs to
/// the T 1.8 pipeline (the boundary convention `storage::naming`
/// established with `NameInput` — storage keeps no dependency on the
/// platform layer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterInput {
    /// The platform identifier (T 1.1 `PlatformId`), e.g. `douyin`.
    pub platform: String,
    /// The work's platform-side id (T 1.1 `WorkId`).
    pub work_id: String,
    /// The author's display name at collection time.
    pub author_name: String,
    /// The author's platform-side id (douyin: sec_uid); `None` when the
    /// platform reports no author id.
    pub author_id: Option<String>,
    /// The work's display title (T 1.1 `WorkMeta.title`) — the field the
    /// browse card renders and FR-LB-05's keyword search matches.
    /// Additive in T 2.8 (migration 005): rows predating it hold `None`.
    /// Refreshable metadata, deliberately outside
    /// [`LibraryEntry::same_registration`] (a re-registration with a
    /// refreshed title stays `Skipped`, same ruling as migration 003).
    pub title: Option<String>,
    /// The work's description text.
    pub description: Option<String>,
    /// Unix-epoch seconds of publication; `None` when unknown. Drives
    /// the Manifest line's `date` and `publish_timestamp`.
    pub published_at: Option<i64>,
    /// The work's content shape (`video` | `image_gallery` | `image`).
    pub media_type: WorkKind,
    /// The list the work was collected from (登记来源 audit): the mode
    /// layer directory (`post` | `like` | `collect`). `None` when the
    /// source list is unknown.
    pub mode: Option<ListMode>,
    /// The account the acquisition used, when one did (M1's single-work
    /// flow usually leaves this `None`).
    pub account_id: Option<String>,
    /// The run that produced this work (M1: usually `None`).
    pub run_id: Option<String>,
    /// The audit-only raw platform response.
    pub raw_json: Option<RawAuditJson>,
    /// The video tier the acquisition actually served (FR-DL-09-A2
    /// 实际档位, migration 003); `None` when no tier was selected (a
    /// metadata-only registration, a gallery without live videos).
    /// Additive in T 1.8 — refreshable metadata, deliberately outside
    /// [`LibraryEntry::same_registration`] (see there).
    pub actual_quality: Option<String>,
    /// Whether any served primary stream was watermarked (FR-DL-10-A2,
    /// migration 003) — a recorded fact of every new registration.
    /// Refreshable metadata for `same_registration` the same way.
    pub watermarked: bool,
    /// The work's files, complete on disk. A registration needs at
    /// least one (INV-LIB-05: registration happens after the files are
    /// renamed into place).
    pub files: Vec<RegisterFile>,
}

/// The outcome of one registration (context map: the Library's register
/// contract).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterOutcome {
    /// New entry inserted, Manifest line appended — three layers agree.
    Created,
    /// The key exists with the same payload: idempotent repeat, nothing
    /// written (INV-LIB-01: 重复登记不报错不重复写).
    Skipped,
    /// The key exists with a different payload: the stored entry wins,
    /// nothing written — the caller resolves the divergence.
    Conflict,
}

// ---------------------------------------------------------------------------
// The stored entry
// ---------------------------------------------------------------------------

/// One stored file of a library entry: path relative to the library
/// root, `/`-separated, plus its size — the DB `files` column's JSON
/// element and the source of the Manifest line's `file_names` /
/// `file_paths`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoredFile {
    /// The file path below the library root, `/`-separated.
    pub path: String,
    /// The file size in bytes.
    pub size: u64,
}

/// One library entry — the LibraryEntry aggregate root's stored shape
/// (domain model §1.1): identity, metadata, file list, registration
/// source audit, recorded time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryEntry {
    /// The platform identifier — identity half of INV-LIB-01.
    pub platform: String,
    /// The work's platform-side id — identity half of INV-LIB-01.
    pub work_id: String,
    /// The author's display name at collection time.
    pub author_name: String,
    /// The author's platform-side id.
    pub author_id: Option<String>,
    /// The work's display title (migration 005); `None` for rows that
    /// predate the column — the browse fallback then renders the
    /// description (or work id) and search simply matches the remaining
    /// fields.
    pub title: Option<String>,
    /// The work's description text.
    pub description: Option<String>,
    /// Unix-epoch seconds of publication.
    pub published_at: Option<i64>,
    /// The content shape's stable code.
    pub media_type: WorkKind,
    /// The registration-source list mode (登记来源).
    pub mode: Option<ListMode>,
    /// The acquisition account (audit).
    pub account_id: Option<String>,
    /// The producing run (audit).
    pub run_id: Option<String>,
    /// INV-LIB-02's import exception marker. The T 3.9 manifest
    /// import sets it unconditionally on every imported row (the
    /// ruling recorded in import.rs: the flag reads "recovered from
    /// a manifest projection", informational — the path guard and
    /// the dedup fork judge by the root rules alone, never by this
    /// flag; live registrations always write `false`).
    pub external: bool,
    /// Registration time (RFC3339 UTC) — byte-identical to the
    /// Manifest line's `recorded_at`.
    pub recorded_at: String,
    /// The work's files, root-relative.
    pub files: Vec<StoredFile>,
    /// The audit-only raw platform response (redacted in `Debug`).
    pub raw_json: Option<RawAuditJson>,
    /// The video tier the acquisition actually served (migration 003);
    /// `None` for registrations without a tier fact — including every
    /// row that predates migration 003.
    pub actual_quality: Option<String>,
    /// Whether any served primary stream was watermarked (migration
    /// 003); `false` for rows that predate the migration (the column
    /// default — the fact was never recorded for them).
    pub watermarked: bool,
}

impl LibraryEntry {
    /// Whether `other` registers the same payload — the
    /// Skipped-vs-Conflict discriminator (see the module docs): the
    /// identity-anchoring fields (author id, media type, file list with
    /// sizes) decide; refreshable metadata (description, publish time,
    /// raw JSON) deliberately does not.
    ///
    /// The T 1.8 download facts (`actual_quality`, `watermarked`) are
    /// refreshable metadata the same way: re-registering the same work
    /// after a different quality choice or a watermark-fallback
    /// re-download stays `Skipped` (the first registration's facts
    /// win, like every other refreshable field) — 判重语义不变, per the
    /// migration-003 ruling.
    fn same_registration(&self, other: &LibraryEntry) -> bool {
        self.author_id == other.author_id
            && self.media_type == other.media_type
            && self.files == other.files
    }
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Failures of the library register / rebuild operations. Every variant
/// renders a user-readable message; technical detail stays in the
/// `source` chain, matching the storage layer's error style.
#[derive(Debug, thiserror::Error)]
pub enum LibraryError {
    /// A SQLite failure (opening, migrating, registering).
    #[error(transparent)]
    Db(#[from] DbError),

    /// A Manifest file failure.
    #[error(transparent)]
    Manifest(#[from] ManifestError),

    /// A stored `library_entry` row does not decode (unknown stable
    /// code, malformed `files` column). The database is damaged; the
    /// message names what failed to decode.
    #[error("a library entry row is damaged and cannot be decoded: {reason}")]
    CorruptEntry {
        /// What failed to decode.
        reason: String,
    },

    /// The registration carries an empty platform or work id — the
    /// INV-LIB-01 key must be a real identity.
    #[error(
        "the work's {field} is empty — a work without a platform and work id cannot be \
         registered (INV-LIB-01)"
    )]
    EmptyWorkKey {
        /// Which key field was empty: `platform` or `work_id`.
        field: &'static str,
    },

    /// The registration lists no files. INV-LIB-05: registration
    /// happens after the files are renamed into place.
    #[error("a registration needs at least one on-disk file (INV-LIB-05)")]
    NoFiles,

    /// A listed file lives outside the library root (INV-LIB-02), or
    /// its path escapes the root (`..` components).
    #[error(
        "the file {path} is outside the library root {root} — library files must live \
         inside it (INV-LIB-02)"
    )]
    FileOutsideRoot {
        /// The offending file path.
        path: PathBuf,
        /// The library root.
        root: PathBuf,
    },

    /// A listed file does not exist (or is not a regular file) — the
    /// `.part` was never renamed into place, or was removed.
    #[error(
        "the file {path} is missing on disk — register only after the .part is renamed \
         into place (INV-LIB-05)"
    )]
    FileMissing {
        /// The missing file path.
        path: PathBuf,
    },

    /// A listed file cannot be examined at all (permissions, a broken
    /// symlink): stat fails with something other than NotFound.
    #[error("cannot examine the file {path}")]
    FileStat {
        /// The file path.
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// A listed file's on-disk size disagrees with the registration —
    /// the verification result and the disk no longer agree.
    #[error(
        "the file {path} is {found} bytes on disk but the registration lists {listed} \
         bytes — the file changed after verification"
    )]
    FileSizeMismatch {
        /// The file path.
        path: PathBuf,
        /// The size the registration listed.
        listed: u64,
        /// The size the disk reports.
        found: u64,
    },

    /// The registration lists the same file twice.
    #[error("the registration lists the file {path} twice")]
    DuplicateFile {
        /// The duplicated file path, root-relative.
        path: String,
    },

    /// The library root directory cannot be created.
    #[error("cannot create the library root {path}")]
    CreateRoot {
        /// The library root path.
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// The configured library root is invalid (empty, relative, or
    /// contains `..` components).
    #[error("the library root setting {path:?} is invalid: {reason}")]
    InvalidLibraryRoot {
        /// The configured value as stored.
        path: String,
        /// Why it is invalid.
        reason: String,
    },

    /// Another holder of the manifest lock panicked; the lock is
    /// poisoned.
    #[error("the manifest lock was poisoned by an earlier failure")]
    Poisoned,

    /// A file read exceeded the thumbnail lane's size cap.
    #[error(
        "the file {path} is {size} bytes, over the {max}-byte read cap — it is not \\
         thumbnail-sized material"
    )]
    FileTooLarge {
        /// The offending file path.
        path: PathBuf,
        /// The size the disk reported.
        size: u64,
        /// The cap the reader enforces.
        max: u64,
    },
}

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

/// The Library store of one process: the SQLite entry table plus the
/// Manifest of one library root, behind the `register_work` contract.
///
/// One `Arc<LibraryStore>` is shareable across threads (the database
/// mutex serializes registration; the manifest lock serializes
/// Manifest mutations against `rebuild_manifest`), which is the shape
/// the concurrency guarantee of INV-LIB-01 is tested against.
pub struct LibraryStore {
    /// The shared SQLite connection holder.
    db: Database,
    /// The library root every registered path hangs below.
    library_root: PathBuf,
    /// The Manifest of the library root.
    manifest: Manifest,
    /// Serializes Manifest mutations: appends against a concurrent
    /// `rebuild_manifest` (a rebuild's atomic rename would otherwise
    /// swap the file under an in-flight append).
    manifest_lock: Mutex<()>,
}

impl LibraryStore {
    /// Builds the store over an opened database and a library root,
    /// creating the root directory if needed (the Manifest lives at
    /// its top; a root on an unusable drive surfaces here as a
    /// readable error).
    pub fn new(db: Database, library_root: PathBuf) -> Result<Self, LibraryError> {
        fs::create_dir_all(&library_root).map_err(|source| LibraryError::CreateRoot {
            path: library_root.clone(),
            source,
        })?;
        let manifest = Manifest::new(&library_root);
        Ok(Self {
            db,
            manifest,
            library_root,
            manifest_lock: Mutex::new(()),
        })
    }

    /// The library root.
    pub fn library_root(&self) -> &Path {
        &self.library_root
    }

    /// The Manifest file path (`{root}/manifest.jsonl`).
    pub fn manifest_path(&self) -> &Path {
        self.manifest.path()
    }

    /// Registers one work: the INV-LIB-05 steps 4 + 5 — one SQLite
    /// transaction, then the Manifest append (see the module docs for
    /// the full order and every crash window).
    ///
    /// Files are re-verified first (inside the root, present, exactly
    /// the listed size); a verification failure writes nothing anywhere.
    /// On `Created` the Manifest append failure is reported as an
    /// error *after* the entry committed — that state is the
    /// defined crash window of INV-LIB-05, and its recovery is
    /// [`Self::rebuild_manifest`] (re-registering reports `Skipped`
    /// and never re-appends).
    pub fn register_work(&self, input: &RegisterInput) -> Result<RegisterOutcome, LibraryError> {
        let entry = self.prepare_entry(input)?;

        // Hold the manifest lock across the insert *and* the append, in
        // the same order as `rebuild_manifest` (manifest → database; see
        // the lock-order argument there). Closing the gap between the
        // committed insert and the append matters: taken only for the
        // append, a rebuild that ran inside the gap — after the commit,
        // before the append — would snapshot the just-committed entry,
        // write its line, and the pending append would write the same
        // line again: a transient duplicate line for one work, breaking
        // the "one JSON object per work, one line" shape (INV-LIB-03)
        // until the next rebuild healed it. Under one lock hold, a
        // work's commit and its line append are an indivisible step
        // against every manifest observer: no rebuild can fall between
        // them, so a work's line is written by exactly one of the two.
        // The lock costs nothing — registration is already fully
        // serialized by the database mutex.
        let _guard = self
            .manifest_lock
            .lock()
            .map_err(|_| LibraryError::Poisoned)?;
        let outcome = self.insert_entry(&entry)?;
        if outcome == RegisterOutcome::Created {
            self.append_manifest(&entry)?;
        }
        Ok(outcome)
    }

    /// Looks one entry up by the INV-LIB-01 key; `None` when not
    /// registered.
    pub fn lookup(
        &self,
        platform: &str,
        work_id: &str,
    ) -> Result<Option<LibraryEntry>, LibraryError> {
        self.db
            .with_conn(|conn| read_entry(conn, platform, work_id))
    }

    /// Whether the library holds no entry at all — the T 3.9 restore
    /// detection's empty-library half (J6 step 1: 首启空库).
    pub fn library_is_empty(&self) -> Result<bool, LibraryError> {
        let count: i64 = self.db.with_conn(|conn| {
            conn.query_row("SELECT COUNT(*) FROM library_entry", [], |row| row.get(0))
                .map_err(DbError::Query)
        })?;
        Ok(count == 0)
    }

    /// Whether the library root holds a `manifest.jsonl` — the T 3.9
    /// restore detection's manifest half (J6 step 1: 检测默认目录下
    /// manifest.jsonl, 不扫全盘 — one `is_file` probe, nothing more).
    pub fn manifest_exists(&self) -> bool {
        self.manifest.path().is_file()
    }

    /// Inserts one **imported** entry (T 3.9 / FR-LB-06, the recovery
    /// direction — see `storage::import`): SQLite only, `external` as
    /// the entry carries it, no Manifest append, no file verification.
    ///
    /// INV-LIB-04's arbitration: the same `INSERT … ON CONFLICT
    /// (platform, work_id) DO NOTHING` the registration path uses — a
    /// key that exists (from an earlier import *or* a live
    /// registration) returns `false` (skipped) with nothing written;
    /// first writer wins, exactly as `register_work` rules. The
    /// Manifest is deliberately untouched: the manifest being imported
    /// already carries the imported lines (appending would duplicate
    /// them, breaking INV-LIB-03's one-line-per-work shape), and the
    /// projection side of an imported entry heals through
    /// `rebuild_manifest`, which regenerates byte-identical lines
    /// because the import preserves `recorded_at` and the file list.
    pub fn insert_imported_entry(&self, entry: &LibraryEntry) -> Result<bool, LibraryError> {
        if entry.platform.is_empty() {
            return Err(LibraryError::EmptyWorkKey { field: "platform" });
        }
        if entry.work_id.is_empty() {
            return Err(LibraryError::EmptyWorkKey { field: "work_id" });
        }
        let files_json =
            serde_json::to_string(&entry.files).map_err(|source| LibraryError::CorruptEntry {
                reason: format!("the file list cannot be encoded: {source}"),
            })?;
        self.db.with_conn(|conn| {
            let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
            let inserted = transaction
                .execute(
                    "INSERT INTO library_entry (
                             platform, work_id, author_name, author_id, title, description,
                             published_at, media_type, raw_json, files, mode,
                             account_id, run_id, external, recorded_at,
                             actual_quality, watermarked
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                         ON CONFLICT (platform, work_id) DO NOTHING",
                    params![
                        entry.platform,
                        entry.work_id,
                        entry.author_name,
                        entry.author_id,
                        entry.title,
                        entry.description,
                        entry.published_at,
                        entry.media_type.code(),
                        entry.raw_json.as_ref().map(RawAuditJson::as_str),
                        files_json,
                        entry.mode.map(|mode| mode.code()),
                        entry.account_id,
                        entry.run_id,
                        if entry.external { 1 } else { 0 },
                        entry.recorded_at,
                        entry.actual_quality,
                        entry.watermarked,
                    ],
                )
                .map_err(DbError::Query)?;
            transaction.commit().map_err(DbError::Query)?;
            Ok(inserted == 1)
        })
    }

    /// Rebuilds the Manifest from SQLite (+ disk): every committed
    /// entry's line regenerated, in registration order (the table's
    /// `rowid`; see `list_entries`), written to a `.part` sibling and
    /// atomically renamed into place (FR-LB-03-A3).
    ///
    /// This is the projection's recovery verb — the one sanctioned
    /// exception to append-only (INV-LIB-03, see `storage::manifest`).
    /// The report counts the entries projected and the files of those
    /// entries missing on disk (existence only; missing/orphan marking
    /// is FR-LB-08's `library verify`, a later phase — the rebuild
    /// projects the SQLite truth either way).
    pub fn rebuild_manifest(&self) -> Result<RebuildReport, LibraryError> {
        // The manifest lock guards the whole rebuild, not just the
        // final write. Taken only for the write, the snapshot
        // (`list_entries` + the stat loop) would be stale by then: a
        // concurrent `register_work` that committed and appended inside
        // the window would have its legitimate line overwritten by this
        // rebuild's older view — a lost update that INV-LIB-03's
        // recovery exception does not sanction (it may only ever sweep
        // crash debris).
        //
        // `register_work` holds the same lock across its insert and
        // append, so registration and rebuild are *fully* mutually
        // exclusive — no snapshot can ever fall between a work's commit
        // and its line append (a stale snapshot would drop the line,
        // and a snapshot of a committed-but-unappended entry would let
        // the pending append write the same line twice).
        //
        // Lock order (deadlock freedom): `register_work` takes this
        // lock and then the database lock inside `insert_entry` — and
        // never the reverse, because `append_manifest` runs after the
        // `with_conn` closure has returned (the database lock is
        // released). This method takes them in the same order:
        // manifest lock → database lock. Two orders, one direction, no
        // cycle.
        let _guard = self
            .manifest_lock
            .lock()
            .map_err(|_| LibraryError::Poisoned)?;

        let entries = self.list_entries()?;
        let mut missing_files = 0;
        let records: Vec<ManifestRecord> = entries.iter().map(manifest_record_for).collect();
        for entry in &entries {
            for file in &entry.files {
                let path = self.library_root.join(Path::new(&file.path));
                let present = fs::metadata(&path).is_ok_and(|meta| meta.is_file());
                if !present {
                    missing_files += 1;
                }
            }
        }

        self.manifest.rebuild(&records)?;

        Ok(RebuildReport {
            entries: entries.len(),
            missing_files,
        })
    }

    /// Validates the input, re-verifies the files against the disk
    /// (INV-LIB-02 + the INV-LIB-05 step-3 outcome), and stamps the
    /// registration time — everything the insert needs.
    fn prepare_entry(&self, input: &RegisterInput) -> Result<LibraryEntry, LibraryError> {
        if input.platform.is_empty() {
            return Err(LibraryError::EmptyWorkKey { field: "platform" });
        }
        if input.work_id.is_empty() {
            return Err(LibraryError::EmptyWorkKey { field: "work_id" });
        }
        if input.files.is_empty() {
            return Err(LibraryError::NoFiles);
        }
        let files = self.verify_files(&input.files)?;
        Ok(LibraryEntry {
            platform: input.platform.clone(),
            work_id: input.work_id.clone(),
            author_name: input.author_name.clone(),
            author_id: input.author_id.clone(),
            title: input.title.clone(),
            description: input.description.clone(),
            published_at: input.published_at,
            media_type: input.media_type,
            mode: input.mode,
            account_id: input.account_id.clone(),
            run_id: input.run_id.clone(),
            external: false,
            recorded_at: utc_now_rfc3339(),
            files,
            raw_json: input.raw_json.clone(),
            actual_quality: input.actual_quality.clone(),
            watermarked: input.watermarked,
        })
    }

    /// Re-verifies the registration's files against the disk (the
    /// caller's verification result is trusted, then confirmed): each
    /// file must sit inside the library root (INV-LIB-02), exist as a
    /// regular file, and match the listed size. Returns the
    /// root-relative stored form.
    fn verify_files(&self, files: &[RegisterFile]) -> Result<Vec<StoredFile>, LibraryError> {
        let mut stored: Vec<StoredFile> = Vec::with_capacity(files.len());
        for file in files {
            let outside = |path: PathBuf| LibraryError::FileOutsideRoot {
                path,
                root: self.library_root.clone(),
            };
            let relative = file
                .path
                .strip_prefix(&self.library_root)
                .map_err(|_| outside(file.path.clone()))?;
            // An empty remainder (the root itself) or one that climbs
            // (`..`) is an escape just the same.
            if relative.as_os_str().is_empty()
                || relative
                    .components()
                    .any(|c| matches!(c, Component::ParentDir))
            {
                return Err(outside(file.path.clone()));
            }
            let metadata = fs::metadata(&file.path).map_err(|source| match source.kind() {
                io::ErrorKind::NotFound => LibraryError::FileMissing {
                    path: file.path.clone(),
                },
                _ => LibraryError::FileStat {
                    path: file.path.clone(),
                    source,
                },
            })?;
            if !metadata.is_file() {
                return Err(LibraryError::FileMissing {
                    path: file.path.clone(),
                });
            }
            if metadata.len() != file.size {
                return Err(LibraryError::FileSizeMismatch {
                    path: file.path.clone(),
                    listed: file.size,
                    found: metadata.len(),
                });
            }
            let path = portable_relative_path(relative);
            if stored.iter().any(|other| other.path == path) {
                return Err(LibraryError::DuplicateFile { path });
            }
            stored.push(StoredFile {
                path,
                size: file.size,
            });
        }
        Ok(stored)
    }

    /// INV-LIB-05 step 4: the registration transaction. The
    /// `INSERT … ON CONFLICT DO NOTHING` makes the storage engine the
    /// arbiter of INV-LIB-01 — exactly one racing insert can win; the
    /// loser reads the stored entry and decides `Skipped` vs
    /// `Conflict` (see the module docs).
    fn insert_entry(&self, entry: &LibraryEntry) -> Result<RegisterOutcome, LibraryError> {
        let files_json =
            serde_json::to_string(&entry.files).map_err(|source| LibraryError::CorruptEntry {
                reason: format!("the file list cannot be encoded: {source}"),
            })?;
        self.db.with_conn(|conn| {
            let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
            let inserted = transaction
                .execute(
                    "INSERT INTO library_entry (
                             platform, work_id, author_name, author_id, title, description,
                             published_at, media_type, raw_json, files, mode,
                             account_id, run_id, external, recorded_at,
                             actual_quality, watermarked
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 0, ?14, ?15, ?16)
                         ON CONFLICT (platform, work_id) DO NOTHING",
                    params![
                        entry.platform,
                        entry.work_id,
                        entry.author_name,
                        entry.author_id,
                        entry.title,
                        entry.description,
                        entry.published_at,
                        entry.media_type.code(),
                        entry.raw_json.as_ref().map(RawAuditJson::as_str),
                        files_json,
                        entry.mode.map(|mode| mode.code()),
                        entry.account_id,
                        entry.run_id,
                        entry.recorded_at,
                        entry.actual_quality,
                        entry.watermarked,
                    ],
                )
                .map_err(DbError::Query)?;
            if inserted == 1 {
                transaction.commit().map_err(DbError::Query)?;
                Ok(RegisterOutcome::Created)
            } else {
                // INV-LIB-01: the key exists — the stored entry
                // decides (first writer wins, nothing written).
                let existing = read_entry(conn, &entry.platform, &entry.work_id)?;
                Ok(
                    if existing.is_some_and(|stored| stored.same_registration(entry)) {
                        RegisterOutcome::Skipped
                    } else {
                        RegisterOutcome::Conflict
                    },
                )
            }
        })
    }

    /// INV-LIB-05 step 5: the Manifest append of a committed entry.
    /// The caller holds the manifest lock — `register_work` takes it for
    /// the whole insert + append (see there for why the gap between the
    /// two is closed); `rebuild_manifest` takes it for its whole
    /// snapshot + write.
    fn append_manifest(&self, entry: &LibraryEntry) -> Result<(), LibraryError> {
        let record = manifest_record_for(entry);
        self.manifest.append(&record)?;
        Ok(())
    }

    /// Every entry, in registration order — the table's `rowid`, which
    /// `INSERT ... ON CONFLICT DO NOTHING` makes strictly increasing
    /// per committed registration (the true order; `recorded_at` alone
    /// ties at second precision). One stable order `rebuild_manifest`
    /// reproduces regardless of the crash debris it sweeps. The verify
    /// scan (`storage::verify`, T 3.9) reads this listing too.
    pub(crate) fn list_entries(&self) -> Result<Vec<LibraryEntry>, LibraryError> {
        self.db.with_conn(|conn| {
            let listing = format!("{ENTRY_COLUMNS_SQL} ORDER BY rowid");
            let mut statement = conn.prepare(&listing).map_err(DbError::Query)?;
            let rows = statement
                .query_map([], EntryRow::from_row)
                .map_err(DbError::Query)?
                .collect::<rusqlite::Result<Vec<EntryRow>>>()
                .map_err(DbError::Query)?;
            rows.into_iter().map(EntryRow::decode).collect()
        })
    }

    // -----------------------------------------------------------------------
    // T 2.8 — the browse/search query surface (FR-LB-04/05)
    // -----------------------------------------------------------------------

    /// Queries the library for the browse page (FR-LB-04/05): the
    /// platform / author / mode / work-type filters, the
    /// title/author/description keyword search, and offset pagination —
    /// all AND-composable (筛选与搜索可叠加). Every user-supplied value
    /// travels as a bound parameter (parameterized SQL only, never
    /// concatenated; see [`query_library`]).
    ///
    /// Order is "最近添加" — registration order, newest first
    /// (`ORDER BY rowid DESC`): `rowid` is strictly increasing per
    /// committed registration (see `list_entries`), so the newest entry
    /// is always first and the order is stable across pages.
    pub fn query_library(&self, query: &LibraryQuery) -> Result<LibraryPage, LibraryError> {
        self.db.with_conn(|conn| query_library(conn, query))
    }

    /// The browse filter facets: the distinct platforms and authors the
    /// dropdowns list (FR-LB-04's 平台/作者 filter inputs). Modes and work
    /// types are the fixed code sets the UI renders statically.
    pub fn library_facets(&self) -> Result<LibraryFacets, LibraryError> {
        self.db.with_conn(library_facets)
    }

    /// Runs `f` with the store's shared connection (crate-internal). The
    /// sibling storage module's organize surface (`storage::organize`,
    /// T U.17a) composes on the same connection and the same mutex as the
    /// register and browse paths — one connection, serialized access.
    pub(crate) fn with_connection<T, E, F>(&self, f: F) -> Result<T, E>
    where
        E: From<DbError>,
        F: FnOnce(&Connection) -> Result<T, E>,
    {
        self.db.with_conn(f)
    }

    /// Admits one root-relative path for reading (T 2.8's thumbnail
    /// service): resolves it against the library root, canonicalizes
    /// both, and enforces INV-LIB-02's inside-the-root rule — the same
    /// boundary every path-facing surface enforces against untrusted
    /// renderer input. The returned guard is the only way the caller can
    /// reach the admitted file, and it decides how: a whole small file
    /// through [`LibraryFileGuard::read_capped`] (the thumbnail and
    /// gallery-page lane), a positioned, windowed read through
    /// [`LibraryFileGuard::metadata`] and [`LibraryFileGuard::open`]
    /// (the detail panel's video), and a look at what kind of file was
    /// actually admitted through [`LibraryFileGuard::extension`].
    pub fn open_file_guard(&self, relative: &str) -> Result<LibraryFileGuard, LibraryError> {
        let root = self
            .library_root
            .canonicalize()
            .map_err(|source| LibraryError::FileStat {
                path: self.library_root.clone(),
                source,
            })?;
        let joined = root.join(relative.trim_start_matches(['/', '\\']));
        let target = joined
            .canonicalize()
            .map_err(|source| match source.kind() {
                io::ErrorKind::NotFound => LibraryError::FileMissing { path: joined },
                _ => LibraryError::FileStat {
                    path: joined,
                    source,
                },
            })?;
        if !target.starts_with(&root) {
            return Err(LibraryError::FileOutsideRoot {
                path: target,
                root: self.library_root.clone(),
            });
        }
        Ok(LibraryFileGuard { target })
    }

    /// The detail panel's data for one entry (T U.17b / FR-LB-12, J8
    /// step 2b): the fresh browse projection (metadata, file list, tags,
    /// group ids) plus each registered file's presence on disk; `None`
    /// when nothing is registered under the key.
    ///
    /// On demand and scoped to the one entry — the panel never walks the
    /// library (FR-LB-12-N1: the cost is the entry's own file count). The
    /// presence half is the same "recorded, and is it on disk" judgment
    /// the reconcile pass makes (`storage::verify`), probed after the
    /// connection is released so a slow disk never holds the SQLite
    /// mutex.
    pub fn entry_detail(
        &self,
        platform: &str,
        work_id: &str,
    ) -> Result<Option<LibraryEntryDetail>, LibraryError> {
        let entry = self
            .db
            .with_conn(|conn| read_browse_entry(conn, platform, work_id))?;
        let Some(entry) = entry else {
            return Ok(None);
        };
        let root = &self.library_root;
        let files = entry
            .files
            .iter()
            .map(|file| {
                let on_disk_size = match fs::metadata(root.join(Path::new(&file.path))) {
                    Ok(metadata) if metadata.is_file() => Some(metadata.len()),
                    _ => None,
                };
                StoredFilePresence {
                    path: file.path.clone(),
                    listed_size: file.size,
                    on_disk_size,
                }
            })
            .collect();
        Ok(Some(LibraryEntryDetail { entry, files }))
    }
}

/// A read the library admitted: one canonical path that resolved inside
/// the library root, constructed only by
/// [`LibraryStore::open_file_guard`]. Holds no data — the reads happen
/// on demand, in one of two shapes:
///
/// * the whole file, when it is small: [`LibraryFileGuard::read_capped`]
///   refuses anything over a caller-given cap (the thumbnail lane);
/// * a window of a larger file: [`LibraryFileGuard::metadata`] for its
///   size and [`LibraryFileGuard::open`] for a handle to seek and read
///   a bounded span of (the detail panel's video lane).
///
/// [`LibraryFileGuard::extension`] reports what kind of file was
/// admitted — the canonical name the disk answers to, which is the one
/// a caller restricting itself to some file kinds must judge by.
#[derive(Debug)]
pub struct LibraryFileGuard {
    /// The canonical absolute path to read.
    target: PathBuf,
}

impl LibraryFileGuard {
    /// Reads the admitted file, refusing anything over `max_bytes` —
    /// the thumbnail lane's cap; a mislabeled megabyte-scale request
    /// answers a readable refusal instead of an inlined payload.
    pub fn read_capped(&self, max_bytes: u64) -> Result<Vec<u8>, LibraryError> {
        let metadata = fs::metadata(&self.target).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => LibraryError::FileMissing {
                path: self.target.clone(),
            },
            _ => LibraryError::FileStat {
                path: self.target.clone(),
                source,
            },
        })?;
        if !metadata.is_file() {
            return Err(LibraryError::FileMissing {
                path: self.target.clone(),
            });
        }
        if metadata.len() > max_bytes {
            return Err(LibraryError::FileTooLarge {
                path: self.target.clone(),
                size: metadata.len(),
                max: max_bytes,
            });
        }
        fs::read(&self.target).map_err(|source| LibraryError::FileStat {
            path: self.target.clone(),
            source,
        })
    }

    /// Opens the admitted file for positional reads (T U.17b's media
    /// scheme: the detail panel's `<video>` seeks, so the reader needs
    /// `seek` + a bounded window — not the thumbnail lane's whole-file
    /// read). The only way to reach the admitted path with a handle.
    pub fn open(&self) -> Result<fs::File, LibraryError> {
        fs::File::open(&self.target).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => LibraryError::FileMissing {
                path: self.target.clone(),
            },
            _ => LibraryError::FileStat {
                path: self.target.clone(),
                source,
            },
        })
    }

    /// The admitted file's size and kind, for the probe a range reader
    /// makes before it opens a window.
    pub fn metadata(&self) -> Result<fs::Metadata, LibraryError> {
        fs::metadata(&self.target).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => LibraryError::FileMissing {
                path: self.target.clone(),
            },
            _ => LibraryError::FileStat {
                path: self.target.clone(),
                source,
            },
        })
    }

    /// The admitted file's extension — spelled by the **canonical**
    /// target, the name the disk answers to. A caller that serves only
    /// some kinds of file judges by this, not by the request string it
    /// was handed: more than one spelling can resolve to one file.
    pub fn extension(&self) -> Option<&std::ffi::OsStr> {
        self.target.extension()
    }
}

/// The result of [`LibraryStore::rebuild_manifest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RebuildReport {
    /// Entries projected into the rebuilt Manifest.
    pub entries: usize,
    /// Files of those entries missing on disk (existence check only —
    /// informational; the rebuild projects the SQLite truth anyway).
    pub missing_files: usize,
}

// ---------------------------------------------------------------------------
// T 2.8 — the browse/query DTOs (FR-LB-04/05)
// ---------------------------------------------------------------------------

/// One browse/query request. The filter fields hold the stored codes
/// (`platform` free text, `author_id` as stored, `mode` one of
/// `post`/`like`/collect`, `media_type` one of `video`/`image_gallery`/
/// `image`) — an unknown code simply matches nothing, which is the
/// correct answer for a filter the library cannot satisfy. `search` is
/// the raw keyword; [`sanitize_query`] trims and blanks it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct LibraryQuery {
    /// The platform filter (`douyin`, …); `None` = all platforms.
    pub platform: Option<String>,
    /// The author filter by stored author id; `None` = all authors.
    pub author_id: Option<String>,
    /// The ListMode filter's code (`post`/`like`/`collect`); `None` = all.
    pub mode: Option<String>,
    /// The work-type filter's code (`video`/`image_gallery`/`image`);
    /// `None` = all.
    pub media_type: Option<String>,
    /// The keyword searched over title / author name / description;
    /// `None` (or blank after trim) = no search.
    pub search: Option<String>,
    /// The tag filter (FR-LB-10): the names of the tags an entry must
    /// carry — empty = no tag filter. Names, not ids, on purpose: a tag
    /// the library cannot satisfy simply matches nothing, which is what
    /// makes a renamed tag's old name stop matching (FR-LB-10-A2).
    /// Several names combine per [`LibraryQuery::tag_match`].
    #[serde(default)]
    pub tags: Vec<String>,
    /// How several [`LibraryQuery::tags`] combine: `any` (an entry
    /// carrying at least one of them — the union) or `all` (carrying
    /// every one — the intersection). `None` and any unknown value mean
    /// `any`.
    #[serde(default)]
    pub tag_match: Option<String>,
    /// The group filter (FR-LB-11): browse one group's members by the
    /// group's row id; `None` = no group filter. An unknown id matches
    /// nothing (a deleted group).
    #[serde(default)]
    pub group_id: Option<i64>,
    /// The page's zero-based row offset ( [`sanitize_query`] clamps it
    /// at 0).
    pub offset: i64,
    /// The page size (clamped to 1..=[`LIBRARY_QUERY_MAX_LIMIT`] by
    /// [`sanitize_query`]).
    pub limit: i64,
}

/// The largest page one query may return — the lazy-load stride's cap.
/// The windowed renderer only ever shows ~tens of rows; 200 rows a page
/// keeps the DTO payload small while covering many screens of scroll.
pub const LIBRARY_QUERY_MAX_LIMIT: i64 = 200;

impl LibraryQuery {
    /// The canonical sanitized copy: blank filters become `None`, the
    /// keyword is trimmed, `offset` floors at 0, and `limit` clamps to
    /// `1..=LIBRARY_QUERY_MAX_LIMIT`. Every query path
    /// ([`LibraryStore::query_library`]) runs this first, so the bound
    /// values are always the normalized ones.
    pub fn sanitized(&self) -> Self {
        let blank_to_none = |value: &Option<String>| match value {
            Some(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
            _ => None,
        };
        Self {
            platform: blank_to_none(&self.platform),
            author_id: blank_to_none(&self.author_id),
            mode: blank_to_none(&self.mode),
            media_type: blank_to_none(&self.media_type),
            search: blank_to_none(&self.search),
            // Tag names: trimmed, blanks dropped, duplicates collapsed
            // (first spelling kept) — the same name twice is one filter.
            tags: {
                let mut tags: Vec<String> = Vec::with_capacity(self.tags.len());
                for tag in &self.tags {
                    let tag = tag.trim();
                    if !tag.is_empty() && !tags.iter().any(|kept| kept == tag) {
                        tags.push(tag.to_owned());
                    }
                }
                tags
            },
            tag_match: blank_to_none(&self.tag_match),
            group_id: self.group_id,
            offset: self.offset.max(0),
            limit: self.limit.clamp(1, LIBRARY_QUERY_MAX_LIMIT),
        }
    }

    /// How the tag names combine in a query — the sanitized reading of
    /// [`LibraryQuery::tag_match`]: `all` is the intersection, anything
    /// else the union.
    fn tag_match(&self) -> TagMatch {
        match self.tag_match.as_deref() {
            Some("all") => TagMatch::All,
            _ => TagMatch::Any,
        }
    }
}

/// How several tag names combine in a browse query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TagMatch {
    /// An entry carrying at least one of the names (the union).
    Any,
    /// An entry carrying every one of the names (the intersection).
    All,
}

/// One library entry's browse projection — everything the cards and list
/// rows render, minus the audit-only `raw_json` (never leaves storage)
/// and with the enums as their stable codes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LibraryEntryDto {
    /// The platform identifier — identity half of INV-LIB-01.
    pub platform: String,
    /// The work's platform-side id — identity half of INV-LIB-01.
    pub work_id: String,
    /// The author's display name at collection time.
    pub author_name: String,
    /// The author's platform-side id.
    pub author_id: Option<String>,
    /// The work's display title (migration 005); `None` for pre-005 rows.
    pub title: Option<String>,
    /// The work's description text.
    pub description: Option<String>,
    /// Unix-epoch seconds of publication.
    pub published_at: Option<i64>,
    /// The content shape's stable code.
    pub media_type: String,
    /// The registration-source list mode's code.
    pub mode: Option<String>,
    /// Registration time (RFC3339 UTC) — byte-identical to the Manifest
    /// line's `recorded_at`.
    pub recorded_at: String,
    /// The work's files, root-relative — the source the card's thumbnail
    /// (a `_cover.jpg` / first image) resolves against the library root.
    pub files: Vec<StoredFile>,
    /// The names of the tags the entry carries (FR-LB-10), ascending.
    /// The organize dimension is index-only (INV-LIB-06): this is the
    /// browse query's own column, never part of the entry row.
    pub tags: Vec<String>,
    /// The row ids of the groups the entry belongs to (FR-LB-11),
    /// ascending.
    pub groups: Vec<i64>,
}

impl From<&LibraryEntry> for LibraryEntryDto {
    fn from(entry: &LibraryEntry) -> Self {
        // The organize columns are known only to the browse query's row
        // (they live in the migration 009 junctions, not the entry); a
        // projection built off a bare entry carries none of them.
        Self {
            platform: entry.platform.clone(),
            work_id: entry.work_id.clone(),
            author_name: entry.author_name.clone(),
            author_id: entry.author_id.clone(),
            title: entry.title.clone(),
            description: entry.description.clone(),
            published_at: entry.published_at,
            media_type: entry.media_type.code().to_owned(),
            mode: entry.mode.map(|mode| mode.code().to_owned()),
            recorded_at: entry.recorded_at.clone(),
            files: entry.files.clone(),
            tags: Vec::new(),
            groups: Vec::new(),
        }
    }
}

/// One registered file's presence on disk (T U.17b / FR-LB-12: the
/// detail panel's file list and its missing state).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct StoredFilePresence {
    /// The recorded root-relative path, `/`-separated.
    pub path: String,
    /// The size the entry recorded.
    pub listed_size: u64,
    /// The size the disk reports for the file; `None` when it is not on
    /// disk (the missing-file signal — J8-E).
    pub on_disk_size: Option<u64>,
}

/// The detail panel's answer for one entry (T U.17b / FR-LB-12, J8 step
/// 2b): the entry's fresh browse projection plus the per-file presence.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LibraryEntryDetail {
    /// The entry, read at the moment of the call (metadata, files, tags,
    /// group ids — the browse DTO's own shape).
    pub entry: LibraryEntryDto,
    /// Each registered file's presence, in the recorded order.
    pub files: Vec<StoredFilePresence>,
}

/// One query's answer: the requested page plus the **total match count**
/// under the same filters/search (the browse result counter — FR-LB-04's
/// 结果计数 runs off this, not the page length).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LibraryPage {
    /// The page's entries, newest registration first.
    pub entries: Vec<LibraryEntryDto>,
    /// Every entry matching the filters/search, independent of paging.
    pub total: i64,
    /// The sanitized offset actually used (echoed for the caller's
    /// next-page arithmetic).
    pub offset: i64,
    /// The sanitized limit actually used.
    pub limit: i64,
}

/// The browse filter dropdowns' option lists (FR-LB-04's 平台/作者).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LibraryFacets {
    /// Every platform with at least one entry, ascending.
    pub platforms: Vec<String>,
    /// Every author with at least one entry and a known author id,
    /// ascending by display name.
    pub authors: Vec<AuthorFacet>,
}

/// One selectable author in the author filter.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AuthorFacet {
    /// The stored author id (the filter value — names can collide).
    pub author_id: String,
    /// The author's display name (the filter label).
    pub author_name: String,
}

/// One bound value of a composed browse query — the parameterized-SQL
/// carrier (no user text ever reaches the SQL text itself). Crate-visible
/// for the organize surface's key listing (`storage::organize`), which
/// reuses the same WHERE plan.
#[derive(Debug, Clone)]
pub(crate) enum SqlValue {
    /// A text parameter.
    Text(String),
    /// An integer parameter.
    Int(i64),
}

impl rusqlite::ToSql for SqlValue {
    fn to_sql(&self) -> rusqlite::Result<rusqlite::types::ToSqlOutput<'_>> {
        match self {
            SqlValue::Text(text) => text.to_sql(),
            SqlValue::Int(value) => value.to_sql(),
        }
    }
}

/// The correlated membership test of the tag filter (FR-LB-10): true for
/// a `library_entry` row that carries a tag — the outer predicate names
/// which. Keyed by the entry's INV-LIB-01 identity, never `rowid`.
const TAG_MEMBERSHIP_SQL: &str = "SELECT 1 FROM tag_entry te JOIN tag t ON t.id = te.tag_id \
     WHERE te.platform = library_entry.platform AND te.work_id = library_entry.work_id";

/// The correlated membership test of the group filter (FR-LB-11).
const GROUP_MEMBERSHIP_SQL: &str = "SELECT 1 FROM group_entry ge \
     WHERE ge.platform = library_entry.platform AND ge.work_id = library_entry.work_id";

/// Builds the WHERE clause of a browse query: the fixed filter fragments
/// AND-composed, with every value pushed as a bound [`SqlValue`]. An
/// empty plan yields an empty clause (the bare `rowid DESC` listing).
/// The tag and group dimensions (T U.17a) compose on top of the four
/// facet filters and the keyword search exactly like them — one more
/// AND-composed clause over the same `library_entry` row, so every
/// dimension stacks with every other.
pub(crate) fn build_where(query: &LibraryQuery) -> (String, Vec<SqlValue>) {
    let mut clauses: Vec<String> = Vec::new();
    let mut values: Vec<SqlValue> = Vec::new();
    if let Some(platform) = &query.platform {
        clauses.push("platform = ?".to_owned());
        values.push(SqlValue::Text(platform.clone()));
    }
    if let Some(author_id) = &query.author_id {
        clauses.push("author_id = ?".to_owned());
        values.push(SqlValue::Text(author_id.clone()));
    }
    if let Some(mode) = &query.mode {
        clauses.push("mode = ?".to_owned());
        values.push(SqlValue::Text(mode.clone()));
    }
    if let Some(media_type) = &query.media_type {
        clauses.push("media_type = ?".to_owned());
        values.push(SqlValue::Text(media_type.clone()));
    }
    if let Some(keyword) = &query.search {
        // FR-LB-05's field set: 标题/作者昵称/描述 (title / author_name /
        // description) — one keyword matched against all three.
        clauses.push(
            "(title LIKE ? ESCAPE '\\' OR author_name LIKE ? ESCAPE '\\' OR description LIKE ? ESCAPE '\\')"
                .to_owned(),
        );
        let pattern = SqlValue::Text(format!("%{}%", escape_like(keyword)));
        values.push(pattern.clone());
        values.push(pattern.clone());
        values.push(pattern);
    }
    if !query.tags.is_empty() {
        match query.tag_match() {
            // One membership clause per tag name, AND-composed: the
            // entry must carry every one of them (交集).
            TagMatch::All => {
                for tag in &query.tags {
                    clauses.push(format!("EXISTS ({TAG_MEMBERSHIP_SQL} AND t.name = ?)"));
                    values.push(SqlValue::Text(tag.clone()));
                }
            }
            // One membership clause over the whole name list: the entry
            // carries at least one of them (并集).
            TagMatch::Any => {
                let placeholders = vec!["?"; query.tags.len()].join(", ");
                clauses.push(format!(
                    "EXISTS ({TAG_MEMBERSHIP_SQL} AND t.name IN ({placeholders}))"
                ));
                values.extend(query.tags.iter().map(|tag| SqlValue::Text(tag.clone())));
            }
        }
    }
    if let Some(group_id) = query.group_id {
        clauses.push(format!(
            "EXISTS ({GROUP_MEMBERSHIP_SQL} AND ge.group_id = ?)"
        ));
        values.push(SqlValue::Int(group_id));
    }
    let sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", clauses.join(" AND "))
    };
    (sql, values)
}

/// Escapes a LIKE pattern's metacharacters (`\`, `%`, `_`) so the
/// keyword matches itself literally under `ESCAPE '\'` — searching
/// "100%" must not match everything.
fn escape_like(keyword: &str) -> String {
    let mut escaped = String::with_capacity(keyword.len());
    for character in keyword.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

/// Runs one browse query (see [`LibraryStore::query_library`]). The
/// count and the page share the same WHERE plan and bound values, so
/// the reported total is exactly the filters/search's match count.
fn query_library(conn: &Connection, query: &LibraryQuery) -> Result<LibraryPage, LibraryError> {
    let query = query.sanitized();
    let (where_sql, values) = build_where(&query);

    let total: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM library_entry{where_sql}"),
            rusqlite::params_from_iter(values.iter()),
            |row| row.get(0),
        )
        .map_err(DbError::Query)?;

    let mut page_values = values;
    page_values.push(SqlValue::Int(query.limit));
    page_values.push(SqlValue::Int(query.offset));
    // The browse select list is the entry columns plus the two organize
    // columns (tag names / group ids) — correlated aggregations over the
    // migration 009 junctions, evaluated only for the rows the page
    // returns (INV-LIB-06: the dimensions are index-only, so they ride
    // the query, never the entry row).
    let listing = format!(
        "SELECT {ENTRY_COLUMN_NAMES}, {ENTRY_TAG_NAMES_SQL}, {ENTRY_GROUP_IDS_SQL} \
         FROM library_entry{where_sql} ORDER BY rowid DESC LIMIT ? OFFSET ?"
    );
    let entries: Vec<LibraryEntryDto> = conn
        .prepare(&listing)
        .map_err(DbError::Query)?
        .query_map(
            rusqlite::params_from_iter(page_values.iter()),
            BrowseEntryRow::from_row,
        )
        .map_err(DbError::Query)?
        .collect::<rusqlite::Result<Vec<BrowseEntryRow>>>()
        .map_err(DbError::Query)?
        .into_iter()
        .map(BrowseEntryRow::decode)
        .collect::<Result<Vec<_>, _>>()?;

    Ok(LibraryPage {
        entries,
        total,
        offset: query.offset,
        limit: query.limit,
    })
}

/// Reads the filter facets (see [`LibraryStore::library_facets`]).
fn library_facets(conn: &Connection) -> Result<LibraryFacets, LibraryError> {
    let mut statement = conn
        .prepare("SELECT DISTINCT platform FROM library_entry ORDER BY platform")
        .map_err(DbError::Query)?;
    let platforms = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(DbError::Query)?
        .collect::<rusqlite::Result<Vec<String>>>()
        .map_err(DbError::Query)?;

    let mut statement = conn
        .prepare(
            "SELECT DISTINCT author_id, author_name FROM library_entry \
             WHERE author_id IS NOT NULL ORDER BY author_name, author_id",
        )
        .map_err(DbError::Query)?;
    let authors = statement
        .query_map([], |row| {
            Ok(AuthorFacet {
                author_id: row.get(0)?,
                author_name: row.get(1)?,
            })
        })
        .map_err(DbError::Query)?
        .collect::<rusqlite::Result<Vec<AuthorFacet>>>()
        .map_err(DbError::Query)?;

    Ok(LibraryFacets { platforms, authors })
}

// ---------------------------------------------------------------------------
// Row mapping
// ---------------------------------------------------------------------------

/// The shared column list of `library_entry`: the one-row lookup, the
/// ordered listing, and the T 2.8 browse query all compose on it (the
/// lookup appends its `WHERE`, the listings their `ORDER BY` — see
/// `list_entries` / `query_library`). The browse query selects the bare
/// list and appends its two organize columns ([`ENTRY_TAG_NAMES_SQL`],
/// [`ENTRY_GROUP_IDS_SQL`]).
macro_rules! entry_columns {
    () => {
        "platform, work_id, author_name, author_id, title, description, published_at, \
         media_type, raw_json, files, mode, account_id, run_id, external, recorded_at, \
         actual_quality, watermarked"
    };
}

/// The column list itself (one source: the macro keeps the bare list and
/// the framed `SELECT` below from drifting apart).
const ENTRY_COLUMN_NAMES: &str = entry_columns!();

/// `SELECT` the entry columns `FROM library_entry` — the entry-reading
/// queries that carry no organize column.
const ENTRY_COLUMNS_SQL: &str = concat!("SELECT ", entry_columns!(), " FROM library_entry");

/// A browse row's tag names (FR-LB-10): the entry's tag names aggregated
/// by a correlated subquery, joined with the unit separator (`char(31)`).
/// Names refuse control characters (`storage::organize`), so the
/// separator is unambiguous; the order is whatever the plan yields and
/// the decode sorts it.
const ENTRY_TAG_NAMES_SQL: &str = "(SELECT group_concat(t.name, char(31)) FROM tag_entry te \
     JOIN tag t ON t.id = te.tag_id \
     WHERE te.platform = library_entry.platform AND te.work_id = library_entry.work_id)";

/// A browse row's group ids (FR-LB-11): the ids of the groups the entry
/// belongs to, aggregated the same way.
const ENTRY_GROUP_IDS_SQL: &str =
    "(SELECT group_concat(ge.group_id, char(31)) FROM group_entry ge \
     WHERE ge.platform = library_entry.platform AND ge.work_id = library_entry.work_id)";

/// The unit separator the two organize columns join their values with.
const ORGANIZE_LIST_SEPARATOR: char = '\u{1F}';

/// One browse query row: the entry row plus the two organize columns the
/// browse select list appends — the only query that carries them.
struct BrowseEntryRow {
    /// The entry columns.
    entry: EntryRow,
    /// The aggregated tag names (`None` = the entry carries no tag).
    tag_names: Option<String>,
    /// The aggregated group ids (`None` = the entry belongs to no group).
    group_ids: Option<String>,
}

impl BrowseEntryRow {
    /// Reads one row of the browse select list: the 17 entry columns,
    /// then the two organize columns.
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            entry: EntryRow::from_row(row)?,
            tag_names: row.get(17)?,
            group_ids: row.get(18)?,
        })
    }

    /// Decodes the row into the browse DTO with its organize dimensions.
    fn decode(self) -> Result<LibraryEntryDto, LibraryError> {
        let mut dto = LibraryEntryDto::from(&self.entry.decode()?);
        dto.tags = split_organized(&self.tag_names);
        let mut group_ids: Vec<i64> = Vec::new();
        if let Some(text) = &self.group_ids {
            for piece in text
                .split(ORGANIZE_LIST_SEPARATOR)
                .filter(|piece| !piece.is_empty())
            {
                // A non-numeric id cannot come from a written row — only
                // from a tampered index; it fails the row readably.
                let group_id = piece
                    .parse::<i64>()
                    .map_err(|_| LibraryError::CorruptEntry {
                        reason: format!(
                            "the group ids of {}/{} do not decode",
                            dto.platform, dto.work_id
                        ),
                    })?;
                group_ids.push(group_id);
            }
        }
        group_ids.sort_unstable();
        dto.groups = group_ids;
        Ok(dto)
    }
}

/// Splits one aggregated organize column on the unit separator and sorts
/// the pieces (a stable order for the DTO, whatever the plan returned).
fn split_organized(aggregated: &Option<String>) -> Vec<String> {
    match aggregated {
        None => Vec::new(),
        Some(text) => {
            let mut pieces: Vec<String> = text
                .split(ORGANIZE_LIST_SEPARATOR)
                .filter(|piece| !piece.is_empty())
                .map(str::to_owned)
                .collect();
            pieces.sort();
            pieces
        }
    }
}

/// One raw `library_entry` row — the decode input (decode failures are
/// `LibraryError::CorruptEntry`, not rusqlite errors).
struct EntryRow {
    platform: String,
    work_id: String,
    author_name: String,
    author_id: Option<String>,
    title: Option<String>,
    description: Option<String>,
    published_at: Option<i64>,
    media_type: String,
    raw_json: Option<String>,
    files: String,
    mode: Option<String>,
    account_id: Option<String>,
    run_id: Option<String>,
    external: i64,
    recorded_at: String,
    actual_quality: Option<String>,
    watermarked: i64,
}

impl EntryRow {
    /// Reads one row of any query composed on [`ENTRY_COLUMNS_SQL`].
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            platform: row.get(0)?,
            work_id: row.get(1)?,
            author_name: row.get(2)?,
            author_id: row.get(3)?,
            title: row.get(4)?,
            description: row.get(5)?,
            published_at: row.get(6)?,
            media_type: row.get(7)?,
            raw_json: row.get(8)?,
            files: row.get(9)?,
            mode: row.get(10)?,
            account_id: row.get(11)?,
            run_id: row.get(12)?,
            external: row.get(13)?,
            recorded_at: row.get(14)?,
            actual_quality: row.get(15)?,
            watermarked: row.get(16)?,
        })
    }

    /// Decodes the row into a [`LibraryEntry`]; unknown stable codes or
    /// a malformed `files` column are a damaged database.
    fn decode(self) -> Result<LibraryEntry, LibraryError> {
        let media_type =
            WorkKind::from_code(&self.media_type).ok_or_else(|| LibraryError::CorruptEntry {
                reason: format!("unknown media_type code {:?}", self.media_type),
            })?;
        let mode = match self.mode {
            None => None,
            Some(code) => {
                Some(
                    ListMode::from_code(&code).ok_or_else(|| LibraryError::CorruptEntry {
                        reason: format!("unknown mode code {code:?}"),
                    })?,
                )
            }
        };
        let files: Vec<StoredFile> =
            serde_json::from_str(&self.files).map_err(|source| LibraryError::CorruptEntry {
                reason: format!(
                    "the files column of {}/{} is malformed: {source}",
                    self.platform, self.work_id
                ),
            })?;
        Ok(LibraryEntry {
            platform: self.platform,
            work_id: self.work_id,
            author_name: self.author_name,
            author_id: self.author_id,
            title: self.title,
            description: self.description,
            published_at: self.published_at,
            media_type,
            mode,
            account_id: self.account_id,
            run_id: self.run_id,
            external: self.external != 0,
            recorded_at: self.recorded_at,
            files,
            raw_json: self.raw_json.map(RawAuditJson::new),
            actual_quality: self.actual_quality,
            watermarked: self.watermarked != 0,
        })
    }
}

/// Reads one entry by the INV-LIB-01 key; `None` when absent.
/// Crate-visible: the cleanup module (`storage::cleanup`) reads the
/// entries a removal targets inside its own transaction.
pub(crate) fn read_entry(
    conn: &Connection,
    platform: &str,
    work_id: &str,
) -> Result<Option<LibraryEntry>, LibraryError> {
    let row = conn
        .query_row(
            &format!("{ENTRY_COLUMNS_SQL} WHERE platform = ?1 AND work_id = ?2"),
            params![platform, work_id],
            EntryRow::from_row,
        )
        .optional()
        .map_err(DbError::Query)?;
    row.map(EntryRow::decode).transpose()
}

/// Reads one entry's browse projection by the INV-LIB-01 key — the browse
/// select list (entry columns plus the two organize columns) under a key
/// predicate; `None` when absent. The detail panel's read.
fn read_browse_entry(
    conn: &Connection,
    platform: &str,
    work_id: &str,
) -> Result<Option<LibraryEntryDto>, LibraryError> {
    let listing = format!(
        "SELECT {ENTRY_COLUMN_NAMES}, {ENTRY_TAG_NAMES_SQL}, {ENTRY_GROUP_IDS_SQL} \
         FROM library_entry WHERE platform = ?1 AND work_id = ?2"
    );
    let row = conn
        .query_row(
            &listing,
            params![platform, work_id],
            BrowseEntryRow::from_row,
        )
        .optional()
        .map_err(DbError::Query)?;
    row.map(BrowseEntryRow::decode).transpose()
}

// ---------------------------------------------------------------------------
// The projection
// ---------------------------------------------------------------------------

/// Derives one entry's Manifest line — the single projection point
/// both the register append and `rebuild_manifest` go through, so a
/// rebuilt line is byte-identical to the originally appended one.
///
/// `date` converts through the naming engine's fixed UTC+8
/// ([`publish_date`]) — the same date the work's directory name
/// carries. `tags` is always empty in M1 (see `storage::manifest`).
fn manifest_record_for(entry: &LibraryEntry) -> ManifestRecord {
    let mut file_names = Vec::with_capacity(entry.files.len());
    let mut file_paths = Vec::new();
    for file in &entry.files {
        file_names.push(file_name_of(&file.path));
        if let Some(dir) = parent_dir_of(&file.path) {
            if !file_paths.contains(&dir) {
                file_paths.push(dir);
            }
        }
    }
    ManifestRecord {
        date: entry
            .published_at
            .and_then(publish_date)
            .map(|date| date.format("%Y-%m-%d").to_string()),
        platform: entry.platform.clone(),
        work_id: entry.work_id.clone(),
        author_name: entry.author_name.clone(),
        author_id: entry.author_id.clone(),
        desc: entry.description.clone(),
        media_type: entry.media_type.code().to_string(),
        // The download facts (migration 003): written for every new
        // registration; for entries that predate 003 the columns hold
        // the migration defaults (actual_quality NULL, watermarked 0),
        // so the rebuilt line carries no tier and a `false` mark — the
        // facts were never recorded for those rows, the accepted
        // additive-migration consequence (their register-time lines
        // lacked the keys either way).
        actual_quality: entry.actual_quality.clone(),
        watermarked: Some(entry.watermarked),
        tags: Vec::new(),
        file_names,
        file_paths,
        publish_timestamp: entry.published_at,
        recorded_at: entry.recorded_at.clone(),
    }
}

/// The file name of a portable root-relative path: the text after its
/// last `/`.
fn file_name_of(portable: &str) -> String {
    portable.rsplit('/').next().unwrap_or(portable).to_string()
}

/// The containing directory of a portable root-relative path, with the
/// trailing `/` of the doc example's `file_paths` entries; `None` for
/// a path at the library root itself.
fn parent_dir_of(portable: &str) -> Option<String> {
    portable.rfind('/').map(|at| portable[..=at].to_string())
}

/// The root-relative path as the portable, `/`-separated string the DB
/// and the Manifest store. Lossless in practice — the naming engine's
/// components are sanitized valid UTF-8; a foreign byte sequence is a
/// caller error the lossy form makes visible.
fn portable_relative_path(relative: &Path) -> String {
    relative.to_string_lossy().replace('\\', "/")
}

/// The registration timestamp — RFC3339 UTC at second precision, the
/// shape of the Manifest line's `recorded_at` sample.
fn utc_now_rfc3339() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

// ---------------------------------------------------------------------------
// Library root resolution
// ---------------------------------------------------------------------------

/// Resolves the effective library root: the configured setting when
/// present, else the documented default.
///
/// The default (`{app data dir}/collections`, see
/// [`DEFAULT_LIBRARY_DIR_NAME`]) is passed in by the caller — the app
/// layer owns the platform data-dir resolver (the same one
/// `app::startup` opens the database with); this function owns the
/// validation: an explicitly stored value must be absolute and free of
/// `..` components, or the resolution fails with a readable error
/// (路径解析错误明确报错) instead of silently falling back — a bad root
/// would put every registered path outside it (INV-LIB-02).
pub fn resolve_library_root(
    settings: &SettingsStore,
    default_root: &Path,
) -> Result<PathBuf, LibraryError> {
    let Some(configured) = settings.get_string(LIBRARY_ROOT_SETTING_KEY)? else {
        return Ok(default_root.to_path_buf());
    };
    let trimmed = configured.trim();
    if trimmed.is_empty() {
        return Err(LibraryError::InvalidLibraryRoot {
            path: configured,
            reason: "the stored value is empty — clear the setting to use the \
                     default, or store an absolute path"
                .to_string(),
        });
    }
    let root = PathBuf::from(trimmed);
    if !root.is_absolute() {
        return Err(LibraryError::InvalidLibraryRoot {
            path: configured,
            reason: "the library root must be an absolute path — a relative root \
                     makes the inside-the-root rule (INV-LIB-02) unenforceable"
                .to_string(),
        });
    }
    if root.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(LibraryError::InvalidLibraryRoot {
            path: configured,
            reason: "the library root must not contain `..` components".to_string(),
        });
    }
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::{temp_dir, TempDir};

    /// A fresh in-memory store over a created temp library root.
    fn store_in(label: &str) -> (TempDir, LibraryStore) {
        let tmp = temp_dir(label);
        let store = LibraryStore::new(Database::open_in_memory().unwrap(), tmp.path.clone())
            .expect("the fixture store opens");
        (tmp, store)
    }

    /// Places one work file under the root and returns its path.
    fn place_file(root: &Path, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().expect("work files have a parent")).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    /// A douyin-shaped registration (the domain example's values, T 1.1
    /// vocabulary), for the files the caller places.
    fn sample_input(files: Vec<RegisterFile>) -> RegisterInput {
        RegisterInput {
            platform: "douyin".to_string(),
            work_id: "7331203341890049058".to_string(),
            author_name: "创作者昵称".to_string(),
            author_id: Some("MS4wLjABAAAA".to_string()),
            title: Some("作品标题".to_string()),
            description: Some("作品描述".to_string()),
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

    /// One placed video file + the registration around it.
    fn sample_registration(root: &Path, relative: &str) -> (RegisterInput, PathBuf) {
        let path = place_file(root, relative, b"video bytes");
        let size = fs::metadata(&path).unwrap().len();
        (
            sample_input(vec![RegisterFile {
                path: path.clone(),
                size,
            }]),
            path,
        )
    }

    #[test]
    fn register_work_writes_all_three_layers() {
        // FR-LB-01-A1: one download complete → one entry, one line,
        // one file — and the (platform, work_id) key is unique.
        let (tmp, store) = store_in("register-a1");
        let (input, file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");

        let outcome = store.register_work(&input).unwrap();
        assert_eq!(outcome, RegisterOutcome::Created);

        // SQLite: the entry, with the metadata and audit columns.
        let entry = store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .expect("the entry is registered");
        assert_eq!(entry.author_name, "创作者昵称");
        assert_eq!(entry.author_id.as_deref(), Some("MS4wLjABAAAA"));
        assert_eq!(entry.title.as_deref(), Some("作品标题"));
        assert_eq!(entry.media_type, WorkKind::Video);
        assert_eq!(entry.mode, Some(ListMode::Post));
        assert!(!entry.external);
        assert_eq!(entry.published_at, Some(1_707_292_800));
        assert_eq!(
            entry.files,
            vec![StoredFile {
                path: "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4".to_string(),
                size: fs::metadata(&file).unwrap().len(),
            }]
        );

        // Manifest: exactly one line, the projection of that entry.
        let text = fs::read_to_string(store.manifest_path()).unwrap();
        let mut lines = text.lines();
        let record = ManifestRecord::from_line(lines.next().expect("one line")).unwrap();
        assert_eq!(record.work_id, "7331203341890049058");
        assert_eq!(record.platform, "douyin");
        assert_eq!(record.date.as_deref(), Some("2024-02-07"));
        assert_eq!(record.publish_timestamp, Some(1_707_292_800));
        assert_eq!(record.file_names, vec!["video.mp4".to_string()]);
        assert_eq!(
            record.file_paths,
            vec!["抖音/创作者昵称_MS4wLjABAAAA/post/w1/".to_string()]
        );
        assert_eq!(record.recorded_at, entry.recorded_at);
        assert!(lines.next().is_none());

        // Disk: the file is inside the root at the recorded path.
        assert!(store.library_root().join(&entry.files[0].path).is_file());
    }

    #[test]
    fn repeated_registration_is_skipped_without_any_write() {
        // INV-LIB-01: the same registration again → Skipped, no error,
        // no rewrite of either layer.
        let (tmp, store) = store_in("register-skip");
        let (input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");

        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Created
        );
        let manifest_before = fs::read(store.manifest_path()).unwrap();

        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Skipped
        );

        assert_eq!(
            fs::read(store.manifest_path()).unwrap(),
            manifest_before,
            "Skipped must not touch the Manifest (INV-LIB-03)"
        );
        let entry = store.lookup("douyin", "7331203341890049058").unwrap();
        assert!(entry.is_some(), "still exactly the one entry");
    }

    #[test]
    fn divergent_registration_conflicts_and_keeps_first_writer() {
        // Same (platform, work_id), different payload → Conflict, and
        // the stored first registration wins untouched.
        let (tmp, store) = store_in("register-conflict");
        let (input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");
        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Created
        );
        let first = store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .unwrap();
        let manifest_before = fs::read(store.manifest_path()).unwrap();

        // A different file set (a second file, larger) — divergence.
        let extra = place_file(
            &tmp.path,
            "抖音/创作者昵称_MS4wLjABAAAA/post/w1/cover.jpg",
            b"cover",
        );
        let mut divergent = sample_input(vec![RegisterFile {
            path: extra.clone(),
            size: fs::metadata(&extra).unwrap().len(),
        }]);
        divergent.description = Some("refreshed description".to_string());
        // Same key, different author — the identity anchor moved.
        divergent.author_id = Some("MS4wLjABBBBB".to_string());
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
            "Conflict must not mutate the stored entry"
        );
        assert_eq!(
            fs::read(store.manifest_path()).unwrap(),
            manifest_before,
            "Conflict must not append a Manifest line"
        );
    }

    #[test]
    fn refreshed_metadata_alone_stays_skipped() {
        // Refreshable metadata (desc / publish time / raw JSON) is not
        // divergence: only identity-anchoring fields decide.
        let (tmp, store) = store_in("register-refresh");
        let (mut input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");
        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Created
        );

        input.description = Some("refreshed".to_string());
        input.published_at = Some(1_707_000_000);
        input.raw_json = Some(RawAuditJson::new("{\"refreshed\":true}"));
        // The T 1.8 download facts are refreshable metadata the same
        // way (migration-003 ruling): a different tier or a watermark
        // mark in a re-registration is not a conflict.
        input.actual_quality = Some("720p".to_string());
        input.watermarked = true;
        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Skipped
        );
        // And the first registration's facts are what stays stored.
        let entry = store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .unwrap();
        assert_eq!(entry.actual_quality, None);
        assert!(!entry.watermarked);
    }

    #[test]
    fn download_facts_land_in_all_three_layers() {
        // Migration 003 / FR-DL-09-A2 + FR-DL-10-A2: the actual tier and
        // the watermark mark are registration facts — SQLite columns,
        // and the Manifest line carries both.
        let (tmp, store) = store_in("download-facts");
        let (mut input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");
        input.actual_quality = Some("720p".to_string());
        input.watermarked = true;
        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Created
        );

        let entry = store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .unwrap();
        assert_eq!(entry.actual_quality.as_deref(), Some("720p"));
        assert!(entry.watermarked, "watermarked=1 lands in SQLite");

        let manifest = fs::read_to_string(store.manifest_path()).unwrap();
        let record = ManifestRecord::from_line(manifest.lines().next().unwrap()).unwrap();
        assert_eq!(record.actual_quality.as_deref(), Some("720p"));
        assert_eq!(record.watermarked, Some(true));

        // And rebuild regenerates the same facts from the columns
        // (byte-identical line for a fresh registration).
        store.rebuild_manifest().unwrap();
        let rebuilt = fs::read_to_string(store.manifest_path()).unwrap();
        assert_eq!(rebuilt, manifest);
    }

    #[test]
    fn inv_lib_05_crash_after_registration_is_recoverable() {
        // The crash window between step 4 (registration commit) and
        // step 5 (Manifest append), simulated in-process at the seam:
        // the entry transaction runs, the append never does — exactly
        // the state a killed process leaves behind.
        let (tmp, store) = store_in("crash-after-register");
        let (input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");
        let entry = store.prepare_entry(&input).unwrap();
        let outcome = store.insert_entry(&entry).unwrap();
        assert_eq!(outcome, RegisterOutcome::Created);

        // SQLite has the complete entry; the Manifest does not exist —
        // and no torn debris was written.
        assert!(store.lookup("douyin", &entry.work_id).unwrap().is_some());
        assert!(!store.manifest_path().exists());

        // Re-registration reports Skipped (no re-append — the recovery
        // is the rebuild, per the module docs)…
        assert_eq!(
            store.register_work(&input).unwrap(),
            RegisterOutcome::Skipped
        );
        assert!(!store.manifest_path().exists());

        // …and the rebuild closes the gap: the regenerated line is
        // byte-identical to what the append would have written.
        let report = store.rebuild_manifest().unwrap();
        assert_eq!(report.entries, 1);
        assert_eq!(report.missing_files, 0);
        let text = fs::read_to_string(store.manifest_path()).unwrap();
        assert_eq!(text, manifest_record_for(&entry).to_line());
    }

    #[test]
    fn inv_lib_05_registration_before_rename_fails() {
        // Crash windows 1–3: only the `.part` exists — the target file
        // was never renamed into place. Registration must fail and
        // write nothing (no half registration, no orphan line).
        let (tmp, store) = store_in("register-early");
        let work_dir = tmp.path.join("抖音/创作者昵称_MS4wLjABAAAA/post/w1");
        fs::create_dir_all(&work_dir).unwrap();
        let part = work_dir.join("video.mp4.part");
        fs::write(&part, b"partial bytes").unwrap();

        let input = sample_input(vec![RegisterFile {
            path: work_dir.join("video.mp4"),
            size: 12,
        }]);
        let error = store.register_work(&input).unwrap_err();
        assert!(matches!(error, LibraryError::FileMissing { .. }));

        assert!(
            store
                .lookup("douyin", "7331203341890049058")
                .unwrap()
                .is_none(),
            "no half registration"
        );
        assert!(!store.manifest_path().exists(), "no orphan Manifest line");
    }

    #[test]
    fn size_mismatch_is_rejected_before_any_write() {
        let (tmp, store) = store_in("register-size");
        let (input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");
        let mut wrong = input;
        wrong.files[0].size += 1;

        let error = store.register_work(&wrong).unwrap_err();
        assert!(matches!(
            error,
            LibraryError::FileSizeMismatch { listed, found, .. } if listed == found + 1
        ));
        assert!(store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .is_none());
        assert!(!store.manifest_path().exists());
    }

    #[test]
    fn inv_lib_02_files_outside_the_root_are_rejected() {
        let (tmp, store) = store_in("register-outside");
        // A file in another tree entirely (its own temp root).
        let foreign_root = temp_dir("register-outside-foreign");
        let foreign = place_file(&foreign_root.path, "outside.mp4", b"x");
        let outside = store
            .register_work(&sample_input(vec![RegisterFile {
                path: foreign,
                size: 1,
            }]))
            .unwrap_err();
        assert!(matches!(outside, LibraryError::FileOutsideRoot { .. }));

        // A `..` escape below the root, even though the prefix strips.
        let escape = tmp.path.join("抖音/../escape.mp4");
        let escaped = store
            .register_work(&sample_input(vec![RegisterFile {
                path: escape,
                size: 1,
            }]))
            .unwrap_err();
        assert!(matches!(escaped, LibraryError::FileOutsideRoot { .. }));

        assert!(store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .is_none());
        assert!(!store.manifest_path().exists());
    }

    #[test]
    fn empty_keys_and_fileless_registrations_are_rejected() {
        let (_tmp, store) = store_in("register-invalid");

        let mut no_platform = sample_input(vec![]);
        no_platform.platform = String::new();
        assert!(matches!(
            store.register_work(&no_platform).unwrap_err(),
            LibraryError::EmptyWorkKey { field: "platform" }
        ));

        let mut no_work_id = sample_input(vec![]);
        no_work_id.work_id = String::new();
        assert!(matches!(
            store.register_work(&no_work_id).unwrap_err(),
            LibraryError::EmptyWorkKey { field: "work_id" }
        ));

        assert!(matches!(
            store.register_work(&sample_input(vec![])).unwrap_err(),
            LibraryError::NoFiles
        ));
        assert!(!store.manifest_path().exists());
    }

    #[test]
    fn raw_audit_json_stays_redacted_in_debug() {
        // The audit payload must never reach a log sink through Debug
        // (the same guard the platform side's AuditPayload carries).
        let input = sample_input(vec![]);
        let payload = r#"{"secret":"should-not-render"}"#;
        let input = RegisterInput {
            raw_json: Some(RawAuditJson::new(payload)),
            ..input
        };
        let rendered = format!("{input:?}");
        assert!(rendered.contains("RawAuditJson([redacted])"));
        assert!(!rendered.contains(payload));

        // And what is stored is the payload itself, unredacted — the
        // audit copy is data, not a secret.
        let (tmp, store) = store_in("raw-audit");
        let (mut input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");
        input.raw_json = Some(RawAuditJson::new(payload));
        store.register_work(&input).unwrap();
        let entry = store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .unwrap();
        assert_eq!(
            entry.raw_json.as_ref().map(RawAuditJson::as_str),
            Some(payload)
        );
        assert!(format!("{entry:?}").contains("RawAuditJson([redacted])"));
    }

    #[test]
    fn concurrent_registrations_produce_exactly_one_entry() {
        // INV-LIB-01, the concurrency guarantee: racing registrations of
        // the same work — one Created, every other Skipped, one entry,
        // one Manifest line.
        let (tmp, store) = store_in("register-race");
        let store = std::sync::Arc::new(store);
        let (input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");

        let outcomes = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let store = std::sync::Arc::clone(&store);
                    let input = input.clone();
                    scope.spawn(move || store.register_work(&input).unwrap())
                })
                .collect();
            handles
                .into_iter()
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
        assert_eq!(
            outcomes
                .iter()
                .filter(|o| **o == RegisterOutcome::Skipped)
                .count(),
            7,
            "every loser Skipped: {outcomes:?}"
        );
        assert!(store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .is_some());
        let text = fs::read_to_string(store.manifest_path()).unwrap();
        assert_eq!(text.lines().count(), 1, "exactly one Manifest line");
    }

    #[test]
    fn register_commits_and_appends_under_one_manifest_lock_hold() {
        // The ε-window closure (T 1.7 review, round 2): register_work
        // must hold the manifest lock across the insert *and* the
        // append. The window it closes: with the lock taken only for
        // the append, a rebuild running between the committed insert
        // and the append would snapshot the committed entry, write its
        // line, and the pending append would write the same line again
        // — a transient duplicate line for one work, breaking the
        // "one JSON object per work, one line" shape (INV-LIB-03).
        //
        // 手法 (deterministic lock-hold proof): the test itself holds
        // the manifest lock, then starts a register_work and proves it
        // cannot commit *at all* while the lock is out — SQLite holds
        // no entry even though the registrar has had ample time to
        // run. That absent committed-but-unappended entry is exactly
        // what a rebuild would need to build a duplicate; with the
        // insert gated on the lock, register and rebuild are fully
        // mutually exclusive and no interleaving can produce one. On
        // the pre-fix shape (lock around the append only) the insert
        // commits while the test still holds the lock, the lookup
        // finds it, and the assertion fires.
        let (tmp, store) = store_in("register-lock-hold");
        let store = std::sync::Arc::new(store);
        let (input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");

        let guard = store.manifest_lock.lock().expect("the lock is healthy");
        let registrar = {
            let store = std::sync::Arc::clone(&store);
            std::thread::spawn(move || store.register_work(&input))
        };
        // Enough time for the registrar to reach the lock and run its
        // insert (pre-fix: to commit it; post-fix: to block on the
        // lock).
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert!(
            store
                .lookup("douyin", "7331203341890049058")
                .unwrap()
                .is_none(),
            "the insert must wait for the manifest lock — no \
             committed-but-unappended entry may exist for a rebuild to snapshot"
        );
        drop(guard);

        assert_eq!(
            registrar.join().expect("the registrar ran").unwrap(),
            RegisterOutcome::Created
        );
        // Exactly one entry, exactly one line — no duplicate.
        assert!(store
            .lookup("douyin", "7331203341890049058")
            .unwrap()
            .is_some());
        let text = fs::read_to_string(store.manifest_path()).unwrap();
        assert_eq!(text.lines().count(), 1);
    }

    #[test]
    fn rebuild_regenerates_byte_identical_lines() {
        // LB-03-A3 determinism: the projection goes through one
        // function, so a rebuild reproduces the appended bytes exactly.
        let (tmp, store) = store_in("rebuild-identical");
        let (first, _) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");
        let mut second = sample_input(vec![]);
        second.work_id = "7331203341890049059".to_string();
        second.platform = "tiktok".to_string();
        let second_path = place_file(&tmp.path, "tiktok/a_author/x/post/w2/video.mp4", b"more");
        let second_size = fs::metadata(&second_path).unwrap().len();
        second.files = vec![RegisterFile {
            path: second_path,
            size: second_size,
        }];

        store.register_work(&first).unwrap();
        store.register_work(&second).unwrap();
        let appended = fs::read_to_string(store.manifest_path()).unwrap();

        let report = store.rebuild_manifest().unwrap();
        assert_eq!(report.entries, 2);
        assert_eq!(report.missing_files, 0);
        assert_eq!(fs::read_to_string(store.manifest_path()).unwrap(), appended);
    }

    #[test]
    fn rebuild_reports_missing_files_without_losing_lines() {
        // The SQLite+磁盘 recovery: even with files gone, the rebuild
        // projects the index truth and reports what is missing.
        let (tmp, store) = store_in("rebuild-missing");
        let (input, file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");
        store.register_work(&input).unwrap();
        fs::remove_file(&file).unwrap();

        let report = store.rebuild_manifest().unwrap();
        assert_eq!(report.entries, 1);
        assert_eq!(report.missing_files, 1);
        assert!(fs::read_to_string(store.manifest_path())
            .unwrap()
            .contains("7331203341890049058"));
    }

    #[test]
    fn lookup_of_an_unregistered_work_is_none() {
        let (_tmp, store) = store_in("lookup-miss");
        assert!(store.lookup("douyin", "unregistered").unwrap().is_none());
    }

    #[test]
    fn damaged_rows_fail_with_a_readable_error() {
        // A hand-corrupted row (bad media_type code, malformed files
        // column) surfaces as CorruptEntry, never a panic.
        let (tmp, store) = store_in("corrupt-row");
        let (input, _file) =
            sample_registration(&tmp.path, "抖音/创作者昵称_MS4wLjABAAAA/post/w1/video.mp4");
        store.register_work(&input).unwrap();

        // Corrupt the row through the same connection (media_type is
        // not a stable code anymore).
        store
            .db
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE library_entry SET media_type = 'vhs' WHERE platform = 'douyin'",
                    [],
                )
                .map_err(DbError::Query)
            })
            .unwrap();
        let error = store.lookup("douyin", "7331203341890049058").unwrap_err();
        assert!(matches!(error, LibraryError::CorruptEntry { .. }));
        assert!(error.to_string().contains("vhs"));
    }

    #[test]
    fn library_root_resolution_follows_the_setting() {
        // 库根目录可配置: unset → the documented default; a valid
        // absolute path → used; anything ambiguous → a readable error.
        let settings = SettingsStore::open_in_memory().unwrap();
        let default = Path::new("C:/Users/me/AppData/Roaming/com.lumicatch.app/collections");

        assert_eq!(
            resolve_library_root(&settings, default).unwrap(),
            default.to_path_buf()
        );

        settings
            .set_string(LIBRARY_ROOT_SETTING_KEY, "D:/Media/Lumi")
            .unwrap();
        assert_eq!(
            resolve_library_root(&settings, default).unwrap(),
            PathBuf::from("D:/Media/Lumi")
        );

        settings
            .set_string(LIBRARY_ROOT_SETTING_KEY, "relative/path")
            .unwrap();
        assert!(matches!(
            resolve_library_root(&settings, default).unwrap_err(),
            LibraryError::InvalidLibraryRoot { .. }
        ));

        settings.set_string(LIBRARY_ROOT_SETTING_KEY, "  ").unwrap();
        assert!(matches!(
            resolve_library_root(&settings, default).unwrap_err(),
            LibraryError::InvalidLibraryRoot { .. }
        ));

        settings
            .set_string(LIBRARY_ROOT_SETTING_KEY, "D:/a/../b")
            .unwrap();
        assert!(matches!(
            resolve_library_root(&settings, default).unwrap_err(),
            LibraryError::InvalidLibraryRoot { .. }
        ));
    }
}
