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
//!   gating every start (the injectable half the real judge now
//!   fills);
//! * TSK-02/05 — the scheduler's fires coalesce through the engine and
//!   two due tasks run concurrently under the gate;
//! * TSK-01's projection — `next_run_at` persisted, cleared while a
//!   merge waits, cleared by a disable;
//! * 挂账 1 — the per-platform breaker cooldown binding published from
//!   the scheduler's evaluation pass.
//!
//! T 3.7's additions (FR-SC-06 / TSK-06..09, this suite's second
//! half):
//!
//! * FR-SC-06-A1 — offline across 2 trigger points → 30s after
//!   startup ONE merged catch-up (不跑两次), with the release
//!   boundary bracketed (29s: nothing; 30s+: the one run);
//! * 错过 12h 只补跑一次 — the same shape across 12 missed points;
//! * FR-SC-06-A2 — an Idle task's missed window is not compensated
//!   (no catch-up at the release; the next natural idle window
//!   fires it);
//! * FR-SC-06-A3 — a queued manual run outranks the catch-up: the
//!   wave holds while the manual run waits, and the manual run's
//!   start precedes the catch-up's;
//! * TSK-06's wall scan — a past `next_run_at` latches the task even
//!   when the anchor reads fresh (the cross-reboot clamp case the
//!   monotonic mapping cannot see);
//! * the scan/merge interaction — a latched catch-up released onto
//!   an active run coalesces into the TSK-03 merge (the runtime
//!   flag takes over; the two bookkeepings never stack);
//! * TSK-09 through the real judge — the 1s sampler over a scripted
//!   source flips the cached verdict, the flip blocks new idle
//!   fires but never the started run (which runs to its terminal);
//! * TSK-08's verdict — the truth table itself is pinned in
//!   `core/scheduler/idle.rs`'s unit tests (输入时间×CPU 矩阵), this
//!   suite driving the judge end to end.
//!
//! The legitimate update T 3.7 brings to the T 3.6 half: the harness
//! marks startup complete at the loop's start, so every "first fire"
//! now lands 30 simulated seconds in (TSK-06's grace) instead of on
//! the first evaluation — `fr_sc_02_a1`'s projection assertion widens
//! accordingly (the paused axis advances 30s while the run row's
//! real wall stamp does not — the documented two-axis divergence).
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
use std::time::{Duration, Instant, SystemTime};

