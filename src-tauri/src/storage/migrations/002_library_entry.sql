-- 002_library_entry — the LibraryEntry aggregate table (T 1.7,
-- FR-LB-01).
--
-- Pure SQL only: no BEGIN/COMMIT and no PRAGMA statements. The migration
-- runner wraps each script in its own transaction and records the version
-- in `schema_migrations` only after the script succeeds, so a failure
-- leaves no partial state behind.
--
-- * INV-LIB-01: `(platform, work_id)` is THE dedup key of the library —
--   the composite primary key pushes the uniqueness guarantee into the
--   storage engine itself, so racing `register_work` inserts can never
--   both win. `register_work` maps onto it with
--   `INSERT ... ON CONFLICT DO NOTHING` and reports
--   Created / Skipped / Conflict.
-- * `files` is a JSON array of `{"path","size"}` objects (serialized by
--   `storage::library`). Paths are stored RELATIVE to the library root,
--   `/`-separated, which is what keeps INV-LIB-02 (paths must live inside
--   the root) enforceable at registration time and portable across
--   machines in the Manifest projection.
-- * `raw_json` is the audit retention copy of the platform response the
--   adapter captured (WorkMeta.raw_json). It is data, never log material:
--   the storage layer wraps it in a redacted-Debug type and never renders
--   it into any log sink.
-- * `mode` / `account_id` / `run_id` are the registration-source audit
--   columns (登记来源). M1's single-work flow leaves them NULL; the batch
--   phases fill them from the run context.
-- * `external` is INV-LIB-02's import exception marker (domain model:
--   entries created by importing an external library are exempt from the
--   inside-the-root rule). Always 0 in M1 — the column exists so the
--   Phase 2+ import does not need an ALTER TABLE.
-- * `recorded_at` is the registration timestamp (RFC3339 UTC, seconds
--   precision, matching the Manifest line's `recorded_at` byte for byte —
--   `rebuild_manifest` regenerates identical lines from this column).
CREATE TABLE IF NOT EXISTS library_entry (
    platform     TEXT NOT NULL,
    work_id      TEXT NOT NULL,
    author_name  TEXT NOT NULL,
    author_id    TEXT,
    description  TEXT,
    published_at INTEGER,
    media_type   TEXT NOT NULL,
    raw_json     TEXT,
    files        TEXT NOT NULL,
    mode         TEXT,
    account_id   TEXT,
    run_id       TEXT,
    external     INTEGER NOT NULL DEFAULT 0,
    recorded_at  TEXT NOT NULL,
    PRIMARY KEY (platform, work_id)
);
