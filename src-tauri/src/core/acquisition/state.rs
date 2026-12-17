//! In-memory run state and the progress event channel (T 1.8 进行中状态
//! 内存态 + 进度事件).
//!
//! The hub is the single-work journey J1's progress surface: a run lives
//! in [`RunHub`]'s table for as long as the app runs — the smart bar
//! needs somewhere to read "what is happening with this paste" and
//! somewhere to subscribe to its progress. Runs are capped: the newest
//! [`MAX_RETAINED_RUNS`] terminal runs stay queryable, older ones drop
//! off the front (active runs are never evicted).
//!
//! Since T 2.1 the same executions persist as task/run/item rows
//! ([`super::task`]): hub ids are the persisted `run` rowids, and the
//! hub is a live-progress cache over the durable history — the
//! task-model queries read the store, not this table.
//!
//! # Progress events (FB-01)
//!
//! Every state change publishes a full [`WorkRunSnapshot`] on a
//! `tokio` broadcast channel — phase transitions and byte-progress
//! updates alike. Byte updates arrive already throttled: the streaming
//! downloader merges them to ≥100ms spacing before they reach the
//! pipeline (FB-01's rule), so this channel adds no second throttle —
//! it forwards what arrived. Broadcast semantics fit the UI forwarder:
//! a slow consumer that falls behind receives `Lagged` and carries on
//! from the next event (progress snapshots are cumulative), and the
//! terminal `done`/`failed` events of interest always follow.
//!
//! # Terminal stickiness (T 2.7, the T 2.1 cancel-late race)
//!
//! A hub row's terminal status is **sticky**: [`RunHub::update`] (and
//! therefore `finish`/`fail`, its two callers) refuses to change a run
//! whose current status is already terminal. The race it closes: the
//! user cancels while the executor is between its last cancellation
//! checkpoint and its settle tail — `cancel_run` writes the run row
//! `cancelled` and the hub terminal `failed{cancelled}`, then the
//! executor's late-success settle calls `hub.finish`, which without the
//! guard would overwrite the hub row with `done{files}` (a ghost: the
//! store says cancelled, the hub says collected). First terminal wins;
//! the retry path is unaffected — `hub.insert` *rebuilds* the row (the
//! reopen's fresh `pending` start), it does not update through the
//! guard.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::Serialize;
use tokio::sync::broadcast;

use crate::core::acquisition::error::{DiskError, PipelineError};
use crate::core::acquisition::options::{DownloadOptions, OptionsSource};
use crate::core::acquisition::task::{RunRecord, RunState, RunStats, TaskId, TaskModelStore};
use crate::core::acquisition::throttle::{
    validate_concurrency, ConcurrencyGate, InvalidConcurrency, PlatformBreakers,
    DEFAULT_CONCURRENCY,
};
use crate::platform::contract::ParsedTarget;
use crate::platform::AdapterRegistry;
use crate::storage::download::StreamingDownloader;
use crate::storage::library::{LibraryStore, StoredFile};

/// A run's identifier — a process-lifetime counter, unique per engine.
pub type RunId = u64;

/// How many finished runs stay queryable; older finished runs drop off
/// the front of the table. Active runs never count against the cap.
const MAX_RETAINED_RUNS: usize = 32;

/// The broadcast channel's capacity: enough depth that a briefly busy
/// consumer does not miss terminal events; overflow is survivable by
/// design (see the module docs).
const EVENT_CHANNEL_CAPACITY: usize = 256;

/// The created-entry announcements' channel capacity. Registration is a
/// low-rate stream (one event per actually-created entry, batch runs
/// included), so a shallow channel suffices; a lagging consumer's
/// correct behavior is to skip and re-query SQLite anyway (see the
/// engine wiring's forwarder).
const ENTRY_CHANNEL_CAPACITY: usize = 64;

/// The `run_finished` announcements' channel capacity. One event per run
/// terminal — rare by nature — so the depth only needs to cover a consumer
/// that stalls across many simultaneous terminals; a consumer that still
/// falls behind receives `Lagged` (the notification forwarder logs it).
const FINISHED_CHANNEL_CAPACITY: usize = 64;

// ---------------------------------------------------------------------------
// The session source's wiring default (T 3.4)
// ---------------------------------------------------------------------------

/// The refusing default for [`WorkEngine::sessions`]: answers
/// `Missing` on both lanes — the account surface is not wired into
/// this engine. Unreachable in the assembled app (the wiring swaps the
/// real `AccountService` in through `with_session_source` before any
/// IPC or scheduler exists, and a task can only hold a binding if its
/// creation passed a gate that consulted a real source); the default
/// exists so the engine is constructible standalone — the suites and
/// the degraded-startup lane (vault failure) keep a well-defined
/// answer instead of an `Option` unwrap.
pub struct NoSessionSource;

