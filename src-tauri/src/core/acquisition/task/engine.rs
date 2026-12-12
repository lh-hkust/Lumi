//! The task model's engine half (T 2.1): run spawning with TSK-02's
//! mutex, item retry, run cancellation, and the J1 migration — the
//! `impl WorkEngine` blocks that grew the single-work pipeline into the
//! Task/Run/Item pipeline (the struct itself lives in
//! [`crate::core::acquisition::state`], assembled with the task-model
//! store).
//!
//! # The three entries
//!
//! * [`WorkEngine::start_single_work`] — J1's paste flow, unchanged in
//!   contract: it now persists one manual task and spawns one run
//!   through [`WorkEngine::spawn_run`] before returning the run id the
//!   progress events address. The run ids are the persisted `run`
//!   rowids, so the hub's snapshots, the status queries, and the
//!   durable history all address the same run.
//! * [`WorkEngine::spawn_run`] — the FR-SC-01 execution entry (the task
//!   center's 重新执行 uses it from T 2.7): persists a queued run and
//!   starts its executor, or returns [`SpawnOutcome::Coalesced`] when
//!   the task still has a non-terminal run (TSK-02, 任务级互斥 — an
//!   invariant the engine enforces, not a suggestion).
//! * [`WorkEngine::retry_item`] — the FR-SC-01-A2 retry: one failed
//!   item backjumps `failed → fetching_meta` inside its original run
//!   (重试不新建 Run), reopening the run; the backjump counts feed the
//!   run's statistics; the budget is [`MAX_ITEM_RETRIES`].
//!
//! # Concurrency shape
//!
//! Every SQLite touch goes through `spawn_blocking` (the store's module
//! docs). Spawn critical sections serialize on one tokio mutex with the
//! `run` table's partial unique index (TSK-02) as the database-side
//! backstop; retries and cancels rely on the store's gated transitions
//! to reject races (a second concurrent retry of the same run fails
//! `partial → running` cleanly). Cancellation is cooperative: the
//! engine flips a per-run flag the executor checks at phase boundaries,
//! so a cancel never blocks on the download loop — an interrupted
//! mid-file transfer instead survives on disk as a `.part` prefix that
//! the item-level retry resumes via `Range` (TSK-18, landed with T 2.4)
//! and a crashed process loses to the startup sweep (TSK-17,
//! [`WorkEngine::recover_interrupted_state`]).
//!
//! T 2.3 adds the outer bound: every executor (fresh runs and item
//! retries alike) parks on the engine's global concurrency gate
//! (`throttle::ConcurrencyGate`, TSK-05, default 3, runtime-adjustable
//! via [`WorkEngine::set_concurrency`]) before its first state
//! transition — a queued run is one waiting for a slot. The engine also
//! owns the per-platform breaker map (`throttle::PlatformBreakers`,
//! TSK-11/12) the listing walk consults; see `throttle`'s module docs
//! for the ladder, the circuit, and the `rate_limited` presentation.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::core::acquisition::error::PipelineError;
use crate::core::acquisition::options::DownloadOptions;
use crate::core::acquisition::pipeline::SingleWorkPipeline;
use crate::core::acquisition::state::{RunFinished, RunHub, RunId, WorkEngine};
use crate::platform::contract::{ParsedTarget, TargetKind, TargetRef, WorkId};

use super::model::{
    judge_terminal, ItemId, ItemState, RunState, TaskId, TaskModelError, TaskState, TriggerKind,
    MAX_ITEM_RETRIES,
};
use super::recovery::{sweep_interrupted_runs, sweep_orphan_part_files, SweepReport};
use super::store::{ItemRecord, RunRecord, TaskModelStore, TaskRecord};

// ---------------------------------------------------------------------------
// Spawn outcomes
// ---------------------------------------------------------------------------

/// What [`WorkEngine::spawn_run`] did: started a fresh run, or
/// coalesced onto the task's active one (TSK-02 / FR-SC-01-A3: 同任务
/// 并发触发第二次返回 Coalesced).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnOutcome {
    /// A new run was queued and its executor started; the id addresses
    /// it in the store, the hub, and the progress events.
    Started(RunId),
    /// The task already has a non-terminal run — the spawn was skipped
    /// and merged onto it, never queued as a second run.
    Coalesced {
        /// The active run the trigger coalesced onto.
        active_run_id: RunId,
    },
}

/// One started listing task's answer (T 2.6, J2 step 4): the ids the
/// completion toast and the future task center address. The run id is
/// the same id the progress events and `run_status` answer; the task
/// id addresses the durable intent row (the task center's rerun
/// entry, T 2.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct ListTaskStart {
    /// The created task's row id.
    pub task_id: TaskId,
    /// The first run's id (queued and executing).
    pub run_id: RunId,
}

/// One following-listing page's answer (T 3.5, J7 step 1 / FR-DL-07):
/// the loaded authors (头像/昵称/简介 cards) plus the opaque
/// continuation cursor the selection dialog passes back for the next
/// pull. A client-side round-trip token only — never persisted (the
/// works listings' own rule; the cross-run state of an expanded task
/// belongs to the task, not to the listing that discovered it).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FollowingPage {
    /// This page's followed authors, in the platform's listing order.
    pub authors: Vec<crate::platform::contract::FollowedAuthor>,
    /// The continuation cursor; `None` marks the listing's end.
    pub next_cursor: Option<String>,
}

/// One checked author of the following-selection expansion (T 3.5,
/// J7 step 4 / FR-DL-07-A1): the author the selection dialog reports,
/// with the data the expansion's task rows need — the author id (the
/// target's identity reference), the display name (the task row's
/// seeded title), and the canonical posts URL (the following card's
/// own `posts_url`, re-parsed here to resolve the task's target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowingAuthorSelection {
    /// The author's platform-side id (douyin: sec_uid).
    pub author_id: crate::platform::contract::AuthorId,
    /// The author's display name — the task row's `display_name`.
    pub display_name: String,
    /// The canonical author-posts URL the following card carried.
    pub posts_url: String,
}

// ---------------------------------------------------------------------------
// The blocking bridge
// ---------------------------------------------------------------------------

/// Runs one store operation on the blocking pool (SQLite never runs on
/// an async worker — the store's module docs), surfacing a pool failure
/// (panic/cancel) as [`TaskModelError::Blocked`].
async fn blocking<T, F>(operation: F) -> Result<T, TaskModelError>
where
    F: FnOnce() -> Result<T, TaskModelError> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|error| TaskModelError::Blocked(error.to_string()))?
}

// ---------------------------------------------------------------------------
// The run ledger (the executor's write handle)
// ---------------------------------------------------------------------------

/// One executor's write-side handle to the task model: the run's row
/// transitions, driven at the pipeline's phase boundaries. The pipeline
/// holds one ledger per execution; every call goes through the store's
/// gated transitions, so an illegal state change is a typed error, not
/// a silent overwrite.
pub(crate) struct RunLedger {
    store: Arc<TaskModelStore>,
    task_id: TaskId,
    run_id: RunId,
    /// The engine's event hub: every store-backed terminal this ledger
    /// lands is announced as a `run_finished` domain event (T 4.2).
    hub: Arc<RunHub>,
    /// The run's single-work item — set by discovery (the run path) or
    /// by construction (the retry path). A `Mutex` because the pipeline
    /// drives the ledger through `&self` across awaits (the slot is
    /// executor-local; the lock is uncontended and never held over an
    /// await).
    item: Mutex<Option<ItemId>>,
}

impl RunLedger {
    /// A ledger for a fresh run (no item yet — discovery sets it).
    pub(crate) fn new(
        store: Arc<TaskModelStore>,
        task_id: TaskId,
        run_id: RunId,
        hub: Arc<RunHub>,
    ) -> Self {
        Self {
            store,
            task_id,
            run_id,
            hub,
            item: Mutex::new(None),
        }
    }

    /// A ledger for a retried item (the row exists; the executor
    /// re-executes it in place).
    pub(crate) fn with_item(
        store: Arc<TaskModelStore>,
        task_id: TaskId,
        run_id: RunId,
        item: ItemId,
        hub: Arc<RunHub>,
    ) -> Self {
        Self {
            store,
            task_id,
            run_id,
            hub,
            item: Mutex::new(Some(item)),
        }
    }

