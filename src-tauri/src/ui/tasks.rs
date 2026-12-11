//! IPC commands for the task center (T 2.7, J2 step 5): the task/run/
//! item query surface, the item-retry and run-cancel wrappers, and the
//! row DTO the `/tasks` page renders from.
//!
//! Thin forwarding only (the `ui` module's stance): the queries read
//! the task-model store (the durable history — the hub is a
//! live-progress cache, not history) and merge the hub's live
//! [`WorkStatus`] snapshot per row (the 当前动作文案 the row renders);
//! `retry_task_item` and `cancel_task_run` forward to the engine's
//! existing primitives ([`WorkEngine::retry_item`] /
//! [`WorkEngine::cancel_run`], landed with T 2.1) with the store's own
//! gated transitions as the authority.
//!
//! Live updates never travel through these commands alone: the app
//! wiring's `run_progress` forwarder (FB-01) is the change signal; the
//! page's event bridge re-reads exactly the rows a snapshot touched
//! (≥100ms-merged — see `pages/tasks-page.tsx`).
//!
//! The row DTO's title resolution (挂账 1): the task's display name
//! seeded at creation → the target reference (the work/author/list id
//! the engine knew at spawn) → the source url.
//!
//! Errors are the shared [`CommandError`]: the run/item failure codes
//! are the pipeline's own `errors.<code>` family (one-to-one with the
//! locale keys); **action-level rejections** (a retry or cancel that
//! no longer applies to the row's current state — the state machine
//! refused it, say a queued run's cancel or a finished item's retry)
//! answer the dedicated `task_state_changed` code so the row's inline
//! notice stays readable.

use std::sync::Arc;

use serde::Serialize;
use tauri::Manager;

use crate::core::acquisition::state::WorkStatus;
use crate::core::acquisition::task::{ItemId, RunId, TaskModelError, TaskModelStore};
use crate::core::acquisition::WorkEngine;
use crate::platform::contract::TargetKind;

use super::acquisition::CommandError;

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

/// One run row's statistics (§7's "run 含统计" projection): the J2
/// step-5 counters the row line renders — 已发现 X · 完成 Y · 跳过 Z
/// (plus the negative buckets and the retry count when nonzero).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskRunStatsDto {
    /// Items discovered for the run (已发现).
    pub discovered: i64,
    /// Items that ended `succeeded` (完成).
    pub completed: i64,
    /// Items that ended `skipped` (跳过 — the dedup bucket).
    pub skipped: i64,
    /// Items that ended `failed` (可重试失败).
    pub failed: i64,
    /// Items that ended `rejected` (不可重试失败).
    pub rejected: i64,
    /// Total retry backjumps inside the run (FR-SC-01-A2: 重试计入统计).
    pub retries: i64,
}

/// One run row of the task center (J2 step 5's 作业行): the durable
/// store row joined with the task's display facts and the hub's live
/// phase (the 当前动作). `live` is `None` for runs beyond the hub's
/// retention cap (terminal history — the row's own state text covers
/// it) or before the executor's first phase publish.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TaskRunRowDto {
    /// The run's id (the hub's and the store's — same value).
    pub run_id: RunId,
    /// The owning task's id.
    pub task_id: i64,
    /// The row's display name (挂账 1's chain: display name → target
    /// reference → source url).
    pub title: String,
    /// The task's target kind code (`author_posts` / `author_likes` /
    /// `author_collections` / `single_work` / `my_likes` /
    /// `my_collections`) — the mode badge; `null` for an unresolved
    /// task (the J1 parse refused before resolving).
    pub mode: Option<String>,
    /// The task's platform id, when resolved — the platform badge.
    pub platform: Option<String>,
    /// The account the task is bound to (T 3.4, FR-AC-07 可查看), when
    /// one is — the row's bound-account chip keys on it; the rebind
    /// lane addresses the same id.
    pub account_id: Option<String>,
    /// The run's state code (task-model §3.2's spelling).
    pub state: String,
    /// The row's statistics.
    pub stats: TaskRunStatsDto,
    /// The live phase from the hub (当前动作), when retained.
    pub live: Option<WorkStatus>,
    /// The terminal failure reason (`errors.<code>`), for judged runs.
    pub failure_code: Option<String>,
    /// Queue time (RFC 3339, UTC) — the row's wall-clock origin.
    pub queued_at: String,
    /// Execution start time, once the run left the queue.
    pub started_at: Option<String>,
    /// Terminal time, once judged.
    pub finished_at: Option<String>,
}

