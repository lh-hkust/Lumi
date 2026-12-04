//! Crash recovery (T 2.4, TSK-17): the startup sweep that closes runs a
//! crash left non-terminal and removes the `.part` half-products the
//! crashed session could not finish.
//!
//! # What the sweep does
//!
//! 1. **Store half** ([`sweep_interrupted_runs`]) — every run still in
//!    `queued`/`running`/`finishing` is closed as `failed` with the
//!    [`INTERRUPTED_CODE`] reason (程序中断) through the state machine's
//!    own legal edges (the walk is documented on
//!    [`TaskModelStore::fail_interrupted_run`]). 不续跑半途 Run: the
//!    sweep never spawns an executor, never judges items, and never
//!    advances or clears the incremental cursor (TSK-15's 游标 only
//!    moves on a run's own terminal judgment — a swept run's cursor
//!    state is exactly what it was at the crash).
//! 2. **Disk half** ([`sweep_orphan_part_files`]) — every `*.part` file
//!    under the library root is deleted.
//!
//! # Why every `.part` under the root is sweepable
//!
//! INV-LIB-05's落盘顺序 is `.part` write → verify → rename → register:
//! a `.part` file is by definition pre-rename, hence pre-registration —
//! an *未登记半成品*. The only writer of `.part` files is the streaming
//! downloader behind a live run's executor, and the sweep runs before
//! any executor exists (the app wiring calls it before the engine is
//! reachable, see [`super::engine::WorkEngine::recover_interrupted_state`]'s
//! sequencing contract). Therefore every `.part` found at sweep time is
//! an orphan of the crashed session — including one left by a *terminal*
//! failed run (its candidates all failed; the downloader deliberately
//! kept the `.part` as a resume entry). Deleting those too is the
//! documented trade-off: TSK-18's file-level resume is an *Item-internal*
//! mechanism for a run that is still alive this session (retry in place
//! after a candidate exhaustion); once the process is gone the run is
//! failed{interrupted} and the recovery is a fresh execution, so the
//! stale prefix buys nothing (byte identity across sessions is not
//! verifiable) and only risks disk litter. Renamed-but-unregistered
//! *complete* files are never touched — they are not 半成品, and their
//! reconciliation belongs to registration's idempotency and TSK-14's
//! dedup (T 2.5).
//!
//! # Failure semantics
//!
//! The store half hard-fails (the task tables are unreadable — the wiring
//! treats that as a startup failure, the stance `init_config` takes for
//! the settings store). The disk half never fails: a file or directory
//! it cannot process is logged and skipped (a startup step never takes
//! the app down), counted in [`SweepReport::part_failures`] so the gap
//! is visible rather than silent.

use std::path::{Path, PathBuf};

use super::model::TaskModelError;
use super::store::TaskModelStore;

/// The failure code a swept run and its items carry: the `errors.*`
/// vocabulary's interruption member (程序中断). The locale pair renders
/// it; the code itself lives in this module because the sweep — not a
/// pipeline error — is its only writer.
pub const INTERRUPTED_CODE: &str = "interrupted";

/// What one startup sweep did — the evidence the log line, the tests,
/// and the delivery report cite.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// The runs closed as `failed{interrupted}`, oldest first.
    pub runs_failed: Vec<super::model::RunId>,
    /// The orphaned `.part` files removed, in walk order.
    pub parts_removed: Vec<PathBuf>,
    /// Files or directories the disk half could not process (logged and
    /// skipped — never fatal). A missing library root is *not* a failure
    /// (a fresh install has nothing to sweep).
    pub part_failures: usize,
}

/// The store half of the sweep: closes every non-terminal run as
/// `failed{interrupted}`. A run that reached a terminal state between
/// the query and its write is skipped (`RunNotInterrupted` — not ours);
/// every other failure aborts the sweep with the typed store error.
pub(crate) fn sweep_interrupted_runs(
    store: &TaskModelStore,
) -> Result<Vec<super::model::RunId>, TaskModelError> {
    let mut swept = Vec::new();
    for run in store.interrupted_runs()? {
        match store.fail_interrupted_run(run.id) {
            Ok(record) => {
                tracing::info!(
                    run_id = record.id,
                    task_id = record.task_id,
                    code = INTERRUPTED_CODE,
                    "crash sweep closed an interrupted run (TSK-17)"
                );
                swept.push(record.id);
            }
            // The run closed on its own between the sweep's query and
            // its write — the sweep's mark is only for the runs the
            // crash left non-terminal.
            Err(TaskModelError::RunNotInterrupted { .. }) => continue,
            Err(other) => return Err(other),
        }
    }
    Ok(swept)
}