#[async_trait]
impl crate::account::RunSessionSource for NoSessionSource {
    async fn creation_gate(
        &self,
        account_id: &str,
    ) -> Result<crate::account::CreationGate, crate::account::SupplyError> {
        Ok(crate::account::CreationGate::Missing {
            account_id: account_id.to_owned(),
        })
    }

    async fn provide_session(
        &self,
        account_id: &str,
    ) -> Result<crate::account::RunSession, crate::account::SupplyError> {
        Ok(crate::account::RunSession::Missing {
            account_id: account_id.to_owned(),
        })
    }
}

// ---------------------------------------------------------------------------
// Status and snapshots
// ---------------------------------------------------------------------------

/// One run's phase (进行中状态): the pipeline's state machine from
/// `pending` through the work stages to the terminal pair
/// `done{files}` / `failed{code}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum WorkStatus {
    /// Created, not started yet.
    Pending,
    /// Resolving the pasted link into a target (解析).
    Parsing,
    /// Collecting the work's normalized metadata (采集) — the step the
    /// adapter also uses to refuse paid/DRM content.
    Fetching,
    /// Streaming a file to disk (下载). Byte counts are cumulative for
    /// the current file and arrive FB-01-throttled.
    Downloading {
        /// The current file's base name.
        file: String,
        /// 1-based index of the current file among the planned files.
        index: u32,
        /// How many files the plan holds.
        count: u32,
        /// Bytes on disk for the current file (resume-inclusive).
        downloaded: u64,
        /// The file's total size when known.
        total: Option<u64>,
    },
    /// Waiting out a page-fetch backoff (T 2.3, TSK-11): the platform
    /// refused or failed this run's listing fetch retryably, and the
    /// engine's backoff ladder holds the walk before the next attempt.
    /// This is the J2-E data face — `backing_off{platform,
    /// remaining_secs}` on the `run_progress` channel is exactly the
    /// payload the task row's "平台限流，自动退避中…预计 mm:ss" renders
    /// from (T 2.7's surface); the remaining seconds are the full wait
    /// at its start, emitted once per backoff, so a consumer counts
    /// down locally (FB-01: no per-tick re-emission).
    BackingOff {
        /// The platform whose fetch is backing off.
        platform: String,
        /// How many seconds remain until the next attempt (the wait's
        /// full length, published at its start).
        remaining_secs: u64,
    },
    /// Registering the work in the library (登记: SQLite + Manifest).
    Registering,
    /// Terminal success: the work's files, root-relative, as registered.
    Done { files: Vec<StoredFile> },
    /// Terminal failure: the stable error code, one-to-one with the
    /// `errors.<code>` i18n keys — the UI renders readable copy from it
    /// and never a blank card.
    Failed { code: String },
}

impl WorkStatus {
    /// Whether this is a terminal phase (`done`/`failed`).
    pub fn is_terminal(&self) -> bool {
        matches!(self, WorkStatus::Done { .. } | WorkStatus::Failed { .. })
    }
}

/// The IPC-shaped projection of a parsed target (解析结果): which
/// platform the link landed on, which target kind, and the identity it
/// carries — the work id of a `single_work` link, the author id of an
/// author link, or the page id of a 合集/音乐页 variant link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ParsedTargetDto {
    /// The claiming platform's id (e.g. `douyin`).
    pub platform: String,
    /// The target kind's stable code (`single_work`, …).
    pub kind: String,
    /// The work id, when the link names a work.
    pub work_id: Option<String>,
    /// The author id, when the link names an author.
    pub author_id: Option<String>,
    /// The listing identity when the link names a J2 variant (T 2.2):
    /// the collection/music page's id (the `author_id` slot stays empty
    /// for variants — the identity is the page, not an author).
    pub list_id: Option<String>,
    /// The variant's stable code (`collection` / `music_page`) when the
    /// link names a J2 variant; `None` for the plain shapes.
    pub variant: Option<String>,
}

impl ParsedTargetDto {
    /// Projects a parsed target.
    pub fn of(target: &ParsedTarget) -> Self {
        let (work_id, author_id, list_id, variant) = match &target.reference {
            crate::platform::contract::TargetRef::Work { work_id } => {
                (Some(work_id.as_str().to_owned()), None, None, None)
            }
            crate::platform::contract::TargetRef::Author { author_id } => {
                (None, Some(author_id.as_str().to_owned()), None, None)
            }
            crate::platform::contract::TargetRef::Listing { variant, list_id } => (
                None,
                None,
                Some(list_id.as_str().to_owned()),
                Some(variant.code().to_owned()),
            ),
            // The account kinds (T 3.4): the account binding is the
            // reference and it lives on the task row — the DTO's
            // identity slots stay empty.
            crate::platform::contract::TargetRef::Account => (None, None, None, None),
        };
        Self {
            platform: target.platform.to_string(),
            kind: target.kind.code().to_owned(),
            work_id,
            author_id,
            list_id,
            variant,
        }
    }
}

