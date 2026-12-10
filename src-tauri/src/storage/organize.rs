//! Library organize — the library's two organization dimensions, tags
//! and groups (T U.17a / FR-LB-10 作品标签 + FR-LB-11 收藏分组; the
//! domain model's §1.5 整理维度).
//!
//! # Pure index operations (INV-LIB-06 / INV-LIB-07)
//!
//! Every function here writes **only** the organization index of
//! migration 009 (`tag` / `tag_entry` / `group` / `group_entry`).
//! Nothing in this module touches a `library_entry` row, a file path, the
//! naming engine, or the Manifest:
//!
//! * a tag or group assignment never moves a file (INV-LIB-07: the
//!   directory layout stays a function of LIB-DIR-01..03 alone), so
//!   organizing needs no reconcile and appends no Manifest line;
//! * deleting a group or a tag removes junction rows only — the member
//!   entries and their files stay exactly as they were (FR-LB-11-A1);
//! * the index is ordinary SQLite state: losing it loses the
//!   organization, never a work.
//!
//! # Shape
//!
//! Entries are addressed by their INV-LIB-01 identity `(platform,
//! work_id)` ([`EntryKey`]) — the junctions carry that key by value, never
//! `library_entry.rowid`. The rules the engine owns (the 009 script
//! documents why SQLite enforces none of them):
//!
//! * **Existence** — an assignment is written or removed only for entries
//!   that are in the library. A stale key (an entry removed after the UI
//!   captured its selection) refuses the whole call; nothing is applied
//!   partially.
//! * **Names** — a tag / group name is trimmed, non-empty, at most
//!   [`MAX_NAME_CHARS`] characters, free of control characters, and unique
//!   within its kind (byte-for-byte: `Trip` and `trip` are two tags).
//! * **Transactions** — every multi-row write runs in one transaction.
//! * **Reads join the entry table** — an assignment whose entry is gone
//!   never surfaces in a listing or a filter, so a damaged index can never
//!   present a work the library does not have.
//!
//! The tag/group *filters* of the browse query live with the rest of that
//! query (`storage::library::build_where`); this module is the
//! write-side and the listing side.
//!
//! All functions are blocking I/O — callers keep storage work off the
//! render thread (AGENTS.md), like every other storage operation.

use rusqlite::{params, Connection, OptionalExtension};

use crate::storage::database::DbError;
use crate::storage::library::{build_where, LibraryQuery, LibraryStore};

/// The longest tag / group name the engine accepts, in characters.
pub const MAX_NAME_CHARS: usize = 64;

/// The `group` table — an SQL keyword, so every statement quotes it. One
/// spelling for all of this module's SQL.
const GROUP_TABLE: &str = "\"group\"";

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

/// One library entry's identity — the INV-LIB-01 key the junctions carry.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EntryKey {
    /// The platform identifier.
    pub platform: String,
    /// The work's platform-side id.
    pub work_id: String,
}

/// One tag as the filter chips and the manager list it: its row id, its
/// name, and how many library entries carry it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct TagDto {
    /// The tag row's id — the stable handle for rename / delete / untag.
    pub id: i64,
    /// The tag's name (unique among tags).
    pub name: String,
    /// Library entries carrying this tag right now.
    pub entry_count: i64,
}