/// The disk half of the sweep: deletes every `*.part` file under the
/// library root (see the module docs for why every one of them is an
/// orphan). Returns the removals and the failure count.
pub(crate) fn sweep_orphan_part_files(root: &Path) -> (Vec<PathBuf>, usize) {
    let mut removed = Vec::new();
    let mut failures = 0usize;
    walk_removing_parts(root, 0, &mut removed, &mut failures);
    (removed, failures)
}

/// How deep the `.part` walk recurses before giving up on a branch. The
/// naming engine's tree is a handful of levels (author/mode/work/file);
/// the cap exists only so a pathological loop (a directory symlink farm)
/// cannot hang startup — a branch past the cap is counted as a failure
/// and logged, never fatal.
const MAX_WALK_DEPTH: usize = 32;

/// One directory level of the sweep walk: files ending in `.part` are
/// removed, subdirectories recursed.
fn walk_removing_parts(dir: &Path, depth: usize, removed: &mut Vec<PathBuf>, failures: &mut usize) {
    if depth > MAX_WALK_DEPTH {
        *failures += 1;
        tracing::warn!(?dir, "crash sweep: walk depth cap reached, branch skipped");
        return;
    }
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        // A missing root is a fresh install (nothing to sweep); other
        // read failures are logged and skipped.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!(?dir, "crash sweep: directory absent (nothing to sweep)");
            return;
        }
        Err(error) => {
            *failures += 1;
            tracing::warn!(?dir, %error, "crash sweep: directory unreadable, skipped");
            return;
        }
    };
    for entry in entries.flatten() {
        let is_dir = entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false);
        let path = entry.path();
        if is_dir {
            walk_removing_parts(&path, depth + 1, removed, failures);
            continue;
        }
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".part"))
        {
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    tracing::debug!(?path, "crash sweep removed an orphaned .part");
                    removed.push(path);
                }
                Err(error) => {
                    *failures += 1;
                    tracing::warn!(?path, %error, "crash sweep could not remove an orphaned .part");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A temp directory guard (the integration suites carry their own;
    /// this is the unit-test-local one).
    struct TempDir(std::path::PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "lumicatch-t24-recovery-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("the clock is past the epoch")
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).expect("create the temp tree");
            Self(path)
        }

        fn touch(&self, relative: &str, bytes: &[u8]) -> std::path::PathBuf {
            let path = self.0.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("create the parent");
            }
            std::fs::write(&path, bytes).expect("write the file");
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The sweep removes exactly the `*.part` files — a renamed final
    /// (`y.jpg`), a file whose *name contains* `part` without the
    /// sidecar suffix (`deep.part.jpg`), and a `.json` metadata file all
    /// survive; the removal list names what went away.
    #[test]
    fn part_sweep_removes_only_part_sidecars() {
        let tmp = TempDir::new("sidecars");
        let half = tmp.touch("author/post/work/a.mp4.part", b"half");
        let nested = tmp.touch("author/like/other/deep.part", b"half");
        tmp.touch("author/post/work/y.jpg", b"final");
        tmp.touch("author/post/work/deep.part.jpg", b"not a sidecar");
        tmp.touch("author/post/work/a_data.json", b"{}");

        let (removed, failures) = sweep_orphan_part_files(&tmp.0);
        assert_eq!(failures, 0);
        assert_eq!(removed.len(), 2, "the two .part sidecars");
        assert!(removed.contains(&half));
        assert!(removed.contains(&nested));
        assert!(!half.exists());
        assert!(!nested.exists());
        assert!(tmp.0.join("author/post/work/y.jpg").exists());
        assert!(tmp.0.join("author/post/work/deep.part.jpg").exists());
        assert!(tmp.0.join("author/post/work/a_data.json").exists());
    }

    /// A missing library root (fresh install) is a clean no-op — not a
    /// failure, not an error.
    #[test]
    fn part_sweep_on_a_missing_root_is_a_clean_noop() {
        let tmp = TempDir::new("missing-root");
        let absent = tmp.0.join("never-created");
        let (removed, failures) = sweep_orphan_part_files(&absent);
        assert!(removed.is_empty());
        assert_eq!(failures, 0, "a fresh install is not a failure");
    }
}
