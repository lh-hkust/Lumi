//! The task model's persistence (T 2.1): the `task` / `run` / `run_item` /
//! `incremental_cursor` tables behind `domain/task-model.md` §7.
//!
//! One [`TaskModelStore`] owns one SQLite connection (the app wiring
//! opens it on the same `lumicatch.db` file the sibling stores use — WAL
//! makes concurrent connections the mode). Every method is synchronous
//! and short: the engine wraps each call in `spawn_blocking` so SQLite
//! work never runs on an async worker or the render thread (AGENTS.md).
//!
//! **State changes are gated, not trusted.** Every `transition_*` method
//! loads the current row, applies the pure transition from
//! [`super::model`] (rejecting illegal pairs with a typed error — no
//! silent overwrites), and writes the new state plus its stamps
//! (`started_at`/`finished_at`, item failure codes, the retry backjump
//! counter). Run statistics are recomputed from the item rows on every
//! item change (the aggregation is the source of truth; the columns are
//! §7's "run 含统计" projection).
//!
//! TSK-02's database-side backstop lives here too: `insert_run` maps the
//! partial unique index's constraint violation to
//! [`TaskModelError::TaskMutexViolation`] so no spawn path can create a
//! second non-terminal run for one task, even by accident.

use rusqlite::{params, Connection, OptionalExtension};

use crate::core::acquisition::options::DownloadOptions;
use crate::platform::contract::{ParsedTarget, TargetKind, TargetRef};
use crate::storage::database::{Database, DbError};

use super::model::{
    apply_item_transition, apply_run_transition, apply_task_transition, validate_interval, ItemId,
    ItemState, ResolvedTarget, RunId, RunState, TaskId, TaskModelError, TaskState,
    TransitionSubject, TriggerKind, MAX_ITEM_RETRIES,
};

/// Wraps a raw SQLite failure into the store's error surface (the
/// sibling stores' `map_err(DbError::Query)` pattern).
fn db(error: rusqlite::Error) -> TaskModelError {
    TaskModelError::Storage(DbError::Query(error))
}

/// Converts a positive SQLite rowid into the hub's run-id type.
fn run_id(rowid: i64) -> RunId {
    // SQLite rowids from this schema's INSERT are always positive; the
    // checked conversion documents that expectation.
    RunId::try_from(rowid).expect("a rowid of an inserted run is positive")
}

/// The run's statistics (§7: "run 含统计"), recomputed from the item
/// rows after every item transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunStats {
    /// Items discovered for the run.
    pub total_items: i64,
    /// Items that ended `succeeded`.
    pub succeeded: i64,
    /// Items that ended `skipped` (dedup).
    pub skipped: i64,
    /// Items that ended `failed` (retryable bucket).
    pub failed: i64,
    /// Items that ended `rejected` (final bucket).
    pub rejected: i64,
    /// Total retry backjumps (SUM of item `attempt_count`): FR-SC-01's
    /// 失败 Item 重试计入 Run 统计.
    pub retries: i64,
}

/// One `task` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRecord {
    /// The task's id.
    pub id: TaskId,
    /// The raw input the task was created from (J1: the pasted URL).
    pub source_url: String,
    /// The resolved target, once a run's parse produced it.
    pub target: Option<ResolvedTarget>,
    /// The display name seeded at creation (T 2.7, 挂账 1): the title
    /// the task center's run rows and the hub snapshots render. `None`
    /// for rows created before the column.
    pub display_name: Option<String>,
    /// The frozen options snapshot (UL #10).
    pub options: DownloadOptions,
    /// The trigger (UL #7): `manual`, or one of the T 3.6 scheduled
    /// kinds with its parameters (from `trigger_kind` + `schedule_json`).
    pub trigger: TriggerKind,
    /// The task's state (`active`/`disabled`).
    pub state: TaskState,
    /// Creation time (RFC 3339, UTC).
    pub created_at: String,
    /// The scheduler's next-run projection (T 3.6, RFC 3339 UTC):
    /// when the scheduler next expects to fire the task. `NULL` for
    /// manual or disabled tasks (TSK-04) and while a merged trigger
    /// waits on the previous run's terminal (TSK-03). A projection the
    /// scheduler re-derives every evaluation — never an input to the
    /// firing decision.
    pub next_run_at: Option<String>,
    /// The account whose session this task executes with (T 3.4,
    /// FR-AC-07): set for the login-bound kinds (`my_likes` /
    /// `my_collections` / `following_selection`), `NULL` for every
    /// public-caliber task and every task the account-deletion flow
    /// unbound. The identity half of the account kinds' DownloadTarget
    /// — the executor's session gate keys on it.
    pub account_id: Option<String>,
}

/// One `run` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    /// The run's id.
    pub id: RunId,
    /// The owning task.
    pub task_id: TaskId,
    /// The run's state.
    pub state: RunState,
    /// Queue time (RFC 3339, UTC).
    pub queued_at: String,
    /// Start time, once running.
    pub started_at: Option<String>,
    /// Terminal time, once finished.
    pub finished_at: Option<String>,
    /// The failure reason (errors.* code) for failed runs.
    pub failure_code: Option<String>,
    /// The statistics snapshot.
    pub stats: RunStats,
}

/// One `run_item` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRecord {
    /// The item's id.
    pub id: ItemId,
    /// The owning run.
    pub run_id: RunId,
    /// The work's platform.
    pub platform: String,
    /// The work's platform-side id.
    pub work_id: String,
    /// The item's state.
    pub state: ItemState,
    /// Retry backjumps so far (budget: [`MAX_ITEM_RETRIES`]).
    pub attempt_count: i64,
    /// The failure reason (errors.* code) while rejected/failed.
    pub failure_code: Option<String>,
}

/// The task-side facts one task-center run row renders from (T 2.7):
/// the display name seeded at creation (挂账 1), the resolved target's
/// kind/platform (the mode + platform badges), the target reference
/// (the title fallback), and the task's account binding (T 3.4 — the
/// row's bound-account chip keys on it). Joined per run so the listing
/// is one query, not one-per-run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunTaskFacts {
    /// The owning task's id.
    pub task_id: TaskId,
    /// The raw input the task was created from (the last-resort title
    /// fallback).
    pub source_url: String,
    /// The display name seeded at creation, when one was.
    pub display_name: Option<String>,
    /// The resolved target's kind code (`author_posts`, …), when the
    /// task resolved its target.
    pub target_kind: Option<String>,
    /// The resolved target's platform, when the task resolved it.
    pub platform: Option<String>,
    /// The target's reference id (the work id, the author id, or the
    /// variant page's list id — the resolve slot's occupant): the
    /// title fallback between the display name and the source url.
    pub reference: Option<String>,
    /// The account the task is bound to (T 3.4, FR-AC-07 可查看), when
    /// one is — the login-bound kinds carry it; the UI renders the
    /// bound-account chip from it (and the rebind lane addresses it).
    pub account_id: Option<String>,
}

/// The task-model tables over one SQLite connection.
#[derive(Debug)]
pub struct TaskModelStore {
    db: Database,
}