/// One group as the sidebar lists it: its row id, its name, and its
/// current member count.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GroupDto {
    /// The group row's id — the stable handle for every group operation
    /// and the browse query's group filter.
    pub id: i64,
    /// The group's name (unique among groups).
    pub name: String,
    /// Library entries that are members right now (0 for a fresh group).
    pub entry_count: i64,
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/// Failures of the organize operations. Every variant renders a
/// user-readable message; [`OrganizeError::code`] is the stable code the
/// UI maps to its own copy (the `errors.<code>` convention).
#[derive(Debug, thiserror::Error)]
pub enum OrganizeError {
    /// A SQLite failure.
    #[error(transparent)]
    Db(#[from] DbError),

    /// The call names an entry the library does not have — the selection
    /// went stale (the entry was removed after the UI captured it).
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

    /// The call names a tag that does not exist (deleted meanwhile).
    #[error("there is no tag with id {tag_id}")]
    TagNotFound {
        /// The unknown tag id.
        tag_id: i64,
    },

    /// The call names a group that does not exist (deleted meanwhile).
    #[error("there is no group with id {group_id}")]
    GroupNotFound {
        /// The unknown group id.
        group_id: i64,
    },

    /// A mutation was asked to apply to no entry at all.
    #[error("an organize operation needs at least one selected entry")]
    EmptySelection,

    /// The name is empty once trimmed.
    #[error("a {kind} name cannot be empty or whitespace")]
    NameEmpty {
        /// `tag` or `group`.
        kind: &'static str,
    },

    /// Another tag / group of the same kind already carries the name.
    #[error("a {kind} named {name:?} already exists")]
    NameTaken {
        /// `tag` or `group`.
        kind: &'static str,
        /// The taken name.
        name: String,
    },

    /// The name is longer than [`MAX_NAME_CHARS`].
    #[error("a {kind} name is limited to {max} characters; the given name has {len}")]
    NameTooLong {
        /// `tag` or `group`.
        kind: &'static str,
        /// The rejected name's length.
        len: usize,
        /// The limit ([`MAX_NAME_CHARS`]).
        max: usize,
    },

    /// The name contains a control character.
    #[error("a {kind} name cannot contain control characters")]
    NameInvalid {
        /// `tag` or `group`.
        kind: &'static str,
    },
}

impl OrganizeError {
    /// The stable error code — the suffix of the UI's
    /// `library.organize.errors.<code>` key.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Db(_) => "disk_error",
            Self::EntryNotFound { .. } => "entry_not_found",
            Self::TagNotFound { .. } => "tag_not_found",
            Self::GroupNotFound { .. } => "group_not_found",
            Self::EmptySelection => "empty_selection",
            Self::NameEmpty { .. } => "name_empty",
            Self::NameTaken { .. } => "name_taken",
            Self::NameTooLong { .. } => "name_too_long",
            Self::NameInvalid { .. } => "name_invalid",
        }
    }
}

// ---------------------------------------------------------------------------
// The listings
// ---------------------------------------------------------------------------

/// Every tag with at least one library entry carrying it, ascending by
/// name. A tag whose last assignment was removed is gone (see
/// [`untag_entries`]), so the list holds no empty tags.
pub fn list_tags(store: &LibraryStore) -> Result<Vec<TagDto>, OrganizeError> {
    store.with_connection(|conn| Ok(list_tags_on(conn).map_err(DbError::Query)?))
}

/// Every group, in creation order, with its live member count. Unlike a
/// tag, a group may legitimately be empty (created ahead of its members,
/// or emptied by removing them), so it stays listed with a count of 0.
pub fn list_groups(store: &LibraryStore) -> Result<Vec<GroupDto>, OrganizeError> {
    store.with_connection(|conn| Ok(list_groups_on(conn).map_err(DbError::Query)?))
}

/// One entry's organize dimensions — for any set of keys.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct EntryOrganizeDto {
    /// The platform identifier.
    pub platform: String,
    /// The work's platform-side id.
    pub work_id: String,
    /// The tag names the entry carries, ascending.
    pub tags: Vec<String>,
    /// The ids of the groups the entry belongs to, ascending.
    pub groups: Vec<i64>,
}

