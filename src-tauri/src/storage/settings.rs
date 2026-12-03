//! Typed key-value settings storage on the `settings` table (FR-SH-11,
//! storage side).
//!
//! [`SettingsStore`] wraps a [`Database`] and reads/writes the
//! `settings` table created by migration `001_init`. Values are stored as
//! plain TEXT with strict, typed accessors on top:
//!
//! - `get_string` / `set_string` — raw text, the IPC-facing shape;
//! - `get_i64` / `set_i64` — decimal text, parsed strictly;
//! - `get_bool` / `set_bool` — `"1"` / `"0"`, parsed strictly.
//!
//! A value that does not parse as the requested type is rejected with
//! [`DbError::TypeMismatch`] rather than coerced, so a corrupted or
//! hand-edited database fails loudly. All methods take `&self` and go
//! through the database's internal mutex, so the store is shareable as
//! Tauri managed state; callers in async contexts must still wrap the
//! calls in a blocking task (see `ui::settings`).

use std::path::Path;

use rusqlite::{params, OptionalExtension};

use super::database::{Database, DbError};

/// Upsert one setting, stamping `updated_at` on both insert and update.
const UPSERT_SQL: &str = "
INSERT INTO settings (key, value, updated_at)
VALUES (?1, ?2, strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
ON CONFLICT(key) DO UPDATE
SET value = excluded.value,
    updated_at = excluded.updated_at
";

/// Read/write access to the `settings` key-value table.
pub struct SettingsStore {
    db: Database,
}

impl SettingsStore {
    /// Wraps an already-opened database.
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    /// Opens (or creates) the database at `path`, migrates it, and returns
    /// a ready store.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DbError> {
        Ok(Self::new(Database::open(path)?))
    }

    /// Opens an in-memory store with migrations applied; test entry point.
    pub fn open_in_memory() -> Result<Self, DbError> {
        Ok(Self::new(Database::open_in_memory()?))
    }

    /// Reads one setting as raw text; `None` when the key has no value.
    pub fn get_string(&self, key: &str) -> Result<Option<String>, DbError> {
        self.db.with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    params![key],
                    |row| row.get(0),
                )
                .optional()?)
        })
    }

    /// Writes one setting, creating the key or overwriting its value.
    pub fn set_string(&self, key: &str, value: &str) -> Result<(), DbError> {
        self.db.with_conn(|conn| {
            conn.execute(UPSERT_SQL, params![key, value])?;
            Ok(())
        })
    }

    /// Reads one setting as an integer; `None` when the key has no value.
    pub fn get_i64(&self, key: &str) -> Result<Option<i64>, DbError> {
        match self.get_string(key)? {
            None => Ok(None),
            Some(text) => text.parse().map(Some).map_err(|_| DbError::TypeMismatch {
                key: key.to_owned(),
                expected: "integer",
                found: text,
            }),
        }
    }

    /// Writes one setting as decimal text.
    pub fn set_i64(&self, key: &str, value: i64) -> Result<(), DbError> {
        self.set_string(key, &value.to_string())
    }

    /// Reads one setting as a boolean; `None` when the key has no value.
    pub fn get_bool(&self, key: &str) -> Result<Option<bool>, DbError> {
        match self.get_string(key)? {
            None => Ok(None),
            Some(text) => match text.as_str() {
                "0" => Ok(Some(false)),
                "1" => Ok(Some(true)),
                _ => Err(DbError::TypeMismatch {
                    key: key.to_owned(),
                    expected: "boolean",
                    found: text,
                }),
            },
        }
    }

    /// Writes one setting as `"1"` / `"0"`.
    pub fn set_bool(&self, key: &str, value: bool) -> Result<(), DbError> {
        self.set_string(key, if value { "1" } else { "0" })
    }

    /// Removes one setting; removing a missing key is not an error.
    pub fn remove(&self, key: &str) -> Result<(), DbError> {
        self.db.with_conn(|conn| {
            conn.execute("DELETE FROM settings WHERE key = ?1", params![key])?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::test_support::temp_db;

    #[test]
    fn get_missing_key_returns_none() {
        let store = SettingsStore::open_in_memory().unwrap();
        assert_eq!(store.get_string("missing").unwrap(), None);
        assert_eq!(store.get_i64("missing").unwrap(), None);
        assert_eq!(store.get_bool("missing").unwrap(), None);
    }

    #[test]
    fn string_values_roundtrip() {
        let store = SettingsStore::open_in_memory().unwrap();
        for (key, value) in [
            ("ui.language", "zh-CN"),
            ("ui.theme", "dark"),
            ("download.template", "{date}_{title}_{id}"),
            ("empty", ""),
        ] {
            store.set_string(key, value).unwrap();
            assert_eq!(store.get_string(key).unwrap().as_deref(), Some(value));
        }
    }

    #[test]
    fn set_string_overwrites_previous_value() {
        let store = SettingsStore::open_in_memory().unwrap();
        store.set_string("ui.language", "zh-CN").unwrap();
        store.set_string("ui.language", "en-US").unwrap();
        assert_eq!(
            store.get_string("ui.language").unwrap().as_deref(),
            Some("en-US")
        );
    }

    #[test]
    fn i64_values_roundtrip() {
        for value in [0_i64, 42, -7, i64::MAX, i64::MIN] {
            let store = SettingsStore::open_in_memory().unwrap();
            store.set_i64("log.retention_days", value).unwrap();
            assert_eq!(store.get_i64("log.retention_days").unwrap(), Some(value));
        }
    }

    #[test]
    fn bool_values_roundtrip() {
        let store = SettingsStore::open_in_memory().unwrap();
        store.set_bool("notifications.enabled", true).unwrap();
        assert_eq!(store.get_bool("notifications.enabled").unwrap(), Some(true));
        store.set_bool("notifications.enabled", false).unwrap();
        assert_eq!(
            store.get_bool("notifications.enabled").unwrap(),
            Some(false)
        );
    }

    #[test]
    fn typed_setters_store_canonical_text() {
        // Typed values are stored as plain text, so raw string reads agree
        // with what the typed accessors wrote.
        let store = SettingsStore::open_in_memory().unwrap();
        store.set_i64("log.retention_days", 30).unwrap();
        assert_eq!(
            store.get_string("log.retention_days").unwrap().as_deref(),
            Some("30")
        );
        store.set_bool("notifications.enabled", true).unwrap();
        assert_eq!(
            store
                .get_string("notifications.enabled")
                .unwrap()
                .as_deref(),
            Some("1")
        );
    }

    #[test]
    fn typed_reads_reject_mismatched_values() {
        let store = SettingsStore::open_in_memory().unwrap();

        store
            .set_string("log.retention_days", "not-a-number")
            .unwrap();
        let error = store.get_i64("log.retention_days").unwrap_err();
        assert!(matches!(error, DbError::TypeMismatch { .. }));
        assert!(error.to_string().contains("integer"), "message: {error}");

        store.set_string("notifications.enabled", "maybe").unwrap();
        let error = store.get_bool("notifications.enabled").unwrap_err();
        assert!(matches!(error, DbError::TypeMismatch { .. }));
        assert!(error.to_string().contains("boolean"), "message: {error}");
    }

    #[test]
    fn remove_deletes_the_key() {
        let store = SettingsStore::open_in_memory().unwrap();
        store.set_string("ui.language", "zh-CN").unwrap();
        store.remove("ui.language").unwrap();
        assert_eq!(store.get_string("ui.language").unwrap(), None);

        // Removing a key that never existed is not an error.
        store.remove("never-existed").unwrap();
    }

    #[test]
    fn values_survive_database_reopen() {
        // FR-SH-11-A1 (storage side): write → close → reopen → same values.
        let tmp = temp_db("settings-reopen");
        {
            let store = SettingsStore::open(&tmp.path).unwrap();
            store.set_string("ui.language", "zh-CN").unwrap();
            store.set_i64("log.retention_days", 30).unwrap();
            store.set_bool("notifications.enabled", true).unwrap();
        }

        let reopened = SettingsStore::open(&tmp.path).unwrap();
        assert_eq!(
            reopened.get_string("ui.language").unwrap().as_deref(),
            Some("zh-CN")
        );
        assert_eq!(reopened.get_i64("log.retention_days").unwrap(), Some(30));
        assert_eq!(
            reopened.get_bool("notifications.enabled").unwrap(),
            Some(true)
        );
    }
}
