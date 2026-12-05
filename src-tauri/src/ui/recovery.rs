//! IPC commands for the J6 recovery surface (T 3.9 / FR-LB-06 +
//! FR-LB-08): the restore offer detection, the manifest import, the
//! library verify, and the report page's disposal actions.
//!
//! Thin forwarding only (the `ui::library` convention — commands do no
//! business rules): every piece of real work lives in
//! `storage::import` / `storage::verify`, and every blocking call runs
//! through `spawn_blocking`, never the renderer thread (AGENTS.md).
//!
//! # The detection point (documented design ruling)
//!
//! [`detect_restore_offer`] is a **page-level** read the library page
//! issues when its browse state reports the empty library (J6 step 1:
//! 首启空库 + 默认目录下 manifest.jsonl, 不扫全盘 — one `is_file`
//! probe plus one `COUNT(*)`), not a startup-sequence step. The
//! ruling: the welcome fork is a UI decision that needs the webview
//! mounted anyway; the Rust startup sequence's failure semantics
//! (degrade-or-abort, T 0.4) do not fit a renderer dialog; and the
//! sequence's own time-sensitive steps stay untouched — the T 2.4
//! crash sweep and the T 3.7 scheduler catch-up run exactly as
//! before, and a run that registers entries while the user contemplates
//! the fork is absorbed by INV-LIB-04 (the import then skips those
//! keys). The "首启" once-only shape comes from the persisted
//! [`RESTORE_DISMISSED_SETTING_KEY`] marker (the 全新开始 choice), so
//! a still-empty library does not re-open the fork on every launch;
//! the empty-state restore entry stays available either way.
//!
//! # Error codes
//!
//! * `manifest_missing` — the import was asked for a manifest that is
//!   not there (the restore entry with no recoverable data).
//! * `manifest_error` — the manifest exists but cannot be read.
//! * `orphan_shape` / `orphan_empty` — the orphan registration's path
//!   is not a registrable work directory / holds no files.
//! * `disk_error` — every storage failure (the browse surface's
//!   bucket; the chain rides the log side).

use std::path::PathBuf;
use std::sync::Arc;

use tauri::Manager;

use crate::core::acquisition::options::setting_keys::REDOWNLOAD_MISSING;
use crate::storage::import::{ImportError, ImportReport};
use crate::storage::library::LibraryStore;
use crate::storage::settings::SettingsStore;
use crate::storage::verify::{OrphanError, OrphanOutcome, VerifyReport};
use crate::ui::acquisition::CommandError;

/// The persisted marker of the welcome fork's 全新开始 choice (J6
/// step 1): while set, the first-launch detection does not re-offer
/// the restore — the library page's empty-state entry stays the
/// always-available path in (J6's 入口 line).
pub const RESTORE_DISMISSED_SETTING_KEY: &str = "library.restore_dismissed";

// ---------------------------------------------------------------------------
// Detection
// ---------------------------------------------------------------------------

/// The J6 step 1 answer: whether the welcome fork should present
/// itself. `available` = the effective library root holds a
/// `manifest.jsonl` **and** the library is empty **and** the 全新开始
/// marker is unset; `manifest_path` echoes the detected file (the
/// welcome copy shows it, the restore action imports it).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RestoreOffer {
    /// Whether the 恢复 / 全新开始 fork should show.
    pub available: bool,
    /// The detected manifest's absolute path, when one exists.
    pub manifest_path: Option<String>,
}

/// Detects the restore offer (J6 step 1). See the module docs for the
/// page-level detection-point ruling; this command is the read itself
/// — the manifest probe plus the empty-library count, on the blocking
/// pool. Generic over the runtime so tests direct-call the command
/// with the mock runtime.
#[tauri::command]
pub async fn detect_restore_offer<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<RestoreOffer, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    // The settings store is managed (not `Clone`), so the blocking task
    // re-fetches it through its own handle clone — the `run_db_task`
    // pattern of `ui::settings`.
    let settings_handle = app.clone();
    let offer = tokio::task::spawn_blocking(move || -> Result<RestoreOffer, CommandError> {
        let settings = settings_handle.state::<SettingsStore>();
        let dismissed = settings
            .get_bool(RESTORE_DISMISSED_SETTING_KEY)
            .map_err(|error| CommandError {
                code: "disk_error".to_owned(),
                message: error.to_string(),
            })?
            .unwrap_or(false);
        let manifest_present = library.manifest_exists();
        let library_empty = library.library_is_empty().map_err(CommandError::from)?;
        Ok(RestoreOffer {
            available: manifest_present && library_empty && !dismissed,
            manifest_path: manifest_present
                .then(|| library.manifest_path().to_string_lossy().to_string()),
        })
    })
    .await
    .map_err(|error| CommandError {
        code: "disk_error".to_owned(),
        message: format!("the restore offer detection task failed: {error}"),
    })??;
    Ok(offer)
}

