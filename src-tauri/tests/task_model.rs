//! Task-model integration suite (T 2.1 / FR-SC-01, TSK-02): the
//! Task/Run/Item state machines over a real in-memory SQLite store and
//! the real engine, driven by a programmable mock platform.
//!
//! Fully offline (the delivery workflow's L2/L3 lanes):
//!
//! * **mock adapter** (`tpipe://`) — a fixture table keyed by work id:
//!   serve a normal video work (media bytes on the shared loopback mock
//!   HTTP server), refuse paid content, fail with a retryable network
//!   error, or hold a fetch behind a gate (the concurrency/cancel
//!   tests' deterministic "still running" control);
//! * **the real engine** — `create_manual_task` / `spawn_run` /
//!   `retry_item` / `cancel_run` / `start_single_work` over the real
//!   naming engine, streaming downloader, and library store (the
//!   J1-migration assertions' full chain), an in-memory SQLite task
//!   store, and a temp library root.
//!
//! The exhaustive state-transition tables (非法转移被拒绝) are unit tests
//! in `core/acquisition/task/model.rs`; this suite pins the store's
//! gating and the engine's acceptance scenarios:
//!
//! * FR-SC-01-A1 — 新 Run 入队并计入作业历史（重复执行产生第二个 Run）;
//! * FR-SC-01-A2 — Run 内 2 个 failed 项重试仍在原 Run（重试计入统计）;
//! * FR-SC-01-A3 — 同任务并发 spawn_run 第二次返回 Coalesced（TSK-02）;
//! * rejected/failed 分流（重试上限 3）、取消、任务状态门控、TSK-02 的
//!   数据库侧兜底、J1 粘贴的三行持久化。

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
    judge_terminal, ItemState, RunState, SpawnOutcome, TaskModelError, TaskModelStore, TaskState,
    TriggerKind,
};
use lumicatch_lib::core::acquisition::{DownloadOptions, OptionsSource, WorkEngine};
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
// The programmable mock platform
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
    /// Fail with a retryable network error (failed, 可重试).
    Network,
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
                nickname: "作者示例".to_owned(),
                avatar_url: None,
                bio: None,
            },
            title: Some("任务模型作品".to_owned()),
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
            WorkBehavior::Network => Err(AdapterError::Network {
                platform: PLATFORM_TPIPE,
                detail: "injected network failure".to_owned(),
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
            "lumicatch-t21-{}-{}-{}",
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
    /// The same task-model store the engine writes through — the
    /// assertions read the durable rows.
    store: Arc<TaskModelStore>,
    adapter: Arc<TaskPipeAdapter>,
    _server: common::MockHttpServer,
    _tmp: TempDir,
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
    Harness {
        engine,
        store,
        adapter,
        _server: server,
        _tmp: tmp,
    }
}

/// Waits (bounded) for a run to reach a state, then returns its record.
async fn await_run_state(
    harness: &Harness,
    run_id: u64,
    want: RunState,
) -> lumicatch_lib::core::acquisition::task::RunRecord {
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

/// A manual task over `tpipe://work/w-001` with the default options.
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
// FR-SC-01-A1 — 新 Run 入队并计入作业历史
// ---------------------------------------------------------------------------

/// A spawned run is queued (its row exists in the history from the
/// start), executes to a terminal state, and re-executing the task
/// spawns a *second* run — the history grows one row per execution
/// (FR-SC-01: 任务可重复执行, 每次执行产生新 Run). The re-execution is an
/// idempotent repeat: its item lands `skipped` (INV-LIB-01) and the run
/// still judges `succeeded`.
#[tokio::test]
async fn fr_sc_01_a1_new_run_enqueued_and_counted_in_history() {
    let harness = harness("a1").await;
    harness.adapter.set("w-001", WorkBehavior::Serve);
    let task_id = manual_task(&harness, "w-001").await;

    let first = harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("the first spawn starts");
    let SpawnOutcome::Started(run_id) = first else {
        panic!("the first spawn must start a run, got {first:?}");
    };
    // 入队即计入历史：the queued row is already the task's history.
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.total_items, 1);
    assert_eq!(terminal.stats.succeeded, 1);
    let items = harness.store.items_of_run(run_id).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state, ItemState::Succeeded);
    assert_eq!(items[0].work_id, "w-001");

    // 重新执行整任务：a new run (the old one is terminal — no mutex).
    let second = harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("the re-execution starts");
    let SpawnOutcome::Started(run_id_2) = second else {
        panic!("a finished task re-executes with a fresh run, got {second:?}");
    };
    assert_ne!(run_id_2, run_id);
    let terminal_2 = await_run_state(&harness, run_id_2, RunState::Succeeded).await;
    // The idempotent repeat: the work is already registered, so the
    // item lands `skipped` and the run still judges succeeded.
    assert_eq!(terminal_2.stats.skipped, 1);
    let items_2 = harness.store.items_of_run(run_id_2).unwrap();
    assert_eq!(items_2[0].state, ItemState::Skipped);

    let history = harness.store.runs_of_task(task_id).unwrap();
    assert_eq!(history.len(), 2, "作业历史: one row per execution");
    assert_eq!(history[0].id, run_id);
    assert_eq!(history[1].id, run_id_2);
    assert!(history.iter().all(|run| run.state == RunState::Succeeded));
}