impl TaskModelStore {
    /// Builds the store over an opened (and migrated) database.
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    // -- task ----------------------------------------------------------------

    /// The task column list every task query selects (the 004 shape
    /// plus the display name, the T 3.6 next-run projection, and the
    /// T 3.4 account binding).
    const TASK_COLUMNS: &'static str = "id, source_url, target_kind, platform, target_work_id,
                            target_author_id, display_name, options_json, trigger_kind,
                            schedule_json, state, created_at, next_run_at, account_id";

    /// Inserts a manual task (UL #6: the persistent intent) with its
    /// frozen options snapshot, the raw source input, and the display
    /// name seeded at creation (T 2.7, 挂账 1 — the J1 flow passes the
    /// preview card's title, the J2 flow the probe's author/variant
    /// title; `None` leaves the row unnamed). The target fields stay
    /// empty until a run resolves them
    /// ([`Self::resolve_task_target`]).
    pub fn insert_manual_task(
        &self,
        source_url: &str,
        options: &DownloadOptions,
        display_name: Option<&str>,
    ) -> Result<TaskId, TaskModelError> {
        let options_json =
            serde_json::to_string(options).map_err(|error| TaskModelError::CorruptRow {
                detail: format!("the options snapshot failed to serialize: {error}"),
            })?;
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO task (source_url, options_json, trigger_kind, state, display_name)
                 VALUES (?1, ?2, 'manual', 'active', ?3)",
                params![source_url, options_json, display_name],
            )
            .map_err(db)?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Inserts a **scheduled** task (T 3.6, FR-SC-02/03): the same row
    /// shape as [`Self::insert_manual_task`] plus the trigger's kind
    /// code and its `schedule_json` parameters. TSK-01 is enforced
    /// here — the 模型层 half of the double restriction (the T 3.8 UI
    /// applies the same floor before the value ever reaches storage;
    /// a 30-minute interval is rejected with
    /// [`TaskModelError::InvalidTrigger`]). `next_run_at` starts NULL;
    /// the scheduler's first evaluation computes and persists it.
    pub fn insert_scheduled_task(
        &self,
        source_url: &str,
        options: &DownloadOptions,
        display_name: Option<&str>,
        trigger: &TriggerKind,
    ) -> Result<TaskId, TaskModelError> {
        if let TriggerKind::Interval { seconds } = *trigger {
            validate_interval(seconds)?;
        }
        let options_json =
            serde_json::to_string(options).map_err(|error| TaskModelError::CorruptRow {
                detail: format!("the options snapshot failed to serialize: {error}"),
            })?;
        let schedule_json = trigger.schedule_json();
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO task (source_url, options_json, trigger_kind, schedule_json, state,
                                   display_name)
                 VALUES (?1, ?2, ?3, ?4, 'active', ?5)",
                params![
                    source_url,
                    options_json,
                    trigger.kind_code(),
                    schedule_json,
                    display_name
                ],
            )
            .map_err(db)?;
            Ok(conn.last_insert_rowid())
        })
    }

    /// Loads one task; `TaskNotFound` when the id is unknown.
    pub fn task(&self, task_id: TaskId) -> Result<TaskRecord, TaskModelError> {
        self.db.with_conn(|conn| {
            let row = conn
                .query_row(
                    &format!("SELECT {} FROM task WHERE id = ?1", Self::TASK_COLUMNS),
                    params![task_id],
                    task_columns_of_row,
                )
                .optional()
                .map_err(db)?;
            row.ok_or(TaskModelError::TaskNotFound { task_id })
                .and_then(decode_task_row)
        })
    }

    /// Every task the scheduler owns (T 3.6): all rows whose trigger is
    /// `interval` or `idle`, **both states included** — the scheduler
    /// needs the disabled ones too, to drop their pending merges and
    /// clear the next-run projection (TSK-04: 禁用不触发不补跑). Strict
    /// per row: a corrupt trigger surfaces as the typed error (one bad
    /// row is a database problem to fix, not a scheduling decision to
    /// guess).
    pub fn scheduled_tasks(&self) -> Result<Vec<TaskRecord>, TaskModelError> {
        self.db.with_conn(|conn| {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT {} FROM task
                     WHERE trigger_kind IN ('interval', 'idle') ORDER BY id",
                    Self::TASK_COLUMNS
                ))
                .map_err(db)?;
            let rows = statement
                .query_map([], task_columns_of_row)
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            rows.into_iter().map(decode_task_row).collect()
        })
    }

    /// The task's newest run (highest id) — the scheduler's view of
    /// "上一次 Run": its state decides the coalesce regime (TSK-02/03)
    /// and its `started_at` is the interval anchor (FR-SC-02: 起算点为
    /// 上次 Run 开始时间). `Ok(None)` for a task that has never run.
    pub fn latest_run_of_task(&self, task_id: TaskId) -> Result<Option<RunRecord>, TaskModelError> {
        self.db.with_conn(|conn| {
            let row = conn
                .query_row(
                    &format!(
                        "SELECT {} FROM run WHERE task_id = ?1 ORDER BY id DESC LIMIT 1",
                        Self::RUN_COLUMNS
                    ),
                    params![task_id],
                    run_columns_of_row,
                )
                .optional()
                .map_err(db)?;
            row.map(decode_run_row).transpose()
        })
    }

    /// Persists the scheduler's next-run projection (T 3.6: RFC 3339
    /// UTC or NULL — see [`TaskRecord::next_run_at`]). The scheduler
    /// writes only this task-table column; run rows stay the engine's
    /// alone (调度器不直接写 run 行).
    pub fn set_next_run_at(
        &self,
        task_id: TaskId,
        next_run_at: Option<&str>,
    ) -> Result<(), TaskModelError> {
        self.db.with_conn(|conn| {
            let changed = conn
                .execute(
                    "UPDATE task SET next_run_at = ?2 WHERE id = ?1",
                    params![task_id, next_run_at],
                )
                .map_err(db)?;
            if changed == 0 {
                return Err(TaskModelError::TaskNotFound { task_id });
            }
            Ok(())
        })
    }

    /// Every scheduled task joined with whether it currently holds a
    /// non-terminal run (T 3.8, FR-SC-07 — the `/schedules` listing's one
    /// query): the task rows (both states — the disabled ones render their
    /// own presentation) plus the active-run flag the page's 运行中 badge
    /// and the merged-wait presentation (TSK-03) read. One connection
    /// hold; the flag is a per-task EXISTS probe, so the listing is one
    /// pass, not one-query-per-task-per-connection.
    pub fn scheduled_task_summaries(&self) -> Result<Vec<(TaskRecord, bool)>, TaskModelError> {
        self.db.with_conn(|conn| {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT {} FROM task
                     WHERE trigger_kind IN ('interval', 'idle') ORDER BY id",
                    Self::TASK_COLUMNS
                ))
                .map_err(db)?;
            let rows = statement
                .query_map([], task_columns_of_row)
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            let mut summaries = Vec::with_capacity(rows.len());
            for row in rows {
                let task = decode_task_row(row)?;
                let active: Option<i64> = conn
                    .query_row(
                        "SELECT id FROM run
                         WHERE task_id = ?1 AND state IN ('queued', 'running', 'finishing')
                         LIMIT 1",
                        params![task.id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(db)?;
                summaries.push((task, active.is_some()));
            }
            Ok(summaries)
        })
    }

    /// Rewrites one scheduled task's trigger (T 3.8, FR-SC-07-A1: 修改
    /// interval/min_gap 保存): the kind code and its `schedule_json`
    /// params, TSK-01 validated at this boundary exactly like
    /// [`Self::insert_scheduled_task`] (the 模型层 half of the double
    /// restriction — the T 3.8 dialog applies the same floor first).
    /// The stale `next_run_at` projection is **cleared by the write**:
    /// the projection is the scheduler's alone, and the kicked
    /// evaluation that follows re-derives it under the new trigger —
    /// a saved edit therefore never renders the old trigger's time.
    ///
    /// Only a scheduled row (`interval` / `idle`) may be rewritten — a
    /// manual task is the task center's surface, never the schedules
    /// page's; a manual (or missing) id answers the typed action-level
    /// error the command layer maps to `task_state_changed`.
    pub fn update_task_schedule(
        &self,
        task_id: TaskId,
        trigger: &TriggerKind,
    ) -> Result<(), TaskModelError> {
        if let TriggerKind::Interval { seconds } = *trigger {
            validate_interval(seconds)?;
        }
        let schedule_json = trigger.schedule_json();
        self.db.with_conn(|conn| {
            let current: Option<String> = conn
                .query_row(
                    "SELECT trigger_kind FROM task WHERE id = ?1",
                    params![task_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db)?;
            let current = current.ok_or(TaskModelError::TaskNotFound { task_id })?;
            if current == "manual" {
                return Err(TaskModelError::IllegalTransition {
                    subject: TransitionSubject::Task,
                    from: current,
                    to: trigger.kind_code().to_owned(),
                });
            }
            let changed = conn
                .execute(
                    "UPDATE task SET trigger_kind = ?2, schedule_json = ?3, next_run_at = NULL
                     WHERE id = ?1",
                    params![task_id, trigger.kind_code(), schedule_json],
                )
                .map_err(db)?;
            assert!(changed == 1, "the task row was just read");
            Ok(())
        })
    }

    /// Applies a task-state transition (§3.1), rejecting illegal pairs.
    pub fn set_task_state(&self, task_id: TaskId, next: TaskState) -> Result<(), TaskModelError> {
        self.db.with_conn(|conn| {
            let current_code: Option<String> = conn
                .query_row(
                    "SELECT state FROM task WHERE id = ?1",
                    params![task_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db)?;
            let current =
                parse_task_state(&current_code.ok_or(TaskModelError::TaskNotFound { task_id })?)?;
            apply_task_transition(current, next)?;
            let changed = conn
                .execute(
                    "UPDATE task SET state = ?2 WHERE id = ?1",
                    params![task_id, next.code()],
                )
                .map_err(db)?;
            assert!(changed == 1, "the task row was just read");
            Ok(())
        })
    }

    /// Fills the task's target fields from a parsed URL — the first
    /// resolution wins: an already-resolved task (a list task created
    /// with its selected mode through `create_list_task`, T 2.2) keeps
    /// its stored kind even when a later run's parse of the same URL
    /// yields a different one (a homepage link always parses
    /// `author_posts`; the mode selection lives in the task row, not
    /// the URL). `Ok(())` when the task was already resolved; nothing
    /// is ever overwritten.
    ///
    /// The J2 link variants (T 2.2, 合集/音乐页) resolve with their kind
    /// (`author_posts`) and the page id in the author slot — a
    /// *projection* for display/history; the executor re-parses the
    /// source URL each run to recover the variant the flat task row
    /// cannot carry.
    pub fn resolve_task_target(
        &self,
        task_id: TaskId,
        target: &ParsedTarget,
    ) -> Result<(), TaskModelError> {
        let (work_id, author_id) = match &target.reference {
            TargetRef::Work { work_id } => (Some(work_id.as_str().to_owned()), None),
            TargetRef::Author { author_id } => (None, Some(author_id.as_str().to_owned())),
            TargetRef::Listing { list_id, .. } => (None, Some(list_id.as_str().to_owned())),
            // The account kinds (T 3.4): the logged-in account is the
            // identity — no URL-derived work/author id; the binding
            // column carries the reference (bind_task_account).
            TargetRef::Account => (None, None),
        };
        self.db.with_conn(|conn| {
            let changed = conn
                .execute(
                    "UPDATE task SET target_kind = ?2, platform = ?3,
                            target_work_id = ?4, target_author_id = ?5
                     WHERE id = ?1 AND target_kind IS NULL",
                    params![
                        task_id,
                        target.kind.code(),
                        target.platform.as_str(),
                        work_id,
                        author_id
                    ],
                )
                .map_err(db)?;
            if changed == 0 {
                // Either the task is missing, or it was already resolved
                // and the first resolution stands. A missing task is the
                // typed error; an already-resolved one is a no-op.
                let exists: Option<i64> = conn
                    .query_row(
                        "SELECT id FROM task WHERE id = ?1",
                        params![task_id],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(db)?;
                return match exists {
                    Some(_) => Ok(()),
                    None => Err(TaskModelError::TaskNotFound { task_id }),
                };
            }
            Ok(())
        })
    }

    // -- the account binding (T 3.4 / FR-AC-07) -------------------------

    /// Binds (or rebinds — H1 换绑) one task to an account: the session
    /// reference the login-bound kinds execute with. Deliberately **not**
    /// first-write-wins — the rebind is the documented lane for swapping
    /// a task onto a recovered account; the creation flow and the rebind
    /// command share this one write. `TaskNotFound` for an unknown task.
    pub fn bind_task_account(
        &self,
        task_id: TaskId,
        account_id: &str,
    ) -> Result<(), TaskModelError> {
        self.db.with_conn(|conn| {
            let changed = conn
                .execute(
                    "UPDATE task SET account_id = ?2 WHERE id = ?1",
                    params![task_id, account_id],
                )
                .map_err(db)?;
            if changed == 0 {
                return Err(TaskModelError::TaskNotFound { task_id });
            }
            Ok(())
        })
    }

    /// The tasks currently bound to one account (FR-AC-04-A2's 受影响任务
    /// list, oldest first): each row's id and display name — the
    /// account-deletion dialog's entries, read through the
    /// [`crate::account::AccountBindings`] port (see `bindings.rs`).
    pub fn bound_tasks_of_account(
        &self,
        account_id: &str,
    ) -> Result<Vec<(TaskId, Option<String>)>, TaskModelError> {
        self.db.with_conn(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT id, display_name FROM task
                      WHERE account_id = ?1 ORDER BY id",
                )
                .map_err(db)?;
            let rows = statement
                .query_map(params![account_id], |row| {
                    Ok((row.get::<_, TaskId>(0)?, row.get::<_, Option<String>>(1)?))
                })
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            Ok(rows)
        })
    }

    /// Unbinds every task bound to one account (the account-deletion
    /// flow's pre-step, FR-AC-04-A2 解绑): how many rows went `NULL`.
    /// Idempotent — an already-unbound account answers zero.
    pub fn unbind_tasks_of_account(&self, account_id: &str) -> Result<usize, TaskModelError> {
        self.db.with_conn(|conn| {
            conn.execute(
                "UPDATE task SET account_id = NULL WHERE account_id = ?1",
                params![account_id],
            )
            .map_err(db)
        })
    }

    // -- run -----------------------------------------------------------------

    /// The run column list every run query selects.
    const RUN_COLUMNS: &'static str = "id, task_id, state, queued_at, started_at, finished_at,
                                       failure_code, total_items, succeeded_count, skipped_count,
                                       failed_count, rejected_count, retry_count";

    /// The task's current non-terminal run (TSK-02's active one), if any.
    pub fn active_run_of_task(&self, task_id: TaskId) -> Result<Option<RunRecord>, TaskModelError> {
        self.db.with_conn(|conn| {
            let row = conn
                .query_row(
                    &format!(
                        "SELECT {} FROM run
                         WHERE task_id = ?1 AND state IN ('queued', 'running', 'finishing')",
                        Self::RUN_COLUMNS
                    ),
                    params![task_id],
                    run_columns_of_row,
                )
                .optional()
                .map_err(db)?;
            row.map(decode_run_row).transpose()
        })
    }

    /// Inserts a queued run for the task (§3.2's entry state). The
    /// TSK-02 partial unique index rejects a second non-terminal run —
    /// surfaced as [`TaskModelError::TaskMutexViolation`].
    pub fn insert_run(&self, task_id: TaskId) -> Result<RunId, TaskModelError> {
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO run (task_id, state) VALUES (?1, 'queued')",
                params![task_id],
            )
            .map_err(|error| match error {
                rusqlite::Error::SqliteFailure(failure, _)
                    if failure.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    TaskModelError::TaskMutexViolation { task_id }
                }
                other => db(other),
            })?;
            Ok(run_id(conn.last_insert_rowid()))
        })
    }

    /// Loads one run; `RunNotFound` when the id is unknown.
    pub fn run(&self, run_id: RunId) -> Result<RunRecord, TaskModelError> {
        self.db.with_conn(|conn| load_run(conn, run_id))
    }

    /// Every run of a task, oldest first — 作业历史 (FR-SC-01-A1's
    /// "计入作业历史").
    pub fn runs_of_task(&self, task_id: TaskId) -> Result<Vec<RunRecord>, TaskModelError> {
        self.db.with_conn(|conn| {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT {} FROM run WHERE task_id = ?1 ORDER BY id",
                    Self::RUN_COLUMNS
                ))
                .map_err(db)?;
            let rows = statement
                .query_map(params![task_id], run_columns_of_row)
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            rows.into_iter().map(decode_run_row).collect()
        })
    }

    /// Applies one run-state transition (§3.2), rejecting illegal pairs
    /// and stamping `started_at` (entering running) / `finished_at`
    /// (entering a terminal state). The judgment-driven two-step
    /// (`running → finishing → terminal`) is [`Self::finish_run`].
    pub fn transition_run(
        &self,
        run_id: RunId,
        next: RunState,
    ) -> Result<RunRecord, TaskModelError> {
        self.db.with_conn(|conn| {
            let (task_id, current) = load_run_task_and_state(conn, run_id)?;
            let checked = apply_run_transition(current, next)?;
            write_run_state(conn, run_id, task_id, checked)?;
            refresh_run_stats(conn, run_id).map_err(db)?;
            load_run(conn, run_id)
        })
    }

    // -- task center listing (T 2.7) -------------------------------------

    /// The joined select behind the task-center queries: every run
    /// column (table-prefixed, names unique in the result) plus the
    /// task's display facts under `task_*` aliases.
    const TASK_CENTER_SELECT: &'static str = "r.id, r.task_id, r.state, r.queued_at,
                 r.started_at, r.finished_at, r.failure_code, r.total_items,
                 r.succeeded_count, r.skipped_count, r.failed_count, r.rejected_count,
                 r.retry_count,
                 t.source_url AS task_source_url, t.display_name AS task_display_name,
                 t.target_kind AS task_target_kind, t.platform AS task_platform,
                 t.target_work_id AS task_target_work_id,
                 t.target_author_id AS task_target_author_id,
                 t.account_id AS task_account_id";

    /// Every run (newest first) joined with its task's facts — the
    /// task center's one-shot listing (T 2.7). `limit` bounds the row
    /// count (the UI virtualizes; the durable history still grows
    /// unbounded — the cap is a payload bound, not a retention rule).
    pub fn runs_with_task_facts(
        &self,
        limit: i64,
    ) -> Result<Vec<(RunRecord, RunTaskFacts)>, TaskModelError> {
        self.db.with_conn(|conn| {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT {} FROM run r JOIN task t ON t.id = r.task_id
                     ORDER BY r.id DESC LIMIT ?1",
                    Self::TASK_CENTER_SELECT
                ))
                .map_err(db)?;
            let rows = statement
                .query_map([limit], run_columns_with_task_facts_of_row)
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            rows.into_iter().map(decode_task_center_row).collect()
        })
    }

    /// One run's row joined with its task facts (the task center's
    /// single-row refresh — the event-driven bridge re-reads exactly
    /// the run a `run_progress` snapshot touched). `RunNotFound` for an
    /// unknown id.
    pub fn run_with_task_facts(
        &self,
        run_id: RunId,
    ) -> Result<(RunRecord, RunTaskFacts), TaskModelError> {
        self.db.with_conn(|conn| {
            let row = conn
                .query_row(
                    &format!(
                        "SELECT {} FROM run r JOIN task t ON t.id = r.task_id
                         WHERE r.id = ?1",
                        Self::TASK_CENTER_SELECT
                    ),
                    params![run_id as i64],
                    run_columns_with_task_facts_of_row,
                )
                .optional()
                .map_err(db)?;
            let row = row.ok_or(TaskModelError::RunNotFound { run_id })?;
            decode_task_center_row(row)
        })
    }

    /// Closes a run through `finishing` into its judged terminal:
    /// `running → finishing → terminal`, stamped and
    /// statistics-refreshed, in one connection hold. Used both by the
    /// item-driven judgment (the terminal computed by
    /// [`super::model::judge_terminal`]) and the run-level block
    /// (`Failed` + code).
    pub fn finish_run(
        &self,
        run_id: RunId,
        terminal: RunState,
        failure_code: Option<&str>,
    ) -> Result<RunRecord, TaskModelError> {
        self.db.with_conn(|conn| {
            let (task_id, current) = load_run_task_and_state(conn, run_id)?;
            // Reaching the finish step twice (a stale executor racing a
            // retry reopen, say) is an illegal transition, rejected here.
            let checked = apply_run_transition(current, RunState::Finishing)?;
            write_run_state(conn, run_id, task_id, checked)?;
            let terminal = apply_run_transition(RunState::Finishing, terminal)?;
            write_run_state(conn, run_id, task_id, terminal)?;
            if terminal == RunState::Failed {
                conn.execute(
                    "UPDATE run SET failure_code = ?2 WHERE id = ?1",
                    params![run_id as i64, failure_code],
                )
                .map_err(db)?;
            } else if terminal == RunState::Partial {
                // A partial run keeps the first negative item's reason
                // (T 2.2: the batch walk's judged terminal carries it —
                // the task center's run row and the J1-style surface
                // render it; the per-item codes stay the detail view's
                // own).
                conn.execute(
                    "UPDATE run SET failure_code = ?2 WHERE id = ?1",
                    params![run_id as i64, failure_code],
                )
                .map_err(db)?;
            } else {
                // A green re-judgment clears an earlier failure code (a
                // run that re-judged green after its retries succeeded);
                // a cancel never carries one.
                conn.execute(
                    "UPDATE run SET failure_code = NULL WHERE id = ?1",
                    params![run_id as i64],
                )
                .map_err(db)?;
            }
            refresh_run_stats(conn, run_id).map_err(db)?;
            load_run(conn, run_id)
        })
    }

    // -- item ----------------------------------------------------------------

    /// Inserts a discovered item (`pending`, §3.3's entry state) for one
    /// work of the run — **idempotent discovery**: the
    /// `idx_run_item_work` unique index already covers this
    /// `(run_id, platform, work_id)` (a work re-served by a retried
    /// listing page, FR-DL-02-A1 条目零重复), and the existing row's id
    /// is returned instead of an error, so a page retry can never
    /// duplicate an item.
    pub fn insert_item(
        &self,
        run_id: RunId,
        platform: &str,
        work_id: &str,
    ) -> Result<ItemId, TaskModelError> {
        self.db.with_conn(|conn| {
            let result = conn.execute(
                "INSERT INTO run_item (run_id, platform, work_id, state)
                 VALUES (?1, ?2, ?3, 'pending')",
                params![run_id as i64, platform, work_id],
            );
            match result {
                Ok(_) => Ok(conn.last_insert_rowid()),
                Err(rusqlite::Error::SqliteFailure(failure, _))
                    if failure.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    // The work is already discovered in this run — the
                    // unique index said so. Return the standing row.
                    let existing = conn
                        .query_row(
                            "SELECT id FROM run_item
                             WHERE run_id = ?1 AND platform = ?2 AND work_id = ?3",
                            params![run_id as i64, platform, work_id],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(db)?;
                    existing.ok_or_else(|| TaskModelError::CorruptRow {
                        detail: format!(
                            "the unique index fired but no row exists for {platform}/{work_id}"
                        ),
                    })
                }
                Err(other) => Err(db(other)),
            }
        })
    }

    /// Loads one item; `ItemNotFound` when the id is unknown.
    pub fn item(&self, item_id: ItemId) -> Result<ItemRecord, TaskModelError> {
        self.db.with_conn(|conn| load_item(conn, item_id))
    }

    /// Every item of a run, discovery order.
    pub fn items_of_run(&self, run_id: RunId) -> Result<Vec<ItemRecord>, TaskModelError> {
        self.db.with_conn(|conn| {
            let mut statement = conn
                .prepare(
                    "SELECT id, run_id, platform, work_id, state, attempt_count, failure_code
                     FROM run_item WHERE run_id = ?1 ORDER BY id",
                )
                .map_err(db)?;
            let rows = statement
                .query_map(params![run_id as i64], |row| {
                    Ok((
                        row.get::<_, ItemId>("id")?,
                        row.get::<_, i64>("run_id")?,
                        row.get::<_, String>("platform")?,
                        row.get::<_, String>("work_id")?,
                        row.get::<_, String>("state")?,
                        row.get::<_, i64>("attempt_count")?,
                        row.get::<_, Option<String>>("failure_code")?,
                    ))
                })
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            rows.into_iter().map(decode_item_row).collect()
        })
    }

    /// The retry reopen, applied as one unit (the engine's
    /// [`retry_item`](super::engine) entry): the run's
    /// `partial/failed → running` and the item's
    /// `failed → fetching_meta` backjump (its counter incremented, the
    /// run's retry statistics following). Either both apply or neither
    /// does — a half-reopened run is never left behind.
    pub fn reopen_for_retry(&self, run_id: RunId, item_id: ItemId) -> Result<(), TaskModelError> {
        self.db.with_conn(|conn| {
            let (task_id, run_state) = load_run_task_and_state(conn, run_id)?;
            let checked_run = apply_run_transition(run_state, RunState::Running)?;
            let item = load_item(conn, item_id)?;
            apply_item_transition(item.state, ItemState::FetchingMeta)?;
            if item.attempt_count >= MAX_ITEM_RETRIES {
                // Mirror of the engine's budget check: the store refuses
                // a legal backjump past the limit (重试上限 3).
                return Err(TaskModelError::MaxRetriesExceeded { item_id });
            }
            write_run_state(conn, run_id, task_id, checked_run)?;
            conn.execute(
                "UPDATE run_item SET state = 'fetching_meta', failure_code = NULL,
                        attempt_count = ?2
                 WHERE id = ?1",
                params![item_id, item.attempt_count + 1],
            )
            .map_err(db)?;
            refresh_run_stats(conn, run_id).map_err(db)?;
            Ok(())
        })
    }

    /// Applies one item-state transition (§3.3), rejecting illegal pairs,
    /// maintaining the failure code and the retry backjump counter
    /// (`failed → fetching_meta` increments `attempt_count`), and
    /// refreshing the owning run's statistics. A legal backjump past the
    /// retry budget ([`MAX_ITEM_RETRIES`]) is refused here too — the
    /// store mirrors the engine's budget check so no caller can bypass
    /// 重试上限 3.
    pub fn transition_item(
        &self,
        item_id: ItemId,
        next: ItemState,
        failure_code: Option<&str>,
    ) -> Result<ItemRecord, TaskModelError> {
        self.db.with_conn(|conn| {
            let current = load_item(conn, item_id)?;
            let checked = apply_item_transition(current.state, next)?;
            let backjump = current.state == ItemState::Failed && next == ItemState::FetchingMeta;
            if backjump && current.attempt_count >= MAX_ITEM_RETRIES {
                return Err(TaskModelError::MaxRetriesExceeded { item_id });
            }
            conn.execute(
                "UPDATE run_item SET state = ?2, failure_code = ?3, attempt_count = ?4
                 WHERE id = ?1",
                params![
                    item_id,
                    checked.code(),
                    failure_code,
                    if backjump {
                        current.attempt_count + 1
                    } else {
                        current.attempt_count
                    }
                ],
            )
            .map_err(db)?;
            refresh_run_stats(conn, current.run_id).map_err(db)?;
            load_item(conn, item_id)
        })
    }

    /// Whether every item of the run is in a terminal state (the
    /// precondition of `running → finishing`).
    pub fn all_items_terminal(&self, run_id: RunId) -> Result<bool, TaskModelError> {
        self.db.with_conn(|conn| {
            let unfinished: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM run_item
                     WHERE run_id = ?1 AND state NOT IN
                           ('succeeded', 'skipped', 'rejected', 'failed')",
                    params![run_id as i64],
                    |row| row.get(0),
                )
                .map_err(db)?;
            Ok(unfinished == 0)
        })
    }

    // -- scheduler reads (T 3.6/3.7) ------------------------------------------

    /// Every `queued` run (waiting on the engine's gate), oldest
    /// first — T 3.7's manual-priority check reads this: while any
    /// user-started run sits queued, the scheduler's startup
    /// catch-up wave holds its release (TSK-07/A3). Read-only, the
    /// same strictness as [`Self::interrupted_runs`].
    pub fn queued_runs(&self) -> Result<Vec<RunRecord>, TaskModelError> {
        self.db.with_conn(|conn| {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT {} FROM run WHERE state = 'queued' ORDER BY id",
                    Self::RUN_COLUMNS
                ))
                .map_err(db)?;
            let rows = statement
                .query_map([], run_columns_of_row)
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            rows.into_iter().map(decode_run_row).collect()
        })
    }

    // -- crash recovery (T 2.4, TSK-17) ---------------------------------------

    /// Every non-terminal run (`queued`/`running`/`finishing`), oldest
    /// first — the crash sweep's input. A healthy database at a clean
    /// shutdown answers empty (all runs reached a terminal state).
    pub fn interrupted_runs(&self) -> Result<Vec<RunRecord>, TaskModelError> {
        self.db.with_conn(|conn| {
            let mut statement = conn
                .prepare(&format!(
                    "SELECT {} FROM run
                     WHERE state IN ('queued', 'running', 'finishing') ORDER BY id",
                    Self::RUN_COLUMNS
                ))
                .map_err(db)?;
            let rows = statement
                .query_map([], run_columns_of_row)
                .map_err(db)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(db)?;
            rows.into_iter().map(decode_run_row).collect()
        })
    }

    /// Closes one non-terminal run as `failed{interrupted}` — TSK-17's
    /// 崩溃恢复 mark (程序中断), applied with its items in **one
    /// transaction** and through the state machine's own legal edges —
    /// no transition was added for the sweep.
    ///
    /// The documented walk:
    ///
    /// * **Run** — `queued → running → finishing → failed` (or the
    ///   suffix of that path from wherever the crash froze the run).
    ///   TSK-17's mark is a run-level block in §3.2's sense (like 登录
    ///   失效/目标不存在), and the existing edges already admit a path
    ///   from every non-terminal state to `failed` — so the sweep walks
    ///   them instead of adding `queued → failed` shortcuts. Walking
    ///   through `running` stamps `started_at` for a run that never
    ///   actually started (a `queued` crash): ASSUMPTION — the sweep
    ///   runs the run's lifecycle forward to its terminal, so both
    ///   stamps read "resolved by the sweep at restart", which is the
    ///   truthful account of a run whose executor died.
    /// * **Items** — each non-terminal item lands in the *retryable*
    ///   `failed{interrupted}` bucket (§3.3): `fetching_meta`/`downloading`
    ///   have a direct `→ failed` edge; `pending` does not, so it walks
    ///   `pending → fetching_meta → failed`. Terminal items keep the
    ///   state they genuinely reached (the crash did not un-finish
    ///   them), and `attempt_count` is untouched — the sweep is not a
    ///   retry, and the untouched budget keeps 可重试语义 available:
    ///   after the restart the user can either retry an item in place
    ///   (重试不新建 Run, the run reopens from `failed`) or re-execute
    ///   the whole task (a fresh run — TSK-17: 任务不变，可重新触发).
    /// * A run found already terminal is refused with
    ///   [`TaskModelError::RunNotInterrupted`] — it closed between the
    ///   sweep's query and this write, and re-marking a legitimately
    ///   finished run as interrupted would be a lie.
    ///
    /// A crash *during* the sweep leaves the transaction rolled back —
    /// the next startup re-selects the still-non-terminal run and sweeps
    /// it again (idempotent by construction).
    pub fn fail_interrupted_run(&self, run_id: RunId) -> Result<RunRecord, TaskModelError> {
        let code = super::recovery::INTERRUPTED_CODE;
        self.db.with_conn(|conn| {
            let (task_id, current) = load_run_task_and_state(conn, run_id)?;
            let run_path: &[RunState] = match current {
                RunState::Queued => &[RunState::Running, RunState::Finishing, RunState::Failed],
                RunState::Running => &[RunState::Finishing, RunState::Failed],
                RunState::Finishing => &[RunState::Failed],
                terminal => {
                    return Err(TaskModelError::RunNotInterrupted {
                        run_id,
                        state: terminal,
                    })
                }
            };
            let transaction = conn.unchecked_transaction().map_err(db)?;
            sweep_run_items(&transaction, run_id, code)?;
            let mut from = current;
            for next in run_path {
                apply_run_transition(from, *next)?;
                write_run_state(&transaction, run_id, task_id, *next)?;
                from = *next;
            }
            transaction
                .execute(
                    "UPDATE run SET failure_code = ?2 WHERE id = ?1",
                    params![run_id as i64, code],
                )
                .map_err(db)?;
            refresh_run_stats(&transaction, run_id).map_err(db)?;
            transaction.commit().map_err(db)?;
            load_run(conn, run_id)
        })
    }

    // -- incremental cursor (the table is §7's mapping; T 2.5 landed the
    //    behavior — TSK-15: 游标只在 Run 终态时持久化, written by the
    //    live executor's settle tail via the ledger's `write_cursor`;
    //    never mid-run, never the startup sweep) ------------------------

    /// Persists the task's incremental cursor (the posts caliber's
    /// watermark — decimal Unix seconds; likes/collections tasks never
    /// write one, 早停无游标值).
    pub fn upsert_cursor(&self, task_id: TaskId, cursor_value: &str) -> Result<(), TaskModelError> {
        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO incremental_cursor (task_id, cursor_value)
                 VALUES (?1, ?2)
                 ON CONFLICT(task_id) DO UPDATE SET
                    cursor_value = excluded.cursor_value,
                    updated_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')",
                params![task_id, cursor_value],
            )
            .map_err(db)?;
            Ok(())
        })
    }

    /// The task's incremental cursor, when one was persisted.
    pub fn cursor(&self, task_id: TaskId) -> Result<Option<String>, TaskModelError> {
        self.db.with_conn(|conn| {
            let value = conn
                .query_row(
                    "SELECT cursor_value FROM incremental_cursor WHERE task_id = ?1",
                    params![task_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db)?;
            Ok(value)
        })
    }
}

