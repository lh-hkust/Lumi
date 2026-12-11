//! IPC commands for the library cleanup surface (T 4.8 / FR-LB-09).
//!
//! Thin forwarding only (the `ui::organize` convention — commands do no
//! business rules): [`remove_library_entries`] and
//! [`delete_library_orphan`] hand their arguments to the
//! [`crate::storage::cleanup`] functions of the same name, on the store
//! the browse trio (`ui::library`) already serves. All SQLite and file
//! work runs through `spawn_blocking` — never a renderer thread
//! (AGENTS.md red line), which is also what keeps a fifty-entry removal
//! from freezing the UI (FR-LB-09-A2).
//!
//! Errors are [`CommandError`]s whose `code` is the cleanup error's
//! stable code (`entry_not_found`, `file_locked`, …) — the UI maps it to
//! its own `library.cleanup.errors.<code>` copy. The messages carry the
//! readable chain for the log side; no session material and no file
//! content ever rides them.

use std::sync::Arc;

use tauri::Manager;

use crate::storage::cleanup::{self, CleanupError, CleanupOutcome, OrphanDeletion};
use crate::storage::library::LibraryStore;
use crate::storage::organize::EntryKey;
use crate::ui::acquisition::CommandError;

/// Removes library entries in one transaction — single or batch — with
/// their tag / group assignments; `delete_files` decides whether their
/// files go with them (FR-LB-09: the default is to keep them).
#[tauri::command]
pub async fn remove_library_entries<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    entries: Vec<EntryKey>,
    delete_files: bool,
) -> Result<CleanupOutcome, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    tokio::task::spawn_blocking(move || cleanup::remove_entries(&library, &entries, delete_files))
        .await
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: format!("the library entry removal task failed: {error}"),
        })?
        .map_err(CommandError::from)
}

/// Deletes the unregistered files of one orphan directory (the verify
/// report's `directory`) — the FR-LB-08 report's 删除 disposal.
#[tauri::command]
pub async fn delete_library_orphan<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    directory: String,
) -> Result<OrphanDeletion, CommandError> {
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    tokio::task::spawn_blocking(move || cleanup::delete_orphan(&library, &directory))
        .await
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: format!("the orphan deletion task failed: {error}"),
        })?
        .map_err(CommandError::from)
}

impl From<CleanupError> for CommandError {
    fn from(error: CleanupError) -> Self {
        Self {
            code: error.code().to_owned(),
            message: error.to_string(),
        }
    }
}