    /// The ledger's item id — set by discovery (run path) or
    /// construction (retry path); reaching for it earlier is an
    /// executor wiring bug, surfaced as a typed error.
    fn item_id(&self) -> Result<ItemId, TaskModelError> {
        self.item
            .lock()
            .expect("the ledger's item slot lock")
            .ok_or_else(|| TaskModelError::CorruptRow {
                detail: "the executor addressed the run's item before discovering it".to_owned(),
            })
    }

    /// A per-item ledger for the batch listing path (T 2.2): the same
    /// store/task/run triple with the slot preset to one discovered
    /// item — the item's transitions (`item_started` /
    /// `item_downloading` / `item_terminal` / `fail_run`) address that
    /// row, exactly the shape the retry path uses.
    pub(crate) fn item_ledger(&self, item: ItemId) -> RunLedger {
        RunLedger::with_item(
            Arc::clone(&self.store),
            self.task_id,
            self.run_id,
            item,
            Arc::clone(&self.hub),
        )
    }

    /// Announces a store-backed terminal as the `run_finished` domain
    /// event (T 4.2). Called right after a gated terminal write succeeds —
    /// the store rejects a second terminal for the same execution, so each
    /// terminal is announced exactly once; a non-terminal record announces
    /// nothing.
    fn announce_finished(&self, run: &RunRecord) {
        if let Some(event) = RunFinished::of(run) {
            self.hub.announce_run_finished(event);
        }
    }

    /// Closes the run through `finishing` into `terminal` with the failure
    /// code — the store's gated judgment write — and announces the
    /// terminal. Returns the record the store settled on.
    async fn finish_in_store(
        &self,
        terminal: RunState,
        failure_code: Option<&str>,
    ) -> Result<RunRecord, TaskModelError> {
        let store = Arc::clone(&self.store);
        let run_id = self.run_id;
        let failure_code = failure_code.map(str::to_owned);
        let run =
            blocking(move || store.finish_run(run_id, terminal, failure_code.as_deref())).await?;
        self.announce_finished(&run);
        Ok(run)
    }

    /// Discovers one work as the run's item (`pending`), idempotently —
    /// the batch path's discovery entry. A work the run already
    /// discovered (a retried page re-serving it, FR-DL-02-A1 条目零重复)
    /// returns the standing row's id; the store's unique index backs the
    /// idempotence either way.
    pub(crate) async fn discover_item(
        &self,
        platform: &str,
        work_id: &str,
    ) -> Result<ItemId, TaskModelError> {
        let store = Arc::clone(&self.store);
        let run_id = self.run_id;
        let platform = platform.to_owned();
        let work_id = work_id.to_owned();
        blocking(move || store.insert_item(run_id, &platform, &work_id)).await
    }

    /// The run-level block (§3.2's `failed`: Run 级阻断) for a listing
    /// run: force-finishes the run `failed` with the code — 登录失效、
    /// 目标不公开、翻页预算耗尽 — without touching any item's state (the
    /// items keep the states they stopped at, mirroring a cancel's
    /// freeze). A run with zero items reaches the same terminal through
    /// the same edge.
    pub(crate) async fn fail_run_level(&self, code: &str) -> Result<RunState, TaskModelError> {
        self.finish_in_store(RunState::Failed, Some(code))
            .await
            .map(|run| run.state)
    }

    /// The task's resolved target kind — the stored mode selection the
    /// batch executor pages by (a homepage URL parses `author_posts`
    /// regardless of the J2 tab the user picked; the task row carries
    /// the choice). `None` until the first resolution.
    pub(crate) async fn target_kind(&self) -> Result<Option<TargetKind>, TaskModelError> {
        let store = Arc::clone(&self.store);
        let task_id = self.task_id;
        blocking(move || Ok(store.task(task_id)?.target.map(|target| target.kind))).await
    }

    /// The task's resolved target, whole (T 3.4): the account journey
    /// synthesizes its request from the task row — kind and platform
    /// — because no URL ever carried them. `None` until resolution.
    pub(crate) async fn resolved_target(
        &self,
    ) -> Result<Option<super::model::ResolvedTarget>, TaskModelError> {
        let store = Arc::clone(&self.store);
        let task_id = self.task_id;
        blocking(move || Ok(store.task(task_id)?.target)).await
    }

    /// The run's current row — the batch listing path's final hub
    /// terminal maps from the judged state this reads.
    pub(crate) async fn run_row(&self) -> Result<RunRecord, TaskModelError> {
        let store = Arc::clone(&self.store);
        let run_id = self.run_id;
        blocking(move || store.run(run_id)).await
    }

    /// The task's persisted incremental cursor value (T 2.5, TSK-15):
    /// for the posts caliber, the watermark the next run's walk bounds
    /// itself by (只拉更新). `None` when the task has never reached a
    /// cursor-writing terminal (a fresh task, a cut-short first run).
    pub(crate) async fn cursor_value(&self) -> Result<Option<String>, TaskModelError> {
        let store = Arc::clone(&self.store);
        let task_id = self.task_id;
        blocking(move || store.cursor(task_id)).await
    }

    /// Persists the task's incremental cursor (T 2.5, TSK-15: the write
    /// belongs to the **live executor's own settle tail**, after the
    /// run's judgment landed a terminal — never mid-run, never the
    /// startup sweep, never a cut-short walk; a run that never gets
    /// here leaves the cursor exactly where it was).
    pub(crate) async fn write_cursor(&self, value: &str) -> Result<(), TaskModelError> {
        let store = Arc::clone(&self.store);
        let task_id = self.task_id;
        let value = value.to_owned();
        blocking(move || store.upsert_cursor(task_id, &value)).await
    }

    /// `queued → running`: the executor picked the run up.
    pub(crate) async fn run_started(&self) -> Result<RunRecord, TaskModelError> {
        let store = Arc::clone(&self.store);
        let run_id = self.run_id;
        blocking(move || store.transition_run(run_id, RunState::Running)).await
    }

    /// The parse resolved the task's persistent target (idempotent:
    /// later runs re-resolve the same values).
    pub(crate) async fn resolve_target(&self, target: &ParsedTarget) -> Result<(), TaskModelError> {
        let store = Arc::clone(&self.store);
        let task_id = self.task_id;
        let target = target.clone();
        blocking(move || store.resolve_task_target(task_id, &target)).await
    }

    /// Registers the discovered work as the run's item (`pending`) and
    /// returns its id. For a preset ledger (the retry path) the row
    /// already exists; the discovery is a no-op.
    pub(crate) async fn item_discovered(
        &self,
        platform: &str,
        work_id: &str,
    ) -> Result<ItemId, TaskModelError> {
        if let Some(item) = *self.item.lock().expect("the ledger's item slot lock") {
            return Ok(item);
        }
        let store = Arc::clone(&self.store);
        let run_id = self.run_id;
        let platform = platform.to_owned();
        let work_id = work_id.to_owned();
        let item = blocking(move || store.insert_item(run_id, &platform, &work_id)).await?;
        *self.item.lock().expect("the ledger's item slot lock") = Some(item);
        Ok(item)
    }

    /// `pending → fetching_meta` — the run path's fetch start (the retry
    /// path backjumps to `fetching_meta` before the executor exists).
    pub(crate) async fn item_started(&self) -> Result<ItemRecord, TaskModelError> {
        let item = self.item_id()?;
        let store = Arc::clone(&self.store);
        blocking(move || store.transition_item(item, ItemState::FetchingMeta, None)).await
    }

    /// `fetching_meta → downloading`: the metadata is collected and the
    /// plan is built (§3.3's 判重检查通过 edge; the M1 flow's dedup lives
    /// at registration, see the model's module docs).
    pub(crate) async fn item_downloading(&self) -> Result<ItemRecord, TaskModelError> {
        let item = self.item_id()?;
        let store = Arc::clone(&self.store);
        blocking(move || store.transition_item(item, ItemState::Downloading, None)).await
    }

    /// The item's terminal state from a successful execution
    /// (`downloading → succeeded/skipped`, the registration outcome).
    pub(crate) async fn item_terminal(
        &self,
        state: ItemState,
        failure_code: Option<&str>,
    ) -> Result<ItemRecord, TaskModelError> {
        let item = self.item_id()?;
        let store = Arc::clone(&self.store);
        let failure_code = failure_code.map(str::to_owned);
        blocking(move || store.transition_item(item, state, failure_code.as_deref())).await
    }

