//! Paste-history storage (T U.14 / UX-R1-08, IA §3): the smart bar's
//! recently-recognized URLs, newest first.
//!
//! Storage-shape decision (the task's read-first requirement): the
//! settings store's typed API is scalar-only over plain TEXT
//! (`get_string`/`set_string` raw text, `get_i64` decimal text,
//! `get_bool` `"1"`/`"0"`), but the raw-string face stores arbitrary
//! TEXT — so the history persists as **one JSON string value in one
//! settings row** ([`PASTE_HISTORY_SETTING_KEY`]) through the existing
//! typed API, not a new table. That keeps the task's preferred shape
//! ("one JSON value holds the array, no new-table migration") with zero
//! migration risk; a dedicated `paste_history` table would only pay off
//! for query patterns the N=10 list never needs (load-all / save-all is
//! the entire access pattern).
//!
//! The recording rules (IA §3, the task's data plane):
//!
//! - only **recognized** URLs enter (the UI layer records at the
//!   recognition-success signal — a resolved preview or author card;
//!   E1/E2 refusals never reach this module);
//! - a repeated URL **floats to the head** with a fresh timestamp
//!   (dedup by URL, newest-first order);
//! - the list caps at [`PASTE_HISTORY_LIMIT`] entries (LRU truncation —
//!   the oldest entry drops off the tail).
//!
//! Each entry records just URL + time (the incremental-principle scope:
//! no titles, no platform metadata). `at` is Unix epoch seconds and is
//! informational — the list order is the record order (LRU), not a sort
//! over `at`, so a backward clock jump never reshuffles history.
//!
//! Corrupted-row policy: [`read_paste_history`] is strict (a row that
//! does not parse as the JSON array rejects with
//! [`DbError::TypeMismatch`], the settings store's own hand-edited-row
//! stance), while [`record_paste_history`] self-heals from a corrupted
//! row (records over it) — history is a convenience layer, never a
//! blocker of the paste journey.

use serde::{Deserialize, Serialize};

use super::database::DbError;
use super::settings::SettingsStore;

/// The settings-table key holding the history's JSON value.
pub const PASTE_HISTORY_SETTING_KEY: &str = "paste.history";

/// The history's capacity (LRU truncation point, IA §3's "N=10").
pub const PASTE_HISTORY_LIMIT: usize = 10;

/// One history entry: the recognized URL and when it was recognized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasteHistoryEntry {
    /// The recognized URL (the smart bar's re-paste value).
    pub url: String,
    /// Unix epoch seconds of the recognition that recorded the URL.
    pub at: i64,
}

/// The pure recording step: dedup (same URL floats to the head with a
/// fresh timestamp), prepend, truncate to [`PASTE_HISTORY_LIMIT`].
///
/// The order is the record order (newest first), never a sort over
/// `at`. The function never sees the store — the table-driven tests in
/// this module pin its full behavior.
pub fn record_url(entries: Vec<PasteHistoryEntry>, url: &str, at: i64) -> Vec<PasteHistoryEntry> {
    let kept: Vec<PasteHistoryEntry> = entries.into_iter().filter(|e| e.url != url).collect();
    let mut next = Vec::with_capacity(kept.len() + 1);
    next.push(PasteHistoryEntry {
        url: url.to_owned(),
        at,
    });
    next.extend(kept);
    next.truncate(PASTE_HISTORY_LIMIT);
    next
}

/// Reads the history, newest first; empty when the key has no value.
///
/// Strict on a corrupted row (a value that is not the JSON array of
/// entries rejects with [`DbError::TypeMismatch`] rather than being
/// coerced to empty — the settings store's hand-edited-row stance).
pub fn read_paste_history(store: &SettingsStore) -> Result<Vec<PasteHistoryEntry>, DbError> {
    match store.get_string(PASTE_HISTORY_SETTING_KEY)? {
        None => Ok(Vec::new()),
        Some(text) => serde_json::from_str(&text).map_err(|_| DbError::TypeMismatch {
            key: PASTE_HISTORY_SETTING_KEY.to_owned(),
            expected: "paste history JSON",
            found: text,
        }),
    }
}