use async_trait::async_trait;
use lumicatch_lib::core::acquisition::task::{
    RunState, SpawnOutcome, TaskModelError, TaskModelStore, TaskState, TriggerKind,
    MIN_INTERVAL_SECS,
};
use lumicatch_lib::core::acquisition::{DownloadOptions, OptionsSource, WorkEngine};
use lumicatch_lib::core::scheduler::{
    format_wall_utc, idle_verdict, BatteryAwareIdle, FakePowerSource, IdleJudge, IdlePredicate,
    IdleSource, PowerStateSource, ScheduleClock, Scheduler, SchedulerConfig, SchedulerHandle,
    TokioScheduleClock, COALESCE_CATCHUP_DELAY, IDLE_CPU_MAX_LOAD, IDLE_INPUT_AFTER,
    STARTUP_CATCHUP_DELAY,
};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AuthorId, AuthorMeta, CapabilityFlags, MediaKind, MediaResource,
    PlatformAdapter, PlatformId, TargetKind, TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use lumicatch_lib::storage::settings::SettingsStore;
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
    /// The suite's default: the scheduler over the harness's engine,
    /// store, a fresh clock anchor, and the fake idle predicate —
    /// with startup completing at once (the setup-return instant ≈
    /// the loop's start; the 30s catch-up window then runs on the
    /// auto-advancing paused clock, so every first fire lands 30
    /// simulated seconds in — the T 3.7 shape all the T 3.6 scenarios
    /// now ride through).
    fn start_scheduler(&self) -> SchedulerHandle {
        self.start_scheduler_with(
            Arc::new(TokioScheduleClock::new()),
            Arc::clone(&self.idle) as Arc<dyn IdlePredicate>,
            true,
        )
    }

    /// The catch-up suites' entry: a clock the test constructed
    /// *before* the simulated offline elapse (the anchor pair must
    /// predate the advance — a fresh clock re-anchors and erases the
    /// age), with the startup mark left to the test so the boot
    /// window itself is observable.
    fn start_scheduler_booting(&self, clock: Arc<dyn ScheduleClock>) -> SchedulerHandle {
        self.start_scheduler_with(
            clock,
            Arc::clone(&self.idle) as Arc<dyn IdlePredicate>,
            false,
        )
    }

    /// The fully-parameterized start: clock, idle predicate, and
    /// whether the setup-return mark fires at once.
    fn start_scheduler_with(
        &self,
        clock: Arc<dyn ScheduleClock>,
        idle: Arc<dyn IdlePredicate>,
        mark: bool,
    ) -> SchedulerHandle {
        let scheduler = Scheduler::new(
            Arc::clone(&self.engine),
            Arc::clone(&self.store),
            clock,
            idle,
            Some(Arc::clone(self.engine.breakers())),
            SchedulerConfig {
                poll_tick: Duration::from_secs(30),
                rescan_tick: Duration::from_secs(30),
            },
        );
        let handle = Scheduler::start(scheduler);
        if mark {
            handle.mark_startup_complete();
        }
        handle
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
/// 30 simulated seconds in (TSK-06's startup grace — T 3.7's
/// legitimate update of T 3.6's first-evaluation fire; the harness
/// marks startup at the loop's start and the auto-advancing paused
/// clock carries the release), and once that run's start is an hour
/// old, the next Run spawns — bracketed from both sides: at 1h−60s no
/// second run exists (the anchor is the run's **start**, not its
/// queue/terminal), at 1h+60s it does. The `next_run_at` projection
/// persists the elapse the whole way.
#[tokio::test(start_paused = true)]
async fn fr_sc_02_a1_interval_fires_when_the_last_run_is_an_hour_old() {
    let harness = harness("sc02a1").await;
    let task_id = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;
    let scheduler = harness.start_scheduler();

    // The first fire: no run yet → due (held by the 30s grace, then
    // released; the run may already be terminal by the time the poll
    // observes it — the Serve behavior completes in real
    // milliseconds).
    let first = await_run_count(&harness, task_id, 1).await;
    let terminal = await_run_state(&harness, first[0].id, RunState::Succeeded).await;

    // The projection: one interval from the first run's anchor (the
    // queued/start stamps are within the gate wait of each other).
    // T 3.7 widens the window by the startup grace: the scheduler
    // anchors its own fires on the paused axis (+30s) while the run
    // row's stamps ride the real wall axis (the documented two-axis
    // divergence of the test clock).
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
        drift >= Duration::from_secs(3590)
            && drift <= Duration::from_secs(3600 + STARTUP_CATCHUP_DELAY.as_secs() + 10),
        "the projection is one interval (plus the grace skew) from the anchor (got {drift:?})"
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

// ---------------------------------------------------------------------------
// T 3.7 / FR-SC-06 — the startup catch-up wave (TSK-06/07)
// ---------------------------------------------------------------------------

/// The offline-elapsed shape the catch-up suites simulate: a clock
/// constructed *before* the elapse (its anchor pair predates the
/// advance, so the run rows' wall stamps keep their age on the
/// scheduler's axis), one terminal run the "previous process" left,
/// and a persisted `next_run_at` the previous process projected into
/// what is now the past — the durable witness TSK-06's scan reads.
struct OfflineShape {
    clock: Arc<dyn ScheduleClock>,
    task_id: i64,
}

/// Builds the offline shape: creates the task, runs it once (the
/// previous process's last run — Serve, so it reaches a terminal),
/// persists the previous projection, then advances the paused clock
/// `missed_secs` (the offline period) — the run's anchor ages with
/// the simulated elapse while nothing fires (no scheduler is
/// running yet).
async fn offline_missed(harness: &Harness, work_id: &str, missed_secs: u64) -> OfflineShape {
    // The clock anchors BEFORE the run and the elapse — a fresh clock
    // at scheduler start would re-anchor and erase the age.
    let clock = Arc::new(TokioScheduleClock::new());
    let task_id = interval_task(harness, work_id, MIN_INTERVAL_SECS).await;
    // The previous process's last run (terminal, stamps ~now).
    let SpawnOutcome::Started(run_id) = harness.engine.spawn_run(task_id).await.unwrap() else {
        panic!("the previous run starts");
    };
    let run = await_run_state(harness, run_id, RunState::Succeeded).await;
    // The previous process's projection: one interval past the run's
    // anchor — wall-past once the offline period covers it.
    let projection = run
        .started_at
        .as_deref()
        .or(Some(run.queued_at.as_str()))
        .and_then(lumicatch_lib::core::scheduler::parse_wall_utc)
        .expect("the previous run's start stamp parses")
        + Duration::from_secs(MIN_INTERVAL_SECS);
    harness
        .store
        .set_next_run_at(task_id, Some(&format_wall_utc(projection)))
        .unwrap();
    // The app goes offline: the simulated clock advances while no
    // scheduler exists.
    tokio::time::sleep(Duration::from_secs(missed_secs)).await;
    OfflineShape { clock, task_id }
}

/// FR-SC-06-A1 (simulated clock): offline across 2 trigger points →
/// 30s after startup ONE merged catch-up — the release is bracketed
/// (29s in: nothing; 30s+: exactly one new run), and however many
/// triggers were missed the wave fires once (不跑两次), with the fresh
/// projection reset onto the catch-up's own anchor.
#[tokio::test(start_paused = true)]
async fn fr_sc_06_a1_two_missed_triggers_catch_up_once_after_30s() {
    let harness = harness("sc06a1").await;
    // 2.5h offline with a 1h interval: two trigger points missed.
    let offline = offline_missed(&harness, "w-001", 2 * MIN_INTERVAL_SECS + 1800).await;

    // Startup: the loop boots over the aged clock; startup completes
    // at once (the setup-return instant), the catch-up window opens.
    let scheduler = harness.start_scheduler_booting(offline.clock);
    scheduler.mark_startup_complete();

    // The boundary bracket: 29s in — the grace still holds (the
    // would-be fires are latched, nothing spawns).
    tokio::time::sleep(Duration::from_secs(STARTUP_CATCHUP_DELAY.as_secs() - 1)).await;
    assert_eq!(
        harness.store.runs_of_task(offline.task_id).unwrap().len(),
        1,
        "the catch-up waits out the 30s startup grace (TSK-06)"
    );

    // Past the deadline: exactly ONE catch-up run (not two, despite
    // the two missed trigger points).
    tokio::time::sleep(Duration::from_secs(3)).await;
    let runs = await_run_count(&harness, offline.task_id, 2).await;
    let catchup = await_run_state(&harness, runs[1].id, RunState::Succeeded).await;

    // The wave is spent: a further idle stretch (well short of the
    // next natural elapse) adds nothing.
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(
        harness.store.runs_of_task(offline.task_id).unwrap().len(),
        2,
        "合并补跑一次: two missed trigger points, one catch-up run"
    );
    // The projection reset onto the catch-up's anchor.
    let task = harness.store.task(offline.task_id).unwrap();
    let projected = task
        .next_run_at
        .as_deref()
        .and_then(lumicatch_lib::core::scheduler::parse_wall_utc)
        .expect("the projection follows the catch-up");
    assert!(
        projected
            .duration_since(
                catchup
                    .started_at
                    .as_deref()
                    .and_then(lumicatch_lib::core::scheduler::parse_wall_utc)
                    .expect("the catch-up's start stamp parses")
            )
            .expect("the projection is after the catch-up's start")
            >= Duration::from_secs(3590),
        "the next elapse is a full interval past the catch-up's anchor"
    );
    scheduler.stop();
}

/// The acceptance supplement (错过 12h 只补跑一次): twelve missed
/// trigger points still merge into the single catch-up — the wave
/// never queues one run per missed trigger.
#[tokio::test(start_paused = true)]
async fn fr_sc_06_twelve_missed_hours_catch_up_once() {
    let harness = harness("sc06-12h").await;
    let offline = offline_missed(&harness, "w-001", 12 * MIN_INTERVAL_SECS + 600).await;

    let scheduler = harness.start_scheduler_booting(offline.clock);
    scheduler.mark_startup_complete();
    tokio::time::sleep(Duration::from_secs(STARTUP_CATCHUP_DELAY.as_secs() + 90)).await;

    // One catch-up — not twelve, not two.
    let runs = await_run_count(&harness, offline.task_id, 2).await;
    await_run_state(&harness, runs[1].id, RunState::Succeeded).await;
    tokio::time::sleep(Duration::from_secs(90)).await;
    assert_eq!(
        harness.store.runs_of_task(offline.task_id).unwrap().len(),
        2,
        "错过 12h 只补跑一次: twelve missed triggers, one catch-up run"
    );
    scheduler.stop();
}

/// FR-SC-06-A2 / TSK-07 (simulated clock): an Idle task that missed
/// its idle window while the app was offline gets **no** catch-up —
/// the release fires nothing (the 尖角-safe reading: the Idle
/// projection pointing at the past is a gate hint, not an overdue
/// trigger); the next natural idle window fires it.
#[tokio::test(start_paused = true)]
async fn fr_sc_06_a2_idle_task_does_not_catch_up() {
    let harness = harness("sc06a2").await;
    harness.idle.set(false);
    // The user is present at startup: the predicate answers not-idle
    // (in the live app the launch interaction itself guarantees it —
    // input 15 minutes before the judge could ever say idle).
    let clock = Arc::new(TokioScheduleClock::new());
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
    // The previous process's last run and projection; 2.5h offline
    // (the gap is long satisfied — the idle window was missed).
    let SpawnOutcome::Started(run_id) = harness.engine.spawn_run(task_id).await.unwrap() else {
        panic!("the previous run starts");
    };
    let run = await_run_state(&harness, run_id, RunState::Succeeded).await;
    let projection = run
        .started_at
        .as_deref()
        .and_then(lumicatch_lib::core::scheduler::parse_wall_utc)
        .expect("the previous run's start stamp parses")
        + Duration::from_secs(MIN_INTERVAL_SECS);
    harness
        .store
        .set_next_run_at(task_id, Some(&format_wall_utc(projection)))
        .unwrap();
    tokio::time::sleep(Duration::from_secs(2 * MIN_INTERVAL_SECS + 1800)).await;

    // Startup with the user present: the release comes and goes.
    let scheduler = harness.start_scheduler_booting(clock);
    scheduler.mark_startup_complete();
    tokio::time::sleep(Duration::from_secs(STARTUP_CATCHUP_DELAY.as_secs() + 90)).await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "不补跑: the missed idle window is not compensated at startup (A2)"
    );

    // The next natural window: idle again → one run.
    harness.idle.set(true);
    let second = await_run_count(&harness, task_id, 2).await;
    await_run_state(&harness, second[1].id, RunState::Succeeded).await;
    scheduler.stop();
}

/// FR-SC-06-A3 / TSK-07 (simulated clock): a manual run and the
/// catch-up both want the gate — the manual run wins. The gate is
/// full (three held runs) when the user's run queues; the wave's
/// release sees the queued manual run and holds; a freed slot goes
/// to the manual run; only then does the catch-up queue, and its
/// start follows the manual run's.
#[tokio::test(start_paused = true)]
async fn fr_sc_06_a3_manual_run_beats_the_catchup() {
    let harness = harness("sc06a3").await;
    let offline = offline_missed(&harness, "w-004", 2 * MIN_INTERVAL_SECS + 1800).await;
    // The catch-up target's own run must hold too (the adapter gate),
    // so its start stamp is observable — its previous run already
    // completed under Serve before the behavior switched.
    let catchup_gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-004", WorkBehavior::Gate(Arc::clone(&catchup_gate)));
    // The gate fillers hold.
    let gate = Arc::new(Notify::new());
    for work_id in ["w-001", "w-002", "w-003"] {
        harness
            .adapter
            .set(work_id, WorkBehavior::Gate(Arc::clone(&gate)));
        let task = interval_task(&harness, work_id, 6 * MIN_INTERVAL_SECS).await;
        let SpawnOutcome::Started(_) = harness.engine.spawn_run(task).await.unwrap() else {
            panic!("the gate filler starts");
        };
    }
    // The fillers occupy all three slots (the engine's default gate).
    tokio::time::sleep(Duration::from_secs(1)).await;
    for work_id in ["w-001", "w-002", "w-003"] {
        let task = harness
            .store
            .scheduled_tasks()
            .unwrap()
            .into_iter()
            .find(|t| t.source_url.ends_with(work_id))
            .expect("the filler task row");
        let runs = harness.store.runs_of_task(task.id).unwrap();
        assert!(
            runs.iter().any(|r| r.state == RunState::Running),
            "the gate filler {work_id} holds a running slot"
        );
    }

    // Startup; the wave opens while the gate is full.
    let scheduler = harness.start_scheduler_booting(offline.clock);
    scheduler.mark_startup_complete();

    // The user's manual run (a fifth task) queues on the full gate —
    // one second before the catch-up's release.
    let manual_task = interval_task(&harness, "w-005", 6 * MIN_INTERVAL_SECS).await;
    harness
        .adapter
        .set("w-005", WorkBehavior::Gate(Arc::clone(&gate)));
    tokio::time::sleep(Duration::from_secs(STARTUP_CATCHUP_DELAY.as_secs() - 1)).await;
    let SpawnOutcome::Started(manual) = harness.engine.spawn_run(manual_task).await.unwrap() else {
        panic!("the manual spawn queues");
    };
    // The manual run is queued (gate full, no free slot).
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(
        harness.store.run(manual).unwrap().state,
        RunState::Queued,
        "the manual run waits on the full gate"
    );

    // The catch-up's release arrives and defers (the manual run is
    // queued): nothing new for the catch-up task.
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(
        harness.store.runs_of_task(offline.task_id).unwrap().len(),
        1,
        "the catch-up release defers while the manual run queues (TSK-07/A3)"
    );

    // One slot frees: the manual run takes it (it was the only
    // waiter), runs; only then does the catch-up spawn and queue.
    // (notify_waiters wakes only waiters already registered — the
    // manual run's fetch has not registered yet, so it holds again
    // after taking its slot; the fillers' fetches release.)
    gate.notify_waiters();
    let manual_run = await_run_state(&harness, manual, RunState::Running).await;
    let catchup_runs = await_run_count(&harness, offline.task_id, 2).await;
    let catchup_run = await_run_state(&harness, catchup_runs[1].id, RunState::Running).await;
    // 手动优先: the manual run's start precedes the catch-up's.
    assert!(
        manual_run.started_at < catchup_run.started_at,
        "the manual run started before the catch-up (A3)"
    );
    scheduler.stop();
}

/// TSK-06's wall scan (the cross-reboot authority): a task whose
/// persisted `next_run_at` is wall-past latches into the catch-up
/// wave **even when the anchor reads fresh** — the monotonic mapping
/// clamps stamps older than the machine's uptime range after a
/// reboot, so the projection is the only surviving witness. The
/// shape: a fresh anchor (the run just happened) plus a stale past
/// projection.
#[tokio::test(start_paused = true)]
async fn tsk_06_wall_scan_recovers_the_reboot_clamp() {
    let harness = harness("sc06reboot").await;
    let clock = Arc::new(TokioScheduleClock::new());
    let task_id = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;
    // The "reboot" shape: the previous process's run is long gone
    // from the monotonic range; the task row survives only through
    // its past projection. A fresh-run anchor plus a wall-past
    // projection reproduces exactly the clamped read.
    let SpawnOutcome::Started(run_id) = harness.engine.spawn_run(task_id).await.unwrap() else {
        panic!("the previous run starts");
    };
    await_run_state(&harness, run_id, RunState::Succeeded).await;
    let stale = SystemTime::now() - Duration::from_secs(6 * MIN_INTERVAL_SECS);
    harness
        .store
        .set_next_run_at(task_id, Some(&format_wall_utc(stale)))
        .unwrap();

    // Startup: the anchor reads fresh (the run just happened — the
    // clamp's understated age), the scan latches the stale
    // projection, the wave releases one catch-up.
    let scheduler = harness.start_scheduler_booting(clock);
    scheduler.mark_startup_complete();
    let runs = await_run_count(&harness, task_id, 2).await;
    await_run_state(&harness, runs[1].id, RunState::Succeeded).await;
    scheduler.stop();
}

/// The scan/merge interaction (the T 3.6 handover's 挂账 4): a latched
/// catch-up released onto an **active** run coalesces through
/// `spawn_run` into the TSK-03 merge — the runtime flag takes over
/// (terminal + 2min makeup) and the two bookkeepings never stack:
/// exactly one merge flag, one makeup, no second queue.
#[tokio::test(start_paused = true)]
async fn fr_sc_06_startup_catchup_coalesces_into_the_runtime_merge() {
    let harness = harness("sc06merge").await;
    let offline = offline_missed(&harness, "w-001", 2 * MIN_INTERVAL_SECS + 1800).await;

    // Startup; during the grace window the user manually starts a
    // held run of the same task (the anchor moves — the latch is the
    // durable obligation and stays).
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    let scheduler = harness.start_scheduler_booting(offline.clock);
    scheduler.mark_startup_complete();
    tokio::time::sleep(Duration::from_secs(10)).await;
    let SpawnOutcome::Started(manual) = harness.engine.spawn_run(offline.task_id).await.unwrap()
    else {
        panic!("the manual run starts");
    };
    await_run_state(&harness, manual, RunState::Running).await;

    // The release: the latched catch-up coalesces onto the active
    // manual run (TSK-02) — the merge regime absorbs it; nothing
    // queues.
    tokio::time::sleep(Duration::from_secs(STARTUP_CATCHUP_DELAY.as_secs() + 60)).await;
    assert_eq!(
        harness.store.runs_of_task(offline.task_id).unwrap().len(),
        2,
        "the catch-up merged onto the active run (one flag, no queue)"
    );

    // The merge's makeup: terminal + 2min, once. (The gate's
    // notify_waiters wakes only waiters already registered, so the
    // makeup's own fetch needs its own notification — the same shape
    // fr_sc_05_a1 drives.)
    gate.notify_waiters();
    await_run_state(&harness, manual, RunState::Succeeded).await;
    tokio::time::sleep(Duration::from_secs(COALESCE_CATCHUP_DELAY.as_secs() + 60)).await;
    let runs = await_run_count(&harness, offline.task_id, 3).await;
    gate.notify_waiters();
    await_run_state(&harness, runs[2].id, RunState::Succeeded).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(
        harness.store.runs_of_task(offline.task_id).unwrap().len(),
        3,
        "the runtime merge owns the makeup — the scan's latch never stacked a second one"
    );
    scheduler.stop();
}

/// TSK-04's catch-up face: a task disabled during the grace window
/// drops its latched catch-up with everything else (禁用不触发
/// 不补跑) — the release fires nothing for it.
#[tokio::test(start_paused = true)]
async fn tsk_04_a_latched_catchup_is_dropped_when_disabled() {
    let harness = harness("sc06disable").await;
    let offline = offline_missed(&harness, "w-001", 2 * MIN_INTERVAL_SECS + 1800).await;

    let scheduler = harness.start_scheduler_booting(offline.clock);
    scheduler.mark_startup_complete();
    // The disable lands inside the grace window.
    tokio::time::sleep(Duration::from_secs(5)).await;
    harness
        .store
        .set_task_state(offline.task_id, TaskState::Disabled)
        .unwrap();
    tokio::time::sleep(Duration::from_secs(STARTUP_CATCHUP_DELAY.as_secs() + 90)).await;
    assert_eq!(
        harness.store.runs_of_task(offline.task_id).unwrap().len(),
        1,
        "the disabled task's missed trigger is discarded, not compensated (TSK-04)"
    );
    assert_eq!(
        harness.store.task(offline.task_id).unwrap().next_run_at,
        None,
        "the disable clears the overdue projection with the latch (TSK-04)"
    );
    scheduler.stop();
}

// ---------------------------------------------------------------------------
// T 3.7 / TSK-08..09 — the real idle judge through the scheduler
// ---------------------------------------------------------------------------

/// A scriptable [`IdleSource`] the integration drives: the two
/// signals under the test's direct control.
struct ScriptedSource {
    silence: Mutex<Option<Duration>>,
    cpu: Mutex<Option<f32>>,
}

impl ScriptedSource {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            silence: Mutex::new(None),
            cpu: Mutex::new(None),
        })
    }

    fn set(&self, silence: Option<Duration>, cpu: Option<f32>) {
        *self.silence.lock().expect("silence lock") = silence;
        *self.cpu.lock().expect("cpu lock") = cpu;
    }
}

