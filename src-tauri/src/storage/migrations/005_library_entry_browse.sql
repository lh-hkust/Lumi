-- 005_library_entry_browse — the T 2.8 library browse/search columns and
-- indexes (FR-LB-04/05).
--
-- Pure SQL only: no BEGIN/COMMIT and no PRAGMA statements. The migration
-- runner wraps each script in its own transaction and records the version
-- in `schema_migrations` only after the script succeeds, so a failure
-- leaves no partial state behind.
--
-- * `title` is the work's display title (the T 1.1 `WorkMeta.title` the
--   pipeline receives from the adapter) — the field FR-LB-05's keyword
--   search matches (标题/作者/描述) and the browse card renders. Additive
--   exactly like migration 003's download facts: new registrations write
--   it; rows that predate 005 hold NULL (no title was captured then, and
--   the fallback display/search still works off description + work_id).
--   Refreshable metadata deliberately outside `same_registration`, same
--   ruling as `actual_quality`.
-- * The four single-column indexes back FR-LB-04's filter facets
--   (platform / author / mode / work type). SQLite answers the filter,
--   search, and count queries with table scans comfortably inside the
--   <100ms budget at 1000 rows, but the indexes keep the filter equality
--   lookups index-backed as the library grows (千条规模依旧流畅).
-- * `rowid` (registration order) is inherent and needs no index — the
--   "最近添加" ordering (`ORDER BY rowid DESC`) and the offset pagination
--   walk it directly.
CREATE INDEX IF NOT EXISTS idx_library_entry_platform
    ON library_entry (platform);
CREATE INDEX IF NOT EXISTS idx_library_entry_author
    ON library_entry (author_id);
CREATE INDEX IF NOT EXISTS idx_library_entry_mode
    ON library_entry (mode);
CREATE INDEX IF NOT EXISTS idx_library_entry_media_type
    ON library_entry (media_type);
ALTER TABLE library_entry ADD COLUMN title TEXT;