// ---------------------------------------------------------------------------
// Row plumbing
// ---------------------------------------------------------------------------

/// The raw run columns as strings/ints; state parsing happens in
/// [`decode_run_row`] so strict-parse failures surface as typed errors.
type RunRow = (
    i64,
    TaskId,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    i64,
    i64,
    i64,
    i64,
    i64,
    i64,
);

/// Reads the run column list ([`TaskModelStore::RUN_COLUMNS`]).
fn run_columns_of_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    Ok((
        row.get("id")?,
        row.get("task_id")?,
        row.get("state")?,
        row.get("queued_at")?,
        row.get("started_at")?,
        row.get("finished_at")?,
        row.get("failure_code")?,
        row.get("total_items")?,
        row.get("succeeded_count")?,
        row.get("skipped_count")?,
        row.get("failed_count")?,
        row.get("rejected_count")?,
        row.get("retry_count")?,
    ))
}

/// Strict-decodes one run row.
fn decode_run_row(row: RunRow) -> Result<RunRecord, TaskModelError> {
    let (
        id,
        task_id,
        state_code,
        queued_at,
        started_at,
        finished_at,
        failure_code,
        total,
        succ,
        skipped,
        failed,
        rejected,
        retries,
    ) = row;
    let state = RunState::from_code(&state_code).ok_or_else(|| TaskModelError::CorruptRow {
        detail: format!("unknown run state {state_code:?}"),
    })?;
    Ok(RunRecord {
        id: run_id(id),
        task_id,
        state,
        queued_at,
        started_at,
        finished_at,
        failure_code,
        stats: RunStats {
            total_items: total,
            succeeded: succ,
            skipped,
            failed,
            rejected,
            retries,
        },
    })
}