    /// Lands one **batch** item's failure (T 2.2): the item's terminal
    /// transition with its failure code — deliberately **without** the
    /// run judgment [`fail_run`](Self::fail_run) performs. A batch walk
    /// judges once, at its end (the 汇总判定 over the whole discovered
    /// set): a mid-walk judgment would close the run while pages
    /// remain, flipping a still-walking run terminal and letting its
    /// statistics be read half-walked.
    pub(crate) async fn item_failed(
        &self,
        code: &str,
        terminal: ItemState,
    ) -> Result<ItemRecord, TaskModelError> {
        let item = self.item_id()?;
        let store = Arc::clone(&self.store);
        let code = code.to_owned();
        blocking(move || store.transition_item(item, terminal, Some(&code))).await
    }

    /// Lands a pipeline failure. An item-level failure transitions the
    /// item into the caller's terminal (`failed` for the retryable
    /// bucket, `rejected` for the final one — §3.3's 分流) and judges
    /// the run; a pre-item failure (parse) closes the run as a
    /// run-level block (§3.2's failed: Run 级阻断).
    pub(crate) async fn fail_run(
        &self,
        code: &str,
        item_terminal: ItemState,
    ) -> Result<Option<RunState>, TaskModelError> {
        if self
            .item
            .lock()
            .expect("the ledger's item slot lock")
            .is_none()
        {
            // Run-level block: no item was discovered (the parse or the
            // single-work gate failed).
            self.finish_in_store(RunState::Failed, Some(code)).await?;
            return Ok(Some(RunState::Failed));
        }
        let item = self.item_id()?;
        let store = Arc::clone(&self.store);
        let code = code.to_owned();
        blocking(move || store.transition_item(item, item_terminal, Some(&code))).await?;
        self.finish_run_if_ready().await
    }

    /// The terminal judgment: if the run is `running` and every item is
    /// terminal, move it through `finishing` into the judged terminal
    /// (§3.2's 汇总判定). A cancelled run (or one already closed) is left
    /// alone — its items keep the state they stopped at.
    ///
    /// A judged-`failed` run records the first negative item's reason
    /// code as its own (the single-work pipeline: exactly the item's
    /// code; the future batch pipeline: the first failure).
    pub(crate) async fn finish_run_if_ready(&self) -> Result<Option<RunState>, TaskModelError> {
        let store = Arc::clone(&self.store);
        let run_id = self.run_id;
        let finished = blocking(move || {
            let run = store.run(run_id)?;
            if run.state != RunState::Running {
                return Ok(None);
            }
            if !store.all_items_terminal(run_id)? {
                return Ok(None);
            }
            let items = store.items_of_run(run_id)?;
            let terminal = judge_terminal(&items.iter().map(|item| item.state).collect::<Vec<_>>());
            let failure_code = items
                .iter()
                .find(|item| matches!(item.state, ItemState::Failed | ItemState::Rejected))
                .and_then(|item| item.failure_code.clone());
            let run = store.finish_run(run_id, terminal, failure_code.as_deref())?;
            Ok(Some(run))
        })
        .await?;
        // The judgment landed: the settled record (statistics refreshed) is
        // the `run_finished` payload (T 4.2).
        match finished {
            Some(run) => {
                self.announce_finished(&run);
                Ok(Some(run.state))
            }
            None => Ok(None),
        }
    }
}

// ---------------------------------------------------------------------------
// The engine surface
// ---------------------------------------------------------------------------

impl WorkEngine {
    /// Persists a new manual task (UL #6): the user's persistent intent
    /// with its frozen options snapshot and the raw source input, plus
    /// the display name the progress surfaces and the task center
    /// render as the run rows' title (T 2.7, 挂账 1 — the J1 flow seeds
    /// the preview card's title; the J2 flow seeds the author/variant
    /// title). `None` leaves the row unnamed (the task center falls
    /// back to the target reference, then the source url).
    /// Exposed for the task-model suite's fixtures; the J1 flow calls it
    /// through [`WorkEngine::start_single_work`].
    pub async fn create_manual_task(
        &self,
        url: &str,
        options: &DownloadOptions,
        display_name: Option<&str>,
    ) -> Result<TaskId, PipelineError> {
        let store = Arc::clone(&self.tasks);
        let url = url.to_owned();
        let options = options.clone();
        let display_name = display_name.map(str::to_owned);
        blocking(move || store.insert_manual_task(&url, &options, display_name.as_deref()))
            .await
            .map_err(PipelineError::from)
    }

    /// Persists a new **scheduled** task (T 3.6, FR-SC-02/03): the same
    /// intent row as [`Self::create_manual_task`] plus the trigger's
    /// kind and parameters. TSK-01 is enforced at the store boundary —
    /// an interval below 1 hour answers
    /// [`TaskModelError::InvalidTrigger`] (the 模型层 half of the
    /// double restriction; T 3.8's UI applies the same floor). The
    /// scheduler picks the task up on its next evaluation (or a
    /// [`crate::core::scheduler::SchedulerHandle::kick`]).
    pub async fn create_scheduled_task(
        &self,
        url: &str,
        options: &DownloadOptions,
        display_name: Option<&str>,
        trigger: &TriggerKind,
    ) -> Result<TaskId, PipelineError> {
        let store = Arc::clone(&self.tasks);
        let url = url.to_owned();
        let options = options.clone();
        let display_name = display_name.map(str::to_owned);
        let trigger = *trigger;
        blocking(move || {
            store.insert_scheduled_task(&url, &options, display_name.as_deref(), &trigger)
        })
        .await
        .map_err(PipelineError::from)
    }

    /// Persists a manual *listing* task (T 2.2, J2 step 4) with its
    /// target resolved at creation: the parsed link's identity plus the
    /// mode the user selected — the tab choice lives in the task row,
    /// because the URL alone carries no mode (a homepage parses
    /// `author_posts` whatever the J2 tab). The T 2.6 creation flow
    /// parses the pasted link, substitutes the selected kind onto the
    /// target, and hands it here; the first `spawn_run` pages the
    /// stored kind (see [`RunLedger::target_kind`]).
    ///
    /// The options snapshot freezes exactly like [`Self::create_manual_task`]'s
    /// (UL #10); the listing filters (数量上限/时间范围) ride inside it.
    /// `display_name` seeds the task row's title the same way (挂账 1:
    /// the J2 flow passes the probe's author/variant title).
    pub async fn create_list_task(
        &self,
        url: &str,
        target: &ParsedTarget,
        options: &DownloadOptions,
        display_name: Option<&str>,
    ) -> Result<TaskId, PipelineError> {
        let store = Arc::clone(&self.tasks);
        let url = url.to_owned();
        let target = target.clone();
        let options = options.clone();
        let display_name = display_name.map(str::to_owned);
        blocking(move || {
            let task_id = store.insert_manual_task(&url, &options, display_name.as_deref())?;
            // The creation-time resolution: the task row carries the
            // selected mode from the start (first resolution wins —
            // later runs' parses never overwrite it).
            store.resolve_task_target(task_id, &target)?;
            Ok(task_id)
        })
        .await
        .map_err(PipelineError::from)
    }

    /// Starts one batch listing task (T 2.6, J2 step 4: 创建 Task +
    /// 首个 Run 入队, TSK-02/05): parse the pasted link, substitute the
    /// mode tab the user selected onto the parsed identity
    /// ([`ParsedTarget::with_kind`] — a homepage parses `author_posts`
    /// whatever tab was picked; a variant link keeps its posts
    /// semantics, its reference riding verbatim), persist the task with
    /// its frozen options snapshot (the listing filters 数量上限/时间范围
    /// ride inside, exactly like every other option), and spawn the
    /// first run.
    ///
    /// The options snapshot freezes exactly like
    /// [`Self::start_single_work`]'s: `Some(_)` as-is, `None` sampled
    /// once here. The parse happens here, at the engine — the renderer
    /// owns no `ParsedTarget` (the registry stays engine-side; the
    /// probe's answer told it the shape, this call re-parses to resolve
    /// the target the task row stores). `display_name` seeds the task
    /// row's title (挂账 1: the J2 flow passes the probe's author
    /// nickname or the variant page's title — the name the task
    /// center's run rows and the progress surfaces render).
    pub async fn start_list_task(
        &self,
        url: &str,
        kind: TargetKind,
        options: Option<DownloadOptions>,
        display_name: Option<String>,
    ) -> Result<ListTaskStart, PipelineError> {
        let options = match options {
            Some(explicit) => explicit,
            None => self.sample_defaults().await?,
        };
        if options.switches.none_enabled() {
            return Err(PipelineError::NoContentSelected);
        }
        let target = self.registry.parse_url(url).await?;
        let target = target.with_kind(kind);
        let task_id = self
            .create_list_task(url, &target, &options, display_name.as_deref())
            .await?;
        match self.spawn_run(task_id).await? {
            SpawnOutcome::Started(run_id) => Ok(ListTaskStart { task_id, run_id }),
            // Unreachable for a just-created task (nothing has run it
            // yet); surfaced rather than silently coalesced onto an
            // unknown run — the same stance `start_single_work` takes.
            SpawnOutcome::Coalesced { .. } => {
                Err(PipelineError::from(TaskModelError::TaskMutexViolation {
                    task_id,
                }))
            }
        }
    }

