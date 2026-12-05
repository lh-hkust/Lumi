//! Manifest import — the J6 recovery direction (T 3.9 / FR-LB-06):
//! manifest.jsonl → SQLite, the inverse of the projection.
//!
//! # Position in the three-layer model (库与账号模型 §1.3)
//!
//! ```text
//! disk files (content truth) ←register— SQLite (index truth)
//!                                          ←project— Manifest
//!                     Manifest ───import (this module)──▶ SQLite
//! ```
//!
//! The consistency direction is fixed: SQLite is the index truth, and a
//! reinstall leaves exactly the Manifest + files behind (the database
//! lives in the app data directory). [`import_manifest`] rebuilds the
//! index from the projection — the recovery path the model names
//! (“损坏的 Manifest 可由 SQLite + 磁盘重建” runs the other way in
//! [`LibraryStore::rebuild_manifest`]; both verbs only ever heal toward
//! agreement, never away from it).
//!
//! # INV-LIB-04 — import idempotency (the hard rule)
//!
//! The same line imported twice produces no second entry: the insert is
//! `INSERT … ON CONFLICT (platform, work_id) DO NOTHING`, and a key that
//! already exists — from an earlier import *or* from a live
//! registration — is skipped without any write (first writer wins, the
//! same arbitration [`LibraryStore::register_work`] applies). FR-LB-06
//! A1/A3 pin the observable shape: re-importing an unchanged manifest
//! leaves the entry count alone; importing a manifest that grew appends
//! exactly the new works.
//!
//! The import writes **only SQLite**. It never appends Manifest lines:
//! the manifest being imported already carries those lines (appending
//! would duplicate them and break INV-LIB-03's one-line-per-work shape),
//! and the projection side of an imported entry heals by itself — a
//! later `rebuild_manifest` regenerates byte-identical lines because the
//! import preserves the line's `recorded_at` and file list.
//!
//! # INV-LIB-02 — the `external: true` marker
//!
//! Every imported entry is marked `external: true` (the task/phase
//! ruling: 导入条目 external: true). The flag is the INV-LIB-02 import
//! exception: an import may reference files that live outside the
//! current `library_root` (a manifest copied from another machine —
//! the "导入外部库" case). For the primary J6 flow the manifest sits at
//! the library root itself and every path resolves inside it, so the
//! marker then reads as "restored from a manifest projection, not
//! produced by a registration pipeline" — informational, not a
//! violation. The guard/query layer's existing semantics are untouched:
//! [`LibraryStore::open_file_guard`] admits paths by the
//! inside-the-root rule regardless of the flag, and [`DedupVerdict`]
//! (T 2.5's fetch-boundary fork) checks file existence on the recorded
//! root-relative paths either way.
//!
//! # File resolution and the report
//!
//! The manifest's `file_paths`/`file_names` are relative to the
//! manifest's **own** directory (that is how the projection writes
//! them: root-relative next to the manifest). The import resolves and
//! stats each file there — the honest count of what that library
//! actually has on disk — and records the sizes it observes
//! (a missing file records size `0`, the "never observed" sentinel:
//! verify treats a present file with recorded size `0` as present, not
//! as a size mismatch). The report carries the matched/missing split
//! (J6 step 3: 已导入 N 条 / 匹配 M 文件 / 缺失 K), the per-file
//! missing list, and the bad-line numbers (J6-E: a damaged line only
//! damages itself — the line is skipped and its 1-based number is
//! reported; FR-LB-06-A2).
//!
//! Importing never downloads anything (the phase's "导入不触发下载"):
//! the missing list plus the `redownload_missing` switch on the report
//! page is the follow-up path, and 补下 fires through the next task
//! execution's dedup fork (T 2.5), never from here.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::storage::library::{LibraryEntry, LibraryError, LibraryStore, StoredFile};
use crate::storage::manifest::{ManifestRecord, MANIFEST_FILE_NAME};
use crate::storage::naming::{ListMode, WorkKind};

