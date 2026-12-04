//! Scheduler integration suite (T 3.6 / FR-SC-02/03/05): the scheduler
//! core over the real engine, a real in-memory task store, a
//! programmable mock platform, and the **paused tokio clock** — the
//! delivery workflow's only accepted lane for scheduling semantics
//! (调度语义全部离线: `tokio::time::pause()` 是唯一验收途径).
//!
//! The harness mirrors the task-model suite's shape (T 2.1): the mock
//! `tpipe://` platform serves a normal video work from the shared
//! loopback server, or holds a fetch behind a gate (the
//! "still-running" control the merge scenarios need); the engine, the
//! naming chain, and the streaming downloader are real. The scheduler
//! itself is the production one, wired with [`TokioScheduleClock`]
//! (whose anchor maps the run rows' real wall stamps onto the paused
//! clock's axis — see `core/scheduler/clock.rs`'s docs for why that
//! works) and an injectable idle predicate.
//!
//! Scenarios pinned (each test's doc names its FR/TSK row):
//!
//! * FR-SC-02-A1 — interval=1h, 上轮开始满 1h → 新 Run (and the negative
//!   bracket: 1h−60s → no fire);
//! * FR-SC-02-A2 / TSK-01 — 30min interval rejected at the engine and
//!   store boundaries;
//! * FR-SC-05-A1 / TSK-03 — 上轮未结束 → 跳过并合并 (one flag, no queue);
//!   终态后 2min 补跑一次; 错过多次不堆积;
//! * FR-SC-05-A2 / TSK-04 — disabled misses discarded (the pending
//!   merge too), the already-running run finishing untouched;
//! * FR-SC-03 — the Idle trigger's min_gap cadence with the predicate
//!   gating every start (the injectable half T 3.7 replaces);
//! * TSK-02/05 — the scheduler's fires coalesce through the engine and
//!   two due tasks run concurrently under the gate;
//! * TSK-01's projection — `next_run_at` persisted, cleared while a
//!   merge waits, cleared by a disable;
//! * 挂账 1 — the per-platform breaker cooldown binding published from
//!   the scheduler's evaluation pass.
//!
//! Clock-skew hygiene: the run rows carry real wall stamps while the
//! test advances simulated time, so every "advance to X" sleeps
//! `X + slack` and the boundary brackets (满 1h 的正反两侧) use ±60s
//! margins — the assertions stay deterministic despite the test's own
//! real-time drift (see the clock module's docs).

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lumicatch_lib::core::acquisition::task::{
    RunState, SpawnOutcome, TaskModelError, TaskModelStore, TaskState, TriggerKind,
    MIN_INTERVAL_SECS,
};
use lumicatch_lib::core::acquisition::{DownloadOptions, OptionsSource, WorkEngine};
use lumicatch_lib::core::scheduler::{
    IdlePredicate, Scheduler, SchedulerConfig, SchedulerHandle, TokioScheduleClock,
    COALESCE_CATCHUP_DELAY,
};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AuthorId, AuthorMeta, CapabilityFlags, MediaKind, MediaResource,
    PlatformAdapter, PlatformId, TargetKind, TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use tokio::sync::Notify;

// ---------------------------------------------------------------------------
// The programmable mock platform
// ---------------------------------------------------------------------------

/// The mock platform's id.
const PLATFORM_TPIPE: PlatformId = PlatformId::new("tpipe");

/// What the adapter does with one work id.
#[derive(Clone)]
enum WorkBehavior {
    /// Serve a normal video work (the media URL on the loopback server).
    Serve,
    /// Hold the fetch until the gate fires, then serve — the
    /// "still-running" control the merge scenarios drive.
    Gate(Arc<Notify>),
}

/// The mock adapter: per-work behaviors behind a shared table.
struct SchedPipeAdapter {
    base: String,
    behaviors: Arc<Mutex<HashMap<String, WorkBehavior>>>,
    capabilities: CapabilityFlags,
}