/// One item row of a run's expanded detail (the retry surface: failed
/// items carry their reason, their attempt budget, and the retry
/// action; rejected items carry the reason and no action — §3.3's
/// 不可重试).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TaskItemDto {
    /// The item's id (the retry command's address).
    pub item_id: ItemId,
    /// The owning run's id.
    pub run_id: RunId,
    /// The work's platform id.
    pub platform: String,
    /// The work's platform-side id.
    pub work_id: String,
    /// The item's state code (task-model §3.3's spelling).
    pub state: String,
    /// Retry backjumps so far (the budget: 3).
    pub attempt_count: i64,
    /// The failure reason (`errors.<code>`) while failed/rejected.
    pub failure_code: Option<String>,
}

// ---------------------------------------------------------------------------
// Row projection
// ---------------------------------------------------------------------------

/// Projects one joined (run, task-facts) pair into the row DTO,
/// merging the hub's live snapshot. Pure — the command layer's only
/// logic (the `ui` module's thin-forwarding stance).
fn row_of(
    run: crate::core::acquisition::task::RunRecord,
    facts: crate::core::acquisition::task::RunTaskFacts,
    engine: &WorkEngine,
) -> TaskRunRowDto {
    // 挂账 1's fallback chain: the seeded display name, else the
    // engine-known target reference, else the raw source input.
    let title = facts
        .display_name
        .clone()
        .or_else(|| facts.reference.clone())
        .unwrap_or_else(|| facts.source_url.clone());
    let live = engine.run_status(run.id).map(|snapshot| snapshot.status);
    TaskRunRowDto {
        run_id: run.id,
        task_id: run.task_id,
        title,
        mode: facts.target_kind,
        platform: facts.platform,
        account_id: facts.account_id,
        state: run.state.code().to_owned(),
        stats: TaskRunStatsDto {
            discovered: run.stats.total_items,
            completed: run.stats.succeeded,
            skipped: run.stats.skipped,
            failed: run.stats.failed,
            rejected: run.stats.rejected,
            retries: run.stats.retries,
        },
        live,
        failure_code: run.failure_code,
        queued_at: run.queued_at,
        started_at: run.started_at,
        finished_at: run.finished_at,
    }
}

/// Maps a task-model action rejection (the store's gated transitions
/// refusing a retry/cancel that no longer applies) onto the command
/// surface: the stable `task_state_changed` code — the row's inline
/// notice stays readable while the row refresh communicates what the
/// state actually became. Everything else is a storage fault
/// (`disk_error`).
fn action_error(error: TaskModelError) -> CommandError {
    // T 3.4: the account-binding lane's refusal carries the login fact
    // so the row can prompt the re-login (the recovery lane), not a
    // generic disk/task code.
    if matches!(error, TaskModelError::AccountSessionNotUsable { .. }) {
        return CommandError {
            code: "login_expired".to_owned(),
            message: error.to_string(),
        };
    }
    let action_level = matches!(
        error,
        TaskModelError::IllegalTransition { .. }
            | TaskModelError::ItemNotRetryable { .. }
            | TaskModelError::RunNotRetryable { .. }
            | TaskModelError::MaxRetriesExceeded { .. }
            | TaskModelError::RunNotFound { .. }
            | TaskModelError::ItemNotFound { .. }
            | TaskModelError::TaskNotFound { .. }
    );
    if action_level {
        CommandError {
            code: "task_state_changed".to_owned(),
            message: error.to_string(),
        }
    } else {
        CommandError {
            code: "disk_error".to_owned(),
            message: error.to_string(),
        }
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// How many run rows the one-shot listing returns (the payload bound —
/// the UI virtualizes; the durable history itself is unbounded).
const LISTING_LIMIT: i64 = 2000;

/// Lists the task center's run rows (T 2.7, J2 step 5): every run,
/// newest first, joined with its task's display facts and the hub's
/// live phase. The page partitions the rows into 进行中 (the
/// non-terminal states — at most one per task, TSK-02) and 历史.
#[tauri::command]
pub async fn list_task_runs<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<Vec<TaskRunRowDto>, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    let rows = engine
        .task_run_rows(LISTING_LIMIT)
        .await
        .map_err(|error| CommandError {
            code: "disk_error".to_owned(),
            message: error.to_string(),
        })?;
    Ok(rows
        .into_iter()
        .map(|(run, facts)| row_of(run, facts, &engine))
        .collect())
}

/// One run's fresh row (the event bridge's single-row refresh — the
/// `run_progress` snapshot's run re-read through the store so the
/// counters and state land with the phase). `null` for an unknown id.
#[tauri::command]
pub async fn get_task_run<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    run_id: RunId,
) -> Result<Option<TaskRunRowDto>, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    match engine.task_run_row(run_id).await {
        Ok(Some((run, facts))) => Ok(Some(row_of(run, facts, &engine))),
        // A row beyond the listing bound (or evicted): the bridge drops
        // it — not an error, the snapshot's run simply aged out.
        Ok(None) => Ok(None),
        Err(error) => Err(CommandError {
            code: "disk_error".to_owned(),
            message: error.to_string(),
        }),
    }
}