/// The tags and groups of the listed entries — the membership state the
/// tag / group dialogs show for a selection, including entries the grid
/// has not loaded (a "select every match" selection). The answer holds
/// one row per distinct key, in the caller's order; a key the library
/// does not have answers with empty dimensions here (the mutation is
/// what refuses a stale key).
pub fn describe_entries(
    store: &LibraryStore,
    keys: &[EntryKey],
) -> Result<Vec<EntryOrganizeDto>, OrganizeError> {
    store.with_connection(|conn| -> Result<Vec<EntryOrganizeDto>, OrganizeError> {
        // The distinct keys in the caller's order — the answer's rows.
        let mut described: Vec<EntryOrganizeDto> = Vec::with_capacity(keys.len());
        for key in keys {
            let known = described
                .iter()
                .any(|row| row.platform == key.platform && row.work_id == key.work_id);
            if !known {
                described.push(EntryOrganizeDto {
                    platform: key.platform.clone(),
                    work_id: key.work_id.clone(),
                    tags: Vec::new(),
                    groups: Vec::new(),
                });
            }
        }
        if described.is_empty() {
            return Ok(described);
        }

        // The requested keys ride a VALUES list — two bound parameters
        // per key, so no user text ever reaches the SQL text itself.
        let rows = vec!["(?, ?)"; described.len()].join(", ");
        let mut flat: Vec<&str> = Vec::with_capacity(described.len() * 2);
        for row in &described {
            flat.push(&row.platform);
            flat.push(&row.work_id);
        }
        // The CTE leads each statement: the requested keys first, then
        // the joins against them.
        let with_requested = format!("WITH requested(platform, work_id) AS (VALUES {rows})");

        let mut statement = conn
            .prepare(&format!(
                "{with_requested} \
                 SELECT te.platform, te.work_id, t.name FROM tag_entry te \
                 JOIN tag t ON t.id = te.tag_id \
                 JOIN requested r ON r.platform = te.platform AND r.work_id = te.work_id \
                 ORDER BY t.name"
            ))
            .map_err(DbError::Query)?;
        let tagged = statement
            .query_map(rusqlite::params_from_iter(flat.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(DbError::Query)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::Query)?;
        let mut statement = conn
            .prepare(&format!(
                "{with_requested} \
                 SELECT ge.platform, ge.work_id, ge.group_id FROM group_entry ge \
                 JOIN requested r ON r.platform = ge.platform AND r.work_id = ge.work_id \
                 ORDER BY ge.group_id"
            ))
            .map_err(DbError::Query)?;
        let grouped = statement
            .query_map(rusqlite::params_from_iter(flat.iter()), |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(DbError::Query)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::Query)?;

        for (platform, work_id, name) in tagged {
            if let Some(row) = described
                .iter_mut()
                .find(|row| row.platform == platform && row.work_id == work_id)
            {
                row.tags.push(name);
            }
        }
        for (platform, work_id, group_id) in grouped {
            if let Some(row) = described
                .iter_mut()
                .find(|row| row.platform == platform && row.work_id == work_id)
            {
                row.groups.push(group_id);
            }
        }
        Ok(described)
    })
}

/// Every entry key matching the browse query, newest registration first —
/// the organize mode's "select every match" source. Same WHERE plan as
/// [`LibraryStore::query_library`], so the keys are exactly the entries
/// the grid is counting.
pub fn query_library_keys(
    store: &LibraryStore,
    query: &LibraryQuery,
) -> Result<Vec<EntryKey>, OrganizeError> {
    store.with_connection(|conn| -> Result<Vec<EntryKey>, OrganizeError> {
        let query = query.sanitized();
        let (where_sql, values) = build_where(&query);
        let mut statement = conn
            .prepare(&format!(
                "SELECT platform, work_id FROM library_entry{where_sql} ORDER BY rowid DESC"
            ))
            .map_err(DbError::Query)?;
        let keys = statement
            .query_map(rusqlite::params_from_iter(values.iter()), |row| {
                Ok(EntryKey {
                    platform: row.get(0)?,
                    work_id: row.get(1)?,
                })
            })
            .map_err(DbError::Query)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::Query)?;
        Ok(keys)
    })
}

// ---------------------------------------------------------------------------
// Tags (FR-LB-10)
// ---------------------------------------------------------------------------

/// Puts the tag `name` on every listed entry, creating the tag on first
/// use (find-or-create by name). Answers the tag with its fresh count.
///
/// Idempotent per entry: an entry that already carries the tag is left
/// as it is.
pub fn tag_entries(
    store: &LibraryStore,
    name: &str,
    entries: &[EntryKey],
) -> Result<TagDto, OrganizeError> {
    let name = validated_name(name, Kind::Tag)?;
    require_selection(entries)?;
    store.with_connection(|conn| {
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        require_entries(&transaction, entries)?;
        let tag_id = find_or_create_tag(&transaction, &name)?;
        for key in entries {
            transaction
                .execute(
                    "INSERT OR IGNORE INTO tag_entry (tag_id, platform, work_id) \
                     VALUES (?1, ?2, ?3)",
                    params![tag_id, key.platform, key.work_id],
                )
                .map_err(DbError::Query)?;
        }
        let tag = tag_by_id(&transaction, tag_id)?.ok_or(OrganizeError::TagNotFound { tag_id })?;
        transaction.commit().map_err(DbError::Query)?;
        Ok(tag)
    })
}