impl SchedPipeAdapter {
    /// The adapter over the mock HTTP server's base URL.
    fn new(base: String) -> Self {
        Self {
            base,
            behaviors: Arc::new(Mutex::new(HashMap::new())),
            capabilities: CapabilityFlags {
                supports_single_work: true,
                ..CapabilityFlags::default()
            },
        }
    }

    /// Sets one work id's behavior (the fixture table).
    fn set(&self, work_id: &str, behavior: WorkBehavior) {
        self.behaviors
            .lock()
            .expect("behavior table lock")
            .insert(work_id.to_owned(), behavior);
    }

    /// The normal video work's metadata.
    fn meta(&self, work_id: &str) -> WorkMeta {
        WorkMeta {
            platform: PLATFORM_TPIPE,
            work_id: WorkId::new(work_id),
            work_type: WorkType::Video,
            author: AuthorMeta {
                author_id: AuthorId::new("author-1"),
                nickname: "调度作者".to_owned(),
                avatar_url: None,
                bio: None,
            },
            title: Some("调度作品".to_owned()),
            description: None,
            cover_url: None,
            published_at: Some(1_733_241_600),
            media: vec![MediaResource {
                kind: MediaKind::Video,
                url: format!("{}/video.mp4", self.base),
                quality: Some("720p".to_owned()),
                position: None,
                watermarked: false,
            }],
            raw_json: None,
        }
    }
}

