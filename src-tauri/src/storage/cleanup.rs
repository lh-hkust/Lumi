//! Library cleanup — removing library entries (optionally together with
//! their files) and deleting orphan files (T 4.8 / FR-LB-09 库条目清理,
//! plus the two disposal actions the FR-LB-08 report gains with it:
//! missing → 移除, orphan → 删除).
//!
//! # What removing an entry means (FR-LB-09)
//!
//! SQLite is the index truth (库与账号模型 §1.3), so removing a library
//! entry is first of all an index operation: the `library_entry` row goes,
//! and with it every organize assignment that names the entry — the
//! `tag_entry` / `group_entry` junction rows (migration 009 keys them by
//! the INV-LIB-01 identity, and nothing enforces the link, so a removal
//! that skipped them would leave dangling rows behind). The **Manifest
//! history is never touched** (INV-LIB-03): the removed work's line stays
//! in `manifest.jsonl`, which is exactly the backup semantics the spec
//! names — re-importing the same Manifest restores the entry
//! (FR-LB-09-H1). The files are a separate, explicit choice: keep them
//! (the default) or delete them.
//!
//! ASSUMPTION: "删除条目（含文件）" deletes the entry's *recorded* files
//! and nothing else. An unregistered file sitting in the same work
//! directory (a stray file the library never recorded) stays where it
//! is — it becomes an orphan the verify report offers to delete —
//! because deleting it here would remove content the library never
//! owned.
//!
//! ASSUMPTION (flagged for the spec owner): the library keeps no ignore
//! list, so a removed work can be collected again by a later run of a
//! task that covers it (the dedup reads the library, and the work is no
//! longer in it). FR-LB-09 does not define a suppression list; whether
//! one is wanted is an open product question, not implemented here.
//!
//! # One transaction, and what a failure leaves behind
//!
//! The whole removal runs inside **one SQLite transaction** on the
//! store's connection — the junction deletes and the entry deletes
//! commit together or not at all, so a batch never lands half removed.
//! File deletion cannot be rolled back by SQLite, so it is made
//! reversible by hand: before the commit, every file chosen for deletion
//! is **staged** — renamed into a per-operation directory under
//! [`STAGING_DIR_NAME`] inside the library root (a same-volume rename,
//! atomic and cheap). Any failure from that point until the commit —
//! a locked file, a database error — puts the staged files back and
//! rolls the transaction back: nothing was removed. Only after the
//! commit does the staging get destroyed, and the record is already
//! gone by then, so the only thing a failure can leave behind is
//! staged garbage.
//!
//! A process crash inside the window leaves staged files behind with no
//! way to tell from the directory alone whether the transaction
//! committed. The index answers that: [`sweep_staging`] asks SQLite for
//! every recorded file path, then puts each staged file back when some
//! entry still records its path (the operation never committed) and
//! destroys it when none does (it did). The sweep runs at the start of
//! every cleanup operation and of every library verify, so a torn
//! operation heals on the next use instead of lingering.
//!
//! # Orphan deletion
//!
//! An orphan group (FR-LB-08: 有文件无记录) is a directory holding files no
//! entry records. Deleting it removes **only the unregistered files**,
//! recomputed at execution time — the report the renderer passed is a
//! hint, never the list — and never a recorded file, a `.part` file, or
//! the Manifest. It stages the same way, so a locked file leaves every
//! file of the group in place.
//!
//! # Path safety
//!
//! Every path this module deletes or moves resolves under the library
//! root (INV-LIB-02): a recorded path that would escape it refuses the
//! whole call, and an orphan directory is validated component by
//! component against the root before anything is read.
//!
//! All functions are blocking I/O — callers keep storage work off the
//! render thread (AGENTS.md), like every other storage operation.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use rusqlite::{params, Connection};

use crate::storage::database::DbError;
use crate::storage::library::{read_entry, LibraryError, LibraryStore, StoredFile};
use crate::storage::manifest::MANIFEST_FILE_NAME;
use crate::storage::organize::EntryKey;