// ---------------------------------------------------------------------------
// The report
// ---------------------------------------------------------------------------

/// One file of the import report's missing list (J6 step 3 缺失清单):
/// the work it belongs to plus the root-relative path that was not on
/// disk next to the manifest.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MissingFileDto {
    /// The work's platform (identity half of INV-LIB-01).
    pub platform: String,
    /// The work's platform-side id.
    pub work_id: String,
    /// The author's display name, for the report row's label.
    pub author_name: String,
    /// The manifest-relative path of the missing file, `/`-separated.
    pub path: String,
}

/// The answer of one import run (J6 step 3's 恢复报告): the counts, the
/// bad-line numbers, and the per-file missing list.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ImportReport {
    /// The manifest actually read (absolute path, echoed for the report
    /// header).
    pub manifest_path: String,
    /// Entries newly imported into SQLite (FR-LB-06-A1's N).
    pub imported: usize,
    /// Lines whose (platform, work_id) already existed — skipped without
    /// any write (INV-LIB-04; includes divergent stored payloads, which
    /// the first-writer-wins arbitration keeps untouched).
    pub skipped: usize,
    /// 1-based line numbers that could not become an entry (unparseable
    /// JSON, or a parsed record without a usable key/shape) — J6-E /
    /// FR-LB-06-A2's 行号 report.
    pub bad_lines: Vec<u64>,
    /// Files the import found on disk next to the manifest (J6 step 3's
    /// 匹配 M 文件).
    pub matched_files: usize,
    /// Files the manifest lists but the disk does not have (J6 step 3's
    /// 缺失 K — the report page's missing list, one row per file).
    pub missing_files: Vec<MissingFileDto>,
}

// ---------------------------------------------------------------------------
// The error
// ---------------------------------------------------------------------------

/// Failures of the import run. The read errors distinguish “no manifest
/// there” (the restore entry used from a library whose root holds no
/// manifest — the UI answers its own copy) from a genuinely unreadable
/// file; the library half keeps the storage chain.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    /// No manifest file exists at the requested path.
    #[error("no manifest file at {path} — nothing to import")]
    ManifestMissing {
        /// The manifest path that was requested.
        path: PathBuf,
    },

    /// The manifest exists but cannot be read (permissions, a locked
    /// file, invalid UTF-8).
    #[error("cannot read the manifest {path}")]
    ManifestRead {
        /// The manifest path.
        path: PathBuf,
        #[source]
        source: io::Error,
    },

    /// A SQLite failure from the store half.
    #[error(transparent)]
    Library(#[from] LibraryError),
}

// ---------------------------------------------------------------------------
// The import
// ---------------------------------------------------------------------------