// ---------------------------------------------------------------------------
// FR-SC-01-A3 / TSK-02 — 同任务并发触发第二次返回 Coalesced
// ---------------------------------------------------------------------------

/// Two concurrent `spawn_run` calls on one task: exactly one starts a
/// run, the second returns `Coalesced` pointing at the same run
/// (TSK-02 任务级互斥, enforced — not advised), and only one run row ever
/// exists. The gated fetch keeps the run non-terminal across both
/// calls; after it releases, the single run completes.
#[tokio::test]
async fn fr_sc_01_a3_concurrent_spawn_run_returns_coalesced() {
    let harness = harness("a3").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = manual_task(&harness, "w-001").await;

    let (first, second) = tokio::join!(
        harness.engine.spawn_run(task_id),
        harness.engine.spawn_run(task_id)
    );
    let outcomes = [first.expect("spawn a"), second.expect("spawn b")];
    let started = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, SpawnOutcome::Started(_)))
        .count();
    let coalesced = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, SpawnOutcome::Coalesced { .. }))
        .count();
    assert_eq!(started, 1, "exactly one spawn starts the run");
    assert_eq!(coalesced, 1, "the second spawn coalesces (TSK-02)");
    // Order inside the join is not deterministic; normalize.
    let (run_id, coalesced_onto) = match (outcomes[0], outcomes[1]) {
        (SpawnOutcome::Started(run), SpawnOutcome::Coalesced { active_run_id }) => {
            (run, active_run_id)
        }
        (SpawnOutcome::Coalesced { active_run_id }, SpawnOutcome::Started(run)) => {
            (run, active_run_id)
        }
        _ => panic!("expected one Started and one Coalesced, got {outcomes:?}"),
    };
    assert_eq!(
        coalesced_onto, run_id,
        "the coalesced trigger points at the started run"
    );
    // Exactly one run row — the coalesced trigger never queued a second.
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);

    // Release the gate: the single run finishes normally.
    gate.notify_one();
    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.succeeded, 1);
}

/// The TSK-02 database-side backstop: a second non-terminal run for one
/// task violates the partial unique index and surfaces as
/// `TaskMutexViolation` (the engine's lock makes this unreachable from
/// `spawn_run`; the index keeps the invariant true regardless).
#[tokio::test]
async fn tsk_02_database_backstop_rejects_a_second_nonterminal_run() {
    let harness = harness("a3-backstop").await;
    let task_id = manual_task(&harness, "w-001").await;
    let first = harness
        .store
        .insert_run(task_id)
        .expect("the first run queues");
    let violation = harness
        .store
        .insert_run(task_id)
        .expect_err("the second non-terminal run is rejected");
    assert!(
        matches!(violation, TaskModelError::TaskMutexViolation { .. }),
        "expected the TSK-02 backstop, got {violation}"
    );
    // The backstop dissolves once the first run reaches a terminal.
    harness
        .store
        .transition_run(first, RunState::Running)
        .expect("the first run starts");
    // §3.2: cancel is the running → cancelled edge (finish_run is the
    // judgment path — succeeded/partial/failed only).
    harness
        .store
        .transition_run(first, RunState::Cancelled)
        .expect("the first run cancels");
    harness
        .store
        .insert_run(task_id)
        .expect("a terminal run frees the task");
}

