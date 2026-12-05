//! The task model's pure core (T 2.1, FR-SC-01): the Task / Run / Item
//! state machines, their transition tables, and the run's terminal
//! judgment — everything from `domain/task-model.md` §3 that has no I/O.
//!
//! # Design stance (阶段包 四：状态机复杂度蔓延 → 转移集中封装)
//!
//! Every legal transition is declared once, as data, in
//! [`RUN_TRANSITIONS`] / [`ITEM_TRANSITIONS`] / [`TASK_TRANSITIONS`].
//! Persistence ([`super::store`]) and the engine ([`super::engine`])
//! both go through [`apply_transition`], which rejects anything outside
//! the table with a typed error — an illegal transition can never be
//! silently swallowed (显式拒绝, `Result` 错误). The UI never judges
//! states; it only reads them.
//!
//! # Notable modeled edges (beyond the spec diagrams)
//!
//! * `Partial/Failed → Running` — the **retry reopen** edge: FR-SC-01-A2
//!   (重试不新建 Run) requires a finished run to execute again when one
//!   of its failed items is retried. The spec's §3.2 diagram does not
//!   draw it, but §1 ("Run 内失败 Item 的重试在原 Run 中进行") and A2
//!   ("仍在原 Run 内完成") are only implementable with it. `Succeeded`
//!   (nothing failed to retry) and `Cancelled` (user said stop; the
//!   recovery is 重新执行整任务 = a new Run) stay permanently terminal.
//!   ASSUMPTION (T 2.1): the reopen edge is the faithful reading of
//!   §1/A2, flagged for the phase review.
//! * `Failed → FetchingMeta` — the item **retry backjump**
//!   (task-model §3.3); the engine separately enforces the cumulative
//!   backjump budget ([`MAX_ITEM_RETRIES`]).
//! * `Downloading → Skipped` — the M1 single-work flow reaches its
//!   dedup at registration time (INV-LIB-01's idempotent repeat
//!   reports `Skipped` after the bytes are on disk), so the item leaves
//!   `downloading` into `skipped`. The spec diagram draws `skipped`
//!   only from `fetching_meta`; that edge also exists here and becomes
//!   the live one when T 2.5 moves the dedup check to the fetching
//!   boundary (TSK-14). ASSUMPTION (T 2.1): keeping the J1 flow's
//!   register-time dedup preserves M1 behavior exactly; the earlier
//!   check is deliberately T 2.5's scope.

use std::fmt;

use crate::platform::contract::TargetKind;

/// A download task's row id (UL #6 DownloadTask).
pub type TaskId = i64;

/// A download run's row id (UL #8 DownloadRun). The hub's `RunId` (u64)
/// and this id are the same value; SQLite rowids fit in a u64.
pub type RunId = u64;

/// A download item's row id (UL #9 DownloadItem).
pub type ItemId = i64;

/// How many times one item may jump `failed → fetching_meta` — the
/// cumulative retry budget across automatic and user-initiated retries
/// (task-model §3.3: 重试上限 3, counted at the backjump).
pub const MAX_ITEM_RETRIES: i64 = 3;

// ---------------------------------------------------------------------------
// Task (§3.1)
// ---------------------------------------------------------------------------

/// The task's lifecycle: `active` or `disabled` — no `paused` (暂停语义
/// 由"禁用"承担). A `disabled` task stops participating in scheduling;
/// its already-running runs finish (TSK-04's concern is the scheduler's,
/// Phase 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskState {
    /// Created/enabled: the user's persistent intent is live.
    Active,
    /// Disabled by the user: no scheduled triggers (already-started runs
    /// keep running to their terminal state).
    Disabled,
}

impl TaskState {
    /// The stable storage code (`active` / `disabled`).
    pub fn code(self) -> &'static str {
        match self {
            TaskState::Active => "active",
            TaskState::Disabled => "disabled",
        }
    }

    /// Strict parse of the stored code; anything else is a corrupt row.
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "active" => Some(TaskState::Active),
            "disabled" => Some(TaskState::Disabled),
            _ => None,
        }
    }

    /// Every value, in declaration order (the exhaustive tests walk this).
    pub const ALL: [TaskState; 2] = [TaskState::Active, TaskState::Disabled];
}