impl IdleSource for ScriptedSource {
    fn input_silence(&self) -> Option<Duration> {
        *self.silence.lock().expect("silence lock")
    }

    fn recent_cpu_load(&self) -> Option<f32> {
        *self.cpu.lock().expect("cpu lock")
    }
}

/// TSK-09 end to end through the real judge (simulated clock, a
/// scripted source): the idle window opens (both signals satisfied)
/// and the idle task fires; **input arrives** (the judge's cached
/// verdict flips within one tick) — a satisfied gap no longer starts
/// a new run (阻止新 Run), while the run the window already started
/// keeps executing to its terminal (不中止已启动 Run: the scheduler
/// never aborts, structural); the window reopening fires the held
/// trigger.
#[tokio::test(start_paused = true)]
async fn tsk_09_input_flip_blocks_new_runs_but_not_the_started_one() {
    let harness = harness("tsk09").await;
    let source = ScriptedSource::new();
    // TSK-08's window: 15 minutes of silence, low CPU.
    source.set(
        Some(IDLE_INPUT_AFTER + Duration::from_secs(60)),
        Some(IDLE_CPU_MAX_LOAD / 2.0),
    );
    // The judge task runs at the production 1s cadence on the paused
    // clock; the scheduler reads its cached verdict as its predicate.
    let judge = IdleJudge::start(source.clone());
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
    // The run holds (the gate) so "already started" is observable.
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));

    let scheduler =
        harness.start_scheduler_with(Arc::new(TokioScheduleClock::new()), judge.clone(), true);
    // The window is open: the first run starts and holds.
    let first = await_run_count(&harness, task_id, 1).await;
    let running = await_run_state(&harness, first[0].id, RunState::Running).await;
    assert!(judge.is_idle(), "the judge's verdict holds the window open");

    // 键鼠输入: the user types. The judge's cached verdict flips
    // within one tick (the 立即 bound — 1s in the live app).
    source.set(Some(Duration::from_secs(0)), Some(IDLE_CPU_MAX_LOAD / 2.0));
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(!judge.is_idle(), "input breaks the window within a tick");

    // The gap elapses while NOT idle: no second run (新 Run 不在非闲
    // 时启动). The started run is untouched — it still holds its slot.
    tokio::time::sleep(Duration::from_secs(MIN_INTERVAL_SECS + 90)).await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "input blocks new idle runs"
    );
    assert_eq!(
        harness.store.run(running.id).unwrap().state,
        RunState::Running,
        "the started run is not aborted by the window exiting (TSK-09)"
    );

    // 不中止已启动 Run: the held run runs to its terminal long after
    // the window closed.
    gate.notify_waiters();
    let finished = await_run_state(&harness, running.id, RunState::Succeeded).await;
    assert!(finished.finished_at.is_some());

    // The window reopens: the held trigger fires (the next natural
    // window).
    source.set(
        Some(IDLE_INPUT_AFTER + Duration::from_secs(60)),
        Some(IDLE_CPU_MAX_LOAD / 2.0),
    );
    tokio::time::sleep(Duration::from_secs(90)).await;
    let second = await_run_count(&harness, task_id, 2).await;
    gate.notify_waiters();
    await_run_state(&harness, second[1].id, RunState::Succeeded).await;
    scheduler.stop();
}

