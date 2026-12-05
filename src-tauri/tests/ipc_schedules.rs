//! IPC-level tests for the schedules surface (T 3.8, FR-SC-07, J5):
//! the `list_schedules` / `schedule_runs` queries, the
//! `set_schedule_enabled` / `update_schedule` actions, and the J2
//! card's `create_scheduled_task` save — driven by a mock platform
//! over the real engine plus the **real scheduler** with the paused
//! tokio clock (the delivery workflow's only accepted lane for
//! scheduling semantics; the ipc_tasks suite's pattern with the
//! scheduler harness's clock).
//!
//! Pinned here (each test's doc names its FR row):
//!
//! * the row DTO — the title chain, the mode/target summary, the
//!   trigger projection, the state — and the **data-consistency**
//!   acceptance (the page's rows equal the `task` table's own rows);
//! * TSK-01 at the IPC boundary — a below-1h save answers the readable
//!   `invalid_interval` code and persists nothing;
//! * FR-SC-07-H1 / J5 step 3 — the save's first fire is immediate
//!   (the kicked scheduler starts TSK-16's first run; the projection
//!   persists one period out);
//! * FR-SC-07-A1 — an interval edit recomputes `next_run_at` at once
//!   (the cleared projection re-derives under the new period);
//! * FR-SC-07-A2 — a disabled task's in-flight run finishes, and no
//!   later trigger fires (TSK-04: the drop, not the compensation);
//! * TSK-03's presentation inputs — a fire landing on an active run
//!   leaves the projection NULL with the run still active (the
//!   merged-wait state the page renders);
//! * the action rejections — a vanished task, an out-of-table state
//!   pair, and a manual task the schedules page never owned all answer
//!   `task_state_changed`.
//!
//! Clock hygiene mirrors the scheduler suite: the run rows carry real
//! wall stamps while the paused clock advances simulated time, so the
//! drift assertions bracket with ±60s margins.

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lumicatch_lib::core::acquisition::task::{
    RunState, TaskModelStore, TriggerKind, MIN_INTERVAL_SECS,
};
use lumicatch_lib::core::acquisition::{DownloadOptions, OptionsSource, WorkEngine};
use lumicatch_lib::core::scheduler::{
    format_wall_utc, parse_wall_utc, AlwaysIdle, Scheduler, SchedulerConfig, SchedulerHandle,
    TokioScheduleClock,
};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AuthorId, AuthorMeta, CapabilityFlags, MediaKind, MediaResource,
    PlatformAdapter, PlatformId, TargetKind, TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use lumicatch_lib::ui::schedules::{
    create_scheduled_task, list_schedules, schedule_runs, set_schedule_enabled, update_schedule,
};
use tauri::Manager;
use tokio::sync::Notify;

// ---------------------------------------------------------------------------
// The mock platform
// ---------------------------------------------------------------------------

/// The mock platform's id.
const PLATFORM_TQ: PlatformId = PlatformId::new("tqs");

/// What the adapter does with one work id: serve, or hold behind a gate
/// (the "still-running" control the A2/merge scenarios drive).
#[derive(Clone)]
enum WorkBehavior {
    /// Serve a normal video work (the media URL on the loopback server).
    Serve,
    /// Hold the fetch until the gate fires, then serve.
    Gate(Arc<Notify>),
}

/// The mock adapter: per-work behaviors behind a shared table, plus an
/// author listing (the J5 save resolves its target through it).
struct SchedulesAdapter {
    base: String,
    behaviors: Arc<Mutex<HashMap<String, WorkBehavior>>>,
}

impl SchedulesAdapter {
    /// One work's metadata.
    fn meta(&self, work_id: &str) -> WorkMeta {
        WorkMeta {
            platform: PLATFORM_TQ,
            work_id: WorkId::new(work_id),
            work_type: WorkType::Video,
            author: AuthorMeta {
                author_id: AuthorId::new("author-1"),
                nickname: "Mock Author".to_owned(),
                avatar_url: None,
                bio: None,
            },
            title: Some(format!("work {work_id}")),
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

    /// Sets one work id's behavior (the fixture table).
    fn set(&self, work_id: &str, behavior: WorkBehavior) {
        self.behaviors
            .lock()
            .expect("behavior table lock")
            .insert(work_id.to_owned(), behavior);
    }
}

#[async_trait]
impl PlatformAdapter for SchedulesAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM_TQ
    }