/// The raw item columns; state parsing happens in [`decode_item_row`].
type ItemRow = (ItemId, i64, String, String, String, i64, Option<String>);

/// The task-facts half of the task-center select: the `task_*` aliases
/// as strings.
type TaskFactsRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Reads the task-center select's run columns plus the aliased task
/// columns (the run half reuses [`run_columns_of_row`]'s name mapping —
/// the joined result keeps those names unique).
fn run_columns_with_task_facts_of_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<(RunRow, TaskFactsRow)> {
    Ok((
        run_columns_of_row(row)?,
        (
            row.get("task_source_url")?,
            row.get("task_display_name")?,
            row.get("task_target_kind")?,
            row.get("task_platform")?,
            row.get("task_target_work_id")?,
            row.get("task_target_author_id")?,
            row.get("task_account_id")?,
        ),
    ))
}

/// Strict-decodes the task-facts half; the reference is the resolve
/// slot's occupant (the work id, else the author/list id). `task_id`
/// comes from the run row (the join's own task id column is not
/// selected — the run row already carries it).
fn decode_task_facts(task_id: TaskId, row: TaskFactsRow) -> Result<RunTaskFacts, TaskModelError> {
    let (source_url, display_name, target_kind, platform, work_id, author_id, account_id) = row;
    let reference = work_id.or(author_id);
    Ok(RunTaskFacts {
        task_id,
        source_url,
        display_name,
        target_kind,
        platform,
        reference,
        account_id,
    })
}