/// The staging directory's name, directly under the library root. A
/// dot-prefixed name the browse never shows; the verify scan exempts it
/// from the orphan classification (`storage::verify`).
pub const STAGING_DIR_NAME: &str = ".lumicatch-cleanup";

// ---------------------------------------------------------------------------
// Outcomes
// ---------------------------------------------------------------------------

/// The answer of one entry removal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct CleanupOutcome {
    /// Library entries removed (the `library_entry` rows).
    pub removed: usize,
    /// Tag and group assignments removed with them (the junction rows
    /// that named the removed entries).
    pub links_removed: usize,
    /// Files deleted from disk; `0` when the files were kept or none
    /// was on disk any more.
    pub files_deleted: usize,
}

/// The answer of one orphan deletion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct OrphanDeletion {
    /// Unregistered files deleted from disk.
    pub files_deleted: usize,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Failures of the cleanup operations. Every variant renders a
/// user-readable message; [`CleanupError::code`] is the stable code the
/// UI maps to its own copy (the `library.cleanup.errors.<code>` keys).
/// No variant carries file *content*, and each names paths only.
#[derive(Debug, thiserror::Error)]
pub enum CleanupError {
    /// A SQLite failure (the transaction rolled back, the staged files
    /// restored).
    #[error(transparent)]
    Db(#[from] DbError),

    /// A stored entry row does not decode — the database is damaged, so
    /// the removal refuses before touching anything.
    #[error(transparent)]
    Library(#[from] LibraryError),

    /// The call names no entry at all.
    #[error("a removal needs at least one selected entry")]
    EmptySelection,

    /// The call names an entry the library does not have — the selection
    /// went stale (the entry was removed after the UI captured it). The
    /// whole call is refused, nothing is applied partially.
    #[error(
        "the library has no entry {platform}/{work_id} — the selection is stale; \\
         reload the library and try again"
    )]
    EntryNotFound {
        /// The stale key's platform.
        platform: String,
        /// The stale key's work id.
        work_id: String,
    },

    /// A recorded file path would resolve outside the library root
    /// (INV-LIB-02) — a damaged row. The removal refuses before touching
    /// anything.
    #[error("the recorded file {path} is outside the library root and was not touched")]
    FileOutsideRoot {
        /// The offending root-relative path.
        path: String,
    },

    /// A file chosen for deletion could not be moved into staging (most
    /// often a sharing violation — the file is open in another program).
    /// Everything moved before it was put back.
    #[error("the file {path} could not be moved for deletion: {source}")]
    FileStage {
        /// The file that could not be moved.
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// The orphan directory is not a directory under the library root
    /// (an escaping path, or not a directory).
    #[error("the path {path} is not a directory under the library root")]
    NotADirectory {
        /// The requested root-relative directory.
        path: String,
    },
}

impl CleanupError {
    /// The stable error code — the suffix of the UI's
    /// `library.cleanup.errors.<code>` key.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Db(_) | Self::Library(_) | Self::FileOutsideRoot { .. } => "disk_error",
            Self::EmptySelection => "empty_selection",
            Self::EntryNotFound { .. } => "entry_not_found",
            // A sharing violation surfaces as "permission denied" on
            // Windows: the file is open elsewhere and cannot be moved.
            Self::FileStage { source, .. } if is_locked(source) => "file_locked",
            Self::FileStage { .. } => "disk_error",
            Self::NotADirectory { .. } => "orphan_invalid",
        }
    }
}

/// Whether a file error means "open elsewhere": the permission-denied
/// kind, plus the two Windows codes a sharing violation and an access
/// denial surface as before the kind mapping settles them.
fn is_locked(error: &io::Error) -> bool {
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    error.kind() == io::ErrorKind::PermissionDenied
        || matches!(
            error.raw_os_error(),
            Some(ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION)
        )
}

// ---------------------------------------------------------------------------
// Removing entries (FR-LB-09)
// ---------------------------------------------------------------------------

