//! IPC commands for the library browse/search surface (T 2.8 /
//! FR-LB-04 + FR-LB-05).
//!
//! Thin forwarding only (context map: Shell → library is an open-host
//! service — commands do no business rules): [`query_library`] hands the
//! filters/search/pagination to the store's parameterized queries,
//! [`library_facets`] feeds the filter dropdowns, and
//! [`read_library_file`] serves one library file's bytes for the card
//! thumbnails (the cover files the works carry). All SQLite work runs
//! through `spawn_blocking` — never a renderer thread (AGENTS.md red
//! line), matching the storage convention the settings commands set.
//!
//! The browse DTOs are the storage layer's own serializable shapes
//! (`LibraryQuery` / `LibraryPage` / `LibraryFacets`); the audit-only
//! `raw_json` never crosses this boundary (it is not part of the DTO —
//! the browse projection drops it at the source).
//!
//! A query failure maps to the `disk_error` code bucket (log-side
//! message carries the chain); the browse UI renders its own
//! load-failure copy from its section keys rather than the journey's
//! `errors.<code>` map — a read failure is not a download failure and
//! must not wear its copy.

use std::path::Path;
use std::sync::Arc;

use base64::Engine as _;
use tauri::Manager;

use crate::storage::library::{
    LibraryEntryDetail, LibraryError, LibraryFacets, LibraryPage, LibraryQuery, LibraryStore,
};
use crate::ui::acquisition::CommandError;

/// The largest file [`read_library_file`] serves — thumbnails are
/// kilobyte-scale; a registered "primary" file of megabyte scale was
/// never meant to be inlined into the renderer and answers a readable
/// refusal instead.
const READ_FILE_MAX_BYTES: u64 = 4 * 1024 * 1024;

/// Queries the library for the browse page (FR-LB-04/05): filters,
/// search, pagination — parameterized SQL inside the store. The answer
/// carries the full match `total` (the result counter), not just the
/// page.
///
/// Generic over the runtime so tests direct-call the command with the
/// mock runtime while the app registers it with Wry.
#[tauri::command]
pub async fn query_library<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    query: LibraryQuery,
) -> Result<LibraryPage, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    tokio::task::spawn_blocking(move || library.query_library(&query))
        .await
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: format!("the library query task failed: {error}"),
        })?
        .map_err(CommandError::from)
}

/// The filter facets: the distinct platforms and authors with entries —
/// the browse filter dropdowns' options.
#[tauri::command]
pub async fn library_facets<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<LibraryFacets, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    tokio::task::spawn_blocking(move || library.library_facets())
        .await
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: format!("the library facets task failed: {error}"),
        })?
        .map_err(CommandError::from)
}

/// A debug-only command (T U.6 / UX-R1-13): the fixture lane's standard
/// video sample link, answered to the library empty state's paste
/// button — the first-run walkthrough fills the smart bar with it and
/// Enter finishes the whole J1 journey offline (preview card → collect
/// → the first library entry).
///
/// `Some` only on the dev fixture lane (`LUMICATCH_DEV_FIXTURES=1`);
/// `None` everywhere else, and release builds never register (nor
/// compile) this command — the `dev_inject_smart_bar_url` precedent's
/// cfg pattern. Thin forwarding only: the lane gate and the link live
/// in [`crate::app::fixture::sample_video_link`].
#[cfg(any(debug_assertions, feature = "bench-fixture"))]
#[tauri::command]
pub fn sample_collect_link() -> Option<String> {
    crate::app::fixture::sample_video_link()
}

/// One library file's payload for the browse card thumbnails: the
/// root-relative path (from the entry DTO's file list), answered as
/// base64 plus the inferred MIME type. The renderer is untrusted input
/// for paths — the resolution goes through the library's own
/// INV-LIB-02 guard ([`LibraryFileGuard`], the store-side boundary
/// check), and only files the guard admits are read.
///
/// The command shape (not the asset protocol) is deliberate: it works
/// against any configured library root without a protocol scope that
/// could go stale when the root moves, and the guard is the same
/// inside-the-root rule every other path-facing command already
/// enforces. Thumbnails are kilobytes; the page-size cap keeps a
/// mislabeled request from inlining a video.
#[tauri::command]
pub async fn read_library_file<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    relative_path: String,
) -> Result<LibraryFileDto, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    let mime = mime_of(Path::new(&relative_path)).to_owned();
    tokio::task::spawn_blocking(move || {
        let guard = library.open_file_guard(&relative_path)?;
        let bytes = guard.read_capped(READ_FILE_MAX_BYTES)?;
        Ok(LibraryFileDto {
            path: relative_path,
            mime,
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
        })
    })
    .await
    .map_err(|error| CommandError {
        code: "disk_error".to_owned(),
        message: format!("the library file read task failed: {error}"),
    })?
}

/// The detail panel's data for one entry (T U.17b / FR-LB-12, J8 step
/// 2b): the fresh browse projection plus each registered file's presence
/// on disk — one entry, on demand; the panel never walks the library
/// (FR-LB-12-N1: a thousand-entry library costs the same as a three-entry
/// one). A key nothing is registered under answers the stable
/// `entry_not_found` code — the panel's "no longer in the library"
/// state, the same code the organize surface uses for the same fact.
#[tauri::command]
pub async fn library_entry_detail<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    platform: String,
    work_id: String,
) -> Result<LibraryEntryDetail, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    let key = format!("{platform}/{work_id}");
    tokio::task::spawn_blocking(move || library.entry_detail(&platform, &work_id))
        .await
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: format!("the library entry detail task failed: {error}"),
        })?
        .map_err(CommandError::from)?
        .ok_or_else(|| CommandError {
            code: "entry_not_found".to_owned(),
            message: format!("no library entry is registered under {key}"),
        })
}

/// The answer of [`read_library_file`]: the file's bytes, base64-coded.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LibraryFileDto {
    /// The requested root-relative path (echoed; `/`-separated).
    pub path: String,
    /// The MIME type inferred from the extension.
    pub mime: String,
    /// The file's bytes, base64-coded (`data:<mime>;base64,` prefix at
    /// the call site).
    pub data: String,
}

/// The extension's MIME type for the DTO; unknown extensions answer
/// the generic stream type (the renderer renders a placeholder).
fn mime_of(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("mp4") => "video/mp4",
        Some("m4a") => "audio/mp4",
        Some("mp3") => "audio/mpeg",
        _ => "application/octet-stream",
    }
}

impl From<LibraryError> for CommandError {
    fn from(error: LibraryError) -> Self {
        // A storage-layer failure on the read path: the disk_error
        // bucket with the full readable chain on the log side.
        Self {
            code: "disk_error".to_owned(),
            message: error.to_string(),
        }
    }
}