// ---------------------------------------------------------------------------
// FR-SC-01-A2 — Run 内 2 个 failed 项重试仍在原 Run（重试计入统计）
// ---------------------------------------------------------------------------

/// Two failed items in one run: retrying both re-executes them **inside
/// the original run** (no new run row — 重试不新建 Run), each backjump
/// counts into the run's retry statistics, and the run re-judges to
/// `succeeded` once every item turned positive.
#[tokio::test]
async fn fr_sc_01_a2_retry_failed_items_within_original_run() {
    let harness = harness("a2").await;
    harness.adapter.set("w-001", WorkBehavior::Serve);
    harness.adapter.set("w-002", WorkBehavior::Serve);
    let task_id = manual_task(&harness, "w-001").await;

    // The A2 fixture: one run, two items that failed (network), the run
    // judged `failed` — the state a real two-item run reaches when both
    // items fail. Constructed through the store's own gated transitions.
    let run_id = harness.store.insert_run(task_id).expect("the run queues");
    harness
        .store
        .transition_run(run_id, RunState::Running)
        .expect("the run starts");
    let mut failed_items = Vec::new();
    for work_id in ["w-001", "w-002"] {
        let item = harness
            .store
            .insert_item(run_id, "tpipe", work_id)
            .expect("the item is discovered");
        harness
            .store
            .transition_item(item, ItemState::FetchingMeta, None)
            .expect("the item starts fetching");
        harness
            .store
            .transition_item(item, ItemState::Failed, Some("network"))
            .expect("the item fails (retryable bucket)");
        failed_items.push(item);
    }
    harness
        .store
        .finish_run(run_id, RunState::Failed, Some("network"))
        .expect("the run judges failed");
    let [item_a, item_b] = [failed_items[0], failed_items[1]];

    // Retry both — sequentially, as the task center's retry buttons do.
    let reopened = harness.engine.retry_item(item_a).await.expect("retry a");
    assert_eq!(reopened, run_id, "the retry reopens the original run");
    // The first retry flips {succeeded, failed} → partial; the second
    // completes the run.
    await_run_state(&harness, run_id, RunState::Partial).await;
    let reopened_b = harness.engine.retry_item(item_b).await.expect("retry b");
    assert_eq!(reopened_b, run_id);
    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;

    // 仍在原 Run 内：no new run was ever created, and both items are
    // the same rows that failed.
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);
    let items = harness.store.items_of_run(run_id).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].id, item_a);
    assert_eq!(items[0].state, ItemState::Succeeded);
    assert_eq!(items[1].id, item_b);
    assert_eq!(items[1].state, ItemState::Succeeded);
    // 失败 Item 重试计入 Run 统计: two backjumps.
    assert_eq!(terminal.stats.retries, 2, "two item retries counted");
    assert_eq!(terminal.stats.succeeded, 2);
    assert_eq!(terminal.stats.failed, 0);
    assert_eq!(
        terminal.failure_code, None,
        "a green re-judgment clears the failure code"
    );
}

// ---------------------------------------------------------------------------
// rejected / failed 分流 + 重试上限 3
// ---------------------------------------------------------------------------

