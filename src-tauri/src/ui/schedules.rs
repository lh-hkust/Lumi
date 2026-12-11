//! IPC commands for the schedules surface (T 3.8, FR-SC-07, J5): the
//! `/schedules` page's listing and run-history queries, the
//! enable/disable and trigger-edit actions, and the J2 card's
//! "保存为定时任务" creation entry.
//!
//! Thin forwarding only (the `ui` module's stance): the queries read the
//! task-model store through the engine (the scheduler's `next_run_at`
//! projection is the row's own column — the command layer never computes
//! it); the actions forward to the engine's primitives
//! ([`WorkEngine::set_task_enabled`], [`WorkEngine::update_scheduled_trigger`],
//! [`WorkEngine::create_list_scheduled_task`]) with the store's gated
//! transitions and TSK-01 validation as the authority.
//!
//! **The kick is the immediacy mechanism** (FR-SC-07-A1's 立即重算 and
//! 启停即时生效): every schedule-mutating command ends with the
//! scheduler's kick (through `app::scheduler_lifecycle`'s
//! [`kick_scheduler`](crate::app::scheduler_lifecycle::kick_scheduler),
//! the handle the running scheduler owns) so the scheduler's next
//! evaluation (milliseconds, not the 30s rescan bound) re-derives the
//! touched task's projection, drops a disabled task's bookkeeping
//! (TSK-04), and fires a newly-due trigger. The scheduler stays the
//! sole writer of `next_run_at`; this module never computes a schedule.
//!
//! Error codes: TSK-01's floor answers the readable `invalid_interval`
//! (the dialog's own floor normally prevented the value — this is the
//! backend half surfacing with a reason); action-level rejections (the
//! row's task vanished or is a manual task the schedules page never
//! owned) answer the shared `task_state_changed`; storage faults stay
//! `disk_error`.

use std::sync::Arc;

use tauri::Manager;

use crate::core::acquisition::task::{
    validate_interval, TaskId, TaskModelError, TaskRecord, TriggerKind,
};
use crate::core::acquisition::{DownloadOptions, WorkEngine};
use crate::platform::contract::TargetKind;

use super::acquisition::CommandError;
use super::tasks::TaskRunStatsDto;

// ---------------------------------------------------------------------------
// DTOs
// ---------------------------------------------------------------------------

/// One schedule row's trigger (UL #7, task-model §4.1): the kind code
/// plus its single parameter — `interval` (TSK-01: ≥ 1h) or `idle`
/// (`min_gap`, default 4h). The page renders the readable mode from
/// these two fields (每 6 小时 / 闲时 · 最小间隔 4 小时).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ScheduleTriggerDto {
    /// `interval` or `idle`.
    pub kind: String,
    /// The interval (interval kind; seconds; TSK-01: ≥ 3600) or the
    /// min gap (idle kind; seconds).
    pub secs: u64,
}

/// One row of the `/schedules` listing (J5 step 3's 计划页新行): the
/// task's display identity (挂账 1's fallback chain, resolved at read
/// time), the target summary, the trigger, the scheduler's next-run
/// projection, and the active-run flag.
///
/// `next_run_at` presentation inputs (the NULL semantics the page
/// renders): `NULL` for a **disabled** task (TSK-04 — the row's own
/// state covers it), and `NULL` while a **merged trigger waits** on the
/// previous run's terminal (TSK-03 — `has_active_run` true then, the
/// "上轮进行中，本次已合并" presentation). A past projection on an
/// active task is the scheduler's honest gate hint: an `idle` task
/// waiting for the idle window (the page renders 等待闲时), an
/// `interval` task between the due instant and the fire.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ScheduleRowDto {
    /// The scheduled task's id.
    pub task_id: TaskId,
    /// The row's title (挂账 1's chain: display name → target reference
    /// → source url).
    pub title: String,
    /// The task's resolved target kind code (`author_posts` / …) — the
    /// 目标 badge; `null` for a task that never resolved its target.
    pub mode: Option<String>,
    /// The task's platform id, when resolved.
    pub platform: Option<String>,
    /// `active` / `disabled` (task-model §3.1).
    pub state: String,
    /// The trigger's kind and parameter.
    pub trigger: ScheduleTriggerDto,
    /// The scheduler's next-run projection (RFC 3339 UTC), `null` per
    /// the semantics above.
    pub next_run_at: Option<String>,
    /// Whether the task currently holds a non-terminal run (TSK-02):
    /// the 运行中 badge — present while the row is disabled too (A2:
    /// 禁用后已有 Run 跑完, rendered as-is).
    pub has_active_run: bool,
}