/// Takes the tag off every listed entry. A tag left without a single
/// assignment is deleted — an empty tag is not a thing the library keeps.
pub fn untag_entries(
    store: &LibraryStore,
    tag_id: i64,
    entries: &[EntryKey],
) -> Result<(), OrganizeError> {
    require_selection(entries)?;
    store.with_connection(|conn| {
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        require_tag(&transaction, tag_id)?;
        require_entries(&transaction, entries)?;
        for key in entries {
            transaction
                .execute(
                    "DELETE FROM tag_entry WHERE tag_id = ?1 AND platform = ?2 AND work_id = ?3",
                    params![tag_id, key.platform, key.work_id],
                )
                .map_err(DbError::Query)?;
        }
        prune_empty_tag(&transaction, tag_id)?;
        transaction.commit().map_err(DbError::Query)?;
        Ok(())
    })
}

/// Renames the tag. Every assignment follows the row (the junctions hold
/// the tag id, not its name), so all entries keep the tag under the new
/// name and the old name stops matching anything (FR-LB-10-A2).
pub fn rename_tag(
    store: &LibraryStore,
    tag_id: i64,
    new_name: &str,
) -> Result<TagDto, OrganizeError> {
    let name = validated_name(new_name, Kind::Tag)?;
    store.with_connection(|conn| {
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        require_tag(&transaction, tag_id)?;
        require_name_free(&transaction, Kind::Tag, Some(tag_id), &name)?;
        transaction
            .execute(
                "UPDATE tag SET name = ?1 WHERE id = ?2",
                params![name, tag_id],
            )
            .map_err(DbError::Query)?;
        let tag = tag_by_id(&transaction, tag_id)?.ok_or(OrganizeError::TagNotFound { tag_id })?;
        transaction.commit().map_err(DbError::Query)?;
        Ok(tag)
    })
}

/// Deletes the tag together with every assignment of it. The entries that
/// carried it and their files are not touched (INV-LIB-06).
pub fn delete_tag(store: &LibraryStore, tag_id: i64) -> Result<(), OrganizeError> {
    store.with_connection(|conn| {
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        require_tag(&transaction, tag_id)?;
        transaction
            .execute("DELETE FROM tag_entry WHERE tag_id = ?1", params![tag_id])
            .map_err(DbError::Query)?;
        transaction
            .execute("DELETE FROM tag WHERE id = ?1", params![tag_id])
            .map_err(DbError::Query)?;
        transaction.commit().map_err(DbError::Query)?;
        Ok(())
    })
}

// ---------------------------------------------------------------------------
// Groups (FR-LB-11)
// ---------------------------------------------------------------------------

/// Creates an empty group. Answered with its id — the browse filter's and
/// the membership operations' handle.
pub fn create_group(store: &LibraryStore, name: &str) -> Result<GroupDto, OrganizeError> {
    let name = validated_name(name, Kind::Group)?;
    store.with_connection(|conn| {
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        require_name_free(&transaction, Kind::Group, None, &name)?;
        transaction
            .execute(
                &format!("INSERT INTO {GROUP_TABLE} (name) VALUES (?1)"),
                params![name],
            )
            .map_err(DbError::Query)?;
        let group_id = transaction.last_insert_rowid();
        let group = group_by_id(&transaction, group_id)?
            .ok_or(OrganizeError::GroupNotFound { group_id })?;
        transaction.commit().map_err(DbError::Query)?;
        Ok(group)
    })
}