/// Removes library entries — single or batch — in one transaction, with
/// their tag / group assignments, optionally together with their files
/// (see the module docs for the staging that makes a failure a full
/// rollback).
///
/// `entries` is addressed by the INV-LIB-01 identity. A key the library
/// does not have refuses the whole call ([`CleanupError::EntryNotFound`])
/// — a stale selection never removes part of itself.
pub fn remove_entries(
    store: &LibraryStore,
    entries: &[EntryKey],
    delete_files: bool,
) -> Result<CleanupOutcome, CleanupError> {
    let keys = distinct_keys(entries)?;
    let root = store.library_root().to_path_buf();
    let staging_root = root.join(STAGING_DIR_NAME);

    // One critical section under the store's connection lock: the torn
    // staging sweep, the read, the staging, and the transaction all see
    // one consistent library.
    let (links_removed, staging) = store.with_connection(|conn| {
        reconcile_staging(conn, &root, &staging_root);
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        let targets = match removal_targets(&transaction, &keys) {
            Ok(targets) => targets,
            Err(error) => {
                let _ = transaction.rollback();
                return Err(error);
            }
        };
        let staging = if delete_files {
            match stage_recorded_files(&root, &staging_root, &targets) {
                Ok(staging) => staging,
                Err(error) => {
                    let _ = transaction.rollback();
                    return Err(error);
                }
            }
        } else {
            None
        };
        let links = match delete_rows(&transaction, &keys) {
            Ok(links) => links,
            Err(error) => {
                let _ = transaction.rollback();
                if let Some(staging) = &staging {
                    restore_staged(staging);
                }
                return Err(error);
            }
        };
        if let Err(error) = transaction.commit().map_err(DbError::Query) {
            if let Some(staging) = &staging {
                restore_staged(staging);
            }
            return Err(error.into());
        }
        Ok((links, staging))
    })?;

    // Past the commit the record is gone: the staged files are garbage.
    let files_deleted = staging
        .map(|staging| destroy_staged(&staging, &root))
        .unwrap_or(0);
    // Counts only — never a title, a path list, or a payload.
    tracing::info!(
        removed = keys.len(),
        links = links_removed,
        files = files_deleted,
        delete_files,
        "library entries removed (FR-LB-09)"
    );
    Ok(CleanupOutcome {
        removed: keys.len(),
        links_removed,
        files_deleted,
    })
}

/// The selected keys, first-appearance order, duplicates collapsed.
fn distinct_keys(entries: &[EntryKey]) -> Result<Vec<&EntryKey>, CleanupError> {
    let mut keys: Vec<&EntryKey> = Vec::with_capacity(entries.len());
    for key in entries {
        if !keys
            .iter()
            .any(|kept| kept.platform == key.platform && kept.work_id == key.work_id)
        {
            keys.push(key);
        }
    }
    if keys.is_empty() {
        return Err(CleanupError::EmptySelection);
    }
    Ok(keys)
}

/// Reads every selected entry inside the open transaction — the files
/// the removal may have to delete — refusing a stale key.
fn removal_targets<'a>(
    conn: &Connection,
    keys: &[&'a EntryKey],
) -> Result<Vec<(&'a EntryKey, LibraryEntryFiles)>, CleanupError> {
    let mut targets = Vec::with_capacity(keys.len());
    for key in keys {
        let entry = read_entry(conn, &key.platform, &key.work_id)?.ok_or_else(|| {
            CleanupError::EntryNotFound {
                platform: key.platform.clone(),
                work_id: key.work_id.clone(),
            }
        })?;
        targets.push((*key, entry.files));
    }
    Ok(targets)
}

/// The stored file list of one entry (the `LibraryEntry` fields this
/// module reads; named for the parameter lists below).
type LibraryEntryFiles = Vec<StoredFile>;

/// Deletes the organize assignments of every listed entry, then the
/// entries themselves — inside the caller's transaction. The junction
/// deletes run first so a failure between the two leaves no entry that
/// lost its assignments while still being in the library.
fn delete_rows(conn: &Connection, keys: &[&EntryKey]) -> Result<usize, CleanupError> {
    let mut links = 0usize;
    for key in keys {
        links += conn
            .execute(
                "DELETE FROM tag_entry WHERE platform = ?1 AND work_id = ?2",
                params![key.platform, key.work_id],
            )
            .map_err(DbError::Query)?;
        links += conn
            .execute(
                "DELETE FROM group_entry WHERE platform = ?1 AND work_id = ?2",
                params![key.platform, key.work_id],
            )
            .map_err(DbError::Query)?;
    }
    for key in keys {
        conn.execute(
            "DELETE FROM library_entry WHERE platform = ?1 AND work_id = ?2",
            params![key.platform, key.work_id],
        )
        .map_err(DbError::Query)?;
    }
    Ok(links)
}