/// The judge's cached verdict through the whole TSK-08 truth table
/// (the pure matrix lives in the idle module's unit tests; this pins
/// the integration wiring — the same source feeding the same judge
/// the scheduler consults).
#[tokio::test(start_paused = true)]
async fn tsk_08_the_judge_answers_the_truth_table() {
    let source = ScriptedSource::new();
    let judge = IdleJudge::start(source.clone());
    for (silence, cpu, want) in [
        // Both conditions → idle.
        (Some(IDLE_INPUT_AFTER), Some(0.10), true),
        // Either alone → not idle.
        (Some(IDLE_INPUT_AFTER), Some(0.50), false),
        (Some(Duration::from_secs(60)), Some(0.10), false),
        // Unreadable signals → conservative not-idle.
        (None, Some(0.10), false),
        (Some(IDLE_INPUT_AFTER), None, false),
    ] {
        source.set(silence, cpu);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(
            judge.is_idle(),
            want,
            "verdict({silence:?}, {cpu:?}) through the judge's cache"
        );
    }
    // The pure function agrees (the judge is its cached mouthpiece).
    assert!(idle_verdict(Some(IDLE_INPUT_AFTER), Some(0.10)));
    assert!(!idle_verdict(Some(IDLE_INPUT_AFTER), Some(0.50)));
}