/// Renames the group; membership follows the row id.
pub fn rename_group(
    store: &LibraryStore,
    group_id: i64,
    new_name: &str,
) -> Result<GroupDto, OrganizeError> {
    let name = validated_name(new_name, Kind::Group)?;
    store.with_connection(|conn| {
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        require_group(&transaction, group_id)?;
        require_name_free(&transaction, Kind::Group, Some(group_id), &name)?;
        transaction
            .execute(
                &format!("UPDATE {GROUP_TABLE} SET name = ?1 WHERE id = ?2"),
                params![name, group_id],
            )
            .map_err(DbError::Query)?;
        let group = group_by_id(&transaction, group_id)?
            .ok_or(OrganizeError::GroupNotFound { group_id })?;
        transaction.commit().map_err(DbError::Query)?;
        Ok(group)
    })
}

/// Deletes the group together with its membership rows — and nothing
/// else: every member entry stays in the library with its files, and
/// stays in any other group it belongs to (FR-LB-11-A1).
pub fn delete_group(store: &LibraryStore, group_id: i64) -> Result<(), OrganizeError> {
    store.with_connection(|conn| {
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        require_group(&transaction, group_id)?;
        transaction
            .execute(
                "DELETE FROM group_entry WHERE group_id = ?1",
                params![group_id],
            )
            .map_err(DbError::Query)?;
        transaction
            .execute(
                &format!("DELETE FROM {GROUP_TABLE} WHERE id = ?1"),
                params![group_id],
            )
            .map_err(DbError::Query)?;
        transaction.commit().map_err(DbError::Query)?;
        Ok(())
    })
}

/// Adds every listed entry to the group (idempotent per entry). An entry
/// may belong to any number of groups.
pub fn add_entries_to_group(
    store: &LibraryStore,
    group_id: i64,
    entries: &[EntryKey],
) -> Result<GroupDto, OrganizeError> {
    require_selection(entries)?;
    store.with_connection(|conn| {
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        require_group(&transaction, group_id)?;
        require_entries(&transaction, entries)?;
        for key in entries {
            transaction
                .execute(
                    "INSERT OR IGNORE INTO group_entry (group_id, platform, work_id) \
                     VALUES (?1, ?2, ?3)",
                    params![group_id, key.platform, key.work_id],
                )
                .map_err(DbError::Query)?;
        }
        let group = group_by_id(&transaction, group_id)?
            .ok_or(OrganizeError::GroupNotFound { group_id })?;
        transaction.commit().map_err(DbError::Query)?;
        Ok(group)
    })
}

/// Takes every listed entry out of the group. The group itself stays —
/// possibly empty.
pub fn remove_entries_from_group(
    store: &LibraryStore,
    group_id: i64,
    entries: &[EntryKey],
) -> Result<GroupDto, OrganizeError> {
    require_selection(entries)?;
    store.with_connection(|conn| {
        let transaction = conn.unchecked_transaction().map_err(DbError::Query)?;
        require_group(&transaction, group_id)?;
        require_entries(&transaction, entries)?;
        for key in entries {
            transaction
                .execute(
                    "DELETE FROM group_entry \
                     WHERE group_id = ?1 AND platform = ?2 AND work_id = ?3",
                    params![group_id, key.platform, key.work_id],
                )
                .map_err(DbError::Query)?;
        }
        let group = group_by_id(&transaction, group_id)?
            .ok_or(OrganizeError::GroupNotFound { group_id })?;
        transaction.commit().map_err(DbError::Query)?;
        Ok(group)
    })
}

// ---------------------------------------------------------------------------
// Internals
// ---------------------------------------------------------------------------

/// The two organization dimensions, as the engine-side helpers name them:
/// the word the error messages use and the table the name lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tag,
    Group,
}

impl Kind {
    /// The error messages' word for this dimension.
    fn word(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::Group => "group",
        }
    }

    /// The table holding this dimension's names.
    fn table(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::Group => GROUP_TABLE,
        }
    }
}

/// Trims and validates a tag / group name.
fn validated_name(raw: &str, kind: Kind) -> Result<String, OrganizeError> {
    let kind_word = kind.word();
    let name = raw.trim();
    if name.is_empty() {
        return Err(OrganizeError::NameEmpty { kind: kind_word });
    }
    let len = name.chars().count();
    if len > MAX_NAME_CHARS {
        return Err(OrganizeError::NameTooLong {
            kind: kind_word,
            len,
            max: MAX_NAME_CHARS,
        });
    }
    if name.chars().any(char::is_control) {
        return Err(OrganizeError::NameInvalid { kind: kind_word });
    }
    Ok(name.to_owned())
}

