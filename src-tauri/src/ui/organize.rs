//! IPC commands for the library organize surface (T U.17a / FR-LB-10 +
//! FR-LB-11).
//!
//! Thin forwarding only (context map: Shell → library is an open-host
//! service — commands do no business rules): every command hands its
//! arguments to the [`crate::storage::organize`] function of the same
//! name, on the store the browse trio (`ui::library`) already serves.
//! All SQLite work runs through `spawn_blocking` — never a renderer
//! thread (AGENTS.md red line).
//!
//! Organizing is a pure index operation (INV-LIB-06): no command here
//! moves a file, appends a Manifest line, or triggers a reconcile.
//!
//! Errors are [`CommandError`]s whose `code` is the organize error's
//! stable code (`entry_not_found`, `name_taken`, …) — the UI maps it to
//! its own `library.organize.errors.<code>` copy. The messages carry the
//! readable chain for the log side.

use std::sync::Arc;

use tauri::Manager;

use crate::storage::library::{LibraryQuery, LibraryStore};
use crate::storage::organize::{self, EntryKey, EntryOrganizeDto, GroupDto, OrganizeError, TagDto};
use crate::ui::acquisition::CommandError;

/// Runs one organize job on the blocking pool against the managed store.
async fn blocking<R, T, F>(
    app: &tauri::AppHandle<R>,
    task: &'static str,
    job: F,
) -> Result<T, CommandError>
where
    R: tauri::Runtime,
    T: Send + 'static,
    F: FnOnce(&LibraryStore) -> Result<T, OrganizeError> + Send + 'static,
{
    let library = Arc::clone(app.state::<Arc<LibraryStore>>().inner());
    tokio::task::spawn_blocking(move || job(&library))
        .await
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: format!("the library {task} task failed: {error}"),
        })?
        .map_err(CommandError::from)
}

/// Every tag with its live entry count (the filter chips and the
/// manager list).
#[tauri::command]
pub async fn list_library_tags<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<Vec<TagDto>, CommandError> {
    blocking(&app, "tag listing", organize::list_tags).await
}

/// Every group with its live member count (the sidebar).
#[tauri::command]
pub async fn list_library_groups<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<Vec<GroupDto>, CommandError> {
    blocking(&app, "group listing", organize::list_groups).await
}

/// The tags and groups of the listed entries — the membership state the
/// tag / group dialogs show for a selection (any keys, loaded or not).
#[tauri::command]
pub async fn describe_library_entries<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    entries: Vec<EntryKey>,
) -> Result<Vec<EntryOrganizeDto>, CommandError> {
    blocking(&app, "entry description", move |store| {
        organize::describe_entries(store, &entries)
    })
    .await
}

/// Puts the tag `name` on every listed entry (creating the tag on first
/// use); answers the tag with its fresh count.
#[tauri::command]
pub async fn tag_library_entries<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    name: String,
    entries: Vec<EntryKey>,
) -> Result<TagDto, CommandError> {
    blocking(&app, "tagging", move |store| {
        organize::tag_entries(store, &name, &entries)
    })
    .await
}

/// Takes the tag off every listed entry.
#[tauri::command]
pub async fn untag_library_entries<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    tag_id: i64,
    entries: Vec<EntryKey>,
) -> Result<(), CommandError> {
    blocking(&app, "untagging", move |store| {
        organize::untag_entries(store, tag_id, &entries)
    })
    .await
}

/// Renames the tag; every entry carrying it keeps it under the new name.
#[tauri::command]
pub async fn rename_library_tag<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    tag_id: i64,
    new_name: String,
) -> Result<TagDto, CommandError> {
    blocking(&app, "tag rename", move |store| {
        organize::rename_tag(store, tag_id, &new_name)
    })
    .await
}

/// Deletes the tag and every assignment of it; entries and files stay.
#[tauri::command]
pub async fn delete_library_tag<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    tag_id: i64,
) -> Result<(), CommandError> {
    blocking(&app, "tag delete", move |store| {
        organize::delete_tag(store, tag_id)
    })
    .await
}

/// Creates an empty group; answers it with its id.
#[tauri::command]
pub async fn create_library_group<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    name: String,
) -> Result<GroupDto, CommandError> {
    blocking(&app, "group create", move |store| {
        organize::create_group(store, &name)
    })
    .await
}

/// Renames the group; membership follows the row id.
#[tauri::command]
pub async fn rename_library_group<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    group_id: i64,
    new_name: String,
) -> Result<GroupDto, CommandError> {
    blocking(&app, "group rename", move |store| {
        organize::rename_group(store, group_id, &new_name)
    })
    .await
}

/// Deletes the group and its membership rows — every member entry and
/// file stays (FR-LB-11-A1).
#[tauri::command]
pub async fn delete_library_group<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    group_id: i64,
) -> Result<(), CommandError> {
    blocking(&app, "group delete", move |store| {
        organize::delete_group(store, group_id)
    })
    .await
}

/// Adds every listed entry to the group.
#[tauri::command]
pub async fn add_library_entries_to_group<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    group_id: i64,
    entries: Vec<EntryKey>,
) -> Result<GroupDto, CommandError> {
    blocking(&app, "group add", move |store| {
        organize::add_entries_to_group(store, group_id, &entries)
    })
    .await
}

/// Takes every listed entry out of the group (the group itself stays).
#[tauri::command]
pub async fn remove_library_entries_from_group<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    group_id: i64,
    entries: Vec<EntryKey>,
) -> Result<GroupDto, CommandError> {
    blocking(&app, "group remove", move |store| {
        organize::remove_entries_from_group(store, group_id, &entries)
    })
    .await
}

/// Every entry key matching the browse query — the organize mode's
/// "select every match" source (same filters as the grid).
#[tauri::command]
pub async fn query_library_keys<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    query: LibraryQuery,
) -> Result<Vec<EntryKey>, CommandError> {
    blocking(&app, "key listing", move |store| {
        organize::query_library_keys(store, &query)
    })
    .await
}

impl From<OrganizeError> for CommandError {
    fn from(error: OrganizeError) -> Self {
        Self {
            code: error.code().to_owned(),
            message: error.to_string(),
        }
    }
}