/// Splits one joined row into its strict-decoded halves (the run's
/// state codes parse strictly — a corrupt row is a typed error, never a
/// silent default).
fn decode_task_center_row(
    row: (RunRow, TaskFactsRow),
) -> Result<(RunRecord, RunTaskFacts), TaskModelError> {
    let (run_row, facts_row) = row;
    let run = decode_run_row(run_row)?;
    let facts = decode_task_facts(run.task_id, facts_row)?;
    Ok((run, facts))
}

/// Strict-decodes one item row.
fn decode_item_row(row: ItemRow) -> Result<ItemRecord, TaskModelError> {
    let (id, run, platform, work_id, state_code, attempts, failure_code) = row;
    let state = ItemState::from_code(&state_code).ok_or_else(|| TaskModelError::CorruptRow {
        detail: format!("unknown item state {state_code:?}"),
    })?;
    Ok(ItemRecord {
        id,
        run_id: run_id(run),
        platform,
        work_id,
        state,
        attempt_count: attempts,
        failure_code,
    })
}

/// Loads a run's owning task and state (query-row + strict parse).
fn load_run_task_and_state(
    conn: &Connection,
    run_id: RunId,
) -> Result<(TaskId, RunState), TaskModelError> {
    let row: Option<(TaskId, String)> = conn
        .query_row(
            "SELECT task_id, state FROM run WHERE id = ?1",
            params![run_id as i64],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(db)?;
    let (task_id, code) = row.ok_or(TaskModelError::RunNotFound { run_id })?;
    let state = RunState::from_code(&code).ok_or_else(|| TaskModelError::CorruptRow {
        detail: format!("unknown run state {code:?}"),
    })?;
    Ok((task_id, state))
}

/// Loads one item row.
fn load_item(conn: &Connection, item_id: ItemId) -> Result<ItemRecord, TaskModelError> {
    let row = conn
        .query_row(
            "SELECT id, run_id, platform, work_id, state, attempt_count, failure_code
             FROM run_item WHERE id = ?1",
            params![item_id],
            |row| {
                Ok((
                    row.get::<_, ItemId>("id")?,
                    row.get::<_, i64>("run_id")?,
                    row.get::<_, String>("platform")?,
                    row.get::<_, String>("work_id")?,
                    row.get::<_, String>("state")?,
                    row.get::<_, i64>("attempt_count")?,
                    row.get::<_, Option<String>>("failure_code")?,
                ))
            },
        )
        .optional()
        .map_err(db)?;
    decode_item_row(row.ok_or(TaskModelError::ItemNotFound { item_id })?)
}

/// Loads a whole run row.
fn load_run(conn: &Connection, run_id: RunId) -> Result<RunRecord, TaskModelError> {
    let row = conn
        .query_row(
            "SELECT id, task_id, state, queued_at, started_at, finished_at, failure_code,
                    total_items, succeeded_count, skipped_count, failed_count,
                    rejected_count, retry_count
             FROM run WHERE id = ?1",
            params![run_id as i64],
            run_columns_of_row,
        )
        .optional()
        .map_err(db)?;
    decode_run_row(row.ok_or(TaskModelError::RunNotFound { run_id })?)
}

/// Writes one run-state change plus its stamps (`started_at` on entering
/// running, `finished_at` on entering a terminal state).
///
/// Entering `running` also **clears the terminal stamps** (`finished_at`,
/// `failure_code`): the only edge back into running from a terminal state
/// is the retry reopen, and a reader judging terminality by timestamps
/// would otherwise see a reopened run still carrying its previous
/// terminal's stamps (T 2.1 review, minor 2). Fresh `queued → running`
/// runs already hold `NULL` stamps, so the clear is a no-op there.
fn write_run_state(
    conn: &Connection,
    run_id: RunId,
    task_id: TaskId,
    next: RunState,
) -> Result<(), TaskModelError> {
    let changed = if next == RunState::Running {
        conn.execute(
            "UPDATE run SET state = ?2, started_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now'),
                    finished_at = NULL, failure_code = NULL
             WHERE id = ?1",
            params![run_id as i64, next.code()],
        )
    } else if next.is_terminal() {
        conn.execute(
            "UPDATE run SET state = ?2, finished_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
             WHERE id = ?1",
            params![run_id as i64, next.code()],
        )
    } else {
        conn.execute(
            "UPDATE run SET state = ?2 WHERE id = ?1",
            params![run_id as i64, next.code()],
        )
    }
    .map_err(|error| map_run_write_error(error, task_id))?;
    if changed == 0 {
        return Err(TaskModelError::RunNotFound { run_id });
    }
    Ok(())
}

/// The TSK-02 write-side mapping (T 2.1 review, minor 1): an UPDATE that
/// moves a run *into* the non-terminal set can trip the partial unique
/// index when another non-terminal run for the same task already exists
/// — the retry reopen (`partial/failed → running`, which does not hold
/// the engine's spawn lock) racing a fresh `spawn_run` that won the
/// insert. [`TaskModelStore::insert_run`] already maps its own violation
/// to [`TaskModelError::TaskMutexViolation`]; this is the write-side
/// twin, so that race surfaces as the typed mutex error instead of a
/// generic `Storage(DbError::Query)` — the engine's spawn path can
/// coalesce on it, and TSK-02's invariant stays observable. The
/// invariant itself is unchanged: the UPDATE is rejected either way.
fn map_run_write_error(error: rusqlite::Error, task_id: TaskId) -> TaskModelError {
    match error {
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            TaskModelError::TaskMutexViolation { task_id }
        }
        other => db(other),
    }
}