/// A mutation needs something to act on.
fn require_selection(entries: &[EntryKey]) -> Result<(), OrganizeError> {
    if entries.is_empty() {
        return Err(OrganizeError::EmptySelection);
    }
    Ok(())
}

/// Refuses the call unless every listed entry is in the library — the
/// first missing key is the one reported, in the caller's order.
fn require_entries(conn: &Connection, entries: &[EntryKey]) -> Result<(), OrganizeError> {
    for key in entries {
        let present: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM library_entry \
                 WHERE platform = ?1 AND work_id = ?2)",
                params![key.platform, key.work_id],
                |row| row.get(0),
            )
            .map_err(DbError::Query)?;
        if !present {
            return Err(OrganizeError::EntryNotFound {
                platform: key.platform.clone(),
                work_id: key.work_id.clone(),
            });
        }
    }
    Ok(())
}

/// The tag row's id for `name`, inserting the row when it does not exist
/// yet. Callers hold the transaction.
fn find_or_create_tag(conn: &Connection, name: &str) -> Result<i64, OrganizeError> {
    let existing: Option<i64> = conn
        .query_row("SELECT id FROM tag WHERE name = ?1", params![name], |row| {
            row.get(0)
        })
        .optional()
        .map_err(DbError::Query)?;
    if let Some(tag_id) = existing {
        return Ok(tag_id);
    }
    conn.execute("INSERT INTO tag (name) VALUES (?1)", params![name])
        .map_err(DbError::Query)?;
    Ok(conn.last_insert_rowid())
}

fn require_tag(conn: &Connection, tag_id: i64) -> Result<(), OrganizeError> {
    let present: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tag WHERE id = ?1)",
            params![tag_id],
            |row| row.get(0),
        )
        .map_err(DbError::Query)?;
    if present {
        Ok(())
    } else {
        Err(OrganizeError::TagNotFound { tag_id })
    }
}

fn require_group(conn: &Connection, group_id: i64) -> Result<(), OrganizeError> {
    let present: bool = conn
        .query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM {GROUP_TABLE} WHERE id = ?1)"),
            params![group_id],
            |row| row.get(0),
        )
        .map_err(DbError::Query)?;
    if present {
        Ok(())
    } else {
        Err(OrganizeError::GroupNotFound { group_id })
    }
}

/// Refuses `name` when another row of the same kind already carries it.
/// `own_id` is the row being renamed (excluded from the check, so
/// re-entering a row's own name is not a conflict); `None` for a creation.
fn require_name_free(
    conn: &Connection,
    kind: Kind,
    own_id: Option<i64>,
    name: &str,
) -> Result<(), OrganizeError> {
    // A creation has no own row: a sentinel no real id equals
    // (SQLite rowids never go below 0 in practice).
    let taken: bool = conn
        .query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM {} WHERE name = ?1 AND id != ?2)",
                kind.table()
            ),
            params![name, own_id.unwrap_or(-1)],
            |row| row.get(0),
        )
        .map_err(DbError::Query)?;
    if taken {
        return Err(OrganizeError::NameTaken {
            kind: kind.word(),
            name: name.to_owned(),
        });
    }
    Ok(())
}

/// Deletes the tag when no assignment is left (`None` when it is already
/// gone — the caller's transaction still holds its own rules).
fn prune_empty_tag(conn: &Connection, tag_id: i64) -> Result<(), OrganizeError> {
    conn.execute(
        "DELETE FROM tag WHERE id = ?1 \
         AND NOT EXISTS (SELECT 1 FROM tag_entry WHERE tag_id = ?1)",
        params![tag_id],
    )
    .map_err(DbError::Query)?;
    Ok(())
}

/// The tag with its live entry count (`None` when the row is absent).
fn tag_by_id(conn: &Connection, tag_id: i64) -> Result<Option<TagDto>, OrganizeError> {
    conn.query_row(
        "SELECT t.id, t.name, COUNT(e.platform) \
         FROM tag t \
         LEFT JOIN tag_entry te ON te.tag_id = t.id \
         LEFT JOIN library_entry e ON e.platform = te.platform AND e.work_id = te.work_id \
         WHERE t.id = ?1 GROUP BY t.id",
        params![tag_id],
        tag_row,
    )
    .optional()
    .map_err(DbError::Query)
    .map_err(OrganizeError::from)
}

