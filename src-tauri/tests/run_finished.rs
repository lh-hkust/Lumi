//! `run_finished` domain-event suite (T 4.2 / FR-SH-12, FR-SH-01-A2).
//!
//! The engine announces one `run_finished` event per run that reaches a
//! terminal through a live execution path, carrying the store's terminal
//! facts (the task center's own record: state, failure code, statistics).
//! Fully offline (the delivery workflow's L3 lane): the real engine over
//! the `tpipe://` programmable mock platform of the task-model suite, the
//! loopback mock HTTP server, an in-memory task store and a temp library
//! root.
//!
//! Pinned here:
//!
//! * FR-SH-12-A1 — a run that archives a new work announces one event whose
//!   statistics carry the new-entry count;
//! * the all-skipped run still announces (it is a fact about the run); the
//!   *notification* silence for it is the Shell policy's decision, pinned by
//!   `app::notification::policy`'s matrix over exactly this payload shape;
//! * a refused run (paid content) announces `failed` with its reason code;
//! * a cancelled run announces `cancelled`;
//! * every terminal is announced exactly once — a second judgment, a retry
//!   of the settled store write, never doubles the event;
//! * the startup crash sweep announces nothing (no live execution reached
//!   that terminal).

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use lumicatch_lib::core::acquisition::task::{RunState, SpawnOutcome, TaskModelStore};
use lumicatch_lib::core::acquisition::{DownloadOptions, OptionsSource, RunFinished, WorkEngine};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AuthorId, AuthorMeta, CapabilityFlags, ListRequest, MediaKind,
    MediaResource, PageBatch, PlatformAdapter, PlatformId, TargetKind, TargetRef, WorkId, WorkMeta,
    WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use tokio::sync::Notify;

// ---------------------------------------------------------------------------
// The programmable mock platform (the task-model suite's `tpipe://`)
// ---------------------------------------------------------------------------

/// The mock platform's id.
const PLATFORM_TPIPE: PlatformId = PlatformId::new("tpipe");

/// What the adapter does with one work id.
#[derive(Clone)]
enum WorkBehavior {
    /// Serve a normal video work (the media URL on the loopback server).
    Serve,
    /// Refuse as paid content (rejected, 不可重试).
    Paid,
    /// Hold the fetch until the gate fires, then serve.
    Gate(Arc<Notify>),
}

/// The mock adapter: per-work behaviors behind a shared table the tests
/// flip at will.
struct TaskPipeAdapter {
    base: String,
    behaviors: Arc<Mutex<HashMap<String, WorkBehavior>>>,
    capabilities: CapabilityFlags,
}

impl TaskPipeAdapter {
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
                nickname: "run-finished-author".to_owned(),
                avatar_url: None,
                bio: None,
            },
            title: Some("run finished work".to_owned()),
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
impl PlatformAdapter for TaskPipeAdapter {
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
            platform: PLATFORM_TPIPE,
            kind: TargetKind::SingleWork,
            reference: TargetRef::Work {
                work_id: WorkId::new(id),
            },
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
            WorkBehavior::Paid => Err(AdapterError::PaidContent {
                platform: PLATFORM_TPIPE,
                work_id: work_id.clone(),
            }),
            WorkBehavior::Gate(gate) => {
                gate.notified().await;
                Ok(self.meta(work_id.as_str()))
            }
        }
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<lumicatch_lib::platform::PageCursor>,
        _session: Option<&lumicatch_lib::platform::AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        panic!("tpipe: list_page is for list kinds, got {}", target.kind)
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
            "lumicatch-t42-{}-{}-{}",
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

/// The assembled engine plus the handles the assertions need.
struct Harness {
    engine: Arc<WorkEngine>,
    store: Arc<TaskModelStore>,
    adapter: Arc<TaskPipeAdapter>,
    /// The subscriber that exists before any run starts — what the Shell's
    /// forwarder would be.
    events: tokio::sync::broadcast::Receiver<RunFinished>,
    _server: common::MockHttpServer,
    _tmp: TempDir,
}