/// What the completed download actually produced — the facts the
/// acceptance scenarios pin: which tier was served (FR-DL-09: the
/// fallback's actual quality, recorded here and in the metadata JSON)
/// and whether the served stream was watermarked (FR-DL-10-A2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkOutcome {
    /// The registration outcome's stable code: `created` / `skipped` /
    /// `conflict` (INV-LIB-01's idempotent-repeat vocabulary).
    pub register: &'static str,
    /// The video tier actually served, when the plan selected one.
    pub actual_quality: Option<String>,
    /// Whether any served primary stream was watermarked.
    pub watermarked: bool,
}

impl WorkOutcome {
    /// A plain created outcome for the test fixtures.
    #[cfg(test)]
    pub(crate) fn created() -> Self {
        Self {
            register: "created",
            actual_quality: None,
            watermarked: false,
        }
    }
}

/// One run's full in-memory record: the paste, the frozen options
/// snapshot (visible for debugging and the snapshot assertions), the
/// parse result once known, the live status, and the outcome once done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkRun {
    /// The pasted input text, as received.
    pub url: String,
    /// The run's display name (T 2.7, 挂账 1): what progress surfaces
    /// render as the run row's title — the author/variant title seeded
    /// at creation (the engine threads it from the task row). `None`
    /// for rows created before the field existed; surfaces fall back to
    /// the url.
    pub display_name: Option<String>,
    /// The frozen options snapshot (配置快照, UL #10) — sampled at
    /// creation, never re-read during execution.
    pub options: DownloadOptions,
    /// The parse result, set once the parsing phase succeeds.
    pub parsed: Option<ParsedTargetDto>,
    /// The live phase.
    pub status: WorkStatus,
    /// The outcome, set on the `done` terminal.
    pub outcome: Option<WorkOutcome>,
}

/// The serializable, per-event view of one run — the progress event's
/// payload and the IPC commands' answer shape.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WorkRunSnapshot {
    /// The run's identifier.
    pub run_id: RunId,
    /// The pasted input text.
    pub url: String,
    /// The run's display name, when one was seeded at creation.
    pub display_name: Option<String>,
    /// The frozen options snapshot.
    pub options: DownloadOptions,
    /// The parse result, once known.
    pub parsed: Option<ParsedTargetDto>,
    /// The live phase.
    pub status: WorkStatus,
    /// The outcome, once done.
    pub outcome: Option<WorkOutcome>,
}