/// One run-history row of a schedule (J5 step 4: 运行历史, 每行统计):
/// the durable run row's state, statistics, and stamps — the same
/// counters projection the task center renders.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ScheduleRunDto {
    /// The run's id.
    pub run_id: u64,
    /// The run's state code (task-model §3.2's spelling).
    pub state: String,
    /// The run's statistics (已发现/完成/跳过 + the negative buckets).
    pub stats: TaskRunStatsDto,
    /// The terminal failure reason (`errors.<code>`), for judged runs.
    pub failure_code: Option<String>,
    /// Queue time (RFC 3339, UTC).
    pub queued_at: String,
    /// Execution start time, once the run left the queue.
    pub started_at: Option<String>,
    /// Terminal time, once judged.
    pub finished_at: Option<String>,
}

// ---------------------------------------------------------------------------
// Row projection
// ---------------------------------------------------------------------------

/// Projects one (task, active-run flag) summary into the row DTO. Pure
/// — the command layer's only logic (the `ui` module's thin-forwarding
/// stance). The title chain mirrors the task center's rows.
fn row_of((task, has_active_run): (TaskRecord, bool)) -> ScheduleRowDto {
    let trigger = match task.trigger {
        TriggerKind::Manual => {
            // Unreachable through the store's query (it filters to the
            // scheduled kinds); a manual row reaching here is a corrupt
            // read, surfaced rather than silently relabeled.
            ScheduleTriggerDto {
                kind: "manual".to_owned(),
                secs: 0,
            }
        }
        TriggerKind::Interval { seconds } => ScheduleTriggerDto {
            kind: "interval".to_owned(),
            secs: seconds,
        },
        TriggerKind::Idle { min_gap_secs } => ScheduleTriggerDto {
            kind: "idle".to_owned(),
            secs: min_gap_secs,
        },
    };
    let title = task
        .display_name
        .clone()
        .or_else(|| task.target.as_ref().map(target_reference))
        .unwrap_or_else(|| task.source_url.clone());
    ScheduleRowDto {
        task_id: task.id,
        title,
        mode: task
            .target
            .as_ref()
            .map(|target| target.kind.code().to_owned()),
        platform: task
            .target
            .as_ref()
            .map(|target| target.platform.to_string()),
        state: task.state.code().to_owned(),
        trigger,
        next_run_at: task.next_run_at,
        has_active_run,
    }
}

/// The resolved target's reference id — the title fallback's occupant
/// (the work id, the author id, or the variant listing's page id).
fn target_reference(target: &crate::core::acquisition::task::ResolvedTarget) -> String {
    target
        .work_id
        .clone()
        .or_else(|| target.author_id.clone())
        .unwrap_or_default()
}

/// Projects one run record into the history DTO. Pure.
fn run_of(run: crate::core::acquisition::task::RunRecord) -> ScheduleRunDto {
    ScheduleRunDto {
        run_id: run.id,
        state: run.state.code().to_owned(),
        stats: TaskRunStatsDto {
            discovered: run.stats.total_items,
            completed: run.stats.succeeded,
            skipped: run.stats.skipped,
            failed: run.stats.failed,
            rejected: run.stats.rejected,
            retries: run.stats.retries,
        },
        failure_code: run.failure_code,
        queued_at: run.queued_at,
        started_at: run.started_at,
        finished_at: run.finished_at,
    }
}