// ---------------------------------------------------------------------------
// T B2-01 (U16-A1) — the engine pause gate (暂停/恢复全部)
// ---------------------------------------------------------------------------

/// U16-A1's decision matrix, the interval row: an interval trigger
/// still fires while the engine is paused (the pause's own semantics —
/// the scheduler keeps timing, the runs queue at the gate), the run
/// row lands `queued` and its executor parks (在闸排队的运行不启动);
/// TSK-03's merge keeps the missed elapses from piling (不堆积 — the
/// queued run is active, so every further fire coalesces onto it);
/// and the unpause wakes the parked executor — the run runs to its
/// terminal (the gate's own FIFO-approximate wake order).
#[tokio::test(start_paused = true)]
async fn u16_a1_paused_interval_fires_queue_and_merge_without_piling() {
    let harness = harness("u16a1-interval").await;
    let task_id = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;
    let scheduler = harness.start_scheduler();

    // Pause before anything fires: the startup wave's release (30s
    // grace, no run yet → due) spawns and parks at the gate.
    harness.engine.set_paused(true);
    assert!(harness.engine.is_paused());
    let first = await_run_count(&harness, task_id, 1).await;
    tokio::time::sleep(Duration::from_secs(90)).await;
    assert_eq!(
        harness.store.run(first[0].id).unwrap().state,
        RunState::Queued,
        "the parked run stays queued at the gate while paused"
    );

    // More elapses pass while paused: the scheduler's fires coalesce
    // through the engine's TSK-02 mutex (the queued run is active) —
    // exactly one run row, no queue grows behind it.
    tokio::time::sleep(Duration::from_secs(3 * MIN_INTERVAL_SECS + 90)).await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "paused missed elapses merge onto the parked run (TSK-03), never pile"
    );

    // The unpause wakes the parked executor: it runs to its terminal.
    harness.engine.set_paused(false);
    let run = await_run_state(&harness, first[0].id, RunState::Succeeded).await;
    assert!(run.finished_at.is_some());
    scheduler.stop();
}

