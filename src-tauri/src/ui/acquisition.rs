//! IPC commands for the single-work pipeline (T 1.8).
//!
//! Thin forwarding only (context map: Shell → acquisition is an open-host
//! service — commands do no business rules): [`start_single_work`] hands
//! the paste (and the optional explicit options) to the engine, which
//! samples the options snapshot at creation and spawns the pipeline;
//! the status queries read the engine's in-memory run table.
//!
//! Progress never travels through a command: the app wiring spawns one
//! forwarder task at startup that relays the engine's broadcast channel
//! into `run_progress` Tauri events (FB-01 — the engine side already
//! merged byte progress to ≥100ms spacing; see `app::init_engine_state`).
//!
//! Errors are a serializable [`CommandError`]: the stable `code` (the
//! `errors.<code>` i18n key's suffix — the UI renders readable copy from
//! it) plus a log-side `message`. A failed download therefore never
//! leaves the frontend with nothing to show (不白屏).

use std::sync::Arc;

use tauri::Manager;

use crate::core::acquisition::error::PipelineError;
use crate::core::acquisition::{DownloadOptions, RunId, WorkEngine, WorkRunSnapshot};

/// The serializable command error: a stable i18n-mappable code plus the
/// log-side technical message.
#[derive(Debug, serde::Serialize)]
pub struct CommandError {
    /// The stable error code — the `errors.<code>` locale key's suffix.
    pub code: String,
    /// Log-side technical detail; user-facing copy comes from the code.
    pub message: String,
}

impl From<PipelineError> for CommandError {
    fn from(err: PipelineError) -> Self {
        Self {
            code: err.code().to_owned(),
            message: err.to_string(),
        }
    }
}

/// Starts one single-work download (J1): parses the pasted text, freezes
/// the options snapshot (the explicit one, or the global defaults
/// sampled at this creation moment), and spawns the pipeline. Returns
/// the run id the progress events and status queries address.
///
/// Generic over the runtime so tests can direct-call the command with
/// the mock runtime while the app registers it with Wry.
#[tauri::command]
pub async fn start_single_work<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    url: String,
    options: Option<DownloadOptions>,
) -> Result<RunId, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine
        .start_single_work(&url, options)
        .await
        .map_err(CommandError::from)
}

/// One run's current state; `null` for an unknown (or evicted) id.
#[tauri::command]
pub fn get_work_status<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    run_id: RunId,
) -> Option<WorkRunSnapshot> {
    app.state::<Arc<WorkEngine>>().run_status(run_id)
}

/// Every retained run's state, ascending by run id — the in-progress
/// rows and the recent finished ones.
#[tauri::command]
pub fn list_work_runs<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Vec<WorkRunSnapshot> {
    app.state::<Arc<WorkEngine>>().run_statuses()
}