    fn capabilities(&self) -> &CapabilityFlags {
        static CAPS: std::sync::OnceLock<CapabilityFlags> = std::sync::OnceLock::new();
        CAPS.get_or_init(|| CapabilityFlags {
            supports_single_work: true,
            supports_author_posts: true,
            ..CapabilityFlags::default()
        })
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("tqs://")
    }

    async fn parse_url(
        &self,
        url: &str,
    ) -> Result<lumicatch_lib::platform::ParsedTarget, AdapterError> {
        let path = url.strip_prefix("tqs://").unwrap_or_default();
        let (kind, id) = match path.split_once('/') {
            Some((kind, id)) if !id.is_empty() => (kind, id),
            _ => {
                return Err(AdapterError::UnsupportedLink {
                    url: url.to_owned(),
                })
            }
        };
        match kind {
            "work" => Ok(lumicatch_lib::platform::ParsedTarget {
                platform: PLATFORM_TQ,
                kind: TargetKind::SingleWork,
                reference: TargetRef::Work {
                    work_id: WorkId::new(id),
                },
            }),
            "author" => Ok(lumicatch_lib::platform::ParsedTarget {
                platform: PLATFORM_TQ,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Author {
                    author_id: AuthorId::new(id),
                },
            }),
            _ => Err(AdapterError::UnsupportedLink {
                url: url.to_owned(),
            }),
        }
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

    async fn list_page(
        &self,
        target: &lumicatch_lib::platform::ListRequest,
        _cursor: Option<lumicatch_lib::platform::PageCursor>,
        _session: Option<&lumicatch_lib::platform::AdapterSession>,
    ) -> Result<lumicatch_lib::platform::PageBatch, AdapterError> {
        // One page of two works per listing — the scheduled run walks
        // them for real (the behavior table drives each item's fate;
        // the ipc_tasks suite's own shape).
        let prefix = target
            .author_id
            .as_ref()
            .map(|author| format!("list-{}", author.as_str()))
            .unwrap_or_else(|| "list".to_owned());
        Ok(lumicatch_lib::platform::PageBatch {
            items: vec![
                self.meta(&format!("{prefix}-1")),
                self.meta(&format!("{prefix}-2")),
            ],
            next_cursor: None,
        })
    }
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

/// Unique temporary directory plus recursive cleanup guard.
struct TempDir {
    path: PathBuf,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-t38-{}-{}-{}",
            label,
            std::process::id(),
            unique
        ));
        fs::create_dir_all(&path).expect("create the temp library root");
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

/// The assembled engine + scheduler harness: the mock app manages both
/// the engine and the scheduler handle (exactly the production wiring
/// the commands' kicks reach through).
struct Harness {
    app: tauri::App<tauri::test::MockRuntime>,
    store: Arc<TaskModelStore>,
    adapter: Arc<SchedulesAdapter>,
    scheduler: SchedulerHandle,
    _server: common::MockHttpServer,
    _tmp: TempDir,
}

/// Builds the harness: loopback media server, the mock platform, the
/// real collaborators, and the real scheduler (startup complete at
/// once, the always-idle stand-in — the scheduling lanes under test
/// here are the interval ones).
async fn harness(label: &str) -> Harness {
    let server = common::MockHttpServer::start(vec![common::MockRoute {
        path: "/video.mp4",
        behavior: common::Behavior::Serve {
            body: Arc::new(common::body(256 * 1024)),
        },
    }])
    .await;
    let adapter = Arc::new(SchedulesAdapter {
        base: server.url(""),
        behaviors: Arc::new(Mutex::new(HashMap::new())),
    });
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(SchedulesAdapter {
        base: adapter.base.clone(),
        behaviors: Arc::clone(&adapter.behaviors),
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
    let app = tauri::test::mock_app();
    app.manage(Arc::clone(&engine));
    let scheduler = Scheduler::new(
        Arc::clone(&engine),
        Arc::clone(&store),
        Arc::new(TokioScheduleClock::new()),
        Arc::new(AlwaysIdle),
        None,
        SchedulerConfig::default(),
    );
    let handle = Scheduler::start(scheduler);
    handle.mark_startup_complete();
    app.manage(handle.clone());
    Harness {
        app,
        store,
        adapter,
        scheduler: handle,
        _server: server,
        _tmp: tmp,
    }
}

/// Saves one listing target as an interval task through the J5 command
/// (the suite's standing fixture).
async fn save_interval_task(harness: &Harness, work_id: &str, secs: u64) -> i64 {
    create_scheduled_task(
        harness.app.handle().clone(),
        format!("tqs://author/{work_id}"),
        "author_posts".to_owned(),
        None,
        Some("Mock Author".to_owned()),
        "interval".to_owned(),
        secs,
    )
    .await
    .expect("the scheduled task saves")
}

/// Waits (bounded, real time — the paused clock's simulated time is
/// driven by the sleeps) for the task to hold `count` runs.
async fn await_run_count(harness: &Harness, task_id: i64, count: usize) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let runs = harness.store.runs_of_task(task_id).unwrap();
        if runs.len() == count {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "task {task_id} never reached {count} runs (currently {})",
            runs.len()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits (bounded) for a run to reach a state, returning its record.
async fn await_run_state(
    harness: &Harness,
    run_id: u64,
    want: RunState,
) -> lumicatch_lib::core::acquisition::task::RunRecord {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let run = harness.store.run(run_id).expect("the run row exists");
        if run.state == want {
            return run;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} never reached {want} (currently {:?}, failure {:?})",
            run.state,
            run.failure_code
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits (bounded) for the task's persisted projection to parse and
/// drift within the given bounds of the run's start anchor (the
/// two-axis bracket the scheduler suite uses).
async fn await_projection_near_anchor(
    harness: &Harness,
    task_id: i64,
    anchor: &str,
    min: Duration,
    max: Duration,
) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let task = harness.store.task(task_id).unwrap();
        if let Some(stamp) = task.next_run_at.as_deref().and_then(parse_wall_utc) {
            let anchor = parse_wall_utc(anchor).expect("the anchor stamp parses");
            if let Ok(drift) = stamp.duration_since(anchor) {
                if drift >= min && drift <= max {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "task {task_id}'s projection drifted {drift:?}, outside [{min:?}, {max:?}]"
                );
            }
        }
        assert!(
            Instant::now() < deadline,
            "task {task_id}'s projection never settled into [{min:?}, {max:?}]"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---------------------------------------------------------------------------
// The row DTO + data consistency
// ---------------------------------------------------------------------------

/// The row DTO's shape and the **data-consistency acceptance** (FR-SC-07
/// 补充: 计划页数据与 task 表一致): the J5 save resolves the target
/// (mode `author_posts`, platform badge), the trigger rides the row,
/// and every row field the page renders equals the `task` table's own
/// row — the state, the trigger, the projection, and the active-run
/// flag against the run table.
#[tokio::test(start_paused = true)]
async fn ipc_list_schedules_answers_the_row_dto() {
    let harness = harness("row-dto").await;
    let task_id = save_interval_task(&harness, "author-1", 24 * MIN_INTERVAL_SECS).await;

    // The immediate first fire (J5 step 3's save → the scheduler's
    // no-run-yet due) starts and completes the first run; the
    // projection persists one period out.
    await_run_count(&harness, task_id, 1).await;
    let first = harness.store.runs_of_task(task_id).unwrap().remove(0);
    let terminal = await_run_state(&harness, first.id, RunState::Succeeded).await;
    await_projection_near_anchor(
        &harness,
        task_id,
        terminal
            .started_at
            .as_deref()
            .unwrap_or(&terminal.queued_at),
        Duration::from_secs(24 * MIN_INTERVAL_SECS - 60),
        Duration::from_secs(24 * MIN_INTERVAL_SECS + 60),
    )
    .await;
    // Stop the loop before the listing: the command's blocking window
    // is an idle instant the auto-advance would otherwise spend on the
    // scheduler's timers (a spurious second fire mid-query).
    harness.scheduler.stop();

    let rows = list_schedules(harness.app.handle().clone())
        .await
        .expect("the listing answers");
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    // The title chain lands on the seeded display name (挂账 1).
    assert_eq!(row.title, "Mock Author");
    // The target summary: the J5 save resolved the selected mode onto
    // the task row (the mode lives in the row, not the URL).
    assert_eq!(row.mode.as_deref(), Some("author_posts"));
    assert_eq!(row.platform.as_deref(), Some("tqs"));
    assert_eq!(row.trigger.kind, "interval");
    assert_eq!(row.trigger.secs, 24 * MIN_INTERVAL_SECS);
    assert_eq!(row.state, "active");

    // Data consistency: the row equals the task table's own row.
    let task = harness.store.task(task_id).unwrap();
    assert_eq!(row.task_id, task.id);
    assert_eq!(row.state, task.state.code());
    assert_eq!(
        row.trigger.secs,
        match task.trigger {
            TriggerKind::Interval { seconds } => seconds,
            other => panic!("the row's trigger kind drifted: {other:?}"),
        }
    );
    assert_eq!(row.next_run_at, task.next_run_at);
    // The active-run flag reads the run table (the first run is
    // terminal by now — the settle refresh's face).
    let has_active = harness.store.active_run_of_task(task_id).unwrap().is_some();
    assert_eq!(row.has_active_run, has_active);
    assert!(!row.has_active_run);
    harness.scheduler.stop();
}

// ---------------------------------------------------------------------------
// TSK-01 at the IPC boundary
// ---------------------------------------------------------------------------

/// FR-SC-02-A2's backend half through the J5 save: a 30-minute
/// interval answers the readable `invalid_interval` code (the dialog's
/// own floor normally prevented it — the model layer's floor is the
/// other half), and nothing persists.
#[tokio::test(start_paused = true)]
async fn ipc_create_scheduled_task_rejects_below_one_hour() {
    let harness = harness("tsk01").await;
    let error = create_scheduled_task(
        harness.app.handle().clone(),
        "tqs://author/author-1".to_owned(),
        "author_posts".to_owned(),
        None,
        None,
        "interval".to_owned(),
        1800,
    )
    .await
    .expect_err("the below-floor save is rejected");
    assert_eq!(error.code, "invalid_interval");
    // Nothing persisted: the schedules listing stays empty.
    let rows = list_schedules(harness.app.handle().clone())
        .await
        .expect("the listing answers");
    assert!(rows.is_empty());
    // The same floor answers the edit path (the command's parse runs
    // before the store).
    let error = update_schedule(harness.app.handle().clone(), 1, "interval".to_owned(), 1800)
        .await
        .expect_err("the below-floor edit is rejected");
    assert_eq!(error.code, "invalid_interval");
    harness.scheduler.stop();
}

// ---------------------------------------------------------------------------
// FR-SC-07-H1 / J5 step 3 — the save's immediate first fire
// ---------------------------------------------------------------------------

/// FR-SC-07-H1 (J5 step 3): the save persists the scheduled task and
/// the kicked scheduler fires the **first** run at once (task-model
/// §4's 2026-12 read: 无 Run 的调度任务首次评估即到期 — TSK-16's
/// first full run), exactly the run the plan page's new row shows. The
/// run history (J5 step 4) answers with its statistics, newest first.
#[tokio::test(start_paused = true)]
async fn ipc_j5_save_fires_the_first_run_and_lists_its_history() {
    let harness = harness("j5-h1").await;
    // A 24h interval keeps the next natural fire far outside the
    // paused clock's auto-advance reach during the test's awaits (the
    // immediate first fire is what this test pins, not the cadence).
    let task_id = save_interval_task(&harness, "author-1", 24 * MIN_INTERVAL_SECS).await;

    // The first fire follows the save without any manual spawn.
    await_run_count(&harness, task_id, 1).await;
    let runs = harness.store.runs_of_task(task_id).unwrap();
    let terminal = await_run_state(&harness, runs[0].id, RunState::Succeeded).await;
    assert!(terminal.finished_at.is_some());
    // Stop the loop before the history query: the query's blocking
    // window is an idle instant the auto-advance would otherwise spend
    // on the scheduler's timers (a spurious second fire mid-query).
    harness.scheduler.stop();

    // J5 step 4: the run history answers the per-run statistics.
    let history = schedule_runs(harness.app.handle().clone(), task_id)
        .await
        .expect("the history answers");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].run_id, runs[0].id);
    assert_eq!(history[0].state, "succeeded");
    // The mock listing serves two works per page (the ipc_tasks suite's
    // own shape) — the run's counters reflect them.
    assert_eq!(history[0].stats.discovered, 2);
    assert_eq!(history[0].stats.completed, 2);
    assert_eq!(history[0].stats.skipped, 0);
    assert!(history[0].failure_code.is_none());
    harness.scheduler.stop();
}

// ---------------------------------------------------------------------------
// FR-SC-07-A1 — the edit recomputes the projection
// ---------------------------------------------------------------------------

/// FR-SC-07-A1: saving an interval edit clears the stale projection
/// (the store's write) and the kicked scheduler recomputes it under
/// the new period at once — the new `next_run_at` settles one **new**
/// period out from the anchor, bracketed against the two-axis drift.
#[tokio::test(start_paused = true)]
async fn fr_sc_07_a1_update_recomputes_next_run_at() {
    let harness = harness("a1").await;
    let task_id = save_interval_task(&harness, "author-1", 24 * MIN_INTERVAL_SECS).await;
    await_run_count(&harness, task_id, 1).await;
    let first = harness.store.runs_of_task(task_id).unwrap().remove(0);
    let terminal = await_run_state(&harness, first.id, RunState::Succeeded).await;
    let anchor = terminal
        .started_at
        .clone()
        .unwrap_or(terminal.queued_at.clone());
    // The 24h projection settles first (the pre-edit state).
    await_projection_near_anchor(
        &harness,
        task_id,
        &anchor,
        Duration::from_secs(24 * MIN_INTERVAL_SECS - 60),
        Duration::from_secs(24 * MIN_INTERVAL_SECS + 60),
    )
    .await;

    // The edit: 24h → 6h. The store clears the stale projection and
    // the command's kick recomputes it under the new period.
    update_schedule(
        harness.app.handle().clone(),
        task_id,
        "interval".to_owned(),
        6 * MIN_INTERVAL_SECS,
    )
    .await
    .expect("the edit saves");
    // The store row carries the new trigger (the write, not the
    // recompute — the next assertion covers that half).
    let task = harness.store.task(task_id).unwrap();
    assert_eq!(
        task.trigger,
        TriggerKind::Interval {
            seconds: 6 * MIN_INTERVAL_SECS
        }
    );
    await_projection_near_anchor(
        &harness,
        task_id,
        &anchor,
        Duration::from_secs(6 * MIN_INTERVAL_SECS - 60),
        Duration::from_secs(6 * MIN_INTERVAL_SECS + 60),
    )
    .await;
    harness.scheduler.stop();
}

// ---------------------------------------------------------------------------
// FR-SC-07-A2 — disabling finishes the in-flight run and drops triggers
// ---------------------------------------------------------------------------

/// FR-SC-07-A2 / TSK-04: with the first run held mid-flight (the gated
/// fetch), disabling the task flips the row's state at once (the
/// kicked evaluation drops the bookkeeping and clears the projection)
/// while the **run keeps executing to its terminal** — the gate
/// releases and the run succeeds; a full period later no second run
/// exists (此后不再触发).
#[tokio::test(start_paused = true)]
async fn fr_sc_07_a2_disabled_task_finishes_its_run_and_drops_triggers() {
    let harness = harness("a2").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("list-author-1-1", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = save_interval_task(&harness, "author-1", MIN_INTERVAL_SECS).await;

    // The first fire holds at the gated fetch (running, not terminal).
    await_run_count(&harness, task_id, 1).await;
    let first = harness.store.runs_of_task(task_id).unwrap().remove(0);
    let _ = await_run_state(&harness, first.id, RunState::Running).await;

    // Disable: the task row flips at once, the projection clears after
    // the kicked evaluation, and the run row is untouched.
    set_schedule_enabled(harness.app.handle().clone(), task_id, false)
        .await
        .expect("the disable saves");
    let task = harness.store.task(task_id).unwrap();
    assert_eq!(task.state.code(), "disabled");
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let projection = harness.store.task(task_id).unwrap().next_run_at;
        if projection.is_none() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the disabled task's projection never cleared"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        harness.store.run(first.id).unwrap().state,
        RunState::Running
    );

    // The row the page renders: disabled, with the run still active
    // (A2's as-is presentation).
    let rows = list_schedules(harness.app.handle().clone())
        .await
        .expect("the listing answers");
    let row = rows
        .iter()
        .find(|row| row.task_id == task_id)
        .expect("the row exists");
    assert_eq!(row.state, "disabled");
    assert!(row.has_active_run);
    assert!(row.next_run_at.is_none());

    // The gate releases: the in-flight run finishes despite the
    // disable (已有 Run 跑完).
    gate.notify_one();
    let _ = await_run_state(&harness, first.id, RunState::Succeeded).await;

    // A full period (plus margin) of simulated time passes: no second
    // run fires (TSK-04 — the drop, not the compensation).
    tokio::time::sleep(Duration::from_secs(MIN_INTERVAL_SECS + 120)).await;
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "a disabled task never fires"
    );
    assert!(harness.store.task(task_id).unwrap().next_run_at.is_none());
    harness.scheduler.stop();
}

// ---------------------------------------------------------------------------
// TSK-03 — the merged-wait presentation inputs
// ---------------------------------------------------------------------------

/// J5-E / FR-SC-05-H1's data: a trigger landing while the previous run
/// still executes coalesces (TSK-03) — the row the plan page renders
/// then carries `has_active_run: true` with a `NULL` projection (the
/// "上轮进行中，本次已合并" presentation's inputs), and no second run
/// queues.
#[tokio::test(start_paused = true)]
async fn ipc_merge_wait_presentation_inputs() {
    let harness = harness("merge").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("list-author-1-1", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = save_interval_task(&harness, "author-1", MIN_INTERVAL_SECS).await;

    // The first run holds mid-flight; the period elapses (simulated).
    await_run_count(&harness, task_id, 1).await;
    let first = harness.store.runs_of_task(task_id).unwrap().remove(0);
    let _ = await_run_state(&harness, first.id, RunState::Running).await;
    tokio::time::sleep(Duration::from_secs(MIN_INTERVAL_SECS + 60)).await;

    // The next trigger coalesced: still one run, and the projection
    // reads NULL while the merge waits on the held run's terminal.
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let task = harness.store.task(task_id).unwrap();
        if task.next_run_at.is_none() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the merged trigger's projection never cleared (currently {:?})",
            task.next_run_at
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        harness.store.runs_of_task(task_id).unwrap().len(),
        1,
        "the merged trigger never queues a second run (TSK-03)"
    );

    // The row: the merged-wait presentation's inputs.
    let rows = list_schedules(harness.app.handle().clone())
        .await
        .expect("the listing answers");
    let row = rows
        .iter()
        .find(|row| row.task_id == task_id)
        .expect("the row exists");
    assert!(row.has_active_run);
    assert!(row.next_run_at.is_none());
    assert_eq!(row.state, "active");
    harness.scheduler.stop();
}

// ---------------------------------------------------------------------------
// The action rejections
// ---------------------------------------------------------------------------

/// The action-level rejections all answer `task_state_changed`: a
/// vanished task (either command), an out-of-table state pair
/// (re-enabling an active task), and a manual task the schedules page
/// never owned (the edit refuses to convert it).
#[tokio::test(start_paused = true)]
async fn ipc_schedule_actions_answer_action_level_codes() {
    let harness = harness("actions").await;
    // A vanished task: both the toggle and the edit.
    let error = set_schedule_enabled(harness.app.handle().clone(), 999, false)
        .await
        .expect_err("the vanished task's toggle is refused");
    assert_eq!(error.code, "task_state_changed");
    let error = update_schedule(
        harness.app.handle().clone(),
        999,
        "interval".to_owned(),
        3600,
    )
    .await
    .expect_err("the vanished task's edit is refused");
    assert_eq!(error.code, "task_state_changed");

    // An out-of-table pair: re-enabling an active task.
    let task_id = save_interval_task(&harness, "author-1", MIN_INTERVAL_SECS).await;
    await_run_count(&harness, task_id, 1).await;
    let error = set_schedule_enabled(harness.app.handle().clone(), task_id, true)
        .await
        .expect_err("the redundant enable is refused");
    assert_eq!(error.code, "task_state_changed");
    // The refusal changed nothing (the row stays active).
    assert_eq!(harness.store.task(task_id).unwrap().state.code(), "active");

    // A manual task: the schedules page never owned it, the edit
    // refuses to convert it.
    let manual = harness
        .store
        .insert_manual_task("tqs://work/w-001", &DownloadOptions::default(), None)
        .unwrap();
    let error = update_schedule(
        harness.app.handle().clone(),
        manual,
        "interval".to_owned(),
        MIN_INTERVAL_SECS,
    )
    .await
    .expect_err("the manual row's edit is refused");
    assert_eq!(error.code, "task_state_changed");
    harness.scheduler.stop();
}

// ---------------------------------------------------------------------------
// The projection's wall format
// ---------------------------------------------------------------------------

/// The projection stamps are RFC 3339 UTC (the row's `next_run_at`
/// parses through the scheduler's own wall format — the page's
/// Date.parse contract).
#[test]
fn projection_stamps_parse_through_the_wall_format() {
    let stamp = format_wall_utc(std::time::SystemTime::now());
    assert!(
        parse_wall_utc(&stamp).is_some(),
        "the stamp round-trips: {stamp}"
    );
}