/// U16-A1's manual row: a manual spawn while paused lands `queued` and
/// parks at the gate (no scheduler needed — the gate is every run
/// source's only funnel), and the unpause wakes it.
#[tokio::test(start_paused = true)]
async fn u16_a1_manual_run_parks_while_paused_and_resumes() {
    let harness = harness("u16a1-manual").await;
    let task_id = interval_task(&harness, "w-001", 6 * MIN_INTERVAL_SECS).await;

    harness.engine.set_paused(true);
    let SpawnOutcome::Started(run_id) = harness.engine.spawn_run(task_id).await.unwrap() else {
        panic!("the manual spawn starts (the run row lands queued)");
    };
    // The executor parks: the row stays queued across a long window.
    tokio::time::sleep(Duration::from_secs(90)).await;
    assert_eq!(
        harness.store.run(run_id).unwrap().state,
        RunState::Queued,
        "the manual run parks at the gate while paused"
    );

    harness.engine.set_paused(false);
    await_run_state(&harness, run_id, RunState::Succeeded).await;
}

/// U16-A1's in-flight row (进行中不中断): a run that already passed the
/// gate when the pause landed runs to its terminal undisturbed — the
/// pause holds *starts*, it never interrupts an executing body.
#[tokio::test(start_paused = true)]
async fn u16_a1_inflight_runs_finish_while_paused() {
    let harness = harness("u16a1-inflight").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = interval_task(&harness, "w-001", 6 * MIN_INTERVAL_SECS).await;

    // The run starts unpaused and holds mid-flight (the adapter gate).
    let SpawnOutcome::Started(run_id) = harness.engine.spawn_run(task_id).await.unwrap() else {
        panic!("the run starts");
    };
    await_run_state(&harness, run_id, RunState::Running).await;

    // Pause mid-flight, then let the run finish: it reaches its
    // terminal undisturbed.
    harness.engine.set_paused(true);
    gate.notify_waiters();
    let finished = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert!(finished.finished_at.is_some());
}

/// The reviewed §7-1 fix (U16-A1): while the engine is paused an idle
/// trigger does not fire — otherwise the parked run would start at
/// resume time without re-checking the idle window (an idle run
/// starting at a non-idle moment). The idle predicate holds true
/// throughout; the pause holds the fire; the unpause (still idle)
/// releases it.
#[tokio::test(start_paused = true)]
async fn u16_a1_idle_task_does_not_fire_while_paused() {
    let harness = harness("u16a1-idle").await;
    harness.idle.set(true);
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

    let scheduler = harness.start_scheduler();
    harness.engine.set_paused(true);
    // The grace releases and several poll cadences pass: the idle
    // predicate is true, the gap is vacuously satisfied, the pause is
    // the only thing holding the fire — and it holds.
    tokio::time::sleep(Duration::from_secs(STARTUP_CATCHUP_DELAY.as_secs() + 240)).await;
    assert!(
        harness.store.runs_of_task(task_id).unwrap().is_empty(),
        "the pause holds the idle fire (§7-1: no run queues that would start un-idle at resume)"
    );

    // Resume while still idle: the trigger releases.
    harness.engine.set_paused(false);
    let first = await_run_count(&harness, task_id, 1).await;
    await_run_state(&harness, first[0].id, RunState::Succeeded).await;
    scheduler.stop();
}

/// U16-A1's persistence round trip (B2: 重启后保持暂停): pause, write
/// the settings row (the tray lane's persist-then-apply order), then
/// the startup application on a "restarted" engine — the persisted
/// reader answers the stored bit, the application (the same formula
/// the engine wiring runs: read the row, apply before any run can
/// spawn) leaves the fresh engine paused, and a manual run parks at
/// its gate until the unpause.
#[tokio::test(start_paused = true)]
async fn u16_a1_persisted_pause_applies_to_a_restarted_engine() {
    let pausing = harness("u16a1-persist").await;
    pausing.engine.set_paused(true);
    let store = SettingsStore::open_in_memory().expect("in-memory settings");
    store
        .set_bool(
            lumicatch_lib::core::acquisition::throttle::PAUSED_SETTING_KEY,
            true,
        )
        .expect("the pause row lands");
    assert_eq!(
        lumicatch_lib::core::acquisition::throttle::persisted_paused(&store),
        Some(true)
    );

    // The "restart": a fresh engine (a second harness over its own
    // collaborators), the startup wiring's application formula applied
    // before any run can spawn.
    let restarted = harness("u16a1-persist-b").await;
    if let Some(true) = lumicatch_lib::core::acquisition::throttle::persisted_paused(&store) {
        restarted.engine.set_paused(true);
    }
    assert!(
        restarted.engine.is_paused(),
        "the restarted engine starts paused (the persisted bit applied)"
    );

    // The restarted engine parks a manual run until the unpause.
    let task_id = interval_task(&restarted, "w-001", 6 * MIN_INTERVAL_SECS).await;
    let SpawnOutcome::Started(run_id) = restarted.engine.spawn_run(task_id).await.unwrap() else {
        panic!("the manual spawn starts");
    };
    tokio::time::sleep(Duration::from_secs(90)).await;
    assert_eq!(
        restarted.store.run(run_id).unwrap().state,
        RunState::Queued,
        "the restarted (paused) engine parks the run at the gate"
    );
    restarted.engine.set_paused(false);
    await_run_state(&restarted, run_id, RunState::Succeeded).await;
}

