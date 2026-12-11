//! Library verify — the reconcile operation of the three-layer model
//! (T 3.9 / FR-LB-08, 库与账号模型 §1.3): SQLite ↔ disk.
//!
//! # What it does
//!
//! `library verify` walks every library entry's recorded files and the
//! whole library-root tree, then classifies:
//!
//! * **`missing`** — a recorded file (an entry's `files` path) that is
//!   not a regular file on disk (有记录无文件). Reported per entry with
//!   the missing paths.
//! * **`size mismatch`** — a recorded file that exists but whose disk
//!   size disagrees with the recorded size (大小差异可报,
//!   FR-LB-08-A1). A recorded size of `0` is the import's
//!   "never observed" sentinel ([`crate::storage::import`]): the file
//!   being present is the fact, and no size was ever claimed, so it is
//!   not a mismatch.
//! * **`orphan`** — a regular file under the library root that no
//!   entry records (有文件无记录), reported grouped by its containing
//!   directory (the disposal action registers one *work* — its
//!   directory).
//!
//! The scan scope is the **whole library root** (documented ruling):
//! the root is the library's own tree — `{platform}/{author}/[mode/]
//! {work}/` plus the Manifest — so a full-root walk is exactly "the
//! library's files", at the cost of one directory traversal. Two
//! kinds of files are exempt from orphan marking: the root's
//! `manifest.jsonl` (the projection, not a work file), any `*.part`
//! file anywhere (in-flight downloads — the T 2.4 crash sweep owns
//! those, never the reconcile), and the cleanup staging directory
//! (`storage::cleanup::STAGING_DIR_NAME` — a torn removal's holding
//! area, which the sweep below settles before the scan classifies).
//!
//! External entries (`external: true`, imported from a manifest whose
//! files live elsewhere) verify against the current root like any
//! other entry: their files are genuinely absent under this root, so
//! they report missing — which is the report the import already gave,
//! and the redownload path's premise.
//!
//! # Disposal (处置动作)
//!
//! * **补下缺失** — the UI action on the report page: it enables the
//!   `download.redownload_missing` setting (T 2.5's fetch-boundary
//!   fork, the command in `ui::recovery`). The fork is
//!   "setting + next task execution": a work whose entry exists but
//!   whose file is missing is re-collected the next time a task
//!   covering it runs (任务重跑), landing the file at the same
//!   deterministic path (LIB-DIR-03). Importing never downloads; 补下
//!   is this explicit switch plus the next run, never an immediate
//!   network action from the report page.
//! * **登记孤儿** ([`register_orphan`]) — an orphan work directory
//!   becomes a library entry through the real
//!   [`LibraryStore::register_work`] (INV-LIB-02 holds — the files are
//!   inside the root — and INV-LIB-05's order runs: SQLite + the
//!   Manifest line). The metadata is recovered from the directory
//!   shape (`{platform}/{author dir}/[{mode}/]{work dir}/`), the
//!   naming engine's own reversible facts: platform from the first
//!   component, author name/id from the second (the
//!   `nickname_sec_uid` default splits at the last `_`), mode from the
//!   third when it is a mode code, and the work id from the work
//!   directory's tail (LIB-DIR-02: the id is always preserved there —
//!   可反查).
//! * **忽略** — a UI-only no-op: the report closes, nothing changes.
//! * **移除** (T 4.8, FR-LB-09) — a missing entry's *record* leaves the
//!   library through [`crate::storage::cleanup::remove_entries`] (one
//!   transaction, the files optional). The work was already gone from
//!   disk; this clears the row that still names it, so a re-verify
//!   reports nothing missing.
//! * **删除孤儿** (T 4.8) — an orphan group's unregistered files leave
//!   the disk through [`crate::storage::cleanup::delete_orphan`] (the
//!   group's unregistered files only, staged so a locked file is a full
//!   rollback); a re-verify reports nothing orphaned there.
//!
//! The two latter disposals are the report's destructive ones: the UI
//! gates both behind the IA-05 confirmation (interaction spec §5).
//!
//! Every verify run first sweeps a cleanup staging a crash may have left
//! behind ([`crate::storage::cleanup::sweep_staging`]) — the report then
//! classifies the library as it really is.
//!
//! All methods are blocking I/O — callers keep storage work off the
//! render thread (AGENTS.md).

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use chrono::NaiveDate;