/// A paid refusal lands the item `rejected` (不可重试) with the
/// `paid_content` reason, judges the run `failed`, and every retry
/// attempt on it is refused — rejected never enters the retry path.
#[tokio::test]
async fn paid_item_is_rejected_and_never_retries() {
    let harness = harness("rejected").await;
    harness.adapter.set("w-001", WorkBehavior::Paid);
    let task_id = manual_task(&harness, "w-001").await;

    let SpawnOutcome::Started(run_id) = harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("the run starts")
    else {
        panic!("the spawn starts");
    };
    let terminal = await_run_state(&harness, run_id, RunState::Failed).await;
    // §3.2: all items rejected → run failed, with the readable reason.
    assert_eq!(terminal.failure_code.as_deref(), Some("paid_content"));
    assert_eq!(terminal.stats.rejected, 1);

    let items = harness.store.items_of_run(run_id).unwrap();
    assert_eq!(items[0].state, ItemState::Rejected);
    assert_eq!(items[0].failure_code.as_deref(), Some("paid_content"));
    assert_eq!(items[0].attempt_count, 0, "rejected never backjumps");

    // 不可重试: the retry is refused with a typed error, and nothing
    // changes.
    let refused = harness
        .engine
        .retry_item(items[0].id)
        .await
        .expect_err("rejected items never retry");
    assert!(
        matches!(
            refused,
            TaskModelError::ItemNotRetryable {
                state: ItemState::Rejected,
                ..
            }
        ),
        "expected the rejected refusal, got {refused}"
    );
    let items_after = harness.store.items_of_run(run_id).unwrap();
    assert_eq!(items_after[0].state, ItemState::Rejected);
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);
}

/// A network failure lands the item `failed` (可重试) with the `network`
/// reason; the retry budget is exactly 3 backjumps (task-model §3.3:
/// failed → fetching_meta 回跳计数) — the 4th retry is refused and the
/// item stays failed.
#[tokio::test]
async fn network_item_is_failed_with_a_budget_of_three_retries() {
    let harness = harness("budget").await;
    harness.adapter.set("w-001", WorkBehavior::Network);
    let task_id = manual_task(&harness, "w-001").await;

    let SpawnOutcome::Started(run_id) = harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("the run starts")
    else {
        panic!("the spawn starts");
    };
    let first = await_run_state(&harness, run_id, RunState::Failed).await;
    // 分流: the retryable bucket (ERR-01) — failed, not rejected.
    assert_eq!(first.stats.failed, 1);
    assert_eq!(first.stats.rejected, 0);
    let item_id = harness.store.items_of_run(run_id).unwrap()[0].id;
    assert_eq!(
        harness.store.item(item_id).unwrap().failure_code.as_deref(),
        Some("network")
    );

    // Three retries are granted (each fails again — the adapter keeps
    // failing), each backjump counted.
    for expected_attempts in 1..=3 {
        harness
            .engine
            .retry_item(item_id)
            .await
            .unwrap_or_else(|error| panic!("retry {expected_attempts} must be granted: {error}"));
        await_run_state(&harness, run_id, RunState::Failed).await;
        assert_eq!(
            harness.store.item(item_id).unwrap().attempt_count,
            expected_attempts
        );
    }
    let exhausted = await_run_state(&harness, run_id, RunState::Failed).await;
    assert_eq!(exhausted.stats.retries, 3, "three backjumps counted");

    // The 4th is refused: 上限 3.
    let refused = harness
        .engine
        .retry_item(item_id)
        .await
        .expect_err("the budget is exhausted");
    assert!(
        matches!(refused, TaskModelError::MaxRetriesExceeded { .. }),
        "expected the budget refusal, got {refused}"
    );
    let item = harness.store.item(item_id).unwrap();
    assert_eq!(item.state, ItemState::Failed);
    assert_eq!(item.attempt_count, 3);
}

/// A retry that heals: the failing adapter recovers, one retry drives
/// the item to `succeeded` inside the original run, and the run
/// re-judges from `failed` to `succeeded` (A2's single-item shape).
#[tokio::test]
async fn retry_heals_after_adapter_recovery() {
    let harness = harness("heal").await;
    harness.adapter.set("w-001", WorkBehavior::Network);
    let task_id = manual_task(&harness, "w-001").await;
    let SpawnOutcome::Started(run_id) = harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("the run starts")
    else {
        panic!("the spawn starts");
    };
    await_run_state(&harness, run_id, RunState::Failed).await;
    let item_id = harness.store.items_of_run(run_id).unwrap()[0].id;

    // The platform recovers; the retry succeeds within the same run.
    harness.adapter.set("w-001", WorkBehavior::Serve);
    let reopened = harness
        .engine
        .retry_item(item_id)
        .await
        .expect("the retry reopens");
    assert_eq!(reopened, run_id);
    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.succeeded, 1);
    assert_eq!(terminal.stats.retries, 1);
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);
    assert_eq!(
        harness.store.item(item_id).unwrap().state,
        ItemState::Succeeded
    );
}