/// The item half of [`TaskModelStore::fail_interrupted_run`]: lands every
/// non-terminal item of one swept run in the retryable `failed` bucket
/// with the sweep's failure code, through the §3.3 table's own edges.
/// Terminal items are left exactly as they are; `attempt_count` never
/// moves (the sweep is not a retry — see `fail_interrupted_run`'s docs).
fn sweep_run_items(conn: &Connection, run_id: RunId, code: &str) -> Result<(), TaskModelError> {
    let mut statement = conn
        .prepare("SELECT id, state FROM run_item WHERE run_id = ?1 ORDER BY id")
        .map_err(db)?;
    let rows = statement
        .query_map(params![run_id as i64], |row| {
            Ok((row.get::<_, ItemId>("id")?, row.get::<_, String>("state")?))
        })
        .map_err(db)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db)?;
    for (item_id, state_code) in rows {
        let state =
            ItemState::from_code(&state_code).ok_or_else(|| TaskModelError::CorruptRow {
                detail: format!("unknown item state {state_code:?}"),
            })?;
        // `pending` has no direct failed edge (§3.3) — its walk steps
        // through `fetching_meta` first; only the final step of a walk
        // carries the failure code (it documents a terminal failure).
        let walk: &[ItemState] = match state {
            ItemState::Pending => &[ItemState::FetchingMeta, ItemState::Failed],
            ItemState::FetchingMeta | ItemState::Downloading => &[ItemState::Failed],
            _ => continue, // terminal: the crash did not un-finish it
        };
        let mut from = state;
        for (step, next) in walk.iter().enumerate() {
            apply_item_transition(from, *next)?;
            let failure_code = if step + 1 == walk.len() {
                Some(code)
            } else {
                None
            };
            conn.execute(
                "UPDATE run_item SET state = ?2, failure_code = ?3 WHERE id = ?1",
                params![item_id, next.code(), failure_code],
            )
            .map_err(db)?;
            from = *next;
        }
    }
    Ok(())
}