/// Builds the real engine over the mock platform, the loopback downloader,
/// a real library store, and the in-memory task store.
async fn harness(label: &str) -> Harness {
    let server = common::MockHttpServer::start(vec![common::MockRoute {
        path: "/video.mp4",
        behavior: common::Behavior::Serve {
            body: Arc::new(common::body(256 * 1024)),
        },
    }])
    .await;
    let adapter = Arc::new(TaskPipeAdapter::new(server.url("")));
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(TaskPipeAdapter {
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
        Arc::clone(&library),
        Arc::new(FixedSource),
        Arc::clone(&store),
    ));
    let events = engine.subscribe_run_finished();
    Harness {
        engine,
        store,
        adapter,
        events,
        _server: server,
        _tmp: tmp,
    }
}

/// Waits (bounded) for a run to reach a state, then returns its record.
async fn await_run_state(harness: &Harness, run_id: u64, want: RunState) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let run = harness.store.run(run_id).expect("the run row exists");
        if run.state == want {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "run {run_id} never reached {want:?} (currently {:?})",
            run.state
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The next `run_finished` event, or `None` when none arrives shortly.
/// The store row is already terminal when this is called, so the event —
/// announced right after the store write — has been sent by now; the
/// short grace only covers the channel hand-off.
async fn next_event(harness: &mut Harness) -> Option<RunFinished> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        match tokio::time::timeout_at(deadline, harness.events.recv()).await {
            Ok(Ok(event)) => return Some(event),
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => continue,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) | Err(_) => return None,
        }
    }
}

/// True when no further event arrives within a short window.
async fn no_event(harness: &mut Harness) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_millis(300), harness.events.recv()).await,
        Err(_) | Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_)))
    )
}

/// A manual task over `tpipe://work/<work_id>` with the default options.
async fn manual_task(harness: &Harness, work_id: &str) -> i64 {
    harness
        .engine
        .create_manual_task(
            &format!("tpipe://work/{work_id}"),
            &DownloadOptions::default(),
            None,
        )
        .await
        .expect("the manual task persists")
}

// ---------------------------------------------------------------------------
// FR-SH-12-A1 — the event and its statistics
// ---------------------------------------------------------------------------

/// A run that archives a new work announces exactly one `run_finished`
/// event, carrying the run id, the task id, the terminal state and the
/// statistics (one new entry) — the payload the notification copy renders
/// its count from.
#[tokio::test]
async fn a_run_that_archives_a_new_work_announces_one_event_with_its_statistics() {
    let mut harness = harness("archive").await;
    let task_id = manual_task(&harness, "w-new").await;
    let SpawnOutcome::Started(run_id) = harness.engine.spawn_run(task_id).await.expect("spawn")
    else {
        panic!("a fresh task starts a run");
    };

    let event = next_event(&mut harness)
        .await
        .expect("the terminal is announced");
    assert_eq!(event.run_id, run_id);
    assert_eq!(event.task_id, task_id);
    assert_eq!(event.state, RunState::Succeeded);
    assert_eq!(event.failure_code, None);
    assert_eq!(event.stats.total_items, 1);
    assert_eq!(event.stats.succeeded, 1);
    assert_eq!(event.stats.skipped, 0);
    assert_eq!(event.stats.failed, 0);
    await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert!(no_event(&mut harness).await, "one terminal, one event");
}