// ---------------------------------------------------------------------------
// Deleting an orphan group (FR-LB-08's 删除 disposal)
// ---------------------------------------------------------------------------

/// Deletes the unregistered files of one orphan directory — the files no
/// entry records, recomputed here, never a recorded file, a `.part`
/// file, or the Manifest. `directory` is the root-relative,
/// `/`-separated directory of the verify report (`""` names the root
/// itself, for a stray file sitting at the top level).
///
/// The group's files are staged first, so a file that cannot be moved
/// leaves every file of the group in place (a full rollback).
pub fn delete_orphan(
    store: &LibraryStore,
    directory: &str,
) -> Result<OrphanDeletion, CleanupError> {
    let root = store.library_root().to_path_buf();
    let staging_root = root.join(STAGING_DIR_NAME);
    // The empty directory names the root itself (a stray file at the
    // top level); anything else must resolve inside the root.
    let dir = if directory.is_empty() {
        root.clone()
    } else {
        resolve_inside_root(&root, directory).map_err(|_| CleanupError::NotADirectory {
            path: directory.to_owned(),
        })?
    };

    // Under the connection lock: the recorded set and the staging see
    // one library, so a concurrent registration of the same files can
    // never interleave with the move.
    let staging = store.with_connection(|conn| {
        reconcile_staging(conn, &root, &staging_root);
        let recorded = recorded_paths(conn)?;
        let candidates = orphan_candidates(&root, &dir, &recorded)?;
        stage_files(&root, &staging_root, &candidates)
    })?;

    let files_deleted = staging
        .map(|staging| destroy_staged(&staging, &root))
        .unwrap_or(0);
    tracing::info!(
        files = files_deleted,
        "orphan files deleted (FR-LB-08 disposal)"
    );
    Ok(OrphanDeletion { files_deleted })
}