/// Recomputes the run's statistic columns from the item rows — the
/// aggregation is the source of truth (§7's projection).
fn refresh_run_stats(conn: &Connection, run_id: RunId) -> Result<(), rusqlite::Error> {
    conn.execute(
        "UPDATE run SET
            total_items = (SELECT COUNT(*) FROM run_item WHERE run_id = ?1),
            succeeded_count =
                (SELECT COUNT(*) FROM run_item WHERE run_id = ?1 AND state = 'succeeded'),
            skipped_count =
                (SELECT COUNT(*) FROM run_item WHERE run_id = ?1 AND state = 'skipped'),
            failed_count =
                (SELECT COUNT(*) FROM run_item WHERE run_id = ?1 AND state = 'failed'),
            rejected_count =
                (SELECT COUNT(*) FROM run_item WHERE run_id = ?1 AND state = 'rejected'),
            retry_count =
                (SELECT COALESCE(SUM(attempt_count), 0) FROM run_item WHERE run_id = ?1)
         WHERE id = ?1",
        params![run_id as i64],
    )?;
    Ok(())
}

/// Rebuilds the resolved target from its stored columns.
fn resolved_target(
    target_kind: Option<String>,
    platform: Option<String>,
    work_id: Option<String>,
    author_id: Option<String>,
) -> Option<ResolvedTarget> {
    let kind_code = target_kind?;
    let platform = platform?;
    Some(ResolvedTarget {
        platform,
        kind: TargetKind::ALL
            .into_iter()
            .find(|kind| kind.code() == kind_code)?,
        work_id,
        author_id,
    })
}

