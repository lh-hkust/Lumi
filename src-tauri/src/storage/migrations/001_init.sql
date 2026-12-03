-- 001_init — baseline schema (T 0.3).
--
-- Pure SQL only: no BEGIN/COMMIT and no PRAGMA statements. The migration
-- runner wraps each script in its own transaction and records the version
-- in `schema_migrations` only after the script succeeds, so a failure
-- leaves no partial state behind.
--
-- `settings` is the application key-value store (FR-SH-11, storage side).
-- Values are stored as TEXT; typed reads happen in Rust
-- (`storage::settings::SettingsStore`), which parses strictly and rejects
-- mismatched values instead of coercing them.
CREATE TABLE IF NOT EXISTS settings (
    key        TEXT PRIMARY KEY,
    value      TEXT NOT NULL,
    updated_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
);