/// One run's items (the expanded row's detail): discovery order, each
/// with its state, attempt budget, and failure reason — the retry
/// surface's data.
#[tauri::command]
pub async fn task_run_items<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    run_id: RunId,
) -> Result<Vec<TaskItemDto>, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    let items = engine.run_items(run_id).await.map_err(action_error)?;
    Ok(items
        .into_iter()
        .map(|item| TaskItemDto {
            item_id: item.id,
            run_id: item.run_id,
            platform: item.platform,
            work_id: item.work_id,
            state: item.state.code().to_owned(),
            attempt_count: item.attempt_count,
            failure_code: item.failure_code,
        })
        .collect())
}

/// Retries one failed item inside its original run (FR-SC-01-A2: 重试
/// 不新建 Run). The run reopens (`partial/failed → running`), the
/// item backjumps (`failed → fetching_meta`), and the executor
/// re-runs it; the run's retry statistics follow. Refused with
/// `task_state_changed` when the item is not `failed`, the budget
/// (3) is exhausted, or the run is not in a reopen state.
#[tauri::command]
pub async fn retry_task_item<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    item_id: ItemId,
) -> Result<RunId, CommandError> {
    // T 4.6 (FR-SH-09, the matrix's retry row): the gate follows the
    // task the failed item belongs to. A single-work task's retry is
    // the standard edition; any other task — a listing target, or a
    // record that cannot be read — needs activation. The three lookups
    // (item → run → task) are SQLite reads, so they run on the blocking
    // pool.
    let store = Arc::clone(app.state::<Arc<TaskModelStore>>().inner());
    let single_work = tokio::task::spawn_blocking(move || -> bool {
        let task = match store
            .item(item_id)
            .and_then(|item| store.run(item.run_id))
            .and_then(|run| store.task(run.task_id))
        {
            Ok(task) => task,
            Err(error) => {
                tracing::warn!(%error, "the retry's task could not be read; treating it as listing work");
                return false;
            }
        };
        matches!(task.target, Some(target) if matches!(target.kind, TargetKind::SingleWork))
    })
    .await
    .unwrap_or(false);
    if !single_work {
        crate::ui::activation::require_capability(
            &app,
            crate::ui::activation::ActivationCapability::Listing,
        )?;
    }
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine.retry_item(item_id).await.map_err(action_error)
}

/// Cancels one run (§3.2: `running → cancelled` — the only cancel
/// edge). A queued run's cancel is refused by the state machine (a
/// gate-queued run reaches `running` first and cancels there — the
/// page disables the button with that hint); a terminal run's cancel
/// is refused the same way (the row refresh communicates the state).
#[tauri::command]
pub async fn cancel_task_run<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    run_id: RunId,
) -> Result<(), CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine.cancel_run(run_id).await.map_err(action_error)
}

/// Rebinds one task onto another account (T 3.4, FR-AC-07-H1 换绑): the
/// **new** binding's session must be `active` (the same creation hard
/// rule — a rebind onto a dead login would only move the doom); a
/// refusal answers `login_expired` so the row can prompt the re-login.
/// The task's next run (manual or scheduled) executes with the new
/// account; other tasks are untouched (one task's row).
#[tauri::command]
pub async fn bind_task_account<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    task_id: crate::core::acquisition::TaskId,
    account_id: String,
) -> Result<(), CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    // The pipeline's own code surface maps straight onto the row's
    // copy (`login_expired` for the refused gate, `disk_error` for a
    // store fault, the rest final).
    engine
        .rebind_task_account(task_id, &account_id)
        .await
        .map_err(|error| CommandError {
            code: error.code().to_owned(),
            message: error.to_string(),
        })
}