/// Parses the frozen options snapshot.
fn parse_options(json: &str) -> Result<DownloadOptions, TaskModelError> {
    serde_json::from_str(json).map_err(|error| TaskModelError::CorruptRow {
        detail: format!("the stored options snapshot is unreadable: {error}"),
    })
}

/// The raw task columns as strings; state and trigger parsing happens
/// in [`decode_task_row`] so strict-parse failures surface as typed
/// errors.
type TaskRow = (
    TaskId,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
    String,
    Option<String>,
    String,
    String,
    Option<String>,
    Option<String>,
);

/// Reads the task column list ([`TaskModelStore::TASK_COLUMNS`] plus
/// the schedule params the trigger parse needs).
fn task_columns_of_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskRow> {
    Ok((
        row.get("id")?,
        row.get("source_url")?,
        row.get("target_kind")?,
        row.get("platform")?,
        row.get("target_work_id")?,
        row.get("target_author_id")?,
        row.get("display_name")?,
        row.get("options_json")?,
        row.get("trigger_kind")?,
        row.get("schedule_json")?,
        row.get("state")?,
        row.get("created_at")?,
        row.get("next_run_at")?,
        row.get("account_id")?,
    ))
}

/// Strict-decodes one task row: the trigger from its kind code plus
/// schedule params, the next-run projection as the raw stamp string.
fn decode_task_row(row: TaskRow) -> Result<TaskRecord, TaskModelError> {
    let (
        id,
        source_url,
        kind,
        platform,
        work_id,
        author_id,
        display_name,
        options_json,
        trigger_code,
        schedule_json,
        state_code,
        created_at,
        next_run_at,
        account_id,
    ) = row;
    let trigger =
        TriggerKind::parse(&trigger_code, schedule_json.as_deref()).map_err(|detail| {
            TaskModelError::CorruptRow {
                detail: format!("the task row's trigger is unreadable: {detail}"),
            }
        })?;
    Ok(TaskRecord {
        id,
        source_url,
        target: resolved_target(kind, platform, work_id, author_id),
        display_name,
        options: parse_options(&options_json)?,
        trigger,
        state: parse_task_state(&state_code)?,
        created_at,
        next_run_at,
        account_id,
    })
}

fn parse_task_state(code: &str) -> Result<TaskState, TaskModelError> {
    TaskState::from_code(code).ok_or_else(|| TaskModelError::CorruptRow {
        detail: format!("unknown task state {code:?}"),
    })
}