// ---------------------------------------------------------------------------
// 取消 (§3.2: running → cancelled)
// ---------------------------------------------------------------------------

/// Cancelling a running run marks it `cancelled` (the only cancel edge)
/// and freezes its items where they stopped; the gated executor, once
/// released, unwinds without item transitions or judgment.
#[tokio::test]
async fn cancel_running_run_freezes_items_and_rejects_later_cancels() {
    let harness = harness("cancel").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = manual_task(&harness, "w-001").await;
    let SpawnOutcome::Started(run_id) = harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("the run starts")
    else {
        panic!("the spawn starts");
    };

    // Wait until the fetch is gated (the item is fetching_meta), then
    // cancel while the run is definitively running.
    let deadline = Instant::now() + Duration::from_secs(10);
    let item_id = loop {
        let items = harness.store.items_of_run(run_id).unwrap();
        if let [item] = items.as_slice() {
            if item.state == ItemState::FetchingMeta {
                break item.id;
            }
        }
        assert!(
            Instant::now() < deadline,
            "the item never reached fetching_meta"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    };

    harness
        .engine
        .cancel_run(run_id)
        .await
        .expect("the running run cancels");
    let cancelled = harness.store.run(run_id).unwrap();
    assert_eq!(cancelled.state, RunState::Cancelled);
    assert!(cancelled.finished_at.is_some());

    // Release the gate: the executor unwinds — no judgment overwrites
    // the cancelled terminal, and the item keeps the state it reached.
    gate.notify_one();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let still = harness.store.run(run_id).unwrap();
    assert_eq!(
        still.state,
        RunState::Cancelled,
        "a cancelled run never re-judges"
    );
    let item = harness.store.item(item_id).unwrap();
    assert!(
        matches!(item.state, ItemState::FetchingMeta | ItemState::Downloading),
        "the cancelled run's item is frozen mid-flight (got {:?})",
        item.state
    );

    // Cancelling a terminal run is an illegal transition — rejected.
    let refused = harness
        .engine
        .cancel_run(run_id)
        .await
        .expect_err("terminal runs cannot cancel");
    assert!(
        matches!(refused, TaskModelError::IllegalTransition { .. }),
        "expected the illegal transition, got {refused}"
    );

    // The cancelled task re-executes with a fresh run (重新执行整任务):
    // the mutex dissolved with the terminal state.
    harness.adapter.set("w-001", WorkBehavior::Serve);
    let respawn = harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("the re-execution starts");
    let SpawnOutcome::Started(run_id_2) = respawn else {
        panic!("a cancelled task re-executes with a fresh run, got {respawn:?}");
    };
    assert_ne!(run_id_2, run_id);
    await_run_state(&harness, run_id_2, RunState::Succeeded).await;
}

// ---------------------------------------------------------------------------
// The J1 migration: one paste = one task/run/item triple
// ---------------------------------------------------------------------------

/// The J1 paste (start_single_work) now persists behind the same
/// progress surface: one manual task (source URL + resolved target +
/// frozen options), one run (the returned id *is* the run rowid), one
/// item — and the hub terminal matches the run row's terminal.
#[tokio::test]
async fn j1_paste_persists_task_run_item() {
    let harness = harness("j1").await;
    harness.adapter.set("w-001", WorkBehavior::Serve);
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work("tpipe://work/w-001", None, None)
        .await
        .expect("the J1 run starts");

    // The run id addresses the durable row (the same id the store
    // answers) — J1's contract, now backed by the task model.
    let run = harness.store.run(run_id).expect("the run row exists");
    assert_eq!(
        run.state,
        RunState::Queued,
        "the run row exists before execution"
    );
    let task = harness.store.task(run.task_id).unwrap();
    assert_eq!(task.source_url, "tpipe://work/w-001");
    assert_eq!(task.trigger, TriggerKind::Manual);
    assert_eq!(task.trigger.kind_code(), "manual");
    assert_eq!(task.state, TaskState::Active);
    assert_eq!(task.options, DownloadOptions::default());

    // Drive to the hub terminal (J1's own observation channel) and
    // assert the rows agree with it.
    let hub_terminal = loop {
        match snapshots.recv().await {
            Ok(snapshot) if snapshot.run_id == run_id && snapshot.status.is_terminal() => {
                break snapshot
            }
            Ok(_) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                panic!("the engine channel closed before a terminal state")
            }
        }
    };
    assert!(hub_terminal.outcome.expect("outcome").register == "created");

    let run = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(run.task_id, task.id);
    assert_eq!(run.stats.total_items, 1);
    // The parse resolved the task's target.
    let task = harness.store.task(run.task_id).unwrap();
    let target = task.target.expect("the target resolved");
    assert_eq!(target.platform, "tpipe");
    assert_eq!(target.kind, TargetKind::SingleWork);
    assert_eq!(target.work_id.as_deref(), Some("w-001"));
    // The item completed inside the run.
    let items = harness.store.items_of_run(run_id).unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state, ItemState::Succeeded);
    assert_eq!(items[0].platform, "tpipe");
    assert_eq!(items[0].work_id, "w-001");
}