    /// Starts one single-work run (the pipeline entry, J1).
    ///
    /// **配置快照 (FR-DL-08)**: `options: Some(_)` freezes the caller's
    /// value as-is; `None` samples the global defaults **exactly once,
    /// here** — this call is the creation moment, and everything the
    /// spawned pipeline executes reads the frozen copy only. A later
    /// global-defaults edit cannot leak into an already-created run.
    ///
    /// T 2.1: the paste now flows through the task model — one manual
    /// task, one run — with the run row persisted before the pipeline
    /// spawns (FR-SC-01-A1: 新 Run 入队并计入作业历史). The returned id
    /// addresses the run in [`WorkEngine::run_status`], the progress
    /// events, and the durable history (the store's `run` row — same id).
    ///
    /// ASSUMPTION (T 2.1): every J1 paste creates a *fresh* task (no
    /// dedupe onto an existing task by source URL) — exactly M1's
    /// behavior (each paste = one run); the task-center's
    /// create-then-rerun flow (T 2.6/2.7) is the path that reuses
    /// tasks. `display_name` (T 2.7, 挂账 1) seeds the task row's title
    /// — the J1 flow passes the preview card's work title; `None`
    /// leaves the row unnamed (the fallback chain: target reference →
    /// source url).
    pub async fn start_single_work(
        &self,
        url: &str,
        options: Option<DownloadOptions>,
        display_name: Option<String>,
    ) -> Result<RunId, PipelineError> {
        // The one global-defaults consultation of a run's lifetime. The
        // blocking settings read stays off the async worker.
        let options = match options {
            Some(explicit) => explicit,
            None => self.sample_defaults().await?,
        };
        if options.switches.none_enabled() {
            return Err(PipelineError::NoContentSelected);
        }
        let task_id = self
            .create_manual_task(url, &options, display_name.as_deref())
            .await?;
        match self.spawn_run(task_id).await? {
            SpawnOutcome::Started(run_id) => Ok(run_id),
            // Unreachable for a just-created task (nothing has run it
            // yet); surfaced rather than silently coalesced onto an
            // unknown run.
            SpawnOutcome::Coalesced { .. } => {
                Err(PipelineError::from(TaskModelError::TaskMutexViolation {
                    task_id,
                }))
            }
        }
    }

    /// Parses one link and answers its target — nothing else (T 4.1, the
    /// clipboard lanes' routing read).
    ///
    /// The registry's own parse (the same recognition `preview_single_work`
    /// and `start_list_task` run): the shell-facing clipboard lanes call
    /// this to decide **which creation command a pasted link belongs to**
    /// before anything is created — a `single_work` target goes to
    /// [`Self::start_single_work`], a listing target to
    /// [`Self::start_list_task`], a refused parse to the lane's own
    /// no-create handling. No metadata is fetched, no row is written;
    /// the create commands re-parse with their own authority (the same
    /// double-parse `start_list_task`'s doc already records).
    pub async fn parse_link(
        &self,
        url: &str,
    ) -> Result<crate::platform::contract::ParsedTarget, PipelineError> {
        self.registry
            .parse_url(url)
            .await
            .map_err(PipelineError::from)
    }

    /// Starts one **account-bound listing** task (T 3.4, J3 step 2 /
    /// FR-AC-07-A1 / FR-DL-05/06): the J3 entry's creation moment.
    ///
    /// **The creation hard rule (J3 规约)** runs first: the bound
    /// account's *persisted* status must be `active` — expired /
    /// aborted / logging_in (or an unknown id) refuse with the login
    /// fact ([`PipelineError::AccountLoginExpired`]) so the caller can
    /// prompt the re-login (J3-E: 阻止创建, never a doomed task). No
    /// probe runs at creation — the before-use inspection fires at the
    /// first run's start, which for the J3 flow (创建即执行) is moments
    /// away; a session that falls between the two is caught by the
    /// executor's gate.
    ///
    /// The persisted shape: `source_url` is the stable synthetic
    /// `my://<kind>` (no URL derives these targets; the task center's
    /// title fallback falls back through the display name first), the
    /// target resolution stores kind + platform (the account binding
    /// is the reference), and `bind_task_account` writes the
    /// `account_id` (FR-AC-07-A1: 任务持久化 account_id). The options
    /// snapshot freezes exactly like [`Self::start_list_task`]'s.
    pub async fn start_account_list_task(
        &self,
        kind: TargetKind,
        account_id: &str,
        options: Option<DownloadOptions>,
        display_name: Option<String>,
    ) -> Result<ListTaskStart, PipelineError> {
        if !kind.is_account_kind() {
            return Err(PipelineError::AccountTargetInvalid {
                platform: "my".to_owned(),
                kind,
            });
        }
        let options = match options {
            Some(explicit) => explicit,
            None => self.sample_defaults().await?,
        };
        if options.switches.none_enabled() {
            return Err(PipelineError::NoContentSelected);
        }
        // J3's creation gate (A1): the persisted status decides.
        let gate = self
            .sessions
            .creation_gate(account_id)
            .await
            .map_err(PipelineError::AccountSession)?;
        let account = match gate {
            crate::account::CreationGate::Active(account) => account,
            crate::account::CreationGate::Refused { .. }
            | crate::account::CreationGate::Missing { .. } => {
                // The readable login fact — the caller renders the
                // re-login prompt (J3-E).
                return Err(PipelineError::AccountLoginExpired {
                    account_id: account_id.to_owned(),
                });
            }
        };
        // The platform half of the target: the account's own platform,
        // resolved onto the registry's platform id (the claim check —
        // a platform without an adapter cannot serve the listing).
        let adapter_platform = self.registry.find(&account.platform).map(|adapter| {
            let platform = adapter.platform();
            tracing::debug!(%platform, "the account's platform resolved onto a registered adapter");
            platform
        });
        let platform = adapter_platform.ok_or(PipelineError::AccountTargetInvalid {
            platform: account.platform.clone(),
            kind,
        })?;
        let target = ParsedTarget {
            platform,
            kind,
            reference: TargetRef::Account,
        };
        let source_url = format!("my://{}", kind.code());
        let store = Arc::clone(&self.tasks);
        let options_for_store = options.clone();
        let display = display_name.clone();
        let account_binding = account.account_id.clone();
        let task_id = blocking(move || {
            let task_id =
                store.insert_manual_task(&source_url, &options_for_store, display.as_deref())?;
            store.resolve_task_target(task_id, &target)?;
            store.bind_task_account(task_id, &account_binding)?;
            Ok::<TaskId, TaskModelError>(task_id)
        })
        .await
        .map_err(PipelineError::from)?;
        match self.spawn_run(task_id).await? {
            SpawnOutcome::Started(run_id) => Ok(ListTaskStart { task_id, run_id }),
            // Unreachable for a just-created task (nothing has run it
            // yet); surfaced rather than silently coalesced.
            SpawnOutcome::Coalesced { .. } => {
                Err(PipelineError::from(TaskModelError::TaskMutexViolation {
                    task_id,
                }))
            }
        }
    }