// ---------------------------------------------------------------------------
// Error mapping
// ---------------------------------------------------------------------------

/// Maps a task-model action error onto the command surface: TSK-01's
/// floor answers the readable `invalid_interval`; action-level
/// rejections (a vanished task, an out-of-table state pair, a manual
/// row the schedules page never owned) answer `task_state_changed`;
/// storage faults stay `disk_error`.
fn schedule_action_error(error: TaskModelError) -> CommandError {
    match error {
        TaskModelError::InvalidTrigger { .. } => CommandError {
            code: "invalid_interval".to_owned(),
            message: error.to_string(),
        },
        TaskModelError::IllegalTransition { .. } | TaskModelError::TaskNotFound { .. } => {
            CommandError {
                code: "task_state_changed".to_owned(),
                message: error.to_string(),
            }
        }
        other => CommandError {
            code: "disk_error".to_owned(),
            message: other.to_string(),
        },
    }
}

/// Wakes the scheduler for an immediate re-evaluation: every
/// schedule-mutating command ends with this — the loop's next pass
/// (milliseconds, not the 30s rescan bound) re-derives the touched
/// task's `next_run_at`, drops a disabled task's bookkeeping, and
/// fires a newly-due trigger. A no-op while no scheduler runs
/// (T 4.6: the scheduler exists only while activation is in force).
fn kick_scheduler<R: tauri::Runtime>(app: &tauri::AppHandle<R>) {
    crate::app::scheduler_lifecycle::kick_scheduler(app);
}

/// Parses the trigger input (the stable kind code plus its parameter).
/// TSK-01's floor is validated through the model's own single
/// authority ([`validate_interval`]) so a below-1h interval answers
/// the readable `invalid_interval` on every entry path — the UI's own
/// floor is the second half of the double restriction, never the only
/// one.
fn parse_trigger(kind: &str, secs: u64) -> Result<TriggerKind, CommandError> {
    let trigger = match kind {
        "interval" => TriggerKind::Interval { seconds: secs },
        "idle" => TriggerKind::Idle { min_gap_secs: secs },
        other => {
            return Err(CommandError {
                code: "unsupported_link".to_owned(),
                message: format!("unknown trigger kind code: {other:?}"),
            })
        }
    };
    if let TriggerKind::Interval { seconds } = trigger {
        if let Err(error) = validate_interval(seconds) {
            return Err(CommandError {
                code: "invalid_interval".to_owned(),
                message: error.to_string(),
            });
        }
    }
    Ok(trigger)
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// How many run-history rows one task's query returns (the payload
/// bound — the page virtualizes the DOM, the durable history itself is
/// unbounded; the same stance as the task center's LISTING_LIMIT, a
/// payload bound, not a retention rule).
const RUN_HISTORY_LIMIT: usize = 200;

/// Lists the schedules page's rows (J5 step 3): every scheduled task
/// (interval + idle, both states — the disabled ones render their own
/// presentation) with its trigger, next-run projection, and active-run
/// flag. The page's own reducer derives the 下次运行 presentation from
/// the three fields.
#[tauri::command]
pub async fn list_schedules<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
) -> Result<Vec<ScheduleRowDto>, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    let rows = engine.schedule_rows().await.map_err(|error| CommandError {
        code: "disk_error".to_owned(),
        message: error.to_string(),
    })?;
    Ok(rows.into_iter().map(row_of).collect())
}

/// One scheduled task's run history (J5 step 4: 运行历史, 每行统计):
/// newest first, bounded by [`RUN_HISTORY_LIMIT`]. A vanished task
/// answers `task_state_changed` (the row's task moved under the expand).
#[tauri::command]
pub async fn schedule_runs<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    task_id: TaskId,
) -> Result<Vec<ScheduleRunDto>, CommandError> {
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    let runs = engine
        .task_runs_of(task_id)
        .await
        .map_err(schedule_action_error)?;
    // The store answers oldest-first (作业历史); the page's rows read
    // newest-first like the task center's listing, capped at the
    // payload bound.
    Ok(runs
        .into_iter()
        .rev()
        .take(RUN_HISTORY_LIMIT)
        .map(run_of)
        .collect())
}