// ---------------------------------------------------------------------------
// Store gating (illegal transitions rejected at the persistence layer)
// ---------------------------------------------------------------------------

/// The store rejects illegal transitions with typed errors — the
/// persistence layer never silently overwrites a state (the model's
/// exhaustive tables are unit-tested in `task/model.rs`).
#[tokio::test]
async fn store_rejects_illegal_transitions() {
    let harness = harness("gating").await;
    let task_id = manual_task(&harness, "w-001").await;
    let run_id = harness.store.insert_run(task_id).expect("the run queues");

    // queued → succeeded skips the judgment: rejected.
    let skip = harness
        .store
        .transition_run(run_id, RunState::Succeeded)
        .expect_err("queued runs never jump to a terminal");
    assert!(
        matches!(skip, TaskModelError::IllegalTransition { .. }),
        "got {skip}"
    );
    // The run row is untouched.
    assert_eq!(harness.store.run(run_id).unwrap().state, RunState::Queued);

    // An item's terminal-to-terminal move: rejected.
    let item_id = harness
        .store
        .insert_item(run_id, "tpipe", "w-001")
        .expect("the item is discovered");
    let hop = harness
        .store
        .transition_item(item_id, ItemState::Succeeded, None)
        .expect_err("pending items never jump to succeeded");
    assert!(
        matches!(hop, TaskModelError::IllegalTransition { .. }),
        "got {hop}"
    );
    assert_eq!(
        harness.store.item(item_id).unwrap().state,
        ItemState::Pending
    );

    // Task toggles are gated too: active → active is not a transition.
    let echo = harness
        .store
        .set_task_state(task_id, TaskState::Active)
        .expect_err("a state must change");
    assert!(
        matches!(echo, TaskModelError::IllegalTransition { .. }),
        "got {echo}"
    );
    // The real toggles work both ways.
    harness
        .store
        .set_task_state(task_id, TaskState::Disabled)
        .expect("the user disables the task");
    assert_eq!(
        harness.store.task(task_id).unwrap().state,
        TaskState::Disabled
    );
    harness
        .store
        .set_task_state(task_id, TaskState::Active)
        .expect("the user re-enables the task");
    assert_eq!(
        harness.store.task(task_id).unwrap().state,
        TaskState::Active
    );

    // The judged terminal over items: the store's finish path only
    // applies the model's own judgment (§3.2's table) — a direct check
    // of the pure function this suite relies on.
    assert_eq!(
        judge_terminal(&[ItemState::Succeeded, ItemState::Skipped]),
        RunState::Succeeded
    );
    assert_eq!(
        judge_terminal(&[ItemState::Succeeded, ItemState::Failed]),
        RunState::Partial
    );
    assert_eq!(
        judge_terminal(&[ItemState::Rejected, ItemState::Failed]),
        RunState::Failed
    );
}