// ---------------------------------------------------------------------------
// Import (J6 steps 2–3)
// ---------------------------------------------------------------------------

/// Imports one manifest into SQLite (J6 step 2: 解析 → 幂等导入 →
/// 文件核对; INV-LIB-04). `manifest_path: null` imports the library
/// root's own manifest — the file the detection step found; a value
/// may name the manifest file or its directory.
#[tauri::command]
pub async fn import_manifest<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    manifest_path: Option<String>,
) -> Result<ImportReport, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    let path: PathBuf = manifest_path
        .map(PathBuf::from)
        .unwrap_or_else(|| library.manifest_path().to_path_buf());
    tokio::task::spawn_blocking(move || crate::storage::import::import_manifest(&library, &path))
        .await
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: format!("the manifest import task failed: {error}"),
        })?
        .map_err(import_error_code)
}

/// Maps an import failure to the command error (the code the report
/// dialog's copy keys off; the readable chain rides `message`).
fn import_error_code(error: ImportError) -> CommandError {
    match error {
        ImportError::ManifestMissing { .. } => CommandError {
            code: "manifest_missing".to_owned(),
            message: error.to_string(),
        },
        ImportError::ManifestRead { .. } => CommandError {
            code: "manifest_error".to_owned(),
            message: error.to_string(),
        },
        ImportError::Library(source) => CommandError::from(source),
    }
}

// ---------------------------------------------------------------------------
// Verify (FR-LB-08)
// ---------------------------------------------------------------------------

/// Runs the reconcile pass (库与账号模型 §1.3's 对账操作): every
/// entry's files checked against the disk, the whole root walked for
/// orphans — the report the 对账 dialog renders with its disposal
/// actions.
#[tauri::command]
pub async fn verify_library<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<VerifyReport, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    tokio::task::spawn_blocking(move || crate::storage::verify::verify_library(&library))
        .await
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: format!("the library verify task failed: {error}"),
        })?
        .map_err(CommandError::from)
}

// ---------------------------------------------------------------------------
// Disposal actions
// ---------------------------------------------------------------------------

/// The answer of [`redownload_missing`]: the switch's state after the
/// action plus the works the current report marked missing (echoed
/// for the confirmation copy).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct RedownloadOutcome {
    /// Whether `download.redownload_missing` is now on.
    pub enabled: bool,
}

/// The report page's 补下缺失 disposal (FR-LB-08-H1): turns on the
/// T 2.5 `download.redownload_missing` setting — the fetch-boundary
/// fork that re-collects a work whose entry exists but whose file is
/// missing. The design is deliberately **setting + next task
/// execution** (the phase's "补下是显式动作或后续任务执行", the
/// 任务重跑 reading): the works are re-collected the next time a task
/// covering them runs, landing each file at its deterministic path
/// (LIB-DIR-03); the report page itself never fires a network action
/// (导入不触发下载 — the same ruling). The UI's confirmation copy
/// states exactly this.
#[tauri::command]
pub async fn redownload_missing<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<RedownloadOutcome, CommandError> {
    let settings_handle = app.clone();
    tokio::task::spawn_blocking(move || -> Result<RedownloadOutcome, CommandError> {
        let settings = settings_handle.state::<SettingsStore>();
        settings
            .set_bool(REDOWNLOAD_MISSING, true)
            .map_err(|error| CommandError {
                code: "disk_error".to_owned(),
                message: error.to_string(),
            })?;
        Ok(RedownloadOutcome { enabled: true })
    })
    .await
    .map_err(|error| CommandError {
        code: "disk_error".to_owned(),
        message: format!("the redownload switch task failed: {error}"),
    })?
}

/// The report page's 登记孤儿 disposal: registers one orphan work
/// directory (the verify report's `directory`) as a library entry
/// through the real `register_work` — INV-LIB-02 holds, the Manifest
/// line lands (INV-LIB-05). The outcome is `register_work`'s own
/// stable code.
#[tauri::command]
pub async fn register_orphan<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    directory: String,
) -> Result<OrphanOutcome, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    tokio::task::spawn_blocking(move || {
        crate::storage::verify::register_orphan(&library, &directory)
    })
    .await
    .map_err(|error| CommandError {
        code: "disk_error".to_owned(),
        message: format!("the orphan registration task failed: {error}"),
    })?
    .map_err(orphan_error_code)
}

/// Maps an orphan registration failure to the command error.
fn orphan_error_code(error: OrphanError) -> CommandError {
    match error {
        OrphanError::NotWorkDirectory { .. } => CommandError {
            code: "orphan_shape".to_owned(),
            message: error.to_string(),
        },
        OrphanError::NoFiles { .. } => CommandError {
            code: "orphan_empty".to_owned(),
            message: error.to_string(),
        },
        OrphanError::Library(source) => CommandError::from(source),
    }
}