// ---------------------------------------------------------------------------
// T B2-02 (TSK-10) — the battery-aware idle gate (电池保护)
// ---------------------------------------------------------------------------

/// Assembles the battery-aware idle predicate over the harness's own
/// fake judge: the suite scripts the power source and the enable bit
/// (the production wiring installs the same wrapper around the real
/// judge — `scheduler_lifecycle::ensure_started_with`).
fn battery_aware_idle(
    harness: &Harness,
    on_battery: bool,
    enabled: bool,
) -> (Arc<BatteryAwareIdle>, Arc<FakePowerSource>, Arc<AtomicBool>) {
    let power = FakePowerSource::new(on_battery);
    let enabled = Arc::new(AtomicBool::new(enabled));
    let aware = Arc::new(BatteryAwareIdle::new(
        Arc::clone(&harness.idle) as Arc<dyn IdlePredicate>,
        Arc::clone(&power) as Arc<dyn PowerStateSource>,
        Arc::clone(&enabled),
    ));
    (aware, power, enabled)
}

/// TSK-10's fire gate: the idle predicate holds and the gap is
/// satisfied, but the host is on battery → the idle trigger never
/// fires (no run row ever exists); the AC flip releases it within the
/// poll cadence (the same ≤2s decision-chain latency the idle flip
/// carries).
#[tokio::test(start_paused = true)]
async fn tsk_10_on_battery_holds_the_idle_trigger_until_ac_returns() {
    let harness = harness("tsk10-battery").await;
    harness.idle.set(true); // the host is otherwise idle throughout
    let (aware, power, _enabled) = battery_aware_idle(&harness, true, true);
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

    let scheduler = harness.start_scheduler_with(Arc::new(TokioScheduleClock::new()), aware, true);
    // The grace releases and several poll cadences pass: the idle
    // predicate is true, the gap is vacuously satisfied — the battery
    // veto is the only thing holding the fire, and it holds.
    tokio::time::sleep(Duration::from_secs(STARTUP_CATCHUP_DELAY.as_secs() + 240)).await;
    assert!(
        harness.store.runs_of_task(task_id).unwrap().is_empty(),
        "on battery the idle trigger does not fire (TSK-10: 笔记本使用电池供电时暂停闲时触发)"
    );

    // AC returns: the next poll observes the flip and fires.
    power.set(false);
    let first = await_run_count(&harness, task_id, 1).await;
    await_run_state(&harness, first[0].id, RunState::Succeeded).await;
    scheduler.stop();
}

/// TSK-10's exemption (可配置关闭): with the protection disabled the
/// battery veto is void — an on-battery idle predicate still fires.
#[tokio::test(start_paused = true)]
async fn tsk_10_disabled_protection_fires_on_battery() {
    let harness = harness("tsk10-disabled").await;
    harness.idle.set(true);
    let (aware, _power, _enabled) = battery_aware_idle(&harness, true, false);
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

    let scheduler = harness.start_scheduler_with(Arc::new(TokioScheduleClock::new()), aware, true);
    let first = await_run_count(&harness, task_id, 1).await;
    await_run_state(&harness, first[0].id, RunState::Succeeded).await;
    scheduler.stop();
}

/// TSK-09's structural guarantee through the battery lens (the design
/// §4.2): an idle run that started on AC keeps executing to its terminal
/// after the host flips to battery mid-flight — the predicate gates
/// *starts* only; the scheduler never aborts a started run.
#[tokio::test(start_paused = true)]
async fn tsk_10_a_started_idle_run_survives_the_battery_flip() {
    let harness = harness("tsk10-inflight").await;
    harness.idle.set(true);
    let (aware, power, _enabled) = battery_aware_idle(&harness, false, true);
    // The run holds mid-flight (the adapter gate) so "already started"
    // is observable.
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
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

    // On AC: the idle task fires and the run starts and holds.
    let scheduler = harness.start_scheduler_with(Arc::new(TokioScheduleClock::new()), aware, true);
    let first = await_run_count(&harness, task_id, 1).await;
    let running = await_run_state(&harness, first[0].id, RunState::Running).await;

    // The battery flip mid-flight: the predicate's veto applies to new
    // starts only — the started run is untouched, and it runs to its
    // terminal long after the flip.
    power.set(true);
    tokio::time::sleep(Duration::from_secs(90)).await;
    assert_eq!(
        harness.store.run(running.id).unwrap().state,
        RunState::Running,
        "the battery flip does not abort a started idle run (TSK-09 structural)"
    );
    gate.notify_waiters();
    let finished = await_run_state(&harness, running.id, RunState::Succeeded).await;
    assert!(finished.finished_at.is_some());

    // And the next fire waits for AC (the veto holds the held trigger).
    tokio::time::sleep(Duration::from_secs(240)).await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "on battery the next idle trigger holds (the veto gates starts)"
    );
    scheduler.stop();
}