/// The files of `dir` no entry records: its direct regular files only
/// (an orphan group is one directory's files), without the `.part`
/// debris and the Manifest — the same exemptions the verify scan
/// applies.
fn orphan_candidates(
    root: &Path,
    dir: &Path,
    recorded: &BTreeSet<String>,
) -> Result<Vec<PathBuf>, CleanupError> {
    let metadata = fs::metadata(dir).map_err(|_| CleanupError::NotADirectory {
        path: display_relative(root, dir),
    })?;
    if !metadata.is_dir() {
        return Err(CleanupError::NotADirectory {
            path: display_relative(root, dir),
        });
    }
    let mut candidates = Vec::new();
    let entries = fs::read_dir(dir).map_err(|source| CleanupError::FileStage {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| CleanupError::FileStage {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
        if !is_file {
            continue;
        }
        let relative = path
            .strip_prefix(root)
            .map_err(|_| CleanupError::FileOutsideRoot {
                path: path.to_string_lossy().to_string(),
            })?;
        let relative = portable(relative);
        if relative == MANIFEST_FILE_NAME
            || recorded.contains(&relative)
            || path.extension().and_then(|extension| extension.to_str()) == Some("part")
        {
            continue;
        }
        candidates.push(path);
    }
    Ok(candidates)
}

// ---------------------------------------------------------------------------
// Staging — the reversible half of a file deletion
// ---------------------------------------------------------------------------

/// One operation's staging: the per-operation directory plus every file
/// moved into it (the original location kept for the rollback and the
/// empty-directory pruning).
#[derive(Debug)]
struct Staging {
    /// The per-operation directory under the staging root.
    dir: PathBuf,
    /// The moved files.
    files: Vec<StagedFile>,
}

/// One staged file.
#[derive(Debug)]
struct StagedFile {
    /// Where the file was.
    original: PathBuf,
    /// Where it waits for the commit.
    staged: PathBuf,
}

/// Stages the files the removed entries record — the ones on disk right
/// now (a missing file is already gone; there is nothing to delete).
/// `None` when nothing was on disk.
fn stage_recorded_files(
    root: &Path,
    staging_root: &Path,
    targets: &[(&EntryKey, LibraryEntryFiles)],
) -> Result<Option<Staging>, CleanupError> {
    let mut originals = Vec::new();
    for (_, files) in targets {
        for file in files {
            let path = resolve_inside_root(root, &file.path)?;
            if fs::metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
                originals.push(path);
            }
        }
    }
    stage_files(root, staging_root, &originals)
}

/// Moves every listed file into a fresh per-operation staging directory
/// (`{staging}/{id}/{the file's root-relative path}`). A file that
/// cannot be moved puts every file moved before it back and answers the
/// error — nothing stays staged. `None` when there is nothing to stage.
fn stage_files(
    root: &Path,
    staging_root: &Path,
    originals: &[PathBuf],
) -> Result<Option<Staging>, CleanupError> {
    let Some(first) = originals.first() else {
        return Ok(None);
    };
    let fail = |path: &Path, source: io::Error| CleanupError::FileStage {
        path: path.to_path_buf(),
        source,
    };
    let dir = staging_root.join(uuid::Uuid::new_v4().simple().to_string());
    fs::create_dir_all(&dir).map_err(|source| fail(first, source))?;
    let mut files: Vec<StagedFile> = Vec::with_capacity(originals.len());
    for original in originals {
        let moved = (|| -> io::Result<PathBuf> {
            let relative = original
                .strip_prefix(root)
                .map_err(|_| io::Error::other("the file left the library root"))?;
            let staged = dir.join(relative);
            if let Some(parent) = staged.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::rename(original, &staged)?;
            Ok(staged)
        })();
        match moved {
            Ok(staged) => files.push(StagedFile {
                original: original.clone(),
                staged,
            }),
            Err(source) => {
                restore_staged(&Staging {
                    dir: dir.clone(),
                    files,
                });
                return Err(fail(original, source));
            }
        }
    }
    Ok(Some(Staging { dir, files }))
}

/// Puts every staged file back where it was (the rollback half) and
/// drops the operation directory. A file that cannot be put back stays
/// staged — the sweep finishes it from the index (see the module docs).
fn restore_staged(staging: &Staging) {
    for file in &staging.files {
        let back = if file.original.exists() {
            // Something already sits at the original location (a
            // re-download racing the rollback): the staged copy is the
            // older one and is dropped.
            fs::remove_file(&file.staged).is_ok()
        } else {
            if let Some(parent) = file.original.parent() {
                let _ = fs::create_dir_all(parent);
            }
            fs::rename(&file.staged, &file.original).is_ok()
        };
        if !back {
            tracing::warn!(
                path = %file.original.display(),
                "cleanup rollback could not put a staged file back; the staging sweep finishes it"
            );
        }
    }
    let _ = fs::remove_dir_all(&staging.dir);
}

/// Destroys the staged files (past the commit) and prunes the
/// directories they left empty — up to, never including, the library
/// root. Answers how many files were deleted; a file that cannot be
/// deleted stays staged for the sweep, and is not counted.
fn destroy_staged(staging: &Staging, root: &Path) -> usize {
    let mut deleted = 0usize;
    let mut parents = BTreeSet::new();
    for file in &staging.files {
        match fs::remove_file(&file.staged) {
            Ok(()) => deleted += 1,
            Err(error) => tracing::warn!(
                path = %file.original.display(),
                %error,
                "a staged file could not be deleted; the staging sweep retries it"
            ),
        }
        if let Some(parent) = file.original.parent() {
            parents.insert(parent.to_path_buf());
        }
    }
    let _ = fs::remove_dir_all(&staging.dir);
    for parent in &parents {
        prune_empty_dirs(parent, root);
    }
    deleted
}

/// Removes `start` and each now-empty ancestor, stopping at the first
/// non-empty (or missing) directory and at the library root.
fn prune_empty_dirs(start: &Path, root: &Path) {
    let mut current = Some(start);
    while let Some(dir) = current {
        if dir == root {
            return;
        }
        if fs::remove_dir(dir).is_err() {
            return;
        }
        current = dir.parent();
    }
}

// ---------------------------------------------------------------------------
// The staging sweep — healing an operation a crash tore
// ---------------------------------------------------------------------------

/// Reconciles the staging directory against the index (see the module
/// docs): a staged file some entry still records goes back where it
/// was, a staged file no entry records is destroyed. Runs before every
/// cleanup operation and every library verify; it never fails the
/// caller — a directory it cannot finish stays for the next sweep.
pub fn sweep_staging(store: &LibraryStore) {
    let root = store.library_root();
    let staging_root = root.join(STAGING_DIR_NAME);
    if !staging_root.is_dir() {
        return;
    }
    let swept = store.with_connection(|conn| -> Result<(), DbError> {
        reconcile_staging(conn, root, &staging_root);
        Ok(())
    });
    if let Err(error) = swept {
        tracing::warn!(%error, "the cleanup staging sweep was skipped");
    }
}

/// One sweep over the staging root (the connection is the caller's).
fn reconcile_staging(conn: &Connection, root: &Path, staging_root: &Path) {
    let Ok(operations) = fs::read_dir(staging_root) else {
        return;
    };
    let recorded = match recorded_paths(conn) {
        Ok(recorded) => recorded,
        Err(error) => {
            tracing::warn!(%error, "the cleanup staging sweep could not read the index");
            return;
        }
    };
    let mut unfinished = false;
    for operation in operations.flatten() {
        let dir = operation.path();
        if !dir.is_dir() || !reconcile_operation(&dir, root, &recorded) {
            unfinished = true;
        }
    }
    if !unfinished {
        let _ = fs::remove_dir(staging_root);
    }
}

/// Reconciles one operation directory; `true` when nothing is left in
/// it. Every staged file carries its root-relative path, so the index
/// answers for each one whether the operation committed.
fn reconcile_operation(dir: &Path, root: &Path, recorded: &BTreeSet<String>) -> bool {
    let mut settled = true;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            settled = false;
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(relative) = path.strip_prefix(dir).ok().map(portable) else {
                settled = false;
                continue;
            };
            let done = if recorded.contains(&relative) {
                // An entry still records the path: the operation never
                // committed. Put the file back unless the place is taken
                // again (a newer file the entry now owns).
                let original = root.join(Path::new(&relative));
                if original.exists() {
                    fs::remove_file(&path).is_ok()
                } else {
                    if let Some(parent) = original.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    fs::rename(&path, &original).is_ok()
                }
            } else {
                // Nothing records the path: the operation committed and
                // only the destruction was interrupted.
                fs::remove_file(&path).is_ok()
            };
            if !done {
                tracing::warn!(
                    path = %path.display(),
                    "the cleanup staging sweep could not settle a staged file; it retries next time"
                );
                settled = false;
            }
        }
    }
    if fs::remove_dir_all(dir).is_err() {
        settled = false;
    }
    settled
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

