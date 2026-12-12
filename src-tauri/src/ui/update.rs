//! IPC commands for the update flow (T 4.5 / FR-SH-06).
//!
//! Three commands over [`crate::app::update`]:
//!
//! * [`check_for_updates`] — the manifest check. Answers a **status**,
//!   not an error, for the two quiet outcomes (`no_channel` for a
//!   build without an update lane, `up_to_date` when the channel offers
//!   nothing newer); a failure to reach or parse the manifest is an
//!   error, and FR-SH-06-H2's rule is that the app is otherwise
//!   unaffected.
//! * [`download_update`] — the silent background download: checks,
//!   downloads, verifies. A package that does not verify is refused
//!   (`update_bad_signature` — 校验失败报错不降级), nothing is held,
//!   nothing is installed.
//! * [`install_update`] — installs a previously downloaded-and-verified
//!   package. Two gates run before the installer is ever launched: the
//!   debug-build refusal (a debug build's update lanes point at mock
//!   servers, and the Windows installer launch exits the app — that is
//!   a release-build behavior only), and the jobs-active confirmation
//!   (有作业时更新确认): while collecting jobs are in flight the
//!   install refuses with `update_jobs_active` unless the caller
//!   passes `force` — the confirmation the frontend asked for.
//!
//! The frontend never calls the updater plugin's own commands — no
//! capability grants them; everything routes through these three.

use std::sync::Arc;

use tauri::Manager;

use crate::app::update::{self, UpdateError};
use crate::core::acquisition::{WorkEngine, WorkStatus};

/// The serializable command error, matching `ui::acquisition`'s shape:
/// the stable `code` (the `errors.<code>` i18n key's suffix) plus the
/// log-side technical message.
#[derive(Debug, serde::Serialize)]
pub struct CommandError {
    /// The stable error code — the `errors.<code>` locale key's suffix.
    pub code: String,
    /// Log-side technical detail; user-facing copy comes from the code.
    pub message: String,
}

impl From<UpdateError> for CommandError {
    fn from(err: UpdateError) -> Self {
        Self {
            code: err.code().to_owned(),
            message: err.to_string(),
        }
    }
}

/// The check's answer: a status plus, when an update is available, the
/// version and the release notes (FR-SH-06-A1: the check shows the
/// version number and the update log).
#[derive(Debug, serde::Serialize, PartialEq, Eq)]
pub struct UpdateCheckDto {
    /// `available` / `up_to_date` / `no_channel`.
    pub status: &'static str,
    /// The available version, when one is.
    pub version: Option<String>,
    /// The release notes, when the manifest carried them.
    pub notes: Option<String>,
}

/// The result of the silent background download.
#[derive(Debug, serde::Serialize)]
pub struct UpdateDownloadDto {
    /// The version the verified package carries.
    pub version: String,
    /// The verified package's size in bytes.
    pub size: u64,
}

/// Counts the in-flight collecting jobs — the runs whose phase is not
/// terminal. Pure over the statuses so the gate's judgment is
/// table-tested; the command feeds it the engine's live snapshot set.
pub fn count_active_statuses(statuses: &[WorkStatus]) -> usize {
    statuses
        .iter()
        .filter(|status| !status.is_terminal())
        .count()
}

/// Checks the build's update lane for a newer release.
#[tauri::command]
pub async fn check_for_updates<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<UpdateCheckDto, CommandError> {
    let Some(lane) = update::resolve_lane() else {
        // A quiet outcome, not an error: preview builds (and release
        // builds without a channel key) simply have no update lane.
        return Ok(UpdateCheckDto {
            status: "no_channel",
            version: None,
            notes: None,
        });
    };
    match update::check(&app, &lane).await {
        Ok(Some(info)) => Ok(UpdateCheckDto {
            status: "available",
            version: Some(info.version),
            notes: info.notes,
        }),
        Ok(None) => Ok(UpdateCheckDto {
            status: "up_to_date",
            version: None,
            notes: None,
        }),
        Err(error) => Err(error.into()),
    }
}

/// Downloads and verifies the channel's offered update — the silent
/// background download. Holds the verified package for
/// [`install_update`]; a failed verification leaves nothing held.
#[tauri::command]
pub async fn download_update<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<UpdateDownloadDto, CommandError> {
    let Some(lane) = update::resolve_lane() else {
        return Err(UpdateError::NoChannel.into());
    };
    let pending = update::download_update(&app, &lane)
        .await
        .map_err(CommandError::from)?;
    let dto = UpdateDownloadDto {
        version: pending.update.version.clone(),
        size: pending.bytes.len() as u64,
    };
    update::ensure_pending_cell(&app).replace(Some(pending));
    Ok(dto)
}