impl WorkRun {
    /// The broadcast/IPC view of this record.
    fn snapshot(&self, run_id: RunId) -> WorkRunSnapshot {
        WorkRunSnapshot {
            run_id,
            url: self.url.clone(),
            display_name: self.display_name.clone(),
            options: self.options.clone(),
            parsed: self.parsed.clone(),
            status: self.status.clone(),
            outcome: self.outcome.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// The library-entry announcement (T 2.8)
// ---------------------------------------------------------------------------

/// The `library_entry_created` domain event's payload (feedback §5's
/// 收藏库新卡片 row): the identity of one newly registered library
/// entry, announced at the registration point — the moment the three
/// storage layers agree (INV-LIB-05 step 5's commit).
///
/// The payload is the identity, not the entry: the UI's listener
/// re-queries SQLite through the browse API (节流批量刷新 — the refresh is
/// batched and throttled on the consumer side), so a missed announcement
/// self-heals on the next one. `Skipped`/`Conflict` outcomes announce
/// nothing — no new card exists for them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryEntryCreated {
    /// The created entry's platform — identity half of INV-LIB-01.
    pub platform: String,
    /// The created entry's work id.
    pub work_id: String,
}

// ---------------------------------------------------------------------------
// The run-finished event (T 4.2)
// ---------------------------------------------------------------------------

/// The `run_finished` domain event's payload (domain events §3: run_id,
/// 终态, 统计) — the run's durable terminal facts, announced once when a
/// run reaches a judged terminal through a live execution path.
///
/// The payload is the store's own record ([`RunRecord`]), not a projection
/// of the hub: the terminal judgment and the statistics refresh land in the
/// same store write, so a subscriber reads exactly what the task center
/// will show for the run. `Cancelled` is a terminal too (the user's own
/// action) — subscribers decide what it means for them; the notification
/// policy answers the three questions with "no" for it.
///
/// The startup crash sweep (TSK-17) closes zombie runs without an
/// announcement on purpose: no live execution reached that terminal, and
/// the sweep runs before any subscriber exists.
///
/// ASSUMPTION (T 4.2): a swept run therefore raises no "run interrupted"
/// notification. The user did not watch that run end, the app was not
/// running when it died, and the task center shows the interrupted row
/// with its retry entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFinished {
    /// The run that reached its terminal.
    pub run_id: RunId,
    /// The task the run belongs to.
    pub task_id: TaskId,
    /// The terminal state (one of the four terminal states of §3.2).
    pub state: RunState,
    /// The failure reason (an `errors.<code>` code) for failed/partial runs.
    pub failure_code: Option<String>,
    /// The statistics snapshot at the terminal.
    pub stats: RunStats,
}

impl RunFinished {
    /// Projects a run record into the event payload; `None` for a record
    /// that is not terminal — a finished event can only describe a run
    /// that actually finished.
    pub fn of(run: &RunRecord) -> Option<Self> {
        run.state.is_terminal().then(|| Self {
            run_id: run.id,
            task_id: run.task_id,
            state: run.state,
            failure_code: run.failure_code.clone(),
            stats: run.stats,
        })
    }
}

// ---------------------------------------------------------------------------
// The run table + event hub
// ---------------------------------------------------------------------------

/// The in-memory run table plus the broadcast channel every state
/// change publishes to. Interior mutability over a `std` mutex: every
/// access is short and never awaits while held.
pub(crate) struct RunHub {
    inner: Mutex<RunTable>,
    events: broadcast::Sender<WorkRunSnapshot>,
    /// The `library_entry_created` announcements (T 2.8).
    entries: broadcast::Sender<LibraryEntryCreated>,
    /// The `run_finished` announcements (T 4.2).
    finished: broadcast::Sender<RunFinished>,
}

struct RunTable {
    runs: HashMap<RunId, WorkRun>,
    /// Insertion order, for oldest-first eviction and stable listing.
    order: VecDeque<RunId>,
}

impl RunHub {
    /// An empty hub.
    pub(crate) fn new() -> Self {
        let (events, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let (entries, _) = broadcast::channel(ENTRY_CHANNEL_CAPACITY);
        let (finished, _) = broadcast::channel(FINISHED_CHANNEL_CAPACITY);
        Self {
            inner: Mutex::new(RunTable {
                runs: HashMap::new(),
                order: VecDeque::new(),
            }),
            events,
            entries,
            finished,
        }
    }

    /// Subscribes to every state snapshot (progress events).
    pub fn subscribe(&self) -> broadcast::Receiver<WorkRunSnapshot> {
        self.events.subscribe()
    }

    /// Subscribes to every created-library-entry announcement (the
    /// `library_entry_created` domain event, T 2.8) — the channel the
    /// app wiring forwards into the Tauri event of the same name.
    pub fn subscribe_entries(&self) -> broadcast::Receiver<LibraryEntryCreated> {
        self.entries.subscribe()
    }

    /// Subscribes to the `run_finished` domain events (T 4.2) — the
    /// channel the Shell's notification and tray-badge consumers read.
    pub fn subscribe_run_finished(&self) -> broadcast::Receiver<RunFinished> {
        self.finished.subscribe()
    }

    /// Announces one finished run — sent by the ledger and the cancel path
    /// at the store-backed terminal transitions, exactly once per terminal.
    pub(crate) fn announce_run_finished(&self, event: RunFinished) {
        let _ = self.finished.send(event);
    }

    /// Announces one created library entry — sent by the pipeline at
    /// the registration point, only on a `Created` outcome.
    pub(crate) fn announce_entry(&self, payload: LibraryEntryCreated) {
        let _ = self.entries.send(payload);
    }

    /// One run's snapshot; `None` for an unknown (or evicted) id.
    pub fn snapshot(&self, run_id: RunId) -> Option<WorkRunSnapshot> {
        let table = self.inner.lock().expect("run table lock");
        table.runs.get(&run_id).map(|run| run.snapshot(run_id))
    }

    /// Every retained run's snapshot, ascending by run id.
    pub fn snapshots(&self) -> Vec<WorkRunSnapshot> {
        let table = self.inner.lock().expect("run table lock");
        table
            .order
            .iter()
            .filter_map(|id| table.runs.get(id).map(|run| run.snapshot(*id)))
            .collect()
    }

    /// Registers a run (phase `pending`) under its persisted id and
    /// returns it. The id comes from the `run` row (T 2.1: run ids are
    /// SQLite rowids, stable across restarts); re-inserting a run the
    /// table still holds (a retry reopening a retained run) replaces
    /// its terminal row so the progress surface tracks the re-execution
    /// — the one legitimate way a terminal row leaves its state (the
    /// sticky-terminal guard in [`RunHub::update`] never applies here).
    pub(crate) fn insert(
        &self,
        run_id: RunId,
        url: &str,
        display_name: Option<&str>,
        options: DownloadOptions,
    ) {
        let mut table = self.inner.lock().expect("run table lock");
        if table.runs.remove(&run_id).is_some() {
            table.order.retain(|id| *id != run_id);
        }
        let run = WorkRun {
            url: url.to_owned(),
            display_name: display_name.map(str::to_owned),
            options,
            parsed: None,
            status: WorkStatus::Pending,
            outcome: None,
        };
        table.runs.insert(run_id, run);
        table.order.push_back(run_id);
        let snapshot = table.runs[&run_id].snapshot(run_id);
        evict_finished(&mut table);
        drop(table);
        let _ = self.events.send(snapshot);
    }

    /// Applies `change` to one run and publishes the updated snapshot.
    /// Unknown ids are a no-op (an evicted run). A run whose current
    /// status is already terminal is a no-op too — the terminal is
    /// sticky (module docs: the cancel-late race; the retry path
    /// rebuilds through [`RunHub::insert`], never through here).
    pub(crate) fn update(&self, run_id: RunId, change: impl FnOnce(&mut WorkRun)) {
        let mut table = self.inner.lock().expect("run table lock");
        let Some(run) = table.runs.get_mut(&run_id) else {
            return;
        };
        if run.status.is_terminal() {
            // The late settle's ghost guard: a cancelled (or otherwise
            // terminal) run keeps its terminal face — no phase update,
            // no second terminal, no event.
            return;
        }
        change(run);
        let snapshot = run.snapshot(run_id);
        drop(table);
        let _ = self.events.send(snapshot);
    }

    /// Terminal success: sets `done{files}` plus the outcome.
    pub(crate) fn finish(&self, run_id: RunId, files: Vec<StoredFile>, outcome: WorkOutcome) {
        self.update(run_id, |run| {
            run.status = WorkStatus::Done { files };
            run.outcome = Some(outcome);
        });
    }

    /// Terminal failure: sets `failed{code}` — the stable code the UI
    /// maps to its `errors.<code>` copy.
    pub(crate) fn fail(&self, run_id: RunId, code: String) {
        self.update(run_id, |run| {
            run.status = WorkStatus::Failed { code };
        });
    }
}

/// Drops the oldest finished runs beyond the retention cap; active runs
/// never count against it.
fn evict_finished(table: &mut RunTable) {
    while table.runs.len() > MAX_RETAINED_RUNS {
        let Some(front) = table.order.front().copied() else {
            break;
        };
        let terminal = table
            .runs
            .get(&front)
            .is_some_and(|run| run.status.is_terminal());
        if !terminal {
            break;
        }
        table.order.pop_front();
        table.runs.remove(&front);
    }
}

// ---------------------------------------------------------------------------
// The engine
// ---------------------------------------------------------------------------

/// The acquisition engine's single-work entry (作业编排, context map):
/// owns the adapter registry, the pooled downloader, the library store,
/// and the global-defaults source; runs single-work pipelines as spawned
/// tasks; and publishes their progress on the hub's channel.
///
/// Concurrency: each run executes as its own task with a per-file
/// serial download order (单作品并发度 1) — M1 has no queue and no
/// cross-run gate; registration itself is serialized by the library's
/// own locking.
///
/// T 2.1 grows the engine into the task model's home: every run now has
/// task/run/item rows behind it ([`super::task`]), spawned through the
/// TSK-02-gated [`WorkEngine::spawn_run`] (see `task/engine.rs`, where
/// the spawn/retry/cancel surface is implemented). The J1 IPC contract
/// (run ids, snapshots, progress events) is unchanged — the hub stays
/// the single-work journey's progress surface, now keyed by the
/// persisted run ids.
///
/// T 2.3 adds the risk-control surfaces ([`super::throttle`]): every
/// executor parks on the global [`ConcurrencyGate`] (TSK-05) before
/// `queued → running`, and every listing page fetch consults the
/// [`PlatformBreakers`] (TSK-11/12) — engine-owned state, shared by all
/// runs, invisible to the adapters.
pub struct WorkEngine {
    /// The adapter registry — shared with the preview entry (same
    /// parse + collect route, no download half).
    pub(crate) registry: Arc<AdapterRegistry>,
    pub(crate) downloader: Arc<StreamingDownloader>,
    pub(crate) library: Arc<LibraryStore>,
    pub(crate) options_source: Arc<dyn OptionsSource>,
    pub(crate) hub: Arc<RunHub>,
    /// The task-model persistence (T 2.1): task/run/run_item rows.
    pub(crate) tasks: Arc<TaskModelStore>,
    /// The account session supply (T 3.4 / FR-AC-07): the creation
    /// gate and the execution gate + `provide_session` handoff the
    /// account-bound tasks consult. [`WorkEngine::new`] starts with the
    /// refusing default ([`NoSessionSource`]); the app wiring swaps the
    /// real `AccountService` in through
    /// [`WorkEngine::with_session_source`] (the T 3.4 swap point).
    pub(crate) sessions: Arc<dyn crate::account::RunSessionSource>,
    /// The global run-concurrency gate (T 2.3, TSK-05): executors park
    /// on it before `queued → running`; the limit moves at runtime
    /// through [`WorkEngine::set_concurrency`].
    pub(crate) gate: Arc<ConcurrencyGate>,
    /// The per-platform breaker map (T 2.3, TSK-11/12): the backoff
    /// ladder and the circuit state every listing fetch consults.
    pub(crate) throttle: Arc<PlatformBreakers>,
    /// Serializes run-spawn critical sections (the TSK-02 check + the
    /// queued-run insert) so concurrent spawns resolve deterministically
    /// to one `Started` and one `Coalesced`.
    pub(crate) spawn_lock: tokio::sync::Mutex<()>,
    /// Cooperative cancellation flags for the currently executing runs
    /// (removed when the executor finishes).
    pub(crate) cancels: Arc<Mutex<HashMap<RunId, Arc<AtomicBool>>>>,
}

impl WorkEngine {
    /// Assembles the engine over its collaborators. One engine per
    /// process: the downloader's connection pool is shared for the
    /// app's lifetime (T 1.5's cost note). `tasks` is the task-model
    /// store over the same database file as the library store (WAL —
    /// concurrent connections are the mode).
    ///
    /// The concurrency gate starts at [`DEFAULT_CONCURRENCY`] (TSK-05:
    /// 3); the wiring that owns the settings applies a persisted limit
    /// right after assembly (see `persisted_limit`) — before any run
    /// can spawn, so no run ever races the first adjustment.
    ///
    /// The session source starts at the refusing default
    /// ([`NoSessionSource`]): account-bound tasks are unavailable until
    /// the wiring swaps the real service in (T 3.4's assembly order —
    /// the engine is built before the account service).
    pub fn new(
        registry: Arc<AdapterRegistry>,
        downloader: Arc<StreamingDownloader>,
        library: Arc<LibraryStore>,
        options_source: Arc<dyn OptionsSource>,
        tasks: Arc<TaskModelStore>,
    ) -> Self {
        Self {
            registry,
            downloader,
            library,
            options_source,
            hub: Arc::new(RunHub::new()),
            tasks,
            sessions: Arc::new(NoSessionSource),
            gate: Arc::new(ConcurrencyGate::new(DEFAULT_CONCURRENCY)),
            throttle: Arc::new(PlatformBreakers::default()),
            spawn_lock: tokio::sync::Mutex::new(()),
            cancels: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Swaps the account session supply in (T 3.4's wiring step): the
    /// app assembles the engine first, then the account service, then
    /// hands it here — after this, account-bound tasks gate and supply
    /// through the real Identity context. Builder-style: returns the
    /// engine for the `with_session_source(...)` chaining the wiring
    /// reads naturally in.
    pub fn with_session_source(
        mut self,
        sessions: Arc<dyn crate::account::RunSessionSource>,
    ) -> Self {
        self.sessions = sessions;
        self
    }

    /// Moves the global run-concurrency limit (TSK-05, 闸门运行时调整
    /// 即时生效): validates the 1–8 range, then resizes the gate —
    /// growth wakes parked executors at once, shrinkage reclaims
    /// permits from finishing runs, in-flight runs are never killed.
    /// Persistence is the caller's concern (the wiring layer owns the
    /// settings write; see `ui` for the command that pairs the two).
    pub fn set_concurrency(&self, limit: u32) -> Result<(), InvalidConcurrency> {
        validate_concurrency(limit)?;
        self.gate.resize(limit);
        tracing::info!(
            limit,
            "the run concurrency gate moved (TSK-05; effective immediately)"
        );
        Ok(())
    }

    /// The gate's configured limit.
    pub fn concurrency(&self) -> u32 {
        self.gate.limit()
    }

    /// Moves the global pause (U16-A1 / TODO-B2-01, 暂停/恢复全部 — the
    /// tray's one engine-wide action; the design's A2-iii gate-mode bit):
    /// pausing forgets the gate's free permits and books the in-flight
    /// ones as reclaim debt — parked executors stay parked, in-flight
    /// runs run to their terminals, and the scheduler's fires (which
    /// still spawn) queue at the gate; resuming settles by the
    /// configured limit and wakes the parked executors
    /// (FIFO-approximate). Persistence is the caller's concern (the
    /// tray lane pairs this with the settings write, persist-then-apply
    /// — the `set_concurrency` precedent).
    pub fn set_paused(&self, paused: bool) {
        if paused {
            self.gate.pause();
        } else {
            self.gate.unpause();
        }
        tracing::info!(
            paused,
            "the engine pause moved (U16-A1: queued runs hold at the gate, in-flight runs run to their terminals)"
        );
    }

    /// Whether the engine is paused (U16-A1's status read — the tray
    /// label and the pause mark render from it).
    pub fn is_paused(&self) -> bool {
        self.gate.is_paused()
    }

    /// The engine's per-platform breaker table (T 3.6): the scheduler
    /// publishes its cooldown bindings here — the wiring point for
    /// 挂账 1's "下一个调度周期自动恢复" (the open-circuit rest window
    /// bound to the platform's shortest active scheduled trigger).
    pub fn breakers(&self) -> &Arc<PlatformBreakers> {
        &self.throttle
    }

    /// Subscribes to every run's progress snapshots (the channel the
    /// IPC layer forwards as `run_progress` events).
    pub fn subscribe(&self) -> broadcast::Receiver<WorkRunSnapshot> {
        self.hub.subscribe()
    }

    /// Subscribes to the created-library-entry announcements (the
    /// channel the app wiring forwards as `library_entry_created`
    /// Tauri events — T 2.8's library auto-refresh feed).
    pub fn subscribe_library_entries(&self) -> broadcast::Receiver<LibraryEntryCreated> {
        self.hub.subscribe_entries()
    }

    /// Subscribes to the `run_finished` domain events (T 4.2): one per run
    /// that reaches a terminal through a live execution path, carrying the
    /// store's terminal facts (state, failure code, statistics).
    pub fn subscribe_run_finished(&self) -> broadcast::Receiver<RunFinished> {
        self.hub.subscribe_run_finished()
    }

    /// The configured library root — the base the IPC layer resolves
    /// user-facing reveal requests against (T 1.9's 打开文件夹). Read
    /// only; placement decisions stay inside the pipeline.
    pub fn library_root(&self) -> &std::path::Path {
        self.library.library_root()
    }

    /// One run's snapshot; `None` for an unknown (or evicted) id.
    pub fn run_status(&self, run_id: RunId) -> Option<WorkRunSnapshot> {
        self.hub.snapshot(run_id)
    }

    /// Every retained run's snapshot, ascending by run id — the
    /// "进行中/已完成" query behind the IPC command.
    pub fn run_statuses(&self) -> Vec<WorkRunSnapshot> {
        self.hub.snapshots()
    }

    /// Samples the global defaults through the blocking pool (SQLite
    /// reads never run on the async workers).
    pub(crate) async fn sample_defaults(&self) -> Result<DownloadOptions, PipelineError> {
        let source = Arc::clone(&self.options_source);
        tokio::task::spawn_blocking(move || source.defaults())
            .await
            .map_err(|err| PipelineError::Disk(DiskError::Task(err.to_string())))?
            .map_err(PipelineError::from)
    }

    /// Samples the live `redownload_missing` setting through the
    /// blocking pool (T 2.5, TSK-14's fork): the per-run value the batch
    /// walk's fetch-boundary dedup branches on. Sampled **once per
    /// spawned run** (a mid-run settings flip cannot change an
    /// in-flight walk — the same consistency the snapshot gives the
    /// content config); the next spawn re-samples.
    ///
    /// Tolerant by design: a settings read failure (a pool error or a
    /// store error) logs and answers the documented default `false` — a
    /// damaged settings row must not block a run (the source's own
    /// tolerances cover the row-level cases; this covers the rest).
    pub(crate) async fn sample_redownload_missing(&self) -> bool {
        let source = Arc::clone(&self.options_source);
        let sampled = tokio::task::spawn_blocking(move || source.redownload_missing()).await;
        match sampled {
            Ok(Ok(flag)) => flag,
            Ok(Err(error)) => {
                tracing::warn!(
                    error = %error,
                    "the redownload_missing setting could not be read; the run uses the default (false)"
                );
                false
            }
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    "the redownload_missing read task failed; the run uses the default (false)"
                );
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One options snapshot for the hub fixtures (the value is opaque
    /// to every assertion here).
    fn options() -> DownloadOptions {
        DownloadOptions::default()
    }

    /// The cancel-late race's regression (T 2.7, the T 2.1 review's
    /// numbered 1): a terminal hub row never gives way to a later
    /// success. `cancel_run` wrote `failed{cancelled}`; the executor's
    /// settle tail — past its last cancellation checkpoint — then calls
    /// `finish` with the registration's files. The hub keeps the
    /// cancelled face (the store row says cancelled; the surfaces stay
    /// consistent).
    #[test]
    fn hub_terminal_is_sticky_against_a_late_success() {
        let hub = RunHub::new();
        hub.insert(1, "tpipe://work/w-1", None, options());
        hub.fail(1, PipelineError::Cancelled.code().to_owned());
        hub.finish(1, Vec::new(), WorkOutcome::created());
        let snapshot = hub.snapshot(1).expect("the run is retained");
        match &snapshot.status {
            WorkStatus::Failed { code } => assert_eq!(code, PipelineError::Cancelled.code()),
            other => panic!("the cancelled terminal must survive, got {other:?}"),
        }
        assert!(
            snapshot.outcome.is_none(),
            "the late success's outcome never lands either"
        );
    }

    /// The sticky guard covers the phase updates too: a cancel that
    /// lands between the executor's last checkpoint and its terminal
    /// would otherwise let a later `set_phase(Registering)` flip the
    /// hub row back to a live phase — a terminal that visibly un-ends.
    #[test]
    fn hub_terminal_is_sticky_against_phase_updates() {
        let hub = RunHub::new();
        hub.insert(2, "tpipe://work/w-2", None, options());
        hub.fail(2, PipelineError::Cancelled.code().to_owned());
        hub.update(2, |run| run.status = WorkStatus::Registering);
        hub.update(2, |run| run.status = WorkStatus::Fetching);
        let snapshot = hub.snapshot(2).expect("the run is retained");
        match &snapshot.status {
            WorkStatus::Failed { code } => assert_eq!(code, PipelineError::Cancelled.code()),
            other => panic!("the cancelled terminal must survive, got {other:?}"),
        }
    }

    /// First terminal wins regardless of order: a run that already
    /// reached `done` keeps it against a late failure write (the
    /// symmetric ghost — the store judged green, the hub must not flip
    /// red).
    #[test]
    fn hub_first_terminal_wins_in_both_orders() {
        let hub = RunHub::new();
        hub.insert(3, "tpipe://work/w-3", None, options());
        hub.finish(3, Vec::new(), WorkOutcome::created());
        hub.fail(3, "network".to_owned());
        let snapshot = hub.snapshot(3).expect("the run is retained");
        assert!(matches!(snapshot.status, WorkStatus::Done { .. }));
    }

    /// The retry path is unaffected: `insert` *rebuilds* a terminal row
    /// (the reopen's fresh `pending` start), bypassing the sticky guard
    /// by design — a retried run's progress face must track the
    /// re-execution.
    #[test]
    fn hub_insert_rebuilds_a_terminal_row_for_the_retry_path() {
        let hub = RunHub::new();
        hub.insert(4, "tpipe://work/w-4", Some("示例作者"), options());
        hub.fail(4, "network".to_owned());
        // The retry reopen: a fresh pending row under the same id, with
        // the display name the engine re-seeds from the task row.
        hub.insert(4, "tpipe://work/w-4", Some("示例作者"), options());
        let snapshot = hub.snapshot(4).expect("the run is retained");
        assert_eq!(snapshot.status, WorkStatus::Pending);
        assert_eq!(snapshot.display_name.as_deref(), Some("示例作者"));
        // And the rebuilt row is live again: updates apply.
        hub.update(4, |run| run.status = WorkStatus::Parsing);
        assert_eq!(
            hub.snapshot(4).expect("retained").status,
            WorkStatus::Parsing
        );
    }

    /// The display name rides the snapshot (挂账 1): the seeded name is
    /// what the progress surfaces render as the run row's title, with
    /// `None` for rows created before the field existed.
    #[test]
    fn hub_snapshot_carries_the_seeded_display_name() {
        let hub = RunHub::new();
        hub.insert(5, "j2://author/a-1", Some("示例作者"), options());
        hub.insert(6, "j2://author/a-2", None, options());
        assert_eq!(
            hub.snapshot(5).expect("retained").display_name.as_deref(),
            Some("示例作者")
        );
        assert_eq!(hub.snapshot(6).expect("retained").display_name, None);
    }

    /// The retention cap still evicts finished rows (the sticky guard
    /// does not pin terminal rows in the table — only their status).
    #[test]
    fn hub_still_evicts_finished_runs() {
        let hub = RunHub::new();
        for id in 1..=(MAX_RETAINED_RUNS as RunId + 4) {
            hub.insert(id, "tpipe://work/w", None, options());
            hub.fail(id, "network".to_owned());
        }
        assert_eq!(hub.snapshots().len(), MAX_RETAINED_RUNS);
        // The oldest finished rows dropped off the front; the newest
        // (including the last inserted) stay queryable.
        assert!(hub.snapshot(1).is_none());
        assert!(hub.snapshot(MAX_RETAINED_RUNS as RunId + 4).is_some());
    }
}