/// Imports one manifest file into the library's SQLite (the recovery
/// direction of the three-layer model — see the module docs).
///
/// `manifest_path` may name the file itself or its containing directory
/// (the latter resolves `{dir}/manifest.jsonl`, the shape the detection
/// step reports). All SQLite work runs on the caller's blocking context
/// (the IPC command wraps this in `spawn_blocking`, AGENTS.md).
pub fn import_manifest(
    store: &LibraryStore,
    manifest_path: &Path,
) -> Result<ImportReport, ImportError> {
    let manifest = resolve_manifest_path(manifest_path);
    let text = read_manifest(&manifest)?;
    // The manifest's own directory is the base every relative file path
    // of its lines resolves against (the projection wrote them there).
    let base = manifest
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let file_base = FileBase::new(base);

    let mut imported = 0;
    let mut skipped = 0;
    let mut bad_lines = Vec::new();
    let mut matched_files = 0;
    let mut missing_files = Vec::new();

    for (index, line) in text.lines().enumerate() {
        let line_number = (index + 1) as u64;
        let record = match ManifestRecord::from_line(line) {
            Ok(record) => record,
            Err(_) => {
                bad_lines.push(line_number);
                continue;
            }
        };
        let mut entry = match imported_entry(&record) {
            Some(entry) => entry,
            None => {
                // Parsed, but not a registrable identity (empty
                // platform/work id, an unknown media-type code): the
                // line is unusable — reported by number like a bad
                // line, the rest of the file continues.
                bad_lines.push(line_number);
                continue;
            }
        };
        // File check (existence + observed sizes): each file resolves
        // against the manifest's own directory; a present file's size
        // is what the entry records (the line format carries no
        // sizes), a missing one keeps the `0` "never observed"
        // sentinel. The check runs before the insert so the report
        // reflects the manifest's content either way.
        for file in &mut entry.files {
            let path = file_base.join(&file.path);
            match fs::metadata(&path) {
                Ok(meta) if meta.is_file() => {
                    file.size = meta.len();
                    matched_files += 1;
                }
                _ => missing_files.push(MissingFileDto {
                    platform: entry.platform.clone(),
                    work_id: entry.work_id.clone(),
                    author_name: entry.author_name.clone(),
                    path: file.path.clone(),
                }),
            }
        }
        match store.insert_imported_entry(&entry)? {
            true => imported += 1,
            false => skipped += 1,
        }
    }

    Ok(ImportReport {
        manifest_path: manifest.to_string_lossy().to_string(),
        imported,
        skipped,
        bad_lines,
        matched_files,
        missing_files,
    })
}

/// `manifest_path` as a file: a directory gets the manifest file name
/// appended (the detection step answers the root, the import command
/// accepts either shape).
fn resolve_manifest_path(path: &Path) -> PathBuf {
    if path.is_dir() {
        path.join(MANIFEST_FILE_NAME)
    } else {
        path.to_path_buf()
    }
}

/// Reads the manifest text; missing vs unreadable split into the two
/// readable errors.
fn read_manifest(path: &Path) -> Result<String, ImportError> {
    fs::read_to_string(path).map_err(|source| match source.kind() {
        io::ErrorKind::NotFound => ImportError::ManifestMissing {
            path: path.to_path_buf(),
        },
        _ => ImportError::ManifestRead {
            path: path.to_path_buf(),
            source,
        },
    })
}

/// One imported record as the entry the store inserts. `None` marks a
/// parsed record that cannot become an entry (empty key, unknown
/// media-type code).
///
/// The mapping preserves the projection's facts so a later
/// `rebuild_manifest` regenerates byte-identical lines: `recorded_at`
/// is kept verbatim (not re-stamped), the file list is the manifest's
/// own pairing, and the metadata fields copy straight across. `title`
/// is `None` — the line format carries no title (migration 005's column
/// postdates the line format) and the browse card's documented fallback
/// (description, then work id) covers it. `mode` is recovered from the
/// recorded path's shape (`{platform}/{author}/{mode}/{work}/`), `None`
/// when the path carries no mode layer (group_by_mode off or a foreign
/// line shape).
fn imported_entry(record: &ManifestRecord) -> Option<LibraryEntry> {
    if record.platform.trim().is_empty() || record.work_id.trim().is_empty() {
        return None;
    }
    let media_type = WorkKind::from_code(&record.media_type)?;
    let files = imported_files(record)?;
    Some(LibraryEntry {
        platform: record.platform.clone(),
        work_id: record.work_id.clone(),
        author_name: record.author_name.clone(),
        author_id: record.author_id.clone(),
        title: None,
        description: record.desc.clone(),
        published_at: record.publish_timestamp,
        media_type,
        mode: imported_mode(record),
        account_id: None,
        run_id: None,
        external: true,
        recorded_at: record.recorded_at.clone(),
        files,
        raw_json: None,
        actual_quality: record.actual_quality.clone(),
        watermarked: record.watermarked.unwrap_or(false),
    })
}