/// The group with its live member count (`None` when the row is absent).
fn group_by_id(conn: &Connection, group_id: i64) -> Result<Option<GroupDto>, OrganizeError> {
    conn.query_row(
        &format!(
            "SELECT g.id, g.name, COUNT(e.platform) \
             FROM {GROUP_TABLE} g \
             LEFT JOIN group_entry ge ON ge.group_id = g.id \
             LEFT JOIN library_entry e ON e.platform = ge.platform AND e.work_id = ge.work_id \
             WHERE g.id = ?1 GROUP BY g.id"
        ),
        params![group_id],
        group_row,
    )
    .optional()
    .map_err(DbError::Query)
    .map_err(OrganizeError::from)
}

fn list_tags_on(conn: &Connection) -> rusqlite::Result<Vec<TagDto>> {
    // Inner joins: a tag is listed for the entries that carry it, so a
    // dangling assignment (its entry gone) neither lists the tag nor
    // pads its count.
    let mut statement = conn.prepare(
        "SELECT t.id, t.name, COUNT(*) \
         FROM tag t \
         JOIN tag_entry te ON te.tag_id = t.id \
         JOIN library_entry e ON e.platform = te.platform AND e.work_id = te.work_id \
         GROUP BY t.id ORDER BY t.name",
    )?;
    let tags = statement
        .query_map([], tag_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tags)
}