/// Every file path every entry records (root-relative, `/`-separated).
fn recorded_paths(conn: &Connection) -> Result<BTreeSet<String>, CleanupError> {
    let mut statement = conn
        .prepare("SELECT files FROM library_entry")
        .map_err(DbError::Query)?;
    let columns = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(DbError::Query)?;
    let mut recorded = BTreeSet::new();
    for column in columns {
        let files: Vec<StoredFile> = serde_json::from_str(&column.map_err(DbError::Query)?)
            .map_err(|source| LibraryError::CorruptEntry {
                reason: format!("a files column does not decode: {source}"),
            })?;
        recorded.extend(files.into_iter().map(|file| file.path));
    }
    Ok(recorded)
}

/// Resolves one root-relative, `/`-separated path against the root,
/// refusing anything that would not stay inside it (an absolute path, a
/// drive prefix, a `..` component, or an empty path — the root itself is
/// never a file).
fn resolve_inside_root(root: &Path, relative: &str) -> Result<PathBuf, CleanupError> {
    let outside = || CleanupError::FileOutsideRoot {
        path: relative.to_owned(),
    };
    let relative_path = Path::new(relative);
    if relative_path.as_os_str().is_empty()
        || relative_path.is_absolute()
        || relative_path.components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return Err(outside());
    }
    Ok(root.join(relative_path))
}