    /// Pulls one page of the logged-in account's **following listing**
    /// (T 3.5, J7 step 1 / FR-DL-07): the selection dialog's read —
    /// paged 头像/昵称/简介 cards plus the continuation cursor the next
    /// pull passes back.
    ///
    /// **The session chain is the J3 lane's own** (T 3.4's
    /// `provide_session` contract): every page pull gates on the
    /// account's session — the persisted status plus the before-use
    /// inspection (ACC-01) — and the unsealed header rides the
    /// adapter's request (INV-ACC-01: in-memory, per-call, never a
    /// log line). A gate refusal and a platform `LoginExpired` answer
    /// the same stable `login_expired` code: J7-E's banner, with the
    /// loaded pages staying client-side (the dialog keeps them — the
    /// engine never held them). An expired-between-pages session is
    /// caught here, on the next page's gate — the pull is the
    /// selection flow's whole account dependency (the expansion below
    /// creates public tasks, no session involved).
    ///
    /// The platform is the account's own (the registry's claim check —
    /// a platform without an adapter cannot serve the listing), and the
    /// capability must be declared (`supports_following_selection` —
    /// an undeclared platform answers the recognized refusal, never a
    /// silent wrong answer).
    pub async fn list_following_page(
        &self,
        account_id: &str,
        cursor: Option<String>,
    ) -> Result<FollowingPage, PipelineError> {
        // The execution gate + supply — T 3.4's own lane, one round per
        // page pull (the entry check is page 1's; a mid-walk fall is
        // page N's).
        let supply = self.sessions.provide_session(account_id).await?;
        let (account, session) = match supply {
            crate::account::RunSession::Ready { account, session } => (account, session),
            crate::account::RunSession::NotUsable { .. }
            | crate::account::RunSession::Missing { .. } => {
                // J7-E: the login fact — the banner's own signal.
                return Err(PipelineError::AccountLoginExpired {
                    account_id: account_id.to_owned(),
                });
            }
        };
        let adapter =
            self.registry
                .find(&account.platform)
                .ok_or(PipelineError::AccountTargetInvalid {
                    platform: account.platform.clone(),
                    kind: TargetKind::FollowingSelection,
                })?;
        if !adapter
            .capabilities()
            .supports(TargetKind::FollowingSelection)
        {
            // The undeclared platform: the recognized-but-wrong-shape
            // refusal (the capability is the UI's trim, the engine's
            // guard).
            return Err(PipelineError::AccountTargetInvalid {
                platform: account.platform.clone(),
                kind: TargetKind::FollowingSelection,
            });
        }
        let batch = adapter
            .list_following(
                cursor.map(crate::platform::contract::PageCursor::new),
                Some(&session),
            )
            .await?;
        Ok(FollowingPage {
            authors: batch.authors,
            next_cursor: batch.next_cursor.map(|cursor| cursor.as_str().to_owned()),
        })
    }

    /// Creates and starts one `author_posts` task per **checked
    /// author** of the following selection (T 3.5, J7 step 4 /
    /// FR-DL-07-A1: the `following_selection` expansion —
    /// task-model §2's "展开为多个 author_posts 子目标").
    ///
    /// **No account binding, and deliberately so** (the design's
    /// self-consistent reading, documented per the phase brief): the
    /// expanded tasks are public author listings — an `author_posts`
    /// walk needs no session, exactly like a J2 task pasted from an
    /// author link. The account was the *discovery* context (whose
    /// following list the dialog paged, whose session the pulls
    /// rode); the created tasks never consult it — no creation gate
    /// runs here, `provide_session` is never called, and a J7-E state
    /// (the login died mid-pull) does not doom the expansion: the
    /// checked authors' works remain publicly collectable. J3's hard
    /// rule (绝不带着失效 Session 创建注定失败的任务) does not apply,
    /// because these tasks cannot fail on that session.
    ///
    /// Each selection's `posts_url` is re-parsed here — the adapter's
    /// own canonical spelling, so the created row is exactly a J2
    /// author task (the run re-parses the same URL; the identity
    /// never crosses the boundary as anything but the platform's own
    /// link). A selection whose link parses to a non-author target
    /// refuses the whole call before any row lands (fail-fast: no
    /// partial expansion). `display_name` seeds each task row's title
    /// with the author's name (J7: the task page's N rows read as
    /// authors). The options snapshot freezes **once for the whole
    /// batch** (`None` samples the global defaults at this creation
    /// moment — one moment, one snapshot, N tasks; FR-DL-08).
    pub async fn start_following_author_tasks(
        &self,
        selections: &[FollowingAuthorSelection],
        options: Option<DownloadOptions>,
    ) -> Result<Vec<ListTaskStart>, PipelineError> {
        if selections.is_empty() {
            // The dialog disables create at zero; the engine guard is
            // the second half (nothing selected to expand — the
            // no-content refusal, not a silent empty success).
            return Err(PipelineError::NoContentSelected);
        }
        let options = match options {
            Some(explicit) => explicit,
            None => self.sample_defaults().await?,
        };
        if options.switches.none_enabled() {
            return Err(PipelineError::NoContentSelected);
        }
        // Fail fast: every link must parse to an author target before
        // the first row lands — a partial expansion would leave the
        // task page showing fewer rows than the toast promised.
        let mut targets = Vec::with_capacity(selections.len());
        for selection in selections {
            let target = self.registry.parse_url(&selection.posts_url).await?;
            if !matches!(target.reference, TargetRef::Author { .. }) {
                return Err(PipelineError::UnsupportedTarget {
                    platform: target.platform,
                    kind: target.kind,
                });
            }
            // The posts semantics, forced (a homepage link parses it
            // already; the force keeps a future parser drift honest).
            targets.push(target.with_kind(TargetKind::AuthorPosts));
        }
        let mut started = Vec::with_capacity(selections.len());
        for (selection, target) in selections.iter().zip(targets) {
            let store = Arc::clone(&self.tasks);
            let url = selection.posts_url.clone();
            let display = selection.display_name.clone();
            let options_for_store = options.clone();
            let target_for_store = target.clone();
            let task_id = blocking(move || {
                let task_id =
                    store.insert_manual_task(&url, &options_for_store, Some(display.as_str()))?;
                store.resolve_task_target(task_id, &target_for_store)?;
                Ok::<TaskId, TaskModelError>(task_id)
            })
            .await
            .map_err(PipelineError::from)?;
            match self.spawn_run(task_id).await? {
                SpawnOutcome::Started(run_id) => {
                    started.push(ListTaskStart { task_id, run_id });
                }
                // Unreachable for a just-created task (nothing has run
                // it yet); surfaced rather than silently coalesced —
                // the same stance every creation lane takes.
                SpawnOutcome::Coalesced { .. } => {
                    return Err(PipelineError::from(TaskModelError::TaskMutexViolation {
                        task_id,
                    }));
                }
            }
        }
        Ok(started)
    }

    /// Rebinds one task onto another account (T 3.4, FR-AC-07-H1 换绑):
    /// the rebind lane is the **account kinds' own** — a task whose
    /// resolved target is not an account kind has no binding business
    /// (its runs never gate on a session), so the write refuses
    /// (`AccountTargetInvalid`) instead of silently stranding a public
    /// task behind a login (review minor 3: the guard, chosen over
    /// documented acceptance). The creation hard rule applies to the
    /// **new** binding (its persisted status must be `active` — a
    /// rebind onto a dead login would only move the doom), the old
    /// binding is replaced, and the task's next run (manual or
    /// scheduled) executes with the new account. 换绑不影响其他任务
    /// (the write is one task's row).
    pub async fn rebind_task_account(
        &self,
        task_id: TaskId,
        account_id: &str,
    ) -> Result<(), PipelineError> {
        // The lane guard: only an account-kind task may hold a binding.
        let store = Arc::clone(&self.tasks);
        let guard_id = task_id;
        let kind = blocking(move || Ok(store.task(guard_id)?.target.map(|target| target.kind)))
            .await
            .map_err(PipelineError::from)?;
        match kind {
            Some(kind) if kind.is_account_kind() => {}
            other => {
                return Err(PipelineError::AccountTargetInvalid {
                    platform: "my".to_owned(),
                    kind: other.unwrap_or(TargetKind::FollowingSelection),
                });
            }
        }
        // The same hard rule as creation: the *new* binding's gate.
        let gate = self
            .sessions
            .creation_gate(account_id)
            .await
            .map_err(PipelineError::AccountSession)?;
        match gate {
            crate::account::CreationGate::Active(_) => {}
            crate::account::CreationGate::Refused { .. }
            | crate::account::CreationGate::Missing { .. } => {
                return Err(PipelineError::AccountLoginExpired {
                    account_id: account_id.to_owned(),
                });
            }
        }
        let store = Arc::clone(&self.tasks);
        let binding = account_id.to_owned();
        blocking(move || store.bind_task_account(task_id, &binding))
            .await
            .map_err(PipelineError::from)?;
        tracing::info!(
            task_id,
            account_id,
            "task rebound onto an active account (FR-AC-07-H1)"
        );
        Ok(())
    }