/// The install gate order, pure over its inputs so the sequence is
/// table-tested (the debug build cannot reach the later gates itself —
/// the debug refusal sits between the pending check and the jobs
/// gate):
///
/// 1. a pending update must exist (`update_not_downloaded`);
/// 2. a debug build never installs (`update_debug_install`) — the
///    Windows installer launch exits the app, and a debug build's
///    update lanes point at mock servers;
/// 3. in-flight collecting jobs must be confirmed away
///    (`update_jobs_active`) unless the caller passes `force` — the
///    confirmation the frontend collected (有作业时更新确认).
///
/// A `true` pass answers `Ok(())` — the caller proceeds to
/// [`crate::app::update::install_pending`].
pub(crate) fn install_gates(
    pending: bool,
    debug_build: bool,
    active_jobs: usize,
    force: bool,
) -> Result<(), CommandError> {
    if !pending {
        return Err(CommandError {
            code: "update_not_downloaded".to_owned(),
            message: "no update package has been downloaded".to_owned(),
        });
    }
    if debug_build {
        return Err(CommandError {
            code: "update_debug_install".to_owned(),
            message: "debug builds never launch the update installer".to_owned(),
        });
    }
    if active_jobs > 0 && !force {
        return Err(CommandError {
            code: "update_jobs_active".to_owned(),
            message: format!("{active_jobs} collecting job(s) are still running"),
        });
    }
    Ok(())
}

/// Installs the downloaded-and-verified update. The gates run in
/// [`install_gates`]'s order; on Windows a successful install launches
/// the installer and exits the app, so the command's return is the
/// refusal path's alone.
#[tauri::command]
pub fn install_update<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    force: bool,
) -> Result<(), CommandError> {
    let cell = update::ensure_pending_cell(&app);
    let pending = cell.pending().is_some();
    let active = app
        .try_state::<Arc<WorkEngine>>()
        .map(|engine| {
            count_active_statuses(
                &engine
                    .run_statuses()
                    .into_iter()
                    .map(|snapshot| snapshot.status)
                    .collect::<Vec<_>>(),
            )
        })
        .unwrap_or(0);
    install_gates(pending, cfg!(debug_assertions), active, force)?;
    // The pending update cannot vanish between the gate and the read
    // (the cell only replaces on a new download), but read defensively.
    let pending = cell.pending().ok_or(CommandError {
        code: "update_not_downloaded".to_owned(),
        message: "no update package has been downloaded".to_owned(),
    })?;
    update::install_pending(&pending).map_err(CommandError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The jobs-active gate's judgment: only non-terminal runs count.
    #[test]
    fn only_non_terminal_runs_are_active_jobs() {
        use crate::core::acquisition::WorkStatus;
        let active = vec![
            WorkStatus::Pending,
            WorkStatus::Parsing,
            WorkStatus::Fetching,
            WorkStatus::Downloading {
                file: "a.mp4".to_owned(),
                index: 1,
                count: 2,
                downloaded: 10,
                total: Some(20),
            },
        ];
        let terminal = vec![
            WorkStatus::Done { files: Vec::new() },
            WorkStatus::Failed {
                code: "download_failed".to_owned(),
            },
        ];
        assert_eq!(count_active_statuses(&active), 4);
        assert_eq!(count_active_statuses(&terminal), 0);
        assert_eq!(count_active_statuses(&[]), 0);
        assert_eq!(
            count_active_statuses(&[terminal[0].clone(), active[0].clone(), terminal[1].clone()]),
            1
        );
    }

    /// The install gate order — every row of the decision table.
    #[test]
    fn the_install_gates_run_in_order() {
        // Nothing pending: the first refusal, whatever else is true.
        for (debug, jobs, force) in [(false, 0, false), (true, 5, true)] {
            assert_eq!(
                install_gates(false, debug, jobs, force).unwrap_err().code,
                "update_not_downloaded"
            );
        }
        // Pending on a debug build: the debug refusal, before any job
        // consideration.
        for (jobs, force) in [(0, false), (5, true)] {
            assert_eq!(
                install_gates(true, true, jobs, force).unwrap_err().code,
                "update_debug_install"
            );
        }
        // Release build, jobs in flight, no confirmation: refuse.
        assert_eq!(
            install_gates(true, false, 1, false).unwrap_err().code,
            "update_jobs_active"
        );
        assert_eq!(
            install_gates(true, false, 3, false).unwrap_err().code,
            "update_jobs_active"
        );
        // The confirmation (`force`) proceeds past the jobs gate.
        assert!(install_gates(true, false, 3, true).is_ok());
        // Release build, no jobs: a plain pass, with or without force.
        assert!(install_gates(true, false, 0, false).is_ok());
        assert!(install_gates(true, false, 0, true).is_ok());
    }
}