#[async_trait]
impl PlatformAdapter for SchedPipeAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM_TPIPE
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("tpipe://")
    }

    async fn parse_url(
        &self,
        url: &str,
    ) -> Result<lumicatch_lib::platform::ParsedTarget, AdapterError> {
        let id =
            url.strip_prefix("tpipe://work/")
                .ok_or_else(|| AdapterError::UnsupportedLink {
                    url: url.to_owned(),
                })?;
        Ok(lumicatch_lib::platform::ParsedTarget {
            platform: self.platform(),
            kind: TargetKind::SingleWork,
            reference: TargetRef::Work {
                work_id: WorkId::new(id),
            },
        })
    }

    /// Single-work mock: listings are never walked (the tasks are
    /// single-work); the trait's required member answers a refusal.
    async fn list_page(
        &self,
        request: &lumicatch_lib::platform::ListRequest,
        _cursor: Option<lumicatch_lib::platform::PageCursor>,
        _session: Option<&lumicatch_lib::platform::AdapterSession>,
    ) -> Result<lumicatch_lib::platform::PageBatch, AdapterError> {
        Err(AdapterError::UnsupportedLink {
            url: format!("tpipe://listing/{:?}", request.kind.code()),
        })
    }

    async fn fetch_work_meta(
        &self,
        work_id: &WorkId,
        _session: Option<&lumicatch_lib::platform::AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        let behavior = self
            .behaviors
            .lock()
            .expect("behavior table lock")
            .get(work_id.as_str())
            .cloned()
            .unwrap_or(WorkBehavior::Serve);
        match behavior {
            WorkBehavior::Serve => Ok(self.meta(work_id.as_str())),
            WorkBehavior::Gate(gate) => {
                gate.notified().await;
                Ok(self.meta(work_id.as_str()))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------

/// A temp directory the library store roots at (removed on drop).
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("lumicatch-sched-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("the temp dir creates");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A defaults source that always answers the default options.
struct FixedSource;

impl OptionsSource for FixedSource {
    fn defaults(&self) -> Result<DownloadOptions, lumicatch_lib::storage::database::DbError> {
        Ok(DownloadOptions::default())
    }
}

/// The injectable idle predicate: a shared flag the tests flip.
struct FakeIdle(AtomicBool);

impl FakeIdle {
    fn new(idle: bool) -> Arc<Self> {
        Arc::new(Self(AtomicBool::new(idle)))
    }

    fn set(&self, idle: bool) {
        self.0.store(idle, Ordering::SeqCst);
    }
}

impl IdlePredicate for FakeIdle {
    fn is_idle(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// The assembled engine + scheduler harness.
struct Harness {
    engine: Arc<WorkEngine>,
    /// The same task-model store the engine writes through.
    store: Arc<TaskModelStore>,
    adapter: Arc<SchedPipeAdapter>,
    idle: Arc<FakeIdle>,
    _server: common::MockHttpServer,
    _tmp: TempDir,
}

impl Harness {
    /// Starts the scheduler loop with the suite's tuned config (a 30s
    /// poll keeps the simulated-hour polls bounded) over the harness's
    /// engine, store, real clock anchor, and fake idle predicate.
    fn start_scheduler(&self) -> SchedulerHandle {
        let scheduler = Scheduler::new(
            Arc::clone(&self.engine),
            Arc::clone(&self.store),
            Arc::new(TokioScheduleClock::new()),
            Arc::clone(&self.idle) as Arc<dyn IdlePredicate>,
            Some(Arc::clone(self.engine.breakers())),
            SchedulerConfig {
                poll_tick: Duration::from_secs(30),
                rescan_tick: Duration::from_secs(30),
            },
        );
        Scheduler::start(scheduler)
    }
}

/// Builds the real engine over the mock platform, the loopback
/// downloader, a real library store, and the in-memory task store.
async fn harness(label: &str) -> Harness {
    let server = common::MockHttpServer::start(vec![common::MockRoute {
        path: "/video.mp4",
        behavior: common::Behavior::Serve {
            body: Arc::new(common::body(256 * 1024)),
        },
    }])
    .await;
    let adapter = Arc::new(SchedPipeAdapter::new(server.url("")));
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(SchedPipeAdapter {
        base: adapter.base.clone(),
        behaviors: Arc::clone(&adapter.behaviors),
        capabilities: adapter.capabilities,
    }));
    let downloader =
        StreamingDownloader::with_client(common::loopback_client(), DownloaderConfig::default());
    let tmp = TempDir::new(label);
    let library = Arc::new(
        LibraryStore::new(
            Database::open_in_memory().expect("in-memory db"),
            tmp.path.clone(),
        )
        .expect("the fixture library store opens"),
    );
    let store = Arc::new(TaskModelStore::new(
        Database::open_in_memory().expect("in-memory db"),
    ));
    let engine = Arc::new(WorkEngine::new(
        Arc::new(registry),
        Arc::new(downloader),
        library,
        Arc::new(FixedSource),
        Arc::clone(&store),
    ));
    Harness {
        engine,
        store,
        adapter,
        idle: FakeIdle::new(true),
        _server: server,
        _tmp: tmp,
    }
}

/// Creates an interval task over `tpipe://work/<id>` (Serve behavior).
async fn interval_task(harness: &Harness, work_id: &str, seconds: u64) -> i64 {
    harness
        .engine
        .create_scheduled_task(
            &format!("tpipe://work/{work_id}"),
            &DownloadOptions::default(),
            None,
            &TriggerKind::Interval { seconds },
        )
        .await
        .expect("the interval task persists")
}

/// Waits (bounded, real time — the paused clock's simulated time is
/// driven by the sleeps, not this poll) for the task to hold `count`
/// runs; returns them.
async fn await_run_count(harness: &Harness, task_id: i64, count: usize) -> Vec<RunRecord> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let runs = harness.store.runs_of_task(task_id).unwrap();
        if runs.len() == count {
            return runs;
        }
        assert!(
            Instant::now() < deadline,
            "task {task_id} never reached {count} runs (currently {})",
            runs.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits (bounded) for a run to reach a state.
async fn await_run_state(harness: &Harness, run_id: u64, want: RunState) -> RunRecord {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let run = harness.store.run(run_id).expect("the run row exists");
        if run.state == want {
            return run;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} never reached {want} (currently {:?})",
            run.state
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// One run row (the suite's own alias).
type RunRecord = lumicatch_lib::core::acquisition::task::RunRecord;

// ---------------------------------------------------------------------------
// FR-SC-02-A1 — interval=1h, 满 1h 触发新 Run
// ---------------------------------------------------------------------------

/// FR-SC-02-A1 (simulated clock): an interval task fires its first run
/// immediately (no anchor yet), and once that run's start is an hour
/// old, the next Run spawns — bracketed from both sides: at 1h−60s no
/// second run exists (the anchor is the run's **start**, not its
/// queue/terminal), at 1h+60s it does. The `next_run_at` projection
/// persists the elapse the whole way.
#[tokio::test(start_paused = true)]
async fn fr_sc_02_a1_interval_fires_when_the_last_run_is_an_hour_old() {
    let harness = harness("sc02a1").await;
    let task_id = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;
    let scheduler = harness.start_scheduler();

    // The first fire: no run yet → immediately due (the run may
    // already be terminal by the time the poll observes it — the
    // Serve behavior completes in real milliseconds).
    let first = await_run_count(&harness, task_id, 1).await;
    let terminal = await_run_state(&harness, first[0].id, RunState::Succeeded).await;

    // The projection: one interval from the first run's anchor (the
    // queued/start stamps are within the gate wait of each other).
    let task = harness.store.task(task_id).unwrap();
    let anchor = terminal
        .started_at
        .as_deref()
        .or(Some(terminal.queued_at.as_str()))
        .and_then(lumicatch_lib::core::scheduler::parse_wall_utc)
        .expect("the anchor stamp parses");
    let projected = task
        .next_run_at
        .as_deref()
        .and_then(lumicatch_lib::core::scheduler::parse_wall_utc)
        .expect("next_run_at is persisted after the first run");
    let drift = projected
        .duration_since(anchor)
        .expect("the projection is after the anchor");
    assert!(
        drift >= Duration::from_secs(3590) && drift <= Duration::from_secs(3610),
        "the projection is one interval from the anchor (got {drift:?})"
    );

    // The negative bracket: 1h − 60s → no second run.
    tokio::time::sleep(Duration::from_secs(MIN_INTERVAL_SECS - 60)).await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "before the elapse nothing fires"
    );

    // The positive bracket: past the elapse → the second Run.
    tokio::time::sleep(Duration::from_secs(120)).await;
    let second = await_run_count(&harness, task_id, 2).await;
    assert!(
        second[1].queued_at > terminal.finished_at.unwrap(),
        "the second run is fresh (queued after the first's terminal)"
    );
    scheduler.stop();
}

// ---------------------------------------------------------------------------
// FR-SC-02-A2 / TSK-01 — the 1-hour minimum
// ---------------------------------------------------------------------------

/// FR-SC-02-A2 / TSK-01: a 30-minute interval is rejected at both
/// construction boundaries the app owns — the engine's creation entry
/// (the T 3.8 UI's backend) and the store's insert. 59:59 is still
/// below the floor; exactly 1h passes.
#[tokio::test]
async fn fr_sc_02_a2_interval_below_one_hour_is_rejected() {
    let harness = harness("sc02a2").await;
    for below in [1800u64, 3599] {
        let error = harness
            .engine
            .create_scheduled_task(
                "tpipe://work/w-001",
                &DownloadOptions::default(),
                None,
                &TriggerKind::Interval { seconds: below },
            )
            .await
            .expect_err("below the TSK-01 floor");
        assert!(
            error.to_string().contains("1-hour minimum"),
            "the rejection names the floor: {error}"
        );
        // The store boundary refuses the same row directly.
        assert!(matches!(
            harness.store.insert_scheduled_task(
                "tpipe://work/w-001",
                &DownloadOptions::default(),
                None,
                &TriggerKind::Interval { seconds: below },
            ),
            Err(TaskModelError::InvalidTrigger(_))
        ));
        // Nothing was persisted.
        assert!(harness.store.scheduled_tasks().unwrap().is_empty());
    }
    // Exactly the floor passes (the UI's 1h preset).
    harness
        .engine
        .create_scheduled_task(
            "tpipe://work/w-001",
            &DownloadOptions::default(),
            None,
            &TriggerKind::Interval {
                seconds: MIN_INTERVAL_SECS,
            },
        )
        .await
        .expect("the 1h preset is legal");
    assert_eq!(harness.store.scheduled_tasks().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------
// FR-SC-05-A1 / TSK-03 — merge, makeup, no piling
// ---------------------------------------------------------------------------

/// FR-SC-05-A1 (simulated clock): a trigger that arrives while the
/// previous run is still executing is skipped and merged — the task
/// holds exactly one run; the makeup fires 2 minutes after the
/// previous run's terminal, once; and N missed elapses during one
/// gated run still merge into that single makeup (不堆积).
#[tokio::test(start_paused = true)]
async fn fr_sc_05_a1_merge_skips_and_makes_up_once_without_piling() {
    let harness = harness("sc05a1").await;
    // One gate: notify_waiters wakes only the waiters registered before
    // the call, so each held run needs its own notification.
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;
    let scheduler = harness.start_scheduler();

    // Run 1 starts and holds (the gate).
    let first = await_run_count(&harness, task_id, 1).await;
    let run1 = first[0].id;
    await_run_state(&harness, run1, RunState::Running).await;

    // An hour (plus slack) elapses on the simulated clock: the trigger
    // arrives, the engine coalesces it (TSK-02), the scheduler merges.
    tokio::time::sleep(Duration::from_secs(MIN_INTERVAL_SECS + 60)).await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "跳过该次: the overlapping trigger starts nothing (merged onto run 1)"
    );
    // While the merge waits, the projection is NULL (the T 3.8 face of
    // 上轮进行中，本次已合并).
    assert_eq!(harness.store.task(task_id).unwrap().next_run_at, None);

    // The previous run reaches its terminal (the gate opens) — the
    // makeup is armed at the observed terminal + 2min and fires
    // there, once.
    gate.notify_waiters();
    await_run_state(&harness, run1, RunState::Succeeded).await;
    tokio::time::sleep(Duration::from_secs(COALESCE_CATCHUP_DELAY.as_secs() + 60)).await;
    let second = await_run_count(&harness, task_id, 2).await;
    let run2 = second[1].id;
    await_run_state(&harness, run2, RunState::Running).await;

    // 错过多次不堆积: three more elapses pass while run 2 is held — the
    // pending merge stays ONE flag; no queue grows behind it.
    tokio::time::sleep(Duration::from_secs(3 * MIN_INTERVAL_SECS + 60)).await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        2,
        "N missed elapses during one active run merge to one makeup, never a queue"
    );

    // Run 2 ends (the same gate, notified again); exactly one more
    // makeup — the count lands on 3.
    gate.notify_waiters();
    await_run_state(&harness, run2, RunState::Succeeded).await;
    tokio::time::sleep(Duration::from_secs(COALESCE_CATCHUP_DELAY.as_secs() + 60)).await;
    await_run_count(&harness, task_id, 3).await;
    scheduler.stop();
}

// ---------------------------------------------------------------------------
// FR-SC-05-A2 / TSK-04 — disabled misses are discarded
// ---------------------------------------------------------------------------

/// FR-SC-05-A2 / TSK-04 (simulated clock): a disabled task's missed
/// triggers are discarded — including a merge that had already formed
/// before the disable — and the already-running run finishes
/// untouched (禁用不触发不补跑; 已有 Run 继续跑完).
#[tokio::test(start_paused = true)]
async fn fr_sc_05_a2_disabled_misses_are_discarded() {
    let harness = harness("sc05a2").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;
    let scheduler = harness.start_scheduler();

    // Run 1 starts and holds; the trigger elapses and merges.
    let first = await_run_count(&harness, task_id, 1).await;
    let run1 = first[0].id;
    await_run_state(&harness, run1, RunState::Running).await;
    tokio::time::sleep(Duration::from_secs(MIN_INTERVAL_SECS + 60)).await;
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);

    // The disable: the pending merge is dropped (TSK-04 — a disabled
    // task's missed triggers are not compensated), the projection with
    // it, and the held run still finishes.
    harness
        .store
        .set_task_state(task_id, TaskState::Disabled)
        .unwrap();
    gate.notify_waiters();
    await_run_state(&harness, run1, RunState::Succeeded).await;

    // Two makeup windows pass: nothing fires, nothing is queued.
    tokio::time::sleep(Duration::from_secs(
        2 * COALESCE_CATCHUP_DELAY.as_secs() + 60,
    ))
    .await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "禁用不触发不补跑: the merged makeup was discarded, not delayed"
    );
    assert_eq!(harness.store.task(task_id).unwrap().next_run_at, None);
    scheduler.stop();
}

// ---------------------------------------------------------------------------
// FR-SC-03 — the Idle trigger (registered cadence + injectable gate)
// ---------------------------------------------------------------------------

/// FR-SC-03 (T 3.6's half, simulated clock): an Idle task fires on its
/// min_gap cadence — the first run immediately (the gap is vacuously
/// satisfied), the next one exactly `min_gap` after the last run's
/// start — and the **injectable predicate gates every start**: with
/// the predicate false, neither the first fire nor a satisfied gap
/// starts a run; flipping it releases them. T 3.7 injects the real
/// key/mouse + CPU sampler into exactly this slot.
#[tokio::test(start_paused = true)]
async fn fr_sc_03_idle_fires_on_min_gap_and_the_predicate_gates_starts() {
    let harness = harness("sc03").await;
    harness.idle.set(false);
    let task_id = harness
        .engine
        .create_scheduled_task(
            "tpipe://work/w-001",
            &DownloadOptions::default(),
            None,
            &TriggerKind::Idle {
                min_gap_secs: MIN_INTERVAL_SECS,
            },
        )
        .await
        .expect("the idle task persists");

    // NOT idle: the first fire is held (a poll cadence passes — the
    // predicate is the only thing holding it).
    let scheduler = harness.start_scheduler();
    tokio::time::sleep(Duration::from_secs(90)).await;
    assert!(
        harness.store.runs_of_task(task_id).unwrap().is_empty(),
        "the idle gate holds the first start (the predicate is injectable)"
    );

    // Idle: the first run fires and completes.
    harness.idle.set(true);
    let first = await_run_count(&harness, task_id, 1).await;
    await_run_state(&harness, first[0].id, RunState::Succeeded).await;

    // The gap elapses while NOT idle: no second run (新 Run 不在非闲时
    // 启动 — TSK-09's start gate, T 3.6's predicate half).
    harness.idle.set(false);
    tokio::time::sleep(Duration::from_secs(MIN_INTERVAL_SECS + 60)).await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "a satisfied min_gap does not start a run outside the idle window"
    );

    // Idle again: the held trigger releases — one run, on the spot
    // (it runs to its terminal on its own).
    harness.idle.set(true);
    let second = await_run_count(&harness, task_id, 2).await;
    await_run_state(&harness, second[1].id, RunState::Succeeded).await;
    scheduler.stop();
}

// ---------------------------------------------------------------------------
// TSK-02 / TSK-05 — the scheduler through the engine's contract
// ---------------------------------------------------------------------------

/// TSK-02 from the scheduler's side (模拟时钟): while a **manually**
/// started run holds the task, the scheduler's due trigger coalesces
/// through `spawn_run` — one run, the merge armed — the engine remains
/// the sole mutex authority (调度只算时机，经 spawn_run 触发).
#[tokio::test(start_paused = true)]
async fn tsk_02_a_due_trigger_coalesces_onto_a_manual_run() {
    let harness = harness("tsk02").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;

    // The user's manual spawn holds the task first.
    let SpawnOutcome::Started(manual) = harness.engine.spawn_run(task_id).await.unwrap() else {
        panic!("the manual spawn starts");
    };
    await_run_state(&harness, manual, RunState::Running).await;

    let scheduler = harness.start_scheduler();
    // The scheduler's first evaluation sees a task whose (only) run is
    // active and whose anchor is fresh: it waits, not fires.
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);

    // The elapse arrives: the scheduler's fire coalesces onto the
    // manual run (TSK-02), arming the merge — and after the manual run
    // ends, the makeup is the scheduler's single second run.
    tokio::time::sleep(Duration::from_secs(MIN_INTERVAL_SECS + 60)).await;
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);
    gate.notify_waiters();
    await_run_state(&harness, manual, RunState::Succeeded).await;
    tokio::time::sleep(Duration::from_secs(COALESCE_CATCHUP_DELAY.as_secs() + 60)).await;
    await_run_count(&harness, task_id, 2).await;
    scheduler.stop();
}

/// TSK-05 from the scheduler's side: two interval tasks due at the
/// same instant both start — their runs coexist under the engine's
/// global gate (跨任务并发受闸门约束), each task keeping its own mutex.
#[tokio::test(start_paused = true)]
async fn tsk_05_two_due_tasks_fire_concurrently() {
    let harness = harness("tsk05").await;
    let task_a = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;
    let task_b = interval_task(&harness, "w-002", MIN_INTERVAL_SECS).await;

    let scheduler = harness.start_scheduler();
    // Both fire on the first evaluation; both runs reach terminals
    // (the gate's default 3 admits both — T 2.3's own suite pins the
    // bound itself).
    for task_id in [task_a, task_b] {
        let runs = await_run_count(&harness, task_id, 1).await;
        await_run_state(&harness, runs[0].id, RunState::Succeeded).await;
    }
    // The two runs overlapped or at least coexisted as separate runs —
    // the assertion that matters: two tasks, two runs, no coalescing
    // across tasks (the mutex is per-task).
    assert_eq!(harness.store.runs_of_task(task_a).unwrap().len(), 1);
    assert_eq!(harness.store.runs_of_task(task_b).unwrap().len(), 1);
    scheduler.stop();
}

// ---------------------------------------------------------------------------
// 挂账 1 — the breaker cooldown binding (scheduler → throttle wiring)
// ---------------------------------------------------------------------------

/// 挂账 1's wiring (simulated clock): once an interval task's first
/// run resolves the task's platform, the scheduler's evaluation pass
/// publishes the per-platform cooldown binding — one scheduling
/// period — onto the engine's breaker table; disabling the task
/// self-heals the binding back to the default window on the next pass
/// (the wholesale replacement).
#[tokio::test(start_paused = true)]
async fn tsk_12_cooldown_binding_follows_the_active_scheduled_tasks() {
    let harness = harness("breaker-bind").await;
    let task_id = interval_task(&harness, "w-001", 2 * MIN_INTERVAL_SECS).await;
    let breakers = harness.engine.breakers();
    assert_eq!(breakers.cooldown_override("tpipe"), None);

    let scheduler = harness.start_scheduler();
    let first = await_run_count(&harness, task_id, 1).await;
    await_run_state(&harness, first[0].id, RunState::Succeeded).await;

    // The run resolved the task's target (the single-work parse), so
    // the next evaluation binds the platform's rest to the interval.
    scheduler.kick();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        breakers.cooldown_override("tpipe"),
        Some(Duration::from_secs(2 * MIN_INTERVAL_SECS)),
        "the cooldown is one scheduling period of the platform's scheduled task"
    );

    // The disable self-heals the binding (the wholesale replace).
    harness
        .store
        .set_task_state(task_id, TaskState::Disabled)
        .unwrap();
    scheduler.kick();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        breakers.cooldown_override("tpipe"),
        None,
        "a disabled task has no scheduling period to bind"
    );
    scheduler.stop();
}

// ---------------------------------------------------------------------------
// The kick (T 3.8's entry point)
// ---------------------------------------------------------------------------

/// A task created after the loop started is picked up by the kick
/// (FR-SC-07-A1's immediate-recompute entry — the plan page's save
/// action calls exactly this).
#[tokio::test(start_paused = true)]
async fn kick_picks_up_tasks_created_after_start() {
    let harness = harness("kick").await;
    let scheduler = harness.start_scheduler();
    tokio::time::sleep(Duration::from_secs(1)).await;

    let task_id = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;
    assert_eq!(harness.store.task(task_id).unwrap().next_run_at, None);
    scheduler.kick();
    let first = await_run_count(&harness, task_id, 1).await;
    await_run_state(&harness, first[0].id, RunState::Succeeded).await;
    // And the projection landed with the run.
    assert!(harness.store.task(task_id).unwrap().next_run_at.is_some());
    scheduler.stop();
}