/// Enables or disables one scheduled task (§3.1 / TSK-04: 禁用即停触发
/// — 已有 Run 跑完, the engine never touches a started run here). The
/// kick makes the stop immediate: the scheduler's next evaluation
/// drops the disabled task's pending merge and clears its projection.
/// An out-of-table pair (the row's state moved under the click)
/// answers `task_state_changed`.
#[tauri::command]
pub async fn set_schedule_enabled<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    task_id: TaskId,
    enabled: bool,
) -> Result<(), CommandError> {
    // T 4.6 (FR-SH-09): enabling a schedule is a scheduled trigger —
    // it needs activation (see `ui::activation`); disabling creates no
    // work and stays open.
    if enabled {
        crate::ui::activation::require_capability(
            &app,
            crate::ui::activation::ActivationCapability::Scheduled,
        )?;
    }
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine
        .set_task_enabled(task_id, enabled)
        .await
        .map_err(schedule_action_error)?;
    kick_scheduler(&app);
    Ok(())
}

/// Rewrites one scheduled task's trigger (FR-SC-07-A1: 修改
/// interval/min_gap 保存 → next_run_at 立即重算): the store validates
/// TSK-01, refuses a manual row, and **clears the stale projection**;
/// the kick makes the scheduler recompute it under the new trigger at
/// once. A below-1h interval answers the readable `invalid_interval`.
#[tauri::command]
pub async fn update_schedule<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    task_id: TaskId,
    trigger_kind: String,
    trigger_secs: u64,
) -> Result<(), CommandError> {
    let trigger = parse_trigger(&trigger_kind, trigger_secs)?;
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    engine
        .update_scheduled_trigger(task_id, &trigger)
        .await
        .map_err(schedule_action_error)?;
    kick_scheduler(&app);
    Ok(())
}

/// Saves one listing target as a scheduled task (J5 step 3 — the J2
/// card's "保存为定时任务"): resolves the pasted link with the selected
/// mode tab exactly like the manual create (the mode lives in the task
/// row, not the URL), freezes the options snapshot (`None` samples the
/// global defaults at this creation moment), and persists the trigger.
/// No run spawns here — the scheduler's first fire is immediate
/// (task-model §4's 2026-12 read: 无 Run 的调度任务首次评估即到期),
/// so the kicked evaluation starts TSK-16's 首跑全量 the moment the
/// save lands; J5 step 4's runs follow on the trigger's own cadence.
#[tauri::command]
pub async fn create_scheduled_task<R: tauri::Runtime>(
    app: tauri::AppHandle<R>,
    url: String,
    mode: String,
    options: Option<DownloadOptions>,
    display_name: Option<String>,
    trigger_kind: String,
    trigger_secs: u64,
) -> Result<TaskId, CommandError> {
    // T 4.6 (FR-SH-09): a scheduled trigger needs activation — see
    // `ui::activation`.
    crate::ui::activation::require_capability(
        &app,
        crate::ui::activation::ActivationCapability::Scheduled,
    )?;
    let kind = TargetKind::from_code(&mode).ok_or_else(|| CommandError {
        code: "unsupported_link".to_owned(),
        message: format!("unknown listing mode code: {mode}"),
    })?;
    let trigger = parse_trigger(&trigger_kind, trigger_secs)?;
    let engine = Arc::clone(app.state::<Arc<WorkEngine>>().inner());
    let options = match options {
        Some(explicit) => explicit,
        None => engine.sample_defaults().await.map_err(CommandError::from)?,
    };
    let task_id = engine
        .create_list_scheduled_task(&url, kind, &options, display_name.as_deref(), &trigger)
        .await
        .map_err(CommandError::from)?;
    kick_scheduler(&app);
    Ok(task_id)
}