impl fmt::Display for TaskState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The task's legal state transitions (§3.1's diagram): the user toggles
/// both ways.
pub const TASK_TRANSITIONS: &[(TaskState, TaskState)] = &[
    (TaskState::Active, TaskState::Disabled),
    (TaskState::Disabled, TaskState::Active),
];

/// How a task is triggered (UL #7, task-model §4.1): `Manual`
/// (user-executed, one-shot) or one of the two scheduled kinds the
/// T 3.6 core lands — `Interval` (TSK-01, fixed interval from the last
/// run's **start**) and `Idle` (min_gap, fires only inside an idle
/// window — the window judgment itself is T 3.7's injectable source).
///
/// The kind's discriminator lives in the `task` table's `trigger_kind`
/// column (`manual` / `interval` / `idle`); the parameters ride the
/// reserved `schedule_json` column as a small JSON object
/// (`{"interval_secs": …}` / `{"min_gap_secs": …}`, NULL for manual).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TriggerKind {
    /// User-executed, one-shot (FR-SC-01: 每次执行产生新 Run).
    Manual,
    /// Fixed-interval scheduling (FR-SC-02): fire when the last run's
    /// start is `seconds` old. TSK-01 floors the value at
    /// [`MIN_INTERVAL_SECS`] (1 hour) — enforced by
    /// [`validate_interval`] at every construction and parse boundary.
    Interval {
        /// The interval, in seconds (TSK-01: ≥ 3600).
        seconds: u64,
    },
    /// Idle-window scheduling (FR-SC-03): fire when the host is idle
    /// **and** the last run's start is `min_gap_secs` old. The idle
    /// judgment is an injectable predicate at the scheduler (T 3.6
    /// ships the always-true stand-in; T 3.7 injects the real
    /// key/mouse + CPU sampler).
    Idle {
        /// The minimum gap since the last run's start, in seconds
        /// (default [`DEFAULT_IDLE_MIN_GAP_SECS`] = 4h).
        min_gap_secs: u64,
    },
}

/// TSK-01's floor: the smallest legal `Interval` (UI 与校验双重限制 —
/// this constant is the 校验 half's authority; the UI half is T 3.8's).
pub const MIN_INTERVAL_SECS: u64 = 3600;

/// FR-SC-03 / task-model §4.1: the `Idle` trigger's default min gap
/// (4 hours) — the value a schedule-less `idle` row parses to and the
/// one the T 3.8 preset writes unless the user customizes.
pub const DEFAULT_IDLE_MIN_GAP_SECS: u64 = 4 * 3600;

/// The TSK-01 validation verdict: the requested interval is below the
/// 1-hour minimum. Carries the rejected value so the caller (the store
/// now, the T 3.8 UI later) can render the minimum-interval reason.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the interval {seconds}s is below the 1-hour minimum (TSK-01: {MIN_INTERVAL_SECS}s)")]
pub struct InvalidInterval {
    /// The rejected interval, in seconds.
    pub seconds: u64,
}

/// TSK-01's single validation authority (模型层 half of the double
/// restriction; T 3.8's UI applies the same floor before the value ever
/// reaches storage). Every `Interval` construction path — the store's
/// insert, the row parse, the future UI — consults this one function.
pub fn validate_interval(seconds: u64) -> Result<(), InvalidInterval> {
    if seconds >= MIN_INTERVAL_SECS {
        Ok(())
    } else {
        Err(InvalidInterval { seconds })
    }
}