/// Re-executing the task finds the work already in the library: every item
/// is skipped. The run still announces — the fact is the run's — and its
/// statistics say nothing new was archived (`succeeded == 0`), which is
/// the shape the Shell's policy answers "nothing to tell" for.
#[tokio::test]
async fn an_all_skipped_run_announces_with_zero_new_entries() {
    let mut harness = harness("skipped").await;
    let task_id = manual_task(&harness, "w-dup").await;
    let SpawnOutcome::Started(first) = harness.engine.spawn_run(task_id).await.expect("spawn")
    else {
        panic!("a fresh task starts a run");
    };
    let first_event = next_event(&mut harness)
        .await
        .expect("the first terminal is announced");
    assert_eq!(first_event.run_id, first);
    assert_eq!(first_event.stats.succeeded, 1);
    await_run_state(&harness, first, RunState::Succeeded).await;

    let SpawnOutcome::Started(second) = harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("re-execution spawns")
    else {
        panic!("a finished task re-executes as a fresh run");
    };
    let event = next_event(&mut harness)
        .await
        .expect("the second terminal is announced");
    assert_eq!(event.run_id, second);
    assert_eq!(event.state, RunState::Succeeded);
    assert_eq!(event.stats.total_items, 1);
    assert_eq!(
        event.stats.succeeded, 0,
        "nothing new: the work was already archived"
    );
    assert_eq!(event.stats.skipped, 1);
    assert!(no_event(&mut harness).await, "one terminal, one event");
}

/// A refused run announces `failed` with its reason code and no new entries.
#[tokio::test]
async fn a_refused_run_announces_failed_with_its_reason() {
    let mut harness = harness("refused").await;
    harness.adapter.set("w-paid", WorkBehavior::Paid);
    let task_id = manual_task(&harness, "w-paid").await;
    let SpawnOutcome::Started(run_id) = harness.engine.spawn_run(task_id).await.expect("spawn")
    else {
        panic!("a fresh task starts a run");
    };

    let event = next_event(&mut harness)
        .await
        .expect("the terminal is announced");
    assert_eq!(event.run_id, run_id);
    assert_eq!(event.state, RunState::Failed);
    assert_eq!(event.failure_code.as_deref(), Some("paid_content"));
    assert_eq!(event.stats.succeeded, 0);
    assert!(event.stats.rejected + event.stats.failed >= 1);
    await_run_state(&harness, run_id, RunState::Failed).await;
    assert!(no_event(&mut harness).await, "one terminal, one event");
}

/// A cancelled run announces `cancelled` — the Shell answers the three
/// questions with "no" for it.
#[tokio::test]
async fn a_cancelled_run_announces_cancelled() {
    let mut harness = harness("cancelled").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-hold", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = manual_task(&harness, "w-hold").await;
    let SpawnOutcome::Started(run_id) = harness.engine.spawn_run(task_id).await.expect("spawn")
    else {
        panic!("a fresh task starts a run");
    };
    // Let the executor reach the gated fetch, then cancel through the engine.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let run = harness.store.run(run_id).expect("the run row exists");
        let started = run.started_at.is_some();
        if started {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the run never started"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    harness
        .engine
        .cancel_run(run_id)
        .await
        .expect("a running run cancels");
    let event = next_event(&mut harness)
        .await
        .expect("the cancel is announced");
    assert_eq!(event.run_id, run_id);
    assert_eq!(event.state, RunState::Cancelled);
    gate.notify_one();
    await_run_state(&harness, run_id, RunState::Cancelled).await;
    // The executor's unwind after the cancel must not announce a second
    // terminal for the run.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(no_event(&mut harness).await, "a cancel is announced once");
}

/// The startup crash sweep closes interrupted runs without an announcement:
/// no live execution reached that terminal, and the sweep runs before any
/// Shell consumer exists.
#[tokio::test]
async fn the_startup_crash_sweep_announces_nothing() {
    let mut harness = harness("sweep").await;
    let task_id = manual_task(&harness, "w-swept").await;
    let SpawnOutcome::Started(run_id) = harness.engine.spawn_run(task_id).await.expect("spawn")
    else {
        panic!("a fresh task starts a run");
    };
    let _ = next_event(&mut harness)
        .await
        .expect("the live terminal is announced");
    await_run_state(&harness, run_id, RunState::Succeeded).await;

    // A zombie row as a crash would leave it: a queued run with no executor.
    let zombie = harness
        .store
        .insert_run(task_id)
        .expect("the zombie run inserts");
    let report = harness
        .engine
        .recover_interrupted_state()
        .await
        .expect("the sweep runs");
    assert!(report.runs_failed.contains(&zombie));
    assert!(no_event(&mut harness).await, "the sweep is silent");
}