/// The record's file list: `file_names` paired with `file_paths`
/// directories, portable `/`-separated. The pairing rule matches the
/// projection's shapes: one directory (the typical case — a work's
/// files share its work directory) carries every file; equal-length
/// lists pair by index; anything else falls back to the first
/// directory (a degenerate shape the projection never writes; the
/// files then verify as missing against their real location).
///
/// Sizes are *not* in the line format — the import records the disk's
/// observation (see [`import_manifest`]).
fn imported_files(record: &ManifestRecord) -> Option<Vec<StoredFile>> {
    if record.file_names.is_empty() {
        // A line with no files cannot be a work's registration
        // (INV-LIB-05 needs at least one) — an unusable line.
        return None;
    }
    let dir_of = |index: usize| -> String {
        match record.file_paths.len() {
            0 => String::new(),
            1 => record.file_paths[0].clone(),
            n if n == record.file_names.len() => record.file_paths[index].clone(),
            _ => record.file_paths[0].clone(),
        }
    };
    let mut files = Vec::with_capacity(record.file_names.len());
    for (index, name) in record.file_names.iter().enumerate() {
        if name.is_empty() {
            return None;
        }
        let dir = dir_of(index);
        let path = if dir.is_empty() {
            name.clone()
        } else if dir.ends_with('/') {
            format!("{dir}{name}")
        } else {
            format!("{dir}/{name}")
        };
        // A path escaping the manifest's base (`..` components) is not
        // an importable file location — an unusable line.
        if path.split('/').any(|component| component == "..") {
            return None;
        }
        files.push(StoredFile { path, size: 0 });
    }
    Some(files)
}

/// The mode layer recovered from the recorded file paths: the third
/// component of a `{platform}/{author}/{mode}/…` path when it is a
/// mode code. `None` for a path without the layer (group_by_mode off,
/// or a foreign shape) — the unknown-mode reading, matching how a
/// pre-T 2.2 row behaves.
fn imported_mode(record: &ManifestRecord) -> Option<ListMode> {
    let dir = record.file_paths.first()?;
    let mut components = dir.trim_end_matches('/').split('/');
    components.next()?; // platform
    components.next()?; // author
    let mode = components.next()?;
    ListMode::from_code(mode)
}

/// The base every manifest-relative path resolves against.
struct FileBase {
    /// The manifest's own directory.
    dir: PathBuf,
}