/// T 6.3 / FR-MD-03-H4 (the offline half of the mobile suspend/resume
/// shape): the scheduler is **live** — past its startup window, with a
/// task whose projection points one interval out — when the process is
/// frozen for a stretch spanning several trigger points (the mobile
/// backgrounded app: the OS pauses the whole process, nothing runs and
/// nothing fires), then thawed. The freeze is modeled by the
/// [`JumpingClock`]: both clock axes jump together (the honest model of
/// real time moving on while the process did not — the anchor mapping
/// stays valid, and tokio's paused timers never fire the loop because
/// nothing executes during the freeze). On resume the loop's next
/// evaluation sees the projection 1.5 intervals in the past and fires
/// **exactly one** merged catch-up — the TSK-06/TSK-03 merge semantics
/// reused verbatim (跨多个触发点只补一次), never a queue — and the
/// projection resets onto the catch-up's own anchor. The process-death
/// sibling (suspend → OS kill → relaunch) is the startup wave TSK-06
/// suite above; the on-device resume is the device-window item this
/// offline pin stands in for.
#[tokio::test(start_paused = true)]
async fn fr_md_03_h4_live_loop_resumes_into_one_merged_catchup() {
    let harness = harness("md-h4-resume").await;
    // The clock anchors before the freeze; the scheduler goes live with
    // the startup mark at once (no offline elapse to hold for).
    let clock = Arc::new(JumpingClock::default());
    let scheduler = harness.start_scheduler_booting(Arc::clone(&clock) as Arc<dyn ScheduleClock>);
    scheduler.mark_startup_complete();

    // A task whose first run the scheduler itself fired (the
    // immediate-due rule: a task with no run yet is due on its first
    // evaluation once the startup window is past) — the loop's own
    // evaluation has written the TSK-01 projection one interval past
    // that run's anchor. No manual spawn: the freeze shape must not
    // race the scheduler's own coalescing.
    let task_id = interval_task(&harness, "w-001", MIN_INTERVAL_SECS).await;
    let first_runs = await_run_count(&harness, task_id, 1).await;
    await_run_state(&harness, first_runs[0].id, RunState::Succeeded).await;
    // The projection is the loop's own: one interval past the first
    // run's anchor (persisted by the fire's bookkeeping).
    let task = harness.store.task(task_id).unwrap();
    assert!(
        task.next_run_at.is_some(),
        "the first fire persisted the projection: {:?}",
        task.next_run_at
    );

    // The freeze: 2.5 intervals of real time pass with the process
    // frozen — no sleep, no timer, nothing fires. Both axes jump by the
    // same stretch (the anchor mapping the projection depends on still
    // holds; the loop's next read of "now" is the post-thaw truth).
    clock.jump(Duration::from_secs(
        2 * MIN_INTERVAL_SECS + MIN_INTERVAL_SECS / 2,
    ));

    // The resume: the loop's next evaluation (its rescan tick, ≤30s
    // simulated) sees the past projection and fires ONE catch-up run —
    // the two-plus missed trigger points never queue.
    let runs = await_run_count(&harness, task_id, 2).await;
    let catchup = await_run_state(&harness, runs[1].id, RunState::Succeeded).await;

    // The wave is spent: a further stretch (well inside the next natural
    // elapse) adds nothing — the total stays at exactly two runs, and
    // the projection has reset onto the catch-up's anchor.
    tokio::time::sleep(Duration::from_secs(60)).await;
    let final_runs = harness.store.runs_of_task(task_id).unwrap();
    assert_eq!(
        final_runs.len(),
        2,
        "the resume fired one merged catch-up, never a queue: {final_runs:?}"
    );
    let task = harness.store.task(task_id).unwrap();
    let projected = task
        .next_run_at
        .as_deref()
        .and_then(lumicatch_lib::core::scheduler::parse_wall_utc)
        .expect("the projection follows the catch-up");
    let catchup_start = catchup
        .started_at
        .as_deref()
        .and_then(lumicatch_lib::core::scheduler::parse_wall_utc)
        .expect("the catch-up's start stamp parses");
    assert!(
        projected
            .duration_since(catchup_start)
            .expect("the projection is after the catch-up")
            >= Duration::from_secs(3590),
        "the next elapse is a full interval past the catch-up's anchor"
    );
    scheduler.stop();
}

/// The freeze-modeling clock for the H4 resume shape: a wall-consistent
/// wrapper whose two axes jump together on demand. Both `now()` and
/// `wall_now()` advance by the jumped offset, the wall→monotonic map
/// carries the offset (a stamp written before the jump keeps its
/// pre-freeze age on the scheduler's axis), and `wall_of` is the
/// consistent inverse — exactly the arithmetic of a process frozen
/// while the real clocks ran on: the anchor pair the inner clock took
/// at construction still describes both axes, and only "now" moved.
#[derive(Debug, Clone, Default)]
struct JumpingClock {
    /// The pre-freeze mapping (anchored at construction).
    inner: TokioScheduleClock,
    /// How much real time the freeze let pass (both axes).
    offset: Arc<Mutex<Duration>>,
}

impl JumpingClock {
    /// Advances both axes by `by` — the freeze's thaw.
    fn jump(&self, by: Duration) {
        let mut offset = self.offset.lock().expect("the jump lock");
        *offset += by;
    }

    fn offset(&self) -> Duration {
        *self.offset.lock().expect("the jump lock")
    }
}

impl ScheduleClock for JumpingClock {
    fn now(&self) -> tokio::time::Instant {
        self.inner.now() + self.offset()
    }

    fn wall_now(&self) -> SystemTime {
        self.inner.wall_now() + self.offset()
    }

    fn instant_of(&self, wall: SystemTime) -> tokio::time::Instant {
        self.inner.instant_of(wall) + self.offset()
    }

    fn wall_of(&self, at: tokio::time::Instant) -> SystemTime {
        // The subtraction runs on the std axis (tokio's Instant is a
        // newtype over it): the scheduler only maps instants it read
        // from `now()`, so the offset never exceeds `at` — the checked
        // form falls back to the anchor on a hypothetical underflow.
        let at = at.into_std();
        let unjumped = at
            .checked_sub(self.offset())
            .unwrap_or_else(|| self.inner.now().into_std());
        self.inner.wall_of(tokio::time::Instant::from_std(unjumped))
    }
}