    /// Spawns a run for a task (FR-SC-01's 执行): persists a queued run
    /// and starts its executor — or, while the task still holds a
    /// non-terminal run, returns [`SpawnOutcome::Coalesced`].
    ///
    /// TSK-02 (任务级互斥) is an invariant enforced here, not a
    /// suggestion: the check-then-insert critical section runs under the
    /// engine's spawn lock, and the `run` table's partial unique index
    /// backs it up at the database level. Re-executing a finished task
    /// (FR-SC-01: 任务可重复执行) spawns a fresh run — the history grows,
    /// one row per execution.
    ///
    /// ASSUMPTION (T 2.1): a `disabled` task is still manually
    /// spawnable — TSK-04 (禁用不触发) governs *scheduled* triggers
    /// (Phase 3's scheduler); an explicit user execution is not one.
    pub async fn spawn_run(&self, task_id: TaskId) -> Result<SpawnOutcome, TaskModelError> {
        // The task's frozen snapshot is the run's options (UL #10:
        // sampled at creation, never re-read from the global defaults).
        let task = self.load_task(task_id).await?;
        let outcome = {
            // TSK-02 critical section: the active-run check and the
            // queued-run insert are one unit.
            let _guard = self.spawn_lock.lock().await;
            let store = Arc::clone(&self.tasks);
            blocking(move || {
                if let Some(active) = store.active_run_of_task(task_id)? {
                    return Ok(SpawnOutcome::Coalesced {
                        active_run_id: active.id,
                    });
                }
                match store.insert_run(task_id) {
                    Ok(run_id) => Ok(SpawnOutcome::Started(run_id)),
                    Err(TaskModelError::TaskMutexViolation { task_id }) => {
                        // The database backstop tripped — a spawn path
                        // outside this lock. Coalesce onto whatever is
                        // active rather than surfacing an internal error.
                        let active = store
                            .active_run_of_task(task_id)?
                            .ok_or(TaskModelError::TaskMutexViolation { task_id })?;
                        Ok(SpawnOutcome::Coalesced {
                            active_run_id: active.id,
                        })
                    }
                    Err(other) => Err(other),
                }
            })
            .await?
        };
        if let SpawnOutcome::Started(run_id) = outcome {
            self.hub.insert(
                run_id,
                &task.source_url,
                task.display_name.as_deref(),
                task.options.clone(),
            );
            // T 2.5 (TSK-14): the per-run `redownload_missing` sample —
            // live-read once here (the settings flip of FR-LB-07-H1
            // takes effect on the next spawn, never mid-walk).
            let redownload_missing = self.sample_redownload_missing().await;
            self.spawn_run_executor(
                task_id,
                run_id,
                task.source_url.clone(),
                task.options,
                redownload_missing,
                // T 3.4: the run's account binding, off the task row.
                task.account_id,
            );
        }
        Ok(outcome)
    }

    /// Retries one failed item inside its original run (FR-SC-01-A2:
    /// 重试不新建 Run). The run reopens (`partial/failed → running`),
    /// the item backjumps (`failed → fetching_meta`, incrementing its
    /// backjump counter — the run's retry statistics follow), and the
    /// executor re-runs the item's collection → download → registration.
    ///
    /// Refused with a typed error when the item is not `failed`
    /// (`rejected` never retries — §3.3), when the item's backjump
    /// budget ([`MAX_ITEM_RETRIES`]) is exhausted, or when the run is
    /// not in a retry-reopen state (a running run retries in place;
    /// `succeeded` has nothing failed; `cancelled` recovers through a
    /// fresh run, 重新执行整任务).
    ///
    /// ASSUMPTION (T 2.1): this is the retry *primitive* (the state
    /// transition, the counting, and the re-execution); the automatic
    /// in-run backoff loop (ERR-01's 指数退避, TSK-11) is T 2.3's scope,
    /// layered on the same backjump.
    pub async fn retry_item(&self, item_id: ItemId) -> Result<RunId, TaskModelError> {
        // Load the item, its run, and the run's task — the checks need
        // all three.
        let store = Arc::clone(&self.tasks);
        let (item, run, task) = blocking(move || {
            let item = store.item(item_id)?;
            let run = store.run(item.run_id)?;
            let task = store.task(run.task_id)?;
            Ok((item, run, task))
        })
        .await?;

        if !item.state.is_retryable() {
            return Err(TaskModelError::ItemNotRetryable {
                item_id,
                state: item.state,
            });
        }
        if item.attempt_count >= MAX_ITEM_RETRIES {
            return Err(TaskModelError::MaxRetriesExceeded { item_id });
        }
        if !run.state.can_retry_reopen() {
            return Err(TaskModelError::RunNotRetryable {
                run_id: run.id,
                state: run.state,
            });
        }

        // T 3.4 (the review fix): the session gate runs **before** the
        // reopen. The gate is the persisted-status read — the creation
        // hard rule's own check (no probe, no unseal): a fallen binding
        // refuses here with the run still at its original terminal
        // (partial/failed stays retryable, the rebind lane stays open)
        // and the item still `failed` — never a reopened `running` row
        // stranded without an executor. The full supply (before-use
        // inspection, unseal, use stamp) happens inside the executor,
        // after the concurrency gate — the credential exists in memory
        // for exactly the execution body (INV-ACC-01).
        let retry_account = match task.account_id.clone() {
            None => None,
            Some(account_id) => {
                let gate = self
                    .sessions
                    .creation_gate(&account_id)
                    .await
                    .map_err(|error| {
                        tracing::warn!(
                            item_id,
                            task_id = run.task_id,
                            error = %error,
                            "the retry refused: the session supply failed"
                        );
                        TaskModelError::AccountSessionNotUsable {
                            task_id: run.task_id,
                        }
                    })?;
                match gate {
                    crate::account::CreationGate::Active(_) => Some(account_id),
                    refused => {
                        tracing::warn!(
                            item_id,
                            task_id = run.task_id,
                            ?refused,
                            "the retry refused: the bound session is not usable (login_expired)"
                        );
                        return Err(TaskModelError::AccountSessionNotUsable {
                            task_id: run.task_id,
                        });
                    }
                }
            }
        };

        // The reopen, applied as one unit: run → running, item →
        // fetching_meta (backjump counted). A concurrent retry of the
        // same run loses here (the transition gate rejects it).
        let store = Arc::clone(&self.tasks);
        let run_id = run.id;
        blocking(move || store.reopen_for_retry(run_id, item_id)).await?;

        // The hub row: a retained terminal row is replaced so the
        // progress surface tracks the re-execution; an evicted one is
        // inserted fresh (the store rows drive the durable history).
        // The display name re-seeds from the task row (挂账 1 — the
        // retried run's rows keep the creation-time title).
        self.hub.insert(
            run.id,
            &task.source_url,
            task.display_name.as_deref(),
            task.options.clone(),
        );
        let work_id = WorkId::new(item.work_id.clone());
        // The re-execution keeps the task's mode layer (T 2.2): the
        // resolved kind drives it; an unresolved target (the run that
        // discovered the item parsed first — unreachable here, since
        // that parse resolves) falls back to the posts layer.
        let kind = task
            .target
            .map(|target| target.kind)
            .unwrap_or(TargetKind::AuthorPosts);
        self.spawn_retry_executor(
            run.task_id,
            run.id,
            item_id,
            item.platform.clone(),
            work_id,
            task.options,
            kind,
            retry_account,
        );
        Ok(run.id)
    }

    /// Cancels a run (§3.2: `running → cancelled` — the only cancel
    /// edge; cancelling a queued or terminal run is an illegal
    /// transition and is rejected). The executor observes the flag at
    /// its phase boundaries and unwinds without item transitions or
    /// judgment: items keep the state they stopped at, and the run row
    /// is already terminal. The J1-style progress surface gets its
    /// terminal row (`errors.cancelled`).
    ///
    /// Mid-file *interruptions* (network breaks, a killed process) are
    /// T 2.4's business: the `.part` prefix survives and the item-level
    /// retry resumes via `Range` (TSK-18), while a crash loses the
    /// prefix to the startup sweep (TSK-17). User-initiated cancellation
    /// is different and stays boundary-grained: it takes effect between
    /// files/phases (the download loop checks at every file boundary) —
    /// unwinding a live socket mid-file would buy nothing the surviving
    /// `.part` does not already preserve.
    ///
    /// ASSUMPTION (T 2.1): the hub terminal for a cancelled run renders
    /// through the new `errors.cancelled` key pair (pre-landing the copy
    /// the task center reuses in T 2.7); no J1 surface can reach a
    /// cancel in this task.
    pub async fn cancel_run(&self, run_id: RunId) -> Result<(), TaskModelError> {
        let store = Arc::clone(&self.tasks);
        let run = blocking(move || store.transition_run(run_id, RunState::Cancelled)).await?;
        if let Ok(flags) = self.cancels.lock() {
            if let Some(flag) = flags.get(&run_id) {
                flag.store(true, Ordering::Relaxed);
            }
        }
        self.hub
            .fail(run_id, PipelineError::Cancelled.code().to_owned());
        // The user's cancel is a terminal too: the Shell's consumers see it
        // and answer the three questions with "no" for it (T 4.2).
        if let Some(event) = RunFinished::of(&run) {
            self.hub.announce_run_finished(event);
        }
        Ok(())
    }