/// Records one recognized URL and persists the list, returning the next
/// history (the command layer's answer — no re-read needed).
///
/// A corrupted existing row self-heals: the record starts from an
/// empty history and overwrites the row, because history is a
/// convenience layer and must never block the paste journey.
pub fn record_paste_history(
    store: &SettingsStore,
    url: &str,
    at: i64,
) -> Result<Vec<PasteHistoryEntry>, DbError> {
    let current = match read_paste_history(store) {
        Ok(entries) => entries,
        Err(DbError::TypeMismatch { .. }) => Vec::new(),
        Err(error) => return Err(error),
    };
    let next = record_url(current, url, at);
    let value = serde_json::to_string(&next).map_err(|error| {
        // Unreachable in practice (the entry is a plain string + i64);
        // kept loud rather than coerced so a serialization fault never
        // silently drops history.
        DbError::TypeMismatch {
            key: PASTE_HISTORY_SETTING_KEY.to_owned(),
            expected: "serializable paste history",
            found: error.to_string(),
        }
    })?;
    store.set_string(PASTE_HISTORY_SETTING_KEY, &value)?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The recorded URL order of a history list, for table assertions.
    fn urls(entries: &[PasteHistoryEntry]) -> Vec<&str> {
        entries.iter().map(|e| e.url.as_str()).collect()
    }

    /// Drives the pure core through a record sequence.
    fn recorded(sequence: &[(&str, i64)]) -> Vec<PasteHistoryEntry> {
        let mut entries = Vec::new();
        for (url, at) in sequence {
            entries = record_url(entries, url, *at);
        }
        entries
    }

    /// One table case: its name, a record sequence, the expected newest-first URL order.
    type Case<'a> = (&'a str, Vec<(&'a str, i64)>, Vec<&'a str>);

    #[test]
    fn record_table_dedup_and_float() {
        // The U14-A1 table (part 1 — dedup): record sequence → expected
        // newest-first URL order. Covers the first record, the stacking
        // order, a mid-list float-up, and a head re-record.
        let a = "https://v.douyin.com/a/";
        let b = "https://v.douyin.com/b/";
        let c = "https://v.douyin.com/c/";
        let cases: &[Case] = &[
            (
                "first record enters an empty history",
                vec![(a, 1)],
                vec![a],
            ),
            (
                "newer records stack newest-first",
                vec![(a, 1), (b, 2), (c, 3)],
                vec![c, b, a],
            ),
            (
                "a repeated URL floats to the head",
                vec![(a, 1), (b, 2), (c, 3), (b, 4)],
                vec![b, c, a],
            ),
            (
                "re-recording the head keeps the order",
                vec![(a, 1), (b, 2), (a, 3)],
                vec![a, b],
            ),
        ];
        for (name, sequence, expected) in cases {
            assert_eq!(urls(&recorded(sequence)), *expected, "case: {name}");
        }
    }

    #[test]
    fn the_eleventh_distinct_url_drops_the_oldest() {
        // The U14-A1 table (part 2 — the LRU truncation): 11 distinct
        // URLs cap at PASTE_HISTORY_LIMIT, the oldest (u0) dropped, the
        // newest at the head.
        let mut entries = Vec::new();
        for index in 0..11_i64 {
            entries = record_url(entries, &format!("https://v.douyin.com/u{index}/"), index);
        }
        assert_eq!(entries.len(), PASTE_HISTORY_LIMIT);
        assert_eq!(entries[0].url, "https://v.douyin.com/u10/");
        assert_eq!(entries[9].url, "https://v.douyin.com/u1/");
        assert!(!entries.iter().any(|e| e.url == "https://v.douyin.com/u0/"));
    }

    #[test]
    fn a_floated_entry_carries_the_fresh_timestamp() {
        let a = "https://v.douyin.com/a/";
        let entries = recorded(&[(a, 1), ("https://v.douyin.com/b/", 2), (a, 3)]);
        assert_eq!(entries[0].url, a);
        assert_eq!(entries[0].at, 3);
        assert_eq!(entries.len(), 2);
    }

    #[test]
    fn history_json_roundtrips_through_the_settings_row() {
        // The U14-A1 settings-row shape: record through the store and
        // read back through both the typed reader and the raw string
        // (the row holds exactly one JSON array value).
        let store = SettingsStore::open_in_memory().unwrap();
        assert_eq!(
            read_paste_history(&store).unwrap(),
            Vec::<PasteHistoryEntry>::new()
        );

        let first = record_paste_history(&store, "https://v.douyin.com/a/", 1).unwrap();
        let second = record_paste_history(&store, "https://v.douyin.com/b/", 2).unwrap();
        // The record's own answer equals the follow-up read, and the
        // older entry survives below the new head.
        let read = read_paste_history(&store).unwrap();
        assert_eq!(read, second);
        assert_eq!(second[1], first[0]);

        // The raw row is the exact JSON array (the stored-value shape a
        // hand inspection or a future consumer sees).
        let raw = store
            .get_string(PASTE_HISTORY_SETTING_KEY)
            .unwrap()
            .unwrap();
        assert_eq!(
            raw,
            r#"[{"url":"https://v.douyin.com/b/","at":2},{"url":"https://v.douyin.com/a/","at":1}]"#
        );
        // And the raw value parses back through the same shape.
        let parsed: Vec<PasteHistoryEntry> = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, read);
    }

    #[test]
    fn a_corrupted_row_is_a_type_mismatch_and_self_heals() {
        let store = SettingsStore::open_in_memory().unwrap();
        store
            .set_string(PASTE_HISTORY_SETTING_KEY, "not json")
            .unwrap();
        match read_paste_history(&store) {
            Err(DbError::TypeMismatch { key, expected, .. }) => {
                assert_eq!(key, PASTE_HISTORY_SETTING_KEY);
                assert_eq!(expected, "paste history JSON");
            }
            other => panic!("expected TypeMismatch, got {other:?}"),
        }
        // The record self-heals: it starts from empty and overwrites
        // the corrupted row with valid JSON.
        let next = record_paste_history(&store, "https://v.douyin.com/a/", 7).unwrap();
        assert_eq!(urls(&next), vec!["https://v.douyin.com/a/"]);
        assert_eq!(read_paste_history(&store).unwrap(), next);
    }

    #[test]
    fn history_persists_across_store_reopens() {
        use crate::storage::test_support::temp_db;
        let db = temp_db("paste-history");
        {
            let store = SettingsStore::open(&db.path).unwrap();
            record_paste_history(&store, "https://v.douyin.com/a/", 1).unwrap();
        }
        let store = SettingsStore::open(&db.path).unwrap();
        assert_eq!(
            urls(&read_paste_history(&store).unwrap()),
            vec!["https://v.douyin.com/a/"]
        );
    }
}