impl TriggerKind {
    /// The kind's storage code (the `trigger_kind` column's value).
    pub fn kind_code(self) -> &'static str {
        match self {
            TriggerKind::Manual => "manual",
            TriggerKind::Interval { .. } => "interval",
            TriggerKind::Idle { .. } => "idle",
        }
    }

    /// The parameters payload for the `schedule_json` column; `None`
    /// for `Manual` (the column stays NULL, exactly the 004 migration's
    /// reservation).
    pub fn schedule_json(self) -> Option<String> {
        match self {
            TriggerKind::Manual => None,
            TriggerKind::Interval { seconds } => {
                Some(serde_json::json!({ "interval_secs": seconds }).to_string())
            }
            TriggerKind::Idle { min_gap_secs } => {
                Some(serde_json::json!({ "min_gap_secs": min_gap_secs }).to_string())
            }
        }
    }

    /// Strict parse of a stored row: the kind code plus its schedule
    /// params. Unknown codes, missing/unreadable params, and a TSK-01
    /// violation (a below-minimum interval reaching the row by some
    /// path that skipped [`validate_interval`]) are all errors — a
    /// corrupt row is surfaced, never silently defaulted. The one
    /// tolerance: an `idle` row without params parses to the default
    /// min gap (the spec's own default).
    pub fn parse(kind_code: &str, schedule_json: Option<&str>) -> Result<Self, String> {
        match kind_code {
            "manual" => Ok(TriggerKind::Manual),
            "interval" => {
                let json = schedule_json
                    .ok_or_else(|| "an interval trigger without schedule params".to_owned())?;
                #[derive(serde::Deserialize)]
                struct Params {
                    interval_secs: u64,
                }
                let params: Params = serde_json::from_str(json)
                    .map_err(|error| format!("unreadable interval params: {error}"))?;
                validate_interval(params.interval_secs).map_err(|error| error.to_string())?;
                Ok(TriggerKind::Interval {
                    seconds: params.interval_secs,
                })
            }
            "idle" => {
                let min_gap_secs = match schedule_json {
                    None => DEFAULT_IDLE_MIN_GAP_SECS,
                    Some(json) => {
                        #[derive(serde::Deserialize)]
                        struct Params {
                            min_gap_secs: u64,
                        }
                        serde_json::from_str::<Params>(json)
                            .map_err(|error| format!("unreadable idle params: {error}"))?
                            .min_gap_secs
                    }
                };
                Ok(TriggerKind::Idle { min_gap_secs })
            }
            other => Err(format!("unknown trigger kind {other:?}")),
        }
    }
}

// ---------------------------------------------------------------------------
// Run (§3.2)
// ---------------------------------------------------------------------------

/// The run's state machine: `queued → running → finishing →
/// succeeded/partial/failed`, with `running → cancelled` for the user's
/// cancel and `partial/failed → running` for the retry reopen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunState {
    /// Created, waiting for the executor to pick it up.
    Queued,
    /// Executing (parse + items).
    Running,
    /// All items terminal; the terminal judgment is being applied. A
    /// transient state between `running` and the terminal set.
    Finishing,
    /// All items succeeded/skipped (vacuously true for an item-less run
    /// that was not blocked).
    Succeeded,
    /// A mix: some items failed/rejected, some succeeded/skipped.
    Partial,
    /// All items failed/rejected, or a run-level block (登录失效、目标不存在).
    Failed,
    /// The user cancelled the run (items keep the state they had).
    Cancelled,
}

impl RunState {
    /// The stable storage code (task-model §3.2's spelling).
    pub fn code(self) -> &'static str {
        match self {
            RunState::Queued => "queued",
            RunState::Running => "running",
            RunState::Finishing => "finishing",
            RunState::Succeeded => "succeeded",
            RunState::Partial => "partial",
            RunState::Failed => "failed",
            RunState::Cancelled => "cancelled",
        }
    }

    /// Strict parse of the stored code; anything else is a corrupt row.
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "queued" => Some(RunState::Queued),
            "running" => Some(RunState::Running),
            "finishing" => Some(RunState::Finishing),
            "succeeded" => Some(RunState::Succeeded),
            "partial" => Some(RunState::Partial),
            "failed" => Some(RunState::Failed),
            "cancelled" => Some(RunState::Cancelled),
            _ => None,
        }
    }

    /// Whether this is one of the four terminal states (§3.2's table).
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            RunState::Succeeded | RunState::Partial | RunState::Failed | RunState::Cancelled
        )
    }

    /// Whether a retry (item backjump) can reopen the run from this
    /// state: only a judged-finished run with failures to retry.
    /// `Succeeded` has nothing failed; `Cancelled` is the user's stop —
    /// the recovery is a fresh run (重新执行整任务), never a reopen.
    pub fn can_retry_reopen(self) -> bool {
        matches!(self, RunState::Partial | RunState::Failed)
    }

    /// Every value, in declaration order (the exhaustive tests walk this).
    pub const ALL: [RunState; 7] = [
        RunState::Queued,
        RunState::Running,
        RunState::Finishing,
        RunState::Succeeded,
        RunState::Partial,
        RunState::Failed,
        RunState::Cancelled,
    ];
}