impl FileBase {
    fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// The absolute path of one `/`-separated manifest-relative path.
    fn join(&self, portable: &str) -> PathBuf {
        let mut path = self.dir.clone();
        for component in portable.split('/') {
            if !component.is_empty() {
                path.push(component);
            }
        }
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::database::Database;
    use crate::storage::manifest::Manifest;
    use crate::storage::naming::ListMode;
    use crate::storage::test_support::temp_dir;

    /// A fresh store over a temp root, with the fixture's manifest file.
    fn store_with_manifest(
        label: &str,
        lines: &str,
    ) -> (crate::storage::test_support::TempDir, LibraryStore) {
        let tmp = temp_dir(label);
        let store = LibraryStore::new(Database::open_in_memory().unwrap(), tmp.path.clone())
            .expect("the fixture store opens");
        fs::write(tmp.path.join(MANIFEST_FILE_NAME), lines).unwrap();
        (tmp, store)
    }

    /// One hand-written record for work `n` under `douyin`, with the
    /// given file names in one work directory.
    fn record_of(n: u64, names: &[&str]) -> ManifestRecord {
        ManifestRecord {
            date: Some("2024-02-07".to_string()),
            platform: "douyin".to_string(),
            work_id: n.to_string(),
            author_name: "作者甲".to_string(),
            author_id: Some("sec-1".to_string()),
            desc: Some("描述".to_string()),
            media_type: "video".to_string(),
            actual_quality: None,
            watermarked: Some(false),
            tags: Vec::new(),
            file_names: names.iter().map(|name| (*name).to_string()).collect(),
            file_paths: vec![format!("douyin/作者甲_sec-1/post/w{n}/")],
            publish_timestamp: Some(1_707_292_800),
            recorded_at: format!("2026-12-0{n}T10:00:00Z"),
        }
    }

    #[test]
    fn pairing_covers_the_projection_shapes() {
        // One directory carries every file; equal lengths pair by
        // index; the rest falls back to the first directory.
        let mut record = record_of(1, &["a", "b"]);
        record.file_paths = vec!["douyin/作者/post/w1/".to_string()];
        let files = imported_files(&record).unwrap();
        assert_eq!(files[0].path, "douyin/作者/post/w1/a");
        assert_eq!(files[1].path, "douyin/作者/post/w1/b");

        record.file_paths = vec!["x/".to_string(), "y/".to_string()];
        let files = imported_files(&record).unwrap();
        assert_eq!(files[0].path, "x/a");
        assert_eq!(files[1].path, "y/b");

        record.file_paths = vec!["x/".to_string(), "y/".to_string(), "z/".to_string()];
        let files = imported_files(&record).unwrap();
        assert_eq!(files[1].path, "x/b");
    }

    #[test]
    fn unusable_records_answer_none() {
        // Empty key, unknown media type, empty file list, an escaping
        // path — all unusable lines.
        let mut record = record_of(1, &["a"]);
        assert!(imported_entry(&record).is_some());

        record.platform = "  ".to_string();
        assert!(imported_entry(&record).is_none());
        record.platform = "douyin".to_string();
        record.media_type = "hologram".to_string();
        assert!(imported_entry(&record).is_none());
        record.media_type = "video".to_string();
        record.file_names = Vec::new();
        assert!(imported_entry(&record).is_none());
        record.file_names = vec!["a".to_string()];
        record.file_paths = vec!["../escape/".to_string()];
        assert!(imported_entry(&record).is_none());
    }

    #[test]
    fn mode_is_recovered_from_the_path_shape() {
        let mut record = record_of(1, &["a"]);
        assert_eq!(imported_mode(&record), Some(ListMode::Post));
        record.file_paths = vec!["douyin/作者_sec/like/w1/".to_string()];
        assert_eq!(imported_mode(&record), Some(ListMode::Like));
        // No mode layer: None.
        record.file_paths = vec!["douyin/作者_sec/w1/".to_string()];
        assert_eq!(imported_mode(&record), None);
    }

    #[test]
    fn missing_manifest_answers_the_dedicated_error() {
        let (tmp, store) = store_with_manifest("import-missing", "");
        fs::remove_file(tmp.path.join(MANIFEST_FILE_NAME)).unwrap();
        let error = import_manifest(&store, &tmp.path).unwrap_err();
        assert!(matches!(error, ImportError::ManifestMissing { .. }));
    }

    #[test]
    fn import_resolves_a_directory_argument_to_the_manifest_file() {
        let (tmp, store) = store_with_manifest("import-dir-arg", "");
        fs::write(
            tmp.path.join(MANIFEST_FILE_NAME),
            record_of(1, &["a"]).to_line(),
        )
        .unwrap();
        // Directory argument → the manifest inside it.
        let report = import_manifest(&store, tmp.path.as_path()).unwrap();
        assert_eq!(report.imported, 1);
        assert!(report.manifest_path.ends_with("manifest.jsonl"));
    }

    #[test]
    fn file_base_joins_portable_paths() {
        let base = FileBase::new(PathBuf::from("/root"));
        assert_eq!(base.join("a/b.mp4"), PathBuf::from("/root/a/b.mp4"));
        assert_eq!(base.join("/a/b.mp4"), PathBuf::from("/root/a/b.mp4"));
    }

    #[test]
    fn manifest_object_is_reusable_for_fixtures() {
        // The manifest path helper answers the file the store owns.
        let (tmp, store) = store_with_manifest("import-manifest-obj", "");
        let manifest = Manifest::new(&tmp.path);
        assert_eq!(manifest.path(), store.manifest_path());
    }
}