fn list_groups_on(conn: &Connection) -> rusqlite::Result<Vec<GroupDto>> {
    // Left joins: an empty group stays listed (count 0); only members
    // that are library entries count.
    let mut statement = conn.prepare(&format!(
        "SELECT g.id, g.name, COUNT(e.platform) \
         FROM {GROUP_TABLE} g \
         LEFT JOIN group_entry ge ON ge.group_id = g.id \
         LEFT JOIN library_entry e ON e.platform = ge.platform AND e.work_id = ge.work_id \
         GROUP BY g.id ORDER BY g.id"
    ))?;
    let groups = statement
        .query_map([], group_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(groups)
}

fn tag_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TagDto> {
    Ok(TagDto {
        id: row.get(0)?,
        name: row.get(1)?,
        entry_count: row.get(2)?,
    })
}

fn group_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<GroupDto> {
    Ok(GroupDto {
        id: row.get(0)?,
        name: row.get(1)?,
        entry_count: row.get(2)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::temp_dir;

    /// An in-memory store over a temp library root.
    fn store() -> (crate::storage::test_support::TempDir, LibraryStore) {
        let tmp = temp_dir("organize-unit");
        let store = LibraryStore::new(
            crate::storage::database::Database::open_in_memory().unwrap(),
            tmp.path.clone(),
        )
        .unwrap();
        (tmp, store)
    }

    fn key(platform: &str, work_id: &str) -> EntryKey {
        EntryKey {
            platform: platform.to_owned(),
            work_id: work_id.to_owned(),
        }
    }

    #[test]
    fn empty_library_lists_no_tags_and_no_groups() {
        let (_tmp, store) = store();
        assert!(list_tags(&store).unwrap().is_empty());
        assert!(list_groups(&store).unwrap().is_empty());
        assert!(query_library_keys(&store, &empty_query())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn names_are_trimmed_validated_and_unique_per_kind() {
        let (_tmp, store) = store();
        // Whitespace is trimmed on both sides; the stored name is the
        // trimmed form.
        let group = create_group(&store, "  旅行合集 \t").unwrap();
        assert_eq!(group.name, "旅行合集");
        assert_eq!(group.entry_count, 0);

        // The same name is taken for a second group, and for another
        // group's rename — both refused with the stable code.
        assert_eq!(
            create_group(&store, "旅行合集").unwrap_err().code(),
            "name_taken"
        );
        let other = create_group(&store, "夜市").unwrap();
        assert!(matches!(
            rename_group(&store, other.id, "旅行合集").unwrap_err(),
            OrganizeError::NameTaken { .. }
        ));

        // Re-entering a group's own name is not a conflict.
        assert_eq!(
            rename_group(&store, group.id, " 旅行合集 ").unwrap().name,
            "旅行合集"
        );

        // The empty / blank name is refused for both kinds.
        assert!(matches!(
            create_group(&store, "   ").unwrap_err(),
            OrganizeError::NameEmpty { kind: "group" }
        ));
    }

    #[test]
    fn names_longer_than_the_limit_or_holding_control_characters_are_refused() {
        let (_tmp, store) = store();
        let too_long: String = "标".repeat(MAX_NAME_CHARS + 1);
        let error = create_group(&store, &too_long).unwrap_err();
        assert!(matches!(
            error,
            OrganizeError::NameTooLong {
                len,
                max: MAX_NAME_CHARS,
                ..
            } if len == MAX_NAME_CHARS + 1
        ));
        // Exactly at the limit is accepted (the limit is inclusive).
        let at_limit: String = "标".repeat(MAX_NAME_CHARS);
        assert_eq!(create_group(&store, &at_limit).unwrap().name, at_limit);

        let error = create_group(&store, "旅行\u{7}合集").unwrap_err();
        assert!(matches!(
            error,
            OrganizeError::NameInvalid { kind: "group" }
        ));
    }

    #[test]
    fn an_empty_selection_is_refused_before_any_write() {
        let (_tmp, store) = store();
        let error = tag_entries(&store, "灵感", &[]).unwrap_err();
        assert!(matches!(error, OrganizeError::EmptySelection));
        // Nothing was created: the refused call applied no partial state.
        assert!(list_tags(&store).unwrap().is_empty());
        assert!(!tag_by_id_exists(&store, "灵感"));
    }

    #[test]
    fn a_stale_entry_key_refuses_the_whole_call() {
        let (_tmp, store) = store();
        // No entry `douyin/w-missing` exists in this store.
        let error = tag_entries(&store, "灵感", &[key("douyin", "w-missing")]).unwrap_err();
        assert!(matches!(error, OrganizeError::EntryNotFound { .. }));
        // All-or-nothing: the refused batch created no tag row.
        assert!(list_tags(&store).unwrap().is_empty());
    }

    #[test]
    fn describing_keys_answers_one_row_per_distinct_key() {
        let (_tmp, store) = store();
        // No tag or group exists yet: every key answers with empty
        // dimensions, once, in the caller's order (duplicates collapse).
        let described = describe_entries(
            &store,
            &[
                key("douyin", "w1"),
                key("tiktok", "w9"),
                key("douyin", "w1"),
            ],
        )
        .unwrap();
        assert_eq!(
            described
                .iter()
                .map(|row| row.work_id.as_str())
                .collect::<Vec<_>>(),
            vec!["w1", "w9"]
        );
        assert!(described
            .iter()
            .all(|row| row.tags.is_empty() && row.groups.is_empty()));
        // An empty request is an empty answer.
        assert!(describe_entries(&store, &[]).unwrap().is_empty());
    }

    #[test]
    fn unknown_tag_and_group_ids_are_refused() {
        let (_tmp, store) = store();
        let error = delete_tag(&store, 424_242).unwrap_err();
        assert!(matches!(
            error,
            OrganizeError::TagNotFound { tag_id: 424_242 }
        ));
        let error = delete_group(&store, 424_242).unwrap_err();
        assert!(matches!(
            error,
            OrganizeError::GroupNotFound { group_id: 424_242 }
        ));
    }

    fn tag_by_id_exists(store: &LibraryStore, name: &str) -> bool {
        store
            .with_connection(|conn| -> Result<bool, OrganizeError> {
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM tag WHERE name = ?1)",
                    params![name],
                    |row| row.get::<_, bool>(0),
                )
                .map_err(|source| OrganizeError::Db(DbError::Query(source)))
            })
            .unwrap()
    }

    fn empty_query() -> LibraryQuery {
        LibraryQuery {
            platform: None,
            author_id: None,
            mode: None,
            media_type: None,
            search: None,
            tags: Vec::new(),
            tag_match: None,
            group_id: None,
            offset: 0,
            limit: 1,
        }
    }
}