impl fmt::Display for RunState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The run's legal state transitions, as data. Everything not listed is
/// rejected by [`apply_transition`].
///
/// Edge by edge (§3.2 plus the two modeled reopen edges):
///
/// * `Queued → Running` — 获得执行. Since T 2.3 this is a real wait:
///   the executor parks on the engine's global concurrency gate
///   (TSK-05) while the row sits `queued` — 获得并发闸门 is the edge's
///   own label in the spec diagram.
/// * `Running → Finishing` — 全部 Item 终态，进入汇总判定.
/// * `Running → Cancelled` — 用户取消（仅此一条直达终态的边；`Queued →
///   Cancelled` 不在规格图中，被拒绝 — a gate-queued run reaches
///   `running` first and cancels there).
/// * `Finishing → Succeeded/Partial/Failed` — 汇总判定落位.
/// * `Partial/Failed → Running` — 重试 reopen（FR-SC-01-A2，重试不新建 Run）.
pub const RUN_TRANSITIONS: &[(RunState, RunState)] = &[
    (RunState::Queued, RunState::Running),
    (RunState::Running, RunState::Finishing),
    (RunState::Running, RunState::Cancelled),
    (RunState::Finishing, RunState::Succeeded),
    (RunState::Finishing, RunState::Partial),
    (RunState::Finishing, RunState::Failed),
    (RunState::Partial, RunState::Running),
    (RunState::Failed, RunState::Running),
];

// ---------------------------------------------------------------------------
// Item (§3.3)
// ---------------------------------------------------------------------------

/// The item's state machine: `pending → fetching_meta → downloading →
/// succeeded/skipped` with the `rejected` (不可重试) / `failed` (可重试)
/// split and the `failed → fetching_meta` retry backjump.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemState {
    /// Discovered by the collection page; not started.
    Pending,
    /// Collecting the work's normalized metadata (采集).
    FetchingMeta,
    /// Streaming the planned files to disk (下载).
    Downloading,
    /// Terminal: bytes complete and registered.
    Succeeded,
    /// Terminal: already in the library (dedup) — nothing written.
    Skipped,
    /// Terminal, **not retryable**: paid content, DRM, compliance
    /// refusal, deleted work, and every other final (ERR-02) failure.
    Rejected,
    /// Terminal, **retryable**: network errors, rate limiting, 5xx —
    /// the ERR-01 bucket; the backjump budget is [`MAX_ITEM_RETRIES`].
    Failed,
}

impl ItemState {
    /// The stable storage code (task-model §3.3's spelling).
    pub fn code(self) -> &'static str {
        match self {
            ItemState::Pending => "pending",
            ItemState::FetchingMeta => "fetching_meta",
            ItemState::Downloading => "downloading",
            ItemState::Succeeded => "succeeded",
            ItemState::Skipped => "skipped",
            ItemState::Rejected => "rejected",
            ItemState::Failed => "failed",
        }
    }

    /// Strict parse of the stored code; anything else is a corrupt row.
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "pending" => Some(ItemState::Pending),
            "fetching_meta" => Some(ItemState::FetchingMeta),
            "downloading" => Some(ItemState::Downloading),
            "succeeded" => Some(ItemState::Succeeded),
            "skipped" => Some(ItemState::Skipped),
            "rejected" => Some(ItemState::Rejected),
            "failed" => Some(ItemState::Failed),
            _ => None,
        }
    }

    /// Whether this is a terminal item state.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            ItemState::Succeeded | ItemState::Skipped | ItemState::Rejected | ItemState::Failed
        )
    }

    /// Whether the item is eligible for the retry backjump: only a
    /// `failed` item (rejected never enters retry — §3.3).
    pub fn is_retryable(self) -> bool {
        matches!(self, ItemState::Failed)
    }

    /// Every value, in declaration order (the exhaustive tests walk this).
    pub const ALL: [ItemState; 7] = [
        ItemState::Pending,
        ItemState::FetchingMeta,
        ItemState::Downloading,
        ItemState::Succeeded,
        ItemState::Skipped,
        ItemState::Rejected,
        ItemState::Failed,
    ];
}

