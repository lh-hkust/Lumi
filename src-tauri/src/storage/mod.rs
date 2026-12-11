//! Storage layer: SQLite database, Manifest JSONL append log, and file
//! management for the library on disk.
//!
//! The library is three layers: SQLite records + Manifest JSONL + media
//! files (see `docs/explanation/data-model.md`). T 0.3 lands the SQLite
//! bootstrap, the versioned migration runner, and the settings key-value
//! store.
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
//!
//! T 1.7 lands the register API and the double-write (`library` +
//! `manifest`, FR-LB-01/03): `register_work` closes the INV-LIB-05
//! order — files verified inside the library root (INV-LIB-02), one
//! SQLite registration transaction (INV-LIB-01), one append-only
//! Manifest line (INV-LIB-03) — with `rebuild_manifest` as the
//! projection's recovery verb and the configurable library root
//! (`library.root` setting). The T 1.8 pipeline owns the WorkMeta →
//! RegisterInput/NameInput mappings.
//!
//! T 3.9 lands the recovery faces of the same model (FR-LB-06/08):
//! `import` is the manifest → SQLite direction of the J6 restore (the
//! projection rebuilt into the index, INV-LIB-04 idempotent), and
//! `verify` is the SQLite ↔ disk reconcile (missing / orphan / size
//! classification with the disposal actions).
//!
//! T U.17a lands the library's organization index (FR-LB-10/11, domain
//! model §1.5): `organize` is the tag / group write and listing surface
//! over the migration 009 junctions. Organizing is a pure index
//! operation (INV-LIB-06) decoupled from the directory layout
//! (INV-LIB-07) — it never moves a file, appends no Manifest line, and
//! deleting a group or a tag never touches an entry.
//!
//! T 4.8 lands the entry cleanup (FR-LB-09): `cleanup` removes library
//! entries — with their tag / group assignments, in one transaction, the
//! files optional — and deletes orphan files; a reversible staging makes
//! a failed removal a full rollback.
//!
//! # A file deletion is staged before it is real
//!
//! `cleanup` moves the files a removal will delete into
//! [`cleanup::STAGING_DIR_NAME`] under the library root and destroys them
//! only after the transaction committed. [`cleanup::sweep_staging`]
//! reconciles a staging a crash left behind against the index; every
//! cleanup operation and the library verify run it first, so a new
//! module that walks or mutates the root should keep that directory
//! exempt (the verify scan does).

pub mod cleanup;
pub mod database;
pub mod download;
pub mod file_manager;
pub mod import;
pub mod library;
pub mod manifest;
pub mod naming;
pub mod organize;
pub mod paste_history;
pub mod settings;
pub mod verify;

#[cfg(test)]
pub(crate) mod test_support {
    //! Shared helpers for storage tests.
    //!
    //! `TempDb` allocates a unique database path under the system temp
    //! directory and removes the file — plus SQLite's WAL/SHM sidecars —
    //! when the guard drops, so file-backed reopen tests stay hermetic
    //! without pulling in a temp-file crate. `TempDir` is the same guard
    //! for the library-root directories the T 1.7 suite places files and
    //! the Manifest in.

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

    /// Unique temporary directory plus recursive cleanup guard — the
    /// hermetic library root for tests that place real files and a
    /// Manifest on disk.
    pub(crate) struct TempDir {
        /// Absolute path of the directory.
        pub(crate) path: std::path::PathBuf,
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    /// Allocates a unique, not-yet-existing directory path under the
    /// system temp directory (the caller or the code under test creates
    /// the directory itself).
    pub(crate) fn temp_dir(label: &str) -> TempDir {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-{}-{}-{}",
            label,
            std::process::id(),
            unique
        ));
        TempDir { path }
    }
}