/// The §7 mapping's fourth table exists and round-trips (T 2.5 owns its
/// behavior — TSK-15: 游标只在 Run 终态时持久化).
#[tokio::test]
async fn incremental_cursor_table_round_trips() {
    let harness = harness("cursor").await;
    let task_id = manual_task(&harness, "w-001").await;
    assert_eq!(harness.store.cursor(task_id).unwrap(), None);
    harness
        .store
        .upsert_cursor(task_id, "1733241600")
        .expect("the cursor persists");
    assert_eq!(
        harness.store.cursor(task_id).unwrap().as_deref(),
        Some("1733241600")
    );
    harness
        .store
        .upsert_cursor(task_id, "1739999999")
        .expect("the cursor updates");
    assert_eq!(
        harness.store.cursor(task_id).unwrap().as_deref(),
        Some("1739999999")
    );
}

// ---------------------------------------------------------------------------
// T 2.7 — the cancel-late race's hub face + the display-name seeding
// ---------------------------------------------------------------------------

/// The cancel-late race's end-to-end face (T 2.1 review's numbered 1,
/// closed by T 2.7): a cancel that lands while the executor is past
/// its last cancellation checkpoint (gated in `fetching_meta`, the
/// flag observed at the next boundary — the same interleaving a cancel
/// during registration produces, one checkpoint earlier) leaves the
/// HUB's terminal row `failed{cancelled}` after the executor unwinds —
/// no ghost `done` flips it, and the store row stays `cancelled` (the
/// existing assertion). The hub-side sticky-terminal guard itself is
/// unit-pinned in `state.rs` (the exact settle-tail window — past the
/// last checkpoint, during registration — is milliseconds wide; the
/// hub is the shared choke point both paths write through, so the
/// guard's contract is the regression).
#[tokio::test]
async fn cancel_late_settle_keeps_the_cancelled_hub_face() {
    let harness = harness("cancel-late").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    let task_id = manual_task(&harness, "w-001").await;
    let SpawnOutcome::Started(run_id) = harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("the run starts")
    else {
        panic!("the spawn starts");
    };

    // Park the executor at the gated fetch (the item is fetching_meta;
    // the run is running) — the deterministic stand-in for "the
    // executor is mid-execution".
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let items = harness.store.items_of_run(run_id).unwrap();
        if items.len() == 1 && items[0].state == ItemState::FetchingMeta {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the item never reached fetching_meta"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // The cancel lands mid-execution (what a late cancel is): the store
    // row flips, the hub gets its terminal, the flag arms.
    harness
        .engine
        .cancel_run(run_id)
        .await
        .expect("the running run cancels");
    let hub_terminal = harness
        .engine
        .run_status(run_id)
        .expect("the hub retains the run");
    assert!(matches!(&hub_terminal.status,
        lumicatch_lib::core::acquisition::WorkStatus::Failed { code } if code == "cancelled"));

    // Release the executor: it observes the flag at the next boundary
    // and unwinds — the hub keeps the cancelled face (never a phase
    // flip, never a done ghost), and the store stays cancelled.
    gate.notify_one();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        // The executor's unwind is complete once the cancel flag row
        // leaves the engine's table (the spawned task's tail).
        let settled = harness
            .engine
            .run_status(run_id)
            .expect("the hub retains the run");
        let store_run = harness.store.run(run_id).unwrap();
        let flags_drained = {
            // The flags table is private; the observable proxy is the
            // hub terminal's stability across a sleep.
            matches!(&settled.status,
                lumicatch_lib::core::acquisition::WorkStatus::Failed { code } if code == "cancelled")
                && store_run.state == RunState::Cancelled
        };
        if flags_drained {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let after = harness
                .engine
                .run_status(run_id)
                .expect("the hub retains the run");
            let store_after = harness.store.run(run_id).unwrap();
            assert!(
                matches!(&after.status,
                lumicatch_lib::core::acquisition::WorkStatus::Failed { code } if code == "cancelled"),
                "the cancelled hub terminal is sticky across the executor's unwind (got {:?})",
                after.status
            );
            assert_eq!(store_after.state, RunState::Cancelled);
            return;
        }
        assert!(Instant::now() < deadline, "the unwind never settled");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The display-name seeding (T 2.7, 挂账 1): the creation moment threads
/// the name into the task row; the spawn re-seeds the hub snapshot from
/// it (the progress surfaces' run rows), and the task center's joined
/// facts carry it (the `/tasks` row title) — with the fallback chain
/// (reference → source url) for unnamed tasks.
#[tokio::test]
async fn display_name_seeds_the_task_row_and_hub_snapshot() {
    let harness = harness("display-name").await;
    harness.adapter.set("w-001", WorkBehavior::Serve);

    // The J1 flow's shape: the preview card's title rides the start.
    let run_id = harness
        .engine
        .start_single_work("tpipe://work/w-001", None, Some("任务模型作品".to_owned()))
        .await
        .expect("the run starts");
    let seeded = harness
        .engine
        .run_status(run_id)
        .expect("the hub retains the run");
    assert_eq!(seeded.display_name.as_deref(), Some("任务模型作品"));

    // The task row carries it; the task center's joined facts answer it
    // with the target facts (the kind resolved by the run's parse —
    // await the terminal so the resolution has landed).
    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.total_items, 1);
    let task_id = harness.store.run(run_id).unwrap().task_id;
    let task = harness.store.task(task_id).unwrap();
    assert_eq!(task.display_name.as_deref(), Some("任务模型作品"));
    let (run, facts) = harness.engine.task_run_row(run_id).await.unwrap().unwrap();
    assert_eq!(run.id, run_id);
    assert_eq!(facts.display_name.as_deref(), Some("任务模型作品"));
    assert_eq!(facts.target_kind.as_deref(), Some("single_work"));
    assert_eq!(facts.platform.as_deref(), Some("tpipe"));
    assert_eq!(facts.reference.as_deref(), Some("w-001"));

    // An unnamed task (the pre-column stance) falls back through the
    // reference to the source url — the row title never renders blank.
    let task_id_2 = harness
        .engine
        .create_manual_task("tpipe://work/w-002", &DownloadOptions::default(), None)
        .await
        .unwrap();
    let SpawnOutcome::Started(run_id_2) = harness.engine.spawn_run(task_id_2).await.unwrap() else {
        panic!("the second spawn starts");
    };
    let (_, facts_2) = harness
        .engine
        .task_run_row(run_id_2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(facts_2.display_name, None);
    // w-002's parse never ran yet (the executor may not have parsed) —
    // the reference may or may not be resolved; the source url is the
    // last resort either way. Assert the chain's invariant instead: the
    // row's title resolution lands on a non-empty string.
    let title = facts_2
        .display_name
        .clone()
        .or_else(|| facts_2.reference.clone())
        .unwrap_or_else(|| facts_2.source_url.clone());
    assert!(!title.is_empty());

    // The hub row keeps the seeded name through the terminal.
    let hub_after = harness
        .engine
        .run_status(run_id)
        .expect("the hub retains the run");
    assert_eq!(hub_after.display_name.as_deref(), Some("任务模型作品"));
}

/// The task center's listing query (T 2.7): newest first, the task
/// facts joined per run, the stats riding the run rows.
#[tokio::test]
async fn task_center_listing_is_newest_first_with_joined_facts() {
    let harness = harness("listing-query").await;
    harness.adapter.set("w-001", WorkBehavior::Serve);
    let task_id = manual_task(&harness, "w-001").await;
    let SpawnOutcome::Started(first) = harness.engine.spawn_run(task_id).await.unwrap() else {
        panic!("the first spawn starts");
    };
    await_run_state(&harness, first, RunState::Succeeded).await;
    let SpawnOutcome::Started(second) = harness.engine.spawn_run(task_id).await.unwrap() else {
        panic!("the second spawn starts");
    };
    await_run_state(&harness, second, RunState::Succeeded).await;

    let rows = harness.engine.task_run_rows(10).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0.id, second, "newest first");
    assert_eq!(rows[1].0.id, first);
    assert_eq!(rows[0].1.task_id, task_id);
    // Both runs share the task's facts (the idempotent re-execution:
    // the second run's items all skipped).
    assert_eq!(rows[0].0.stats.skipped, 1);
    assert_eq!(rows[1].0.stats.succeeded, 1);
}