use crate::storage::library::{
    LibraryError, LibraryStore, RegisterFile, RegisterInput, RegisterOutcome,
};
use crate::storage::manifest::MANIFEST_FILE_NAME;
use crate::storage::naming::{ListMode, WorkKind};

// ---------------------------------------------------------------------------
// The report
// ---------------------------------------------------------------------------

/// One entry with missing files (FR-LB-08's missing: 有记录无文件):
/// the identity for the report row plus the recorded paths that are
/// not on disk.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MissingEntryDto {
    /// The work's platform (identity half of INV-LIB-01).
    pub platform: String,
    /// The work's platform-side id.
    pub work_id: String,
    /// The author's display name, for the report row's label.
    pub author_name: String,
    /// The recorded root-relative paths that are missing, `/`-separated.
    pub files: Vec<String>,
}

/// One recorded file whose disk size disagrees (FR-LB-08-A1 大小差异
/// 可报). A recorded size of `0` (the import's "never observed"
/// sentinel) never appears here — see the module docs.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SizeMismatchDto {
    /// The work's platform.
    pub platform: String,
    /// The work's platform-side id.
    pub work_id: String,
    /// The recorded root-relative path, `/`-separated.
    pub path: String,
    /// The size the entry recorded.
    pub listed: u64,
    /// The size the disk reports.
    pub found: u64,
}

/// One orphan group (FR-LB-08's orphan: 有文件无记录): the unregistered
/// files of one directory — the disposal action's unit (登记孤儿
/// registers the *work directory*).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct OrphanWorkDto {
    /// The containing directory, root-relative, `/`-separated (the
    /// disposal action's argument).
    pub directory: String,
    /// The unregistered files inside it, `/`-separated paths.
    pub files: Vec<String>,
}

/// The answer of one verify run: the classification of every entry and
/// file (库与账号模型 §1.3's 对账操作).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct VerifyReport {
    /// Entries whose files were checked.
    pub entries_checked: usize,
    /// Recorded files checked.
    pub files_checked: usize,
    /// Entries with at least one missing file, in registration order.
    pub missing: Vec<MissingEntryDto>,
    /// Recorded files whose disk size disagrees, in registration order.
    pub size_mismatches: Vec<SizeMismatchDto>,
    /// Unregistered file groups, ascending by directory.
    pub orphans: Vec<OrphanWorkDto>,
}

impl VerifyReport {
    /// Whether every layer agrees — the report the UI renders as "一致".
    pub fn is_clean(&self) -> bool {
        self.missing.is_empty() && self.size_mismatches.is_empty() && self.orphans.is_empty()
    }
}

// ---------------------------------------------------------------------------
// The scan
// ---------------------------------------------------------------------------

/// Runs one reconcile pass (see the module docs). All SQLite and file
/// work is blocking — the IPC command wraps this in `spawn_blocking`.
pub fn verify_library(store: &LibraryStore) -> Result<VerifyReport, LibraryError> {
    // A removal a crash tore leaves its files staged; settle that first
    // so the report below classifies the library as it really is.
    crate::storage::cleanup::sweep_staging(store);
    let root = store.library_root();
    let entries = store.list_entries()?;

    let mut files_checked = 0;
    let mut missing = Vec::new();
    let mut size_mismatches = Vec::new();
    // The recorded files, for the orphan half's subtraction.
    let mut recorded: Vec<String> = Vec::new();

    for entry in &entries {
        let mut entry_missing: Vec<String> = Vec::new();
        for file in &entry.files {
            files_checked += 1;
            recorded.push(file.path.clone());
            let path = root.join(Path::new(&file.path));
            match fs::metadata(&path) {
                Ok(meta) if meta.is_file() => {
                    // The size check: a recorded `0` is "never
                    // observed" (imported), not a claim — no mismatch.
                    if file.size != 0 && meta.len() != file.size {
                        size_mismatches.push(SizeMismatchDto {
                            platform: entry.platform.clone(),
                            work_id: entry.work_id.clone(),
                            path: file.path.clone(),
                            listed: file.size,
                            found: meta.len(),
                        });
                    }
                }
                _ => entry_missing.push(file.path.clone()),
            }
        }
        if !entry_missing.is_empty() {
            missing.push(MissingEntryDto {
                platform: entry.platform.clone(),
                work_id: entry.work_id.clone(),
                author_name: entry.author_name.clone(),
                files: entry_missing,
            });
        }
    }

    let orphans = scan_orphans(root, &recorded)?;

    Ok(VerifyReport {
        entries_checked: entries.len(),
        files_checked,
        missing,
        size_mismatches,
        orphans,
    })
}

