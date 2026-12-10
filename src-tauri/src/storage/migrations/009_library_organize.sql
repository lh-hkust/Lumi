-- 009_library_organize — the library's organization index (T U.17a /
-- FR-LB-10 作品标签 + FR-LB-11 收藏分组; domain model §1.5).
--
-- Pure SQL only: no BEGIN/COMMIT and no PRAGMA statements. The migration
-- runner wraps each script in its own transaction and records the version
-- in `schema_migrations` only after the script succeeds, so a failure
-- leaves no partial change behind (same shape as 001..008).
--
-- Tags and groups are LOGICAL VIEWS over the library, never file-system
-- structure. INV-LIB-06: organizing (tagging / grouping / renaming /
-- deleting) is a pure index operation — it changes no entry's file path,
-- appends no Manifest line, and needs no reconcile. INV-LIB-07: the two
-- dimensions stay decoupled from the directory layout — nothing in this
-- schema ever feeds the naming engine (LIB-DIR-01..03 remain the only
-- source of disk paths).
--
-- * `tag` / `group` hold the user's names. `name` is UNIQUE per kind: the
--   engine decides the `name_taken` refusal against this index, and the
--   tag filter addresses a tag by its name (FR-LB-10-A2: after a rename
--   the old name matches nothing and the new one hits every entry).
-- * `tag_entry` / `group_entry` are the many-to-many junctions, keyed by
--   the entry's INV-LIB-01 identity `(platform, work_id)` — never by
--   `library_entry.rowid`, which is not stable across a VACUUM for a table
--   whose primary key is not the rowid alias. An entry may carry many tags
--   and belong to many groups.
-- * Deleting a group or a tag removes junction rows only — the member
--   entries and their files are untouched (FR-LB-11-A1). The engine layer
--   deletes a tag/group together with its junction rows inside one
--   transaction.
-- * REFERENCES documents the junction → tag/group link (the 004/008
--   convention: SQLite enforces foreign keys only under PRAGMA
--   foreign_keys=ON, which this app does not set). The junctions carry NO
--   clause towards `library_entry`: the composite key is the reference by
--   value, and `storage::organize` owns the rule — an assignment is written
--   only for an entry that exists (a stale key is refused whole, never
--   partially applied), and every read joins `library_entry`, so an
--   assignment whose entry is gone never surfaces.
--
-- Indexes: each junction's PRIMARY KEY serves the forward lookups (a
--   tag's / group's member rows and counts); the two secondary indexes
--   serve the reverse lookups — the per-entry tag names / group ids the
--   browse DTO carries, and the EXISTS filters `query_library` composes.
-- User-scale row counts keep the single-column `(platform, work_id, …)`
-- shape enough (same ruling as migration 005).

-- `group` is an SQL keyword: every reference quotes it (`"group"`).
CREATE TABLE IF NOT EXISTS tag (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE IF NOT EXISTS tag_entry (
    tag_id   INTEGER NOT NULL REFERENCES tag(id),
    platform TEXT NOT NULL,
    work_id  TEXT NOT NULL,
    PRIMARY KEY (tag_id, platform, work_id)
);

CREATE INDEX IF NOT EXISTS idx_tag_entry_entry
    ON tag_entry (platform, work_id, tag_id);

CREATE TABLE IF NOT EXISTS "group" (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);

CREATE TABLE IF NOT EXISTS group_entry (
    group_id INTEGER NOT NULL REFERENCES "group"(id),
    platform TEXT NOT NULL,
    work_id  TEXT NOT NULL,
    PRIMARY KEY (group_id, platform, work_id)
);

CREATE INDEX IF NOT EXISTS idx_group_entry_entry
    ON group_entry (platform, work_id, group_id);