/// The root-relative path of `path`, `/`-separated (a display fallback
/// for the error paths — absolute when the path left the root).
fn display_relative(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .map(portable)
        .unwrap_or_else(|_| path.to_string_lossy().to_string())
}

/// The portable `/`-separated spelling of a path.
fn portable(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_codes_are_stable() {
        assert_eq!(CleanupError::EmptySelection.code(), "empty_selection");
        assert_eq!(
            CleanupError::EntryNotFound {
                platform: "douyin".to_owned(),
                work_id: "w".to_owned(),
            }
            .code(),
            "entry_not_found"
        );
        assert_eq!(
            CleanupError::FileOutsideRoot {
                path: "../x".to_owned()
            }
            .code(),
            "disk_error"
        );
        assert_eq!(
            CleanupError::FileStage {
                path: PathBuf::from("a.mp4"),
                source: io::Error::new(io::ErrorKind::PermissionDenied, "sharing violation"),
            }
            .code(),
            "file_locked"
        );
        assert_eq!(
            CleanupError::FileStage {
                path: PathBuf::from("a.mp4"),
                source: io::Error::other("disk"),
            }
            .code(),
            "disk_error"
        );
        assert_eq!(
            CleanupError::NotADirectory {
                path: "douyin".to_owned()
            }
            .code(),
            "orphan_invalid"
        );
    }

    #[test]
    fn a_recorded_path_must_stay_inside_the_root() {
        let root = Path::new("/library");
        assert_eq!(
            resolve_inside_root(root, "douyin/a/post/w/v.mp4").unwrap(),
            PathBuf::from("/library/douyin/a/post/w/v.mp4")
        );
        for escaping in ["", "../x", "a/../../x", "/abs/x", "C:/x"] {
            assert!(
                matches!(
                    resolve_inside_root(root, escaping),
                    Err(CleanupError::FileOutsideRoot { .. })
                ),
                "{escaping:?} must be refused"
            );
        }
    }

    #[test]
    fn keys_are_distinct_in_first_appearance_order() {
        let entries = [
            EntryKey {
                platform: "douyin".to_owned(),
                work_id: "b".to_owned(),
            },
            EntryKey {
                platform: "douyin".to_owned(),
                work_id: "a".to_owned(),
            },
            EntryKey {
                platform: "douyin".to_owned(),
                work_id: "b".to_owned(),
            },
            EntryKey {
                platform: "tiktok".to_owned(),
                work_id: "b".to_owned(),
            },
        ];
        let keys = distinct_keys(&entries).unwrap();
        let spelled: Vec<(&str, &str)> = keys
            .iter()
            .map(|key| (key.platform.as_str(), key.work_id.as_str()))
            .collect();
        assert_eq!(
            spelled,
            vec![("douyin", "b"), ("douyin", "a"), ("tiktok", "b")]
        );
        assert_eq!(distinct_keys(&[]).unwrap_err().code(), "empty_selection");
    }

    #[test]
    fn empty_directories_prune_up_to_the_root() {
        let tmp = crate::storage::test_support::temp_dir("cleanup-prune");
        let root = tmp.path.clone();
        let work = root.join("douyin/author/post/w1");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("v.mp4"), b"v").unwrap();
        let parent = work.join("v.mp4");
        // A directory holding a file does not prune past that file.
        prune_empty_dirs(&work, &root);
        assert!(work.exists());
        fs::remove_file(&parent).unwrap();
        // Empty all the way up: work, mode, author, platform go — the
        // root stays.
        prune_empty_dirs(&work, &root);
        assert!(!root.join("douyin").exists());
        assert!(root.exists(), "the library root is never removed");
    }
}