/// Walks the library root collecting unregistered files, grouped by
/// their containing directory (ascending). Exemptions: the root's
/// Manifest, any `*.part` file, and the cleanup staging directory (see
/// the module docs).
fn scan_orphans(root: &Path, recorded: &[String]) -> Result<Vec<OrphanWorkDto>, LibraryError> {
    let recorded_set: std::collections::BTreeSet<&str> =
        recorded.iter().map(String::as_str).collect();
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let staging = root.join(crate::storage::cleanup::STAGING_DIR_NAME);
    walk_files(root, root, &staging, &mut |relative| {
        if recorded_set.contains(relative.as_str()) {
            return;
        }
        // The root's manifest is the projection, not a work file.
        if relative == MANIFEST_FILE_NAME {
            return;
        }
        let directory = parent_dir_of(&relative).unwrap_or_default();
        found.entry(directory).or_default().push(relative);
    })?;
    Ok(found
        .into_iter()
        .map(|(directory, files)| OrphanWorkDto { directory, files })
        .collect())
}

/// Depth-first walk of `dir`, reporting every regular non-`.part` file
/// as its portable root-relative path (`relative_to` = the scan root).
fn walk_files(
    dir: &Path,
    scan_root: &Path,
    skip_dir: &Path,
    report: &mut dyn FnMut(String),
) -> Result<(), LibraryError> {
    let entries = fs::read_dir(dir).map_err(|source| LibraryError::FileStat {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| LibraryError::FileStat {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        match entry.file_type() {
            Ok(file_type) if file_type.is_dir() => {
                // The cleanup staging is a torn operation's holding area,
                // never library content (its own sweep settles it).
                if path != skip_dir {
                    walk_files(&path, scan_root, skip_dir, report)?;
                }
            }
            Ok(file_type) if file_type.is_file() => {
                if path.extension().and_then(|e| e.to_str()) == Some("part") {
                    continue;
                }
                let relative = match path.strip_prefix(scan_root) {
                    Ok(relative) => portable_path(relative),
                    Err(_) => continue,
                };
                report(relative);
            }
            _ => {}
        }
    }
    Ok(())
}

/// The root-relative path as the portable `/`-separated string.
fn portable_path(relative: &Path) -> String {
    relative.to_string_lossy().replace('\\', "/")
}

/// A portable path's containing directory (the text before its last
/// `/`), or `None` for a root-level file.
fn parent_dir_of(portable: &str) -> Option<String> {
    portable.rfind('/').map(|at| portable[..at].to_string())
}

// ---------------------------------------------------------------------------
// Disposal: register one orphan work directory
// ---------------------------------------------------------------------------

/// Failures of the orphan registration.
#[derive(Debug, thiserror::Error)]
pub enum OrphanError {
    /// The path is not a registrable work directory (wrong depth, an
    /// unusable component, outside the root, or not a directory).
    #[error("the path {path} is not a registrable work directory: {reason}")]
    NotWorkDirectory {
        /// The requested root-relative directory.
        path: String,
        /// Why it cannot be registered.
        reason: String,
    },

    /// The directory holds no registrable files (only `.part` debris,
    /// or empty).
    #[error("the work directory {path} has no files to register")]
    NoFiles {
        /// The requested root-relative directory.
        path: String,
    },

    /// A store failure (the registration itself).
    #[error(transparent)]
    Library(#[from] LibraryError),
}

/// The outcome of one orphan registration, the IPC-stable code
/// (`register_work`'s own outcomes: `created` / `skipped` /
/// `conflict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OrphanOutcome {
    /// The orphan became a library entry (Manifest line appended).
    Created,
    /// The parsed identity already exists with the same payload.
    Skipped,
    /// The parsed identity exists with a different payload — the
    /// stored entry wins (typically: the same work directory already
    /// has a partially registered entry).
    Conflict,
}

impl From<RegisterOutcome> for OrphanOutcome {
    fn from(outcome: RegisterOutcome) -> Self {
        match outcome {
            RegisterOutcome::Created => Self::Created,
            RegisterOutcome::Skipped => Self::Skipped,
            RegisterOutcome::Conflict => Self::Conflict,
        }
    }
}

/// Registers one orphan work directory as a library entry (登记孤儿):
/// the metadata recovered from the directory shape, the files it
/// actually holds, through the real `register_work` (INV-LIB-05 order
/// — SQLite then the Manifest line). See the module docs.
///
/// `directory` is the root-relative, `/`-separated work directory (the
/// verify report's `OrphanWorkDto::directory`). Renderer-supplied, so
/// the resolution rejects `..` components and anything that resolves
/// outside the root — the same boundary every path-facing surface
/// enforces.
pub fn register_orphan(
    store: &LibraryStore,
    directory: &str,
) -> Result<OrphanOutcome, OrphanError> {
    let shape = WorkDirShape::parse(directory).ok_or_else(|| OrphanError::NotWorkDirectory {
        path: directory.to_owned(),
        reason: "expected {platform}/{author}/[{mode}/]{work} with no `..` components".to_string(),
    })?;

    let root = store.library_root();
    let work_dir = root.join(Path::new(&shape.work_dir));
    let metadata = fs::metadata(&work_dir).map_err(|_| OrphanError::NotWorkDirectory {
        path: directory.to_owned(),
        reason: "the directory does not exist under the library root".to_string(),
    })?;
    if !metadata.is_dir() {
        return Err(OrphanError::NotWorkDirectory {
            path: directory.to_owned(),
            reason: "the path is not a directory".to_string(),
        });
    }

    let mut files = Vec::new();
    collect_files(&work_dir, &mut files)?;
    if files.is_empty() {
        return Err(OrphanError::NoFiles {
            path: directory.to_owned(),
        });
    }

    let (title, published_at) = shape.title_and_timestamp();
    let input = RegisterInput {
        platform: shape.platform,
        work_id: shape.work_id,
        author_name: shape.author_name,
        author_id: shape.author_id,
        title,
        description: None,
        published_at,
        media_type: media_type_of(&files),
        mode: shape.mode,
        account_id: None,
        run_id: None,
        raw_json: None,
        actual_quality: None,
        watermarked: false,
        files,
    };
    Ok(store.register_work(&input)?.into())
}

/// Collects the registrable files of one work directory (regular
/// files, `.part` exempt — the same exemption the scan applies).
fn collect_files(dir: &Path, files: &mut Vec<RegisterFile>) -> Result<(), LibraryError> {
    let entries = fs::read_dir(dir).map_err(|source| LibraryError::FileStat {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| LibraryError::FileStat {
            path: dir.to_path_buf(),
            source,
        })?;
        let file_type = entry.file_type();
        if !file_type.map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("part") {
            continue;
        }
        let size = entry.metadata().map_err(|source| LibraryError::FileStat {
            path: path.clone(),
            source,
        })?;
        files.push(RegisterFile {
            path,
            size: size.len(),
        });
    }
    Ok(())
}

/// The work's media type from its files' extensions (the recovery
/// heuristic: a video file means a video work; images mean a gallery;
/// anything else falls back to the plain image kind).
fn media_type_of(files: &[RegisterFile]) -> WorkKind {
    let extension = |path: &Path| {
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
    };
    if files.iter().any(|file| {
        matches!(
            extension(&file.path).as_deref(),
            Some("mp4" | "m4v" | "mov" | "webm")
        )
    }) {
        return WorkKind::Video;
    }
    if files.iter().any(|file| {
        matches!(
            extension(&file.path).as_deref(),
            Some("jpg" | "jpeg" | "png" | "webp" | "gif")
        )
    }) {
        return WorkKind::ImageGallery;
    }
    WorkKind::Image
}

/// The parsed shape of one work directory:
/// `{platform}/{author dir}/[{mode}/]{work dir}` — the naming engine's
/// reversible facts (see the module docs).
struct WorkDirShape {
    /// The platform code (the first component).
    platform: String,
    /// The author's display name.
    author_name: String,
    /// The author's platform-side id, parsed from the author
    /// directory's `nickname_id` form; `None` when it carries no `_`.
    author_id: Option<String>,
    /// The list mode, when the third component is a mode code.
    mode: Option<ListMode>,
    /// The work's platform-side id — the work directory's id anchor
    /// (the component after its last `_`, or the whole component).
    work_id: String,
    /// The work's title, recovered from the work directory's non-id
    /// prefix when non-empty.
    title: Option<String>,
    /// The publish timestamp recovered from the work directory's date
    /// prefix (the naming engine's `{date}` renders a UTC+8 publish
    /// date; the reverse reads it back as that day's UTC+8 midnight).
    published_at: Option<i64>,
    /// The work directory itself, root-relative and portable — the
    /// path the files resolve under.
    work_dir: String,
}

impl WorkDirShape {
    /// Parses a root-relative portable directory into the shape.
    /// `None` when the depth is not 3–4, a `..` component appears, the
    /// 4-deep third component is not a mode code, or the platform is
    /// empty.
    fn parse(directory: &str) -> Option<Self> {
        let components: Vec<&str> = directory
            .split('/')
            .filter(|component| !component.is_empty())
            .collect();
        if components.contains(&"..") {
            return None;
        }
        let (platform, author_dir, mode, work_dir_name) = match components.as_slice() {
            [platform, author, work] => (*platform, *author, None, *work),
            [platform, author, mode, work] => {
                let mode = ListMode::from_code(mode)?;
                (*platform, *author, Some(mode), *work)
            }
            _ => return None,
        };
        if platform.is_empty() || work_dir_name.is_empty() {
            return None;
        }
        let (author_name, author_id) = match author_dir.rsplit_once('_') {
            Some((name, id)) if !id.is_empty() => (name.to_owned(), Some(id.to_owned())),
            _ => (author_dir.to_owned(), None),
        };
        let (title, published_at, work_id) = split_work_dir(work_dir_name);
        if work_id.is_empty() {
            return None;
        }
        Some(Self {
            platform: platform.to_owned(),
            author_name,
            author_id,
            mode,
            work_id,
            title,
            published_at,
            work_dir: directory.trim_end_matches('/').to_owned(),
        })
    }

    /// The title/timestamp pair for the registration input.
    fn title_and_timestamp(&self) -> (Option<String>, Option<i64>) {
        (self.title.clone(), self.published_at)
    }
}

/// Splits one work directory name into (title, publish timestamp,
/// work id) — the naming engine's default template
/// `{date}_{title}_{id}` read backwards. The id is the component after
/// the last `_` (LIB-DIR-02 keeps it there when truncation drops the
/// tail); the date, when the name begins with a `YYYY-MM-DD_` prefix,
/// converts back at UTC+8 midnight; whatever sits between them is the
/// title.
fn split_work_dir(name: &str) -> (Option<String>, Option<i64>, String) {
    let (head, work_id) = match name.rsplit_once('_') {
        Some((head, id)) => (head, id.to_owned()),
        None => ("", name.to_owned()),
    };
    let (title, published_at) = if head.len() >= 11 && head.as_bytes().get(10) == Some(&b'_') {
        match NaiveDate::parse_from_str(&head[..10], "%Y-%m-%d") {
            Ok(date) => {
                let midnight = date
                    .and_hms_opt(0, 0, 0)
                    .expect("midnight is constructible");
                let timestamp = midnight
                    .and_local_timezone(home_offset())
                    .single()
                    .map(|at| at.timestamp());
                (non_empty(&head[11..]), timestamp)
            }
            Err(_) => (non_empty(head), None),
        }
    } else {
        (non_empty(head), None)
    };
    (title, published_at, work_id)
}

/// The naming engine's fixed UTC+8 home-market offset (the same
/// constant `storage::naming` renders `{date}` with; duplicated here
/// because the const is private there).
fn home_offset() -> chrono::FixedOffset {
    chrono::FixedOffset::east_opt(8 * 3600).expect("UTC+8 is a valid fixed offset")
}

/// `Some(text)` when non-empty, else `None`.
fn non_empty(text: &str) -> Option<String> {
    if text.is_empty() {
        None
    } else {
        Some(text.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_dir_shapes_parse_both_depths() {
        let shape =
            WorkDirShape::parse("douyin/作者甲_sec-1/post/2024-02-07_标题_733120334").unwrap();
        assert_eq!(shape.platform, "douyin");
        assert_eq!(shape.author_name, "作者甲");
        assert_eq!(shape.author_id.as_deref(), Some("sec-1"));
        assert_eq!(shape.mode, Some(ListMode::Post));
        assert_eq!(shape.work_id, "733120334");
        assert_eq!(shape.title.as_deref(), Some("标题"));
        assert!(shape.published_at.is_some());
        assert_eq!(
            shape.work_dir,
            "douyin/作者甲_sec-1/post/2024-02-07_标题_733120334"
        );

        // Three-deep (group_by_mode off): no mode layer.
        let shape = WorkDirShape::parse("douyin/作者甲_sec-1/733120334").unwrap();
        assert_eq!(shape.mode, None);
        assert_eq!(shape.work_id, "733120334");
        assert_eq!(shape.title, None);

        // Nickname-only author dir: no id half.
        let shape = WorkDirShape::parse("douyin/作者甲/2024-02-07_标题_733120334").unwrap();
        assert_eq!(shape.author_name, "作者甲");
        assert_eq!(shape.author_id, None);

        // Bad shapes.
        assert!(WorkDirShape::parse("../escape/x/y").is_none());
        assert!(WorkDirShape::parse("douyin").is_none()); // too shallow
        assert!(WorkDirShape::parse("douyin/作者").is_none()); // too shallow
        assert!(WorkDirShape::parse("douyin/作者/other/w").is_none()); // 4th not a mode
        assert!(WorkDirShape::parse("douyin/作者/post/w/x").is_none()); // too deep
        assert!(WorkDirShape::parse("").is_none());
    }

    #[test]
    fn date_prefix_round_trips_through_utc8_midnight() {
        let (title, published_at, work_id) = split_work_dir("2024-02-07_标题_733120334");
        assert_eq!(title.as_deref(), Some("标题"));
        assert_eq!(work_id, "733120334");
        let timestamp = published_at.expect("the date prefix converts");
        // 2024-02-07 00:00 UTC+8 == 2024-02-06T16:00:00Z.
        assert_eq!(
            chrono::DateTime::from_timestamp(timestamp, 0)
                .unwrap()
                .to_rfc3339(),
            "2024-02-06T16:00:00+00:00"
        );
        // A non-date prefix keeps no timestamp and no title split.
        let (title, published_at, work_id) = split_work_dir("标题_733120334");
        assert_eq!(title.as_deref(), Some("标题"));
        assert_eq!(published_at, None);
        assert_eq!(work_id, "733120334");
        // Id-only directory.
        let (title, published_at, work_id) = split_work_dir("733120334");
        assert_eq!(title, None);
        assert_eq!(published_at, None);
        assert_eq!(work_id, "733120334");
    }
}