impl fmt::Display for ItemState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// The item's legal state transitions, as data (see the module docs for
/// the two edges the M1 flow needs beyond the spec diagram).
pub const ITEM_TRANSITIONS: &[(ItemState, ItemState)] = &[
    (ItemState::Pending, ItemState::FetchingMeta),
    (ItemState::FetchingMeta, ItemState::Downloading),
    (ItemState::FetchingMeta, ItemState::Skipped),
    (ItemState::FetchingMeta, ItemState::Rejected),
    (ItemState::FetchingMeta, ItemState::Failed),
    (ItemState::Failed, ItemState::FetchingMeta),
    (ItemState::Downloading, ItemState::Succeeded),
    (ItemState::Downloading, ItemState::Skipped),
    (ItemState::Downloading, ItemState::Failed),
];

// ---------------------------------------------------------------------------
// The transition gate + terminal judgment
// ---------------------------------------------------------------------------

/// The subject of a rejected transition, for the error's message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionSubject {
    /// A `task` row.
    Task,
    /// A `run` row.
    Run,
    /// A `run_item` row.
    Item,
}

impl TransitionSubject {
    /// The subject's name for messages.
    fn name(self) -> &'static str {
        match self {
            TransitionSubject::Task => "task",
            TransitionSubject::Run => "run",
            TransitionSubject::Item => "item",
        }
    }
}

