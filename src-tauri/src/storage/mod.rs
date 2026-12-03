//! Storage layer: SQLite database, Manifest JSONL append log, and file
//! management for the library on disk.
//!
//! The library is three layers: SQLite records + Manifest JSONL + media
//! files (see `docs/explanation/data-model.md`). T 0.3 lands the SQLite
//! bootstrap, the versioned migration runner, and the settings key-value
//! store; the Manifest JSONL and file-management layers wire up in
//! Phase 1–2.
//!
//! T 1.5 lands the streaming downloader under `download/` — the
//! `.part` + atomic-rename file lifecycle of INV-LIB-05 up to (and
//! including) the rename; `file_manager` is its public re-export
//! surface.
//!
//! T 1.6 lands the naming template engine (`naming`, FR-LB-02): the pure
//! config + metadata → directory-path function behind LIB-DIR-01/02/03
//! — template variable whitelist, component sanitization, id-preserving
//! truncation, and byte-identical path determinism. T 1.7/T 1.8 consume
//! it for file placement and the WorkMeta mapping respectively.

pub mod database;
pub mod download;
pub mod file_manager;
pub mod manifest;
pub mod naming;
pub mod settings;

#[cfg(test)]
pub(crate) mod test_support {
    //! Shared helpers for storage tests.
    //!
    //! `TempDb` allocates a unique database path under the system temp
    //! directory and removes the file — plus SQLite's WAL/SHM sidecars —
    //! when the guard drops, so file-backed reopen tests stay hermetic
    //! without pulling in a temp-file crate.

    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Unique temporary database path plus cleanup guard.
    pub(crate) struct TempDb {
        /// Absolute path of the main database file.
        pub(crate) path: std::path::PathBuf,
    }

    impl TempDb {
        /// Path of a `-wal`/`-shm` sidecar next to the database file.
        fn sibling(&self, suffix: &str) -> std::path::PathBuf {
            let mut name = self
                .path
                .file_name()
                .expect("temp path has a file name")
                .to_os_string();
            name.push(suffix);
            self.path
                .parent()
                .expect("temp path has a parent")
                .join(name)
        }
    }

    impl Drop for TempDb {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
            let _ = std::fs::remove_file(self.sibling("-wal"));
            let _ = std::fs::remove_file(self.sibling("-shm"));
        }
    }

    /// Allocates a unique database path under the system temp directory.
    pub(crate) fn temp_db(label: &str) -> TempDb {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-{}-{}-{}.db",
            label,
            std::process::id(),
            unique
        ));
        TempDb { path }
    }
}