    /// The TSK-17 startup sweep (T 2.4, 断点与崩溃恢复): every non-terminal
    /// run a crash left behind is closed as `failed{interrupted}` through
    /// the state machine's legal edges (see `recovery`'s module docs for
    /// the walk), and every orphaned `.part` half-product under the
    /// library root is removed — 不续跑半途 Run (the sweep never spawns an
    /// executor, never judges items, and never touches the cursor). The
    /// task itself is unchanged and re-triggerable the moment the sweep
    /// returns: a swept run is terminal, so [`WorkEngine::spawn_run`] no
    /// longer coalesces onto the zombie (TSK-02).
    ///
    /// **Sequencing contract** (the app wiring's position —
    /// `app::init_engine_state`): call this *before* the engine becomes
    /// reachable by the UI or any spawn path. The store half must precede
    /// any `spawn_run` or a fresh trigger would coalesce onto a zombie
    /// run whose executor is gone (a hung paste); the disk half must
    /// precede any new download or a live run's `.part` would look like
    /// an orphan to the walk. "Before the engine is managed" satisfies
    /// both by construction and keeps the sweep ahead of UI
    /// observability (the hub starts empty; swept runs are store rows
    /// only).
    ///
    /// Cost: one bounded SQLite pass over the non-terminal runs (tiny by
    /// definition — TSK-02 caps them at one per task) plus one
    /// library-root walk, both on the blocking pool (SQLite and file I/O
    /// never run on an async worker or the render thread). Errors: a
    /// store failure aborts the sweep and surfaces to the wiring (the
    /// task tables are unreadable — a hard startup failure, `init_config`'s
    /// stance); a file-removal failure is logged, skipped, and counted.
    pub async fn recover_interrupted_state(&self) -> Result<SweepReport, TaskModelError> {
        let store = Arc::clone(&self.tasks);
        let runs_failed = blocking(move || sweep_interrupted_runs(&store)).await?;
        let root = self.library.library_root().to_path_buf();
        let (parts_removed, part_failures) =
            blocking(move || Ok(sweep_orphan_part_files(&root))).await?;
        Ok(SweepReport {
            runs_failed,
            parts_removed,
            part_failures,
        })
    }

    // -- executor plumbing ----------------------------------------------------

    /// Loads one task through the blocking pool.
    async fn load_task(&self, task_id: TaskId) -> Result<TaskRecord, TaskModelError> {
        let store = Arc::clone(&self.tasks);
        blocking(move || store.task(task_id)).await
    }

    /// Registers a run's cancellation flag; removed when the executor
    /// finishes (the spawned task's tail).
    fn register_cancel_flag(&self, run_id: RunId) -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut flags) = self.cancels.lock() {
            flags.insert(run_id, Arc::clone(&flag));
        }
        flag
    }

    /// Spawns a run's executor: the single-work pipeline driven by the
    /// run's ledger, with the run's cancellation flag. The flag is
    /// dropped from the engine's table when the executor finishes.
    ///
    /// T 2.3 (TSK-05): the executor parks on the global concurrency
    /// gate **before** the pipeline marks the run `running` — the
    /// `queued` state finally means "waiting for the gate" (§3.2's
    /// 获得并发闸门 edge becomes a real wait). The permit is held for
    /// the whole execution body; cancelling a gate-queued run is
    /// refused by the state machine (`queued → cancelled` is not a
    /// legal edge — the spec's own table), so a queued run always
    /// reaches `running` first and cancels there.
    ///
    /// T 2.5: `redownload_missing` rides along for the batch listing
    /// journey's fetch-boundary dedup (sampled once at spawn — see
    /// [`WorkEngine::sample_redownload_missing`]); the single-work
    /// journey never reads it.
    ///
    /// T 3.4: `account` rides along as the run's binding — the executor
    /// gates it at the run's start (`provide_session`, A2) and threads
    /// the unsealed session onto the adapter requests. `None` for
    /// every public-caliber task.
    fn spawn_run_executor(
        &self,
        task_id: TaskId,
        run_id: RunId,
        url: String,
        options: DownloadOptions,
        redownload_missing: bool,
        account: Option<String>,
    ) {
        let cancel = self.register_cancel_flag(run_id);
        let pipeline = SingleWorkPipeline {
            hub: Arc::clone(&self.hub),
            registry: Arc::clone(&self.registry),
            downloader: Arc::clone(&self.downloader),
            library: Arc::clone(&self.library),
            throttle: Arc::clone(&self.throttle),
            options,
            ledger: RunLedger::new(
                Arc::clone(&self.tasks),
                task_id,
                run_id,
                Arc::clone(&self.hub),
            ),
            cancel,
            redownload_missing,
            // The run-head pipeline's mode: the single-work journey's
            // `post` default. A listing run's per-item pipelines (the
            // T 2.2 batch executor constructs them) carry the listing's
            // own mode; this initial value never reaches an item
            // execution on that path.
            mode: crate::core::acquisition::pipeline::list_mode_of(TargetKind::SingleWork),
            sessions: Arc::clone(&self.sessions),
            account,
            // Filled by the run's start gate, not here — the credential
            // unseals only inside the execution body (INV-ACC-01).
            session: None,
        };
        let flags = Arc::clone(&self.cancels);
        let gate = Arc::clone(&self.gate);
        tokio::spawn(async move {
            let _gate_permit = gate.acquire().await;
            pipeline.run(run_id, url).await;
            if let Ok(mut flags) = flags.lock() {
                flags.remove(&run_id);
            }
        });
    }

    /// Spawns a retried item's executor: the pipeline with the item's
    /// ledger preset (the run is already reopened, the item already
    /// backjumped to `fetching_meta`). The pipeline carries the task's
    /// mode (T 2.2): a likes-listing item retried in place re-lands in
    /// the `like/` mode layer, exactly where its first attempt wrote.
    ///
    /// T 2.3 (TSK-05): the retry executor parks on the gate like any
    /// executor — the run row is already `running` (the reopen ran
    /// before the spawn), so the gate here bounds *executing bodies*,
    /// not row states: a re-execution competes for a slot like a fresh
    /// run's, and no amount of concurrent retries can exceed the gate.
    ///
    /// T 2.5: the retry path re-executes a *failed* item directly — it
    /// never passes the fetch-boundary dedup (the item is known to need
    /// the download), so the `redownload_missing` sample is not taken
    /// for it (a fixed `false` documents "unused on this path").
    ///
    /// T 3.4 (the review fix): `account` is the binding that passed
    /// the retry caller's persisted-status gate. The **full** supply —
    /// the before-use inspection, the unseal, the use stamp — happens
    /// here, inside the execution body after the concurrency gate: the
    /// credential exists in memory for exactly the execution
    /// (INV-ACC-01). A session that fell between the retry gate and
    /// this supply (or an infra fault) blocks the reopened run
    /// run-level with the login fact — an executor is present, so the
    /// run reaches a proper terminal, never the pre-fix zombie.
    #[allow(clippy::too_many_arguments)]
    fn spawn_retry_executor(
        &self,
        task_id: TaskId,
        run_id: RunId,
        item_id: ItemId,
        platform: String,
        work_id: WorkId,
        options: DownloadOptions,
        kind: TargetKind,
        account: Option<String>,
    ) {
        let cancel = self.register_cancel_flag(run_id);
        let mut pipeline = SingleWorkPipeline {
            hub: Arc::clone(&self.hub),
            registry: Arc::clone(&self.registry),
            downloader: Arc::clone(&self.downloader),
            library: Arc::clone(&self.library),
            throttle: Arc::clone(&self.throttle),
            options,
            ledger: RunLedger::with_item(
                Arc::clone(&self.tasks),
                task_id,
                run_id,
                item_id,
                Arc::clone(&self.hub),
            ),
            cancel,
            redownload_missing: false,
            mode: crate::core::acquisition::pipeline::list_mode_of(kind),
            sessions: Arc::clone(&self.sessions),
            account: account.clone(),
            // Filled by the supply below — inside the execution body.
            session: None,
        };
        let flags = Arc::clone(&self.cancels);
        let gate = Arc::clone(&self.gate);
        let sessions = Arc::clone(&self.sessions);
        let supply_account = account;
        tokio::spawn(async move {
            let _gate_permit = gate.acquire().await;
            // T 3.4: the full session supply, inside the execution
            // body — the retry caller's gate checked the persisted
            // status; the before-use inspection, the unseal, and the
            // use stamp happen here (INV-ACC-01: the credential exists
            // in memory for exactly the execution).
            if let Some(account_id) = supply_account {
                let supply = sessions.provide_session(&account_id).await;
                match supply {
                    Ok(crate::account::RunSession::Ready { session, .. }) => {
                        pipeline.session = Some(session);
                    }
                    Ok(refused) => {
                        // The session fell between the retry gate and
                        // this supply (or the row was never usable
                        // after all): the reopened run blocks
                        // run-level with the login fact — an executor
                        // is present, so the row reaches a proper
                        // terminal instead of the pre-fix zombie.
                        let code = "login_expired";
                        tracing::warn!(
                            run_id,
                            account_id = %account_id,
                            ?refused,
                            "the retried run's session supply refused; the run blocks (ACC-02)"
                        );
                        if let Err(error) = pipeline.ledger.fail_run_level(code).await {
                            tracing::warn!(
                                run_id,
                                error = %error,
                                "the run-level block failed to persist"
                            );
                        }
                        pipeline.hub.fail(run_id, code.to_owned());
                        if let Ok(mut flags) = flags.lock() {
                            flags.remove(&run_id);
                        }
                        return;
                    }
                    Err(error) => {
                        // An infra fault is not a login verdict — the
                        // account surface's own block code.
                        let code = "account_unavailable";
                        tracing::warn!(
                            run_id,
                            account_id = %account_id,
                            error = %error,
                            "the retried run's session supply failed; the run blocks"
                        );
                        if let Err(block_error) = pipeline.ledger.fail_run_level(code).await {
                            tracing::warn!(
                                run_id,
                                error = %block_error,
                                "the run-level block failed to persist"
                            );
                        }
                        pipeline.hub.fail(run_id, code.to_owned());
                        if let Ok(mut flags) = flags.lock() {
                            flags.remove(&run_id);
                        }
                        return;
                    }
                }
            }
            pipeline.run_retry(run_id, platform, work_id).await;
            if let Ok(mut flags) = flags.lock() {
                flags.remove(&run_id);
            }
        });
    }
}