impl fmt::Display for TransitionSubject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// The task model's failure surface. Engine-level errors (retry budgets,
/// run eligibility) ride the same enum so callers get one `Result` type;
/// user-facing copy for the task center (T 2.7) maps from run/item
/// states, not from these messages.
#[derive(Debug, thiserror::Error)]
pub enum TaskModelError {
    /// A SQLite failure behind the store.
    #[error("the task-model storage failed")]
    Storage(#[from] crate::storage::database::DbError),

    /// No task with the id exists.
    #[error("no task {task_id} exists")]
    TaskNotFound {
        /// The missing task's id.
        task_id: TaskId,
    },

    /// No run with the id exists.
    #[error("no run {run_id} exists")]
    RunNotFound {
        /// The missing run's id.
        run_id: RunId,
    },

    /// No item with the id exists.
    #[error("no item {item_id} exists")]
    ItemNotFound {
        /// The missing item's id.
        item_id: ItemId,
    },

    /// The TSK-02 backstop (the partial unique index) rejected a second
    /// non-terminal run for one task. The engine maps this to
    /// `Coalesced`; reaching it at all means a spawn path skipped the
    /// check.
    #[error("task {task_id} already has a non-terminal run (TSK-02)")]
    TaskMutexViolation {
        /// The task whose second non-terminal run was rejected.
        task_id: TaskId,
    },

    /// The transition is not in the subject's table — rejected, never
    /// silently applied (状态机穷举测试 pins every pair).
    #[error("illegal {subject} transition {from} → {to}")]
    IllegalTransition {
        /// Which state machine rejected the transition.
        subject: TransitionSubject,
        /// The current state's code.
        from: String,
        /// The requested state's code.
        to: String,
    },

    /// The item exhausted its retry budget (3 backjumps) — failed is
    /// final for it; the recovery is a fresh run.
    #[error("item {item_id} exhausted its {MAX_ITEM_RETRIES} retries")]
    MaxRetriesExceeded {
        /// The item whose retry was refused.
        item_id: ItemId,
    },

    /// The item is not in a retryable state (only `failed` retries;
    /// `rejected` never does — §3.3).
    #[error("item {item_id} is {state}, not failed — nothing to retry")]
    ItemNotRetryable {
        /// The item whose retry was refused.
        item_id: ItemId,
        /// Its current state.
        state: ItemState,
    },

    /// The task's bound account session is not usable (T 3.4, A2's
    /// retry-side refusal): the retry lane refused to re-execute with
    /// a login that is expired/aborted/logging-in — the recovery is
    /// the re-login or the rebind, never another retry.
    #[error("task {task_id}'s bound account session is not usable — re-login or rebind first")]
    AccountSessionNotUsable {
        /// The task whose retry was refused.
        task_id: TaskId,
    },

    /// The run is not in a retry-reopen state (`partial`/`failed`); a
    /// running run retries in place and terminal `succeeded`/`cancelled`
    /// runs have nothing to reopen.
    #[error("run {run_id} is {state} — items cannot be retried into it")]
    RunNotRetryable {
        /// The run whose item retry was refused.
        run_id: RunId,
        /// Its current state.
        state: RunState,
    },

    /// The run is already terminal — TSK-17's crash sweep (T 2.4) only
    /// closes *non-terminal* runs, so a run that reached a terminal
    /// state between the sweep's query and its write (a racing executor
    /// or retry) is refused rather than re-marked.
    #[error("run {run_id} is {state} — the crash sweep only closes non-terminal runs")]
    RunNotInterrupted {
        /// The run the sweep declined to close.
        run_id: RunId,
        /// Its current (terminal) state.
        state: RunState,
    },

    /// A stored value (state code, options JSON, trigger kind) does not
    /// parse — the row predates or outlives this build's vocabulary.
    #[error("a task-model row is unreadable: {detail}")]
    CorruptRow {
        /// What failed to parse.
        detail: String,
    },

    /// TSK-01: an interval trigger below the 1-hour minimum was refused
    /// at a construction boundary (the store's insert now; the T 3.8 UI
    /// later). The model's [`validate_interval`] is the authority.
    #[error(transparent)]
    InvalidTrigger(#[from] InvalidInterval),

    /// A blocking storage task did not complete (panicked or was
    /// cancelled) — surfaced instead of a mystery hang, mirroring the
    /// pipeline's own `DiskError::Task`.
    #[error("the blocking storage task did not complete: {0}")]
    Blocked(String),
}

/// Applies a task-state transition, rejecting pairs outside
/// [`TASK_TRANSITIONS`].
pub fn apply_task_transition(
    current: TaskState,
    next: TaskState,
) -> Result<TaskState, TaskModelError> {
    if TASK_TRANSITIONS.contains(&(current, next)) {
        Ok(next)
    } else {
        Err(TaskModelError::IllegalTransition {
            subject: TransitionSubject::Task,
            from: current.code().to_owned(),
            to: next.code().to_owned(),
        })
    }
}

/// Applies a run-state transition, rejecting pairs outside
/// [`RUN_TRANSITIONS`].
pub fn apply_run_transition(current: RunState, next: RunState) -> Result<RunState, TaskModelError> {
    if RUN_TRANSITIONS.contains(&(current, next)) {
        Ok(next)
    } else {
        Err(TaskModelError::IllegalTransition {
            subject: TransitionSubject::Run,
            from: current.code().to_owned(),
            to: next.code().to_owned(),
        })
    }
}

/// Applies an item-state transition, rejecting pairs outside
/// [`ITEM_TRANSITIONS`].
pub fn apply_item_transition(
    current: ItemState,
    next: ItemState,
) -> Result<ItemState, TaskModelError> {
    if ITEM_TRANSITIONS.contains(&(current, next)) {
        Ok(next)
    } else {
        Err(TaskModelError::IllegalTransition {
            subject: TransitionSubject::Item,
            from: current.code().to_owned(),
            to: next.code().to_owned(),
        })
    }
}

/// The run's terminal judgment over its items (§3.2's table) — the
/// 汇总判定 behind `finishing → terminal`.
///
/// Preconditions (the caller checks them): every item is terminal (or
/// the run was blocked before any item existed — pass the block code
/// through [`RunState::Failed`] directly instead).
///
/// * `succeeded` — every item succeeded/skipped (vacuously true when
///   there are no items: a run that did its job and found nothing).
/// * `partial` — some negative (`failed`/`rejected`) **and** some
///   positive (`succeeded`/`skipped`).
/// * `failed` — every item negative.
///
/// ASSUMPTION (documented in the delivery report): the spec's literal
/// partial condition ("存在 failed Item 且有 succeeded/skipped") leaves a
/// {succeeded, rejected} mix with no terminal state; the consistent
/// partition counts `rejected` as negative for partial too — the only
/// reading under which every item-terminal combination has a terminal.
pub fn judge_terminal(items: &[ItemState]) -> RunState {
    let negative = items
        .iter()
        .any(|state| matches!(state, ItemState::Failed | ItemState::Rejected));
    let positive = items
        .iter()
        .any(|state| matches!(state, ItemState::Succeeded | ItemState::Skipped));
    if negative && positive {
        RunState::Partial
    } else if negative {
        RunState::Failed
    } else {
        RunState::Succeeded
    }
}

/// The resolved download target of a task (UL #5): what the first run's
/// parse turned `source_url` into. `None` until that parse happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTarget {
    /// The platform that claimed the URL.
    pub platform: String,
    /// What the URL points at.
    pub kind: TargetKind,
    /// The work id, when the target is a `single_work`.
    pub work_id: Option<String>,
    /// The author id, when the target is an author listing.
    pub author_id: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 状态转移表穷举（任务模型 §8 / T 2.1 测试策略）：every possible
    /// (from, to) pair is either in the table and succeeds, or outside
    /// it and is rejected with `IllegalTransition`. No pair is silent.
    #[test]
    fn run_transition_table_is_exhaustive() {
        for from in RunState::ALL {
            for to in RunState::ALL {
                let result = apply_run_transition(from, to);
                if RUN_TRANSITIONS.contains(&(from, to)) {
                    assert_eq!(result.expect("a listed transition applies"), to);
                } else {
                    let Err(TaskModelError::IllegalTransition { subject, .. }) = result else {
                        panic!("{from:?} → {to:?} must be rejected");
                    };
                    assert_eq!(subject, TransitionSubject::Run);
                }
            }
        }
    }

    #[test]
    fn item_transition_table_is_exhaustive() {
        for from in ItemState::ALL {
            for to in ItemState::ALL {
                let result = apply_item_transition(from, to);
                if ITEM_TRANSITIONS.contains(&(from, to)) {
                    assert_eq!(result.expect("a listed transition applies"), to);
                } else {
                    let Err(TaskModelError::IllegalTransition { subject, .. }) = result else {
                        panic!("{from:?} → {to:?} must be rejected");
                    };
                    assert_eq!(subject, TransitionSubject::Item);
                }
            }
        }
    }

    #[test]
    fn task_transition_table_is_exhaustive() {
        for from in TaskState::ALL {
            for to in TaskState::ALL {
                let result = apply_task_transition(from, to);
                if TASK_TRANSITIONS.contains(&(from, to)) {
                    assert_eq!(result.expect("a listed transition applies"), to);
                } else {
                    assert!(result.is_err(), "{from:?} → {to:?} must be rejected");
                }
            }
        }
    }

    /// A rejected transition names both states — never a silent no-op.
    #[test]
    fn illegal_transitions_carry_the_pair() {
        let err = apply_run_transition(RunState::Queued, RunState::Succeeded)
            .expect_err("queued → succeeded is not in the table");
        assert_eq!(err.to_string(), "illegal run transition queued → succeeded");
        let err = apply_item_transition(ItemState::Succeeded, ItemState::Failed)
            .expect_err("terminal items never leave their state");
        assert_eq!(
            err.to_string(),
            "illegal item transition succeeded → failed"
        );
    }

    /// Round-trips: every state's code parses back to itself, and any
    /// unknown code is a corrupt row (strict parse, no coercion).
    #[test]
    fn state_codes_round_trip() {
        for state in RunState::ALL {
            assert_eq!(RunState::from_code(state.code()), Some(state));
        }
        for state in ItemState::ALL {
            assert_eq!(ItemState::from_code(state.code()), Some(state));
        }
        for state in TaskState::ALL {
            assert_eq!(TaskState::from_code(state.code()), Some(state));
        }
        assert_eq!(RunState::from_code("paused"), None);
        assert_eq!(ItemState::from_code("canceled"), None);
        assert_eq!(TaskState::from_code("paused"), None);
    }

    /// The trigger kinds round-trip through their storage shape
    /// (kind code + schedule_json), and every parse boundary is strict
    /// (T 3.6: 模型层枚举 + task 表 schedule_json 序列化).
    #[test]
    fn trigger_kinds_round_trip_through_the_row_shape() {
        let triggers = [
            TriggerKind::Manual,
            TriggerKind::Interval {
                seconds: MIN_INTERVAL_SECS,
            },
            TriggerKind::Interval { seconds: 24 * 3600 },
            TriggerKind::Idle {
                min_gap_secs: DEFAULT_IDLE_MIN_GAP_SECS,
            },
            TriggerKind::Idle { min_gap_secs: 600 },
        ];
        for trigger in triggers {
            let json = trigger.schedule_json();
            let parsed =
                TriggerKind::parse(trigger.kind_code(), json.as_deref()).expect("round-trips");
            assert_eq!(parsed, trigger);
        }
        // Manual rows carry no params (the 004 reservation: NULL).
        assert_eq!(TriggerKind::Manual.schedule_json(), None);
        // The idle default: a params-less idle row parses to 4h.
        assert_eq!(
            TriggerKind::parse("idle", None).expect("the default parses"),
            TriggerKind::Idle {
                min_gap_secs: DEFAULT_IDLE_MIN_GAP_SECS
            }
        );
    }

    /// The parse boundary is strict: unknown kinds, missing or unreadable
    /// params, and a TSK-01 violation stored in the row are all errors —
    /// never a silent default.
    #[test]
    fn trigger_parse_rejects_corrupt_rows() {
        assert!(TriggerKind::parse("cron", None).is_err());
        assert!(TriggerKind::parse("interval", None).is_err());
        assert!(TriggerKind::parse("interval", Some("not json")).is_err());
        assert!(TriggerKind::parse("interval", Some(r#"{"min_gap_secs":4}"#)).is_err());
        assert!(TriggerKind::parse("idle", Some("nope")).is_err());
        // A below-minimum interval that somehow reached the row.
        let below = TriggerKind::parse("interval", Some(r#"{"interval_secs":1800}"#));
        assert!(below
            .expect_err("TSK-01 holds at the parse boundary too")
            .contains("1-hour minimum"));
    }

    /// TSK-01's floor (the validation function the store and the future
    /// T 3.8 UI share): below 1h rejected carrying the value, 1h and
    /// above legal, no upper bound.
    #[test]
    fn interval_validation_enforces_the_one_hour_minimum() {
        for rejected in [0, 1, 1800, 3599] {
            let error = validate_interval(rejected).expect_err("below the floor");
            assert_eq!(error.seconds, rejected);
            assert!(
                TaskModelError::from(error)
                    .to_string()
                    .contains("1-hour minimum"),
                "the message names the TSK-01 floor"
            );
        }
        for legal in [MIN_INTERVAL_SECS, 3601, 6 * 3600, 24 * 3600, u64::MAX] {
            validate_interval(legal).expect("at or above the floor");
        }
    }

    /// The terminal judgment partitions every item-terminal combination
    /// (§3.2's table; the rejected-in-partial generalization).
    #[test]
    fn terminal_judgment_partitions_item_states() {
        use ItemState::*;
        // All-positive mixes (and the empty run) succeed.
        assert_eq!(judge_terminal(&[]), RunState::Succeeded);
        assert_eq!(judge_terminal(&[Succeeded]), RunState::Succeeded);
        assert_eq!(judge_terminal(&[Succeeded, Skipped]), RunState::Succeeded);
        // All-negative mixes fail.
        assert_eq!(judge_terminal(&[Failed]), RunState::Failed);
        assert_eq!(
            judge_terminal(&[Failed, Rejected, Failed]),
            RunState::Failed
        );
        // Mixed runs are partial — including the {positive, rejected}
        // combination the literal spec table leaves undefined.
        assert_eq!(judge_terminal(&[Succeeded, Failed]), RunState::Partial);
        assert_eq!(judge_terminal(&[Skipped, Rejected]), RunState::Partial);
        assert_eq!(
            judge_terminal(&[Succeeded, Rejected, Failed]),
            RunState::Partial
        );
    }

    /// The retry eligibility predicates the engine checks before a
    /// backjump: only `failed` items, only `partial`/`failed` runs.
    #[test]
    fn retry_eligibility_predicates() {
        for state in ItemState::ALL {
            assert_eq!(
                state.is_retryable(),
                state == ItemState::Failed,
                "only failed items retry ({state:?})"
            );
        }
        for state in RunState::ALL {
            assert_eq!(
                state.can_retry_reopen(),
                matches!(state, RunState::Partial | RunState::Failed),
                "only partial/failed runs reopen ({state:?})"
            );
        }
    }
}