impl WorkEngine {
    /// The task center's one-shot listing (T 2.7, J2 step 5): every
    /// run, newest first, joined with its task's display facts — the
    /// `/tasks` page's rows. SQLite work goes through the blocking
    /// pool (the store's module docs).
    pub async fn task_run_rows(
        &self,
        limit: i64,
    ) -> Result<Vec<(RunRecord, super::store::RunTaskFacts)>, TaskModelError> {
        let store = Arc::clone(&self.tasks);
        blocking(move || store.runs_with_task_facts(limit)).await
    }

    /// One run's row joined with its task facts (the task center's
    /// single-row refresh — the event bridge re-reads exactly the run
    /// a `run_progress` snapshot touched). `Ok(None)` for an unknown
    /// id (aged out or evicted — the bridge drops the refresh).
    pub async fn task_run_row(
        &self,
        run_id: RunId,
    ) -> Result<Option<(RunRecord, super::store::RunTaskFacts)>, TaskModelError> {
        let store = Arc::clone(&self.tasks);
        blocking(move || match store.run_with_task_facts(run_id) {
            Ok(pair) => Ok(Some(pair)),
            // An unknown id (aged out or evicted): the caller's refresh
            // drops it — not an error.
            Err(TaskModelError::RunNotFound { .. }) => Ok(None),
            Err(other) => Err(other),
        })
        .await
    }

    /// One run's items (the task center's expanded row detail): the
    /// retry surface's data.
    pub async fn run_items(&self, run_id: RunId) -> Result<Vec<ItemRecord>, TaskModelError> {
        let store = Arc::clone(&self.tasks);
        blocking(move || store.items_of_run(run_id)).await
    }

    // -- the schedules surface (T 3.8, FR-SC-07) -----------------------------

    /// Persists a new **scheduled listing** task (J5 step 3 — the J2 card's
    /// "保存为定时任务"): the same creation-time target resolution as
    /// [`Self::create_list_task`] (the parsed link's identity plus the
    /// selected mode tab — the mode lives in the task row, not the URL),
    /// but with the scheduled trigger and **no first run spawned here**:
    /// the scheduler's first-fire-immediate semantics (无 Run 的调度任务
    /// 首次评估即到期, task-model §4's 2026-12 read) means the run the
    /// journey expects appears on the kicked evaluation right after the
    /// save — TSK-16's 首跑全量, one code path for every scheduled fire.
    /// TSK-01 is enforced at the store boundary exactly like
    /// [`Self::create_scheduled_task`].
    pub async fn create_list_scheduled_task(
        &self,
        url: &str,
        kind: TargetKind,
        options: &DownloadOptions,
        display_name: Option<&str>,
        trigger: &TriggerKind,
    ) -> Result<TaskId, PipelineError> {
        if options.switches.none_enabled() {
            return Err(PipelineError::NoContentSelected);
        }
        let target = self.registry.parse_url(url).await?;
        let target = target.with_kind(kind);
        let store = Arc::clone(&self.tasks);
        let url = url.to_owned();
        let options = options.clone();
        let display_name = display_name.map(str::to_owned);
        let trigger = *trigger;
        blocking(move || {
            let task_id =
                store.insert_scheduled_task(&url, &options, display_name.as_deref(), &trigger)?;
            store.resolve_task_target(task_id, &target)?;
            Ok(task_id)
        })
        .await
        .map_err(PipelineError::from)
    }

    /// Rewrites one scheduled task's trigger (FR-SC-07-A1: 保存后重算
    /// next_run_at): the store boundary validates TSK-01 (an interval
    /// below 1 hour answers `InvalidTrigger` — the 模型层 half; the edit
    /// dialog applies the same floor first), refuses a manual row, and
    /// clears the stale projection. The **kick** that makes the recompute
    /// immediate is the command layer's (the engine owns no scheduler
    /// handle — the wiring keeps the two loops decoupled).
    pub async fn update_scheduled_trigger(
        &self,
        task_id: TaskId,
        trigger: &TriggerKind,
    ) -> Result<(), TaskModelError> {
        let store = Arc::clone(&self.tasks);
        let trigger = *trigger;
        blocking(move || store.update_task_schedule(task_id, &trigger)).await
    }

    /// Toggles one task between `active` and `disabled` (§3.1, TSK-04:
    /// 禁用即停触发 — 已有 Run 跑完). The gated transition rejects an
    /// out-of-table pair (an already-disabled task's disable, say — the
    /// schedules row's state moved under the click).
    pub async fn set_task_enabled(
        &self,
        task_id: TaskId,
        enabled: bool,
    ) -> Result<(), TaskModelError> {
        let next = if enabled {
            TaskState::Active
        } else {
            TaskState::Disabled
        };
        let store = Arc::clone(&self.tasks);
        blocking(move || store.set_task_state(task_id, next)).await
    }

    /// The `/schedules` listing (T 3.8): every scheduled task plus its
    /// active-run flag — one blocking pass.
    pub async fn schedule_rows(&self) -> Result<Vec<(TaskRecord, bool)>, TaskModelError> {
        let store = Arc::clone(&self.tasks);
        blocking(move || store.scheduled_task_summaries()).await
    }

    /// One scheduled task's runs (J5 step 4's 运行历史): oldest-first from
    /// the store, the projection layer orders newest-first.
    pub async fn task_runs_of(&self, task_id: TaskId) -> Result<Vec<RunRecord>, TaskModelError> {
        let store = Arc::clone(&self.tasks);
        blocking(move || store.runs_of_task(task_id)).await
    }
}
