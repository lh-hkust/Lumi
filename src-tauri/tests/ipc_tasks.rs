//! IPC-level tests for the task center surface (T 2.7): the
//! `list_task_runs` / `get_task_run` / `task_run_items` query trio and
//! the `retry_task_item` / `cancel_task_run` action pair, driven by a
//! mock platform over the real engine — the delivery workflow's L2/L3
//! lanes, fully offline (the `ipc_batch_listing` suite's pattern:
//! direct call against tauri's mock runtime, no WebView involved).
//!
//! The mock platform (`tq://`) extends the `task_model` suite's shape:
//! a per-work behavior table (serve / paid / network-fail / gated
//! fetch) plus a listing page — so the run a create starts walks the
//! real chain (loopback media server, real downloader, real
//! registration), and the retry/cancel commands drive the real engine
//! primitives.
//!
//! Pinned here (see each test's doc):
//!
//! * the row DTO — the display name chain (挂账 1), the mode/platform
//!   badges, the state/stats projection, the live phase merge, and the
//!   newest-first listing;
//! * the item DTO — the expanded detail's states, codes, and attempt
//!   counts;
//! * FR-SC-01-A2 through the IPC — the retry command reopens the
//!   original run (no new run row), the stats follow, and the refusal
//!   answers `task_state_changed`;
//! * the cancel pair — the running run cancels through the command,
//!   and the queued-run rejection (the state machine's own edge)
//!   surfaces the readable action-level code.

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
use lumicatch_lib::core::acquisition::task::{ItemState, RunState, SpawnOutcome, TaskModelStore};
use lumicatch_lib::core::acquisition::{DownloadOptions, OptionsSource, WorkEngine};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AuthorId, AuthorMeta, CapabilityFlags, ListRequest, MediaKind,
    MediaResource, PageBatch, PageCursor, ParsedTarget, PlatformAdapter, PlatformId, TargetKind,
    TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use lumicatch_lib::ui::tasks::{
    cancel_task_run, get_task_run, list_task_runs, retry_task_item, task_run_items,
};
use tauri::Manager;

// ---------------------------------------------------------------------------
// The mock platform
// ---------------------------------------------------------------------------

/// The mock platform's id.
const PLATFORM_TQ: PlatformId = PlatformId::new("tq");

/// What the adapter does with one work id (the `task_model` suite's
/// table, plus a listing shape for the batch runs).
#[derive(Clone)]
enum WorkBehavior {
    /// Serve a normal video work (the media URL on the loopback server).
    Serve,
    /// Fail with a retryable network error (failed, retryable).
    Network,
    /// Hold the fetch until the gate fires, then serve.
    Gate(Arc<tokio::sync::Notify>),
}

/// The mock adapter: per-work behaviors behind a shared table.
struct TaskCenterAdapter {
    base: String,
    behaviors: Arc<Mutex<HashMap<String, WorkBehavior>>>,
}

impl TaskCenterAdapter {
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
impl PlatformAdapter for TaskCenterAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM_TQ
    }

    fn capabilities(&self) -> &CapabilityFlags {
        static CAPS: std::sync::OnceLock<CapabilityFlags> = std::sync::OnceLock::new();
        CAPS.get_or_init(|| CapabilityFlags {
            supports_single_work: true,
            supports_author_posts: true,
            supports_likes: true,
            supports_collections: true,
            ..CapabilityFlags::default()
        })
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("tq://")
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        let path = url.strip_prefix("tq://").unwrap_or_default();
        let (kind, id) = match path.split_once('/') {
            Some((kind, id)) if !id.is_empty() => (kind, id),
            _ => {
                return Err(AdapterError::UnsupportedLink {
                    url: url.to_owned(),
                })
            }
        };
        match kind {
            "work" => Ok(ParsedTarget {
                platform: PLATFORM_TQ,
                kind: TargetKind::SingleWork,
                reference: TargetRef::Work {
                    work_id: WorkId::new(id),
                },
            }),
            "author" => Ok(ParsedTarget {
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
            WorkBehavior::Network => Err(AdapterError::Network {
                platform: PLATFORM_TQ,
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
        _cursor: Option<PageCursor>,
        _session: Option<&lumicatch_lib::platform::AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // One page of two works per listing — the create's run walks
        // them for real (the behavior table drives each item's fate).
        let prefix = target
            .author_id
            .as_ref()
            .map(|author| format!("list-{}", author.as_str()))
            .unwrap_or_else(|| "list".to_owned());
        Ok(PageBatch {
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
            "lumicatch-t27-{}-{}-{}",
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
    app: tauri::App<tauri::test::MockRuntime>,
    store: Arc<TaskModelStore>,
    adapter: Arc<TaskCenterAdapter>,
    _server: common::MockHttpServer,
    _tmp: TempDir,
}

/// Builds the harness: loopback media server, the mock platform, the
/// real downloader/library/task-store collaborators, one managed
/// engine.
async fn harness(label: &str) -> Harness {
    let server = common::MockHttpServer::start(vec![common::MockRoute {
        path: "/video.mp4",
        behavior: common::Behavior::Serve {
            body: Arc::new(common::body(256 * 1024)),
        },
    }])
    .await;
    let adapter = Arc::new(TaskCenterAdapter {
        base: server.url(""),
        behaviors: Arc::new(Mutex::new(HashMap::new())),
    });
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(TaskCenterAdapter {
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
        Arc::clone(&library),
        Arc::new(FixedSource),
        Arc::clone(&store),
    ));
    let app = tauri::test::mock_app();
    app.manage(engine);
    // T 4.6 (FR-SH-09, the matrix's retry row): the retry gate reads the
    // item's own task through the store — the store is managed state for
    // it (the same registration the app wiring performs).
    app.manage(Arc::clone(&store));
    Harness {
        app,
        store,
        adapter,
        _server: server,
        _tmp: tmp,
    }
}

/// Waits (bounded, off any async context) for a run to reach a state,
/// then returns its record.
fn await_run_state(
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
        std::thread::sleep(Duration::from_millis(10));
    }
}

// ---------------------------------------------------------------------------
// The row DTO
// ---------------------------------------------------------------------------

/// The row DTO's shape (J2 step 5's 作业行 data): the display name
/// chain (挂账 1 — the seeded name first, the reference fallback for
/// unnamed rows), the mode/platform badges, the state and the stats
/// projection, the live phase merge, and the timestamps. The listing is
/// newest-first.
#[test]
fn ipc_list_task_runs_answers_the_row_dto() {
    let run = tauri::async_runtime::block_on(async {
        let harness = harness("row-dto").await;
        // A named J1 run (the display name threaded from the card).
        let named = lumicatch_lib::ui::acquisition::start_single_work(
            harness.app.handle().clone(),
            "tq://work/w-001".to_owned(),
            None,
            Some("示例作品标题".to_owned()),
        )
        .await
        .expect("the named run starts");
        // An unnamed J2 run over the listing (no display name passed —
        // the reference fallback exercises).
        let list_start = lumicatch_lib::ui::acquisition::create_list_task(
            harness.app.handle().clone(),
            "tq://author/author-9".to_owned(),
            "author_likes".to_owned(),
            None,
            None,
        )
        .await
        .expect("the listing run starts");
        let (named, list_start, harness) = (named, list_start, harness);
        await_run_state(&harness, named, RunState::Succeeded);
        await_run_state(&harness, list_start.run_id, RunState::Succeeded);
        (named, list_start, harness)
    });

    let (named, list_start, harness) = run;
    let rows = tauri::async_runtime::block_on(async {
        list_task_runs(harness.app.handle().clone())
            .await
            .expect("the listing answers")
    });
    assert_eq!(rows.len(), 2);
    // Newest first: the listing run (created second) leads.
    assert_eq!(rows[0].run_id, list_start.run_id);
    assert_eq!(rows[1].run_id, named);

    // The named row: the display name, the single-work mode, the live
    // phase merged from the hub (terminal done), the stats.
    let row = &rows[1];
    assert_eq!(row.title, "示例作品标题");
    assert_eq!(row.mode.as_deref(), Some("single_work"));
    assert_eq!(row.platform.as_deref(), Some("tq"));
    assert_eq!(row.state, "succeeded");
    assert_eq!(row.stats.discovered, 1);
    assert_eq!(row.stats.completed, 1);
    assert_eq!(row.stats.skipped, 0);
    assert!(row.failure_code.is_none());
    assert!(!row.queued_at.is_empty());
    assert!(row.started_at.is_some());
    assert!(row.finished_at.is_some());
    // The terminal row's live phase is the hub's terminal face.
    assert!(matches!(
        row.live,
        Some(lumicatch_lib::core::acquisition::WorkStatus::Done { .. })
    ));

    // The unnamed listing row: the fallback chain lands on the target
    // reference (the author id the engine knew at spawn), the mode the
    // J2 tab selected (likes), and the two-item stats.
    let row = &rows[0];
    assert_eq!(row.title, "author-9");
    assert_eq!(row.mode.as_deref(), Some("author_likes"));
    assert_eq!(row.stats.discovered, 2);
    assert_eq!(row.stats.completed, 2);
}

/// The single-row refresh (`get_task_run`): the same DTO for one id,
/// and `null` for an unknown one (the bridge drops aged-out rows).
#[test]
fn ipc_get_task_run_answers_one_row_or_null() {
    tauri::async_runtime::block_on(async {
        let harness = harness("get-row").await;
        let start = lumicatch_lib::ui::acquisition::start_single_work(
            harness.app.handle().clone(),
            "tq://work/w-001".to_owned(),
            None,
            None,
        )
        .await
        .expect("the run starts");
        await_run_state(&harness, start, RunState::Succeeded);

        let row = get_task_run(harness.app.handle().clone(), start)
            .await
            .expect("the row reads")
            .expect("the run is known");
        assert_eq!(row.run_id, start);
        assert_eq!(row.state, "succeeded");
        // The unnamed row's title falls back to the work reference.
        assert_eq!(row.title, "w-001");

        let missing = get_task_run(harness.app.handle().clone(), 99_999)
            .await
            .expect("the unknown id is not an error");
        assert!(missing.is_none());
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

// ---------------------------------------------------------------------------
// The item DTO + the retry action (FR-SC-01-A2 through the IPC)
// ---------------------------------------------------------------------------

/// A failed run's items answer the detail DTO (states, codes, attempt
/// counts), and the retry command reopens the ORIGINAL run — no new
/// run row (重试不新建 Run), the stats follow, and the row's
/// state/counters refresh through the query surface.
#[test]
fn ipc_retry_task_item_retries_in_the_original_run() {
    tauri::async_runtime::block_on(async {
        let harness = harness("retry").await;
        // One listing whose first work fails retryably, the second
        // serves — the run judges `partial`.
        harness
            .adapter
            .set("list-author-1-1", WorkBehavior::Network);
        let start = lumicatch_lib::ui::acquisition::create_list_task(
            harness.app.handle().clone(),
            "tq://author/author-1".to_owned(),
            "author_posts".to_owned(),
            None,
            Some("示例作者".to_owned()),
        )
        .await
        .expect("the listing run starts");
        await_run_state(&harness, start.run_id, RunState::Partial);

        let items = task_run_items(harness.app.handle().clone(), start.run_id)
            .await
            .expect("the items read");
        assert_eq!(items.len(), 2);
        let failed = items
            .iter()
            .find(|item| item.state == "failed")
            .expect("the network item failed");
        assert_eq!(failed.failure_code.as_deref(), Some("network"));
        assert_eq!(failed.attempt_count, 0);
        let succeeded = items
            .iter()
            .find(|item| item.state == "succeeded")
            .expect("the second item succeeded");

        // The partial row carries the judged failure code and the
        // stats (one completed, one failed).
        let row = get_task_run(harness.app.handle().clone(), start.run_id)
            .await
            .expect("the row reads")
            .expect("the run is known");
        assert_eq!(row.state, "partial");
        assert_eq!(row.failure_code.as_deref(), Some("network"));
        assert_eq!(row.stats.completed, 1);
        assert_eq!(row.stats.failed, 1);

        // The platform recovers; the retry command reopens the run.
        harness.adapter.set("list-author-1-1", WorkBehavior::Serve);
        let _ = succeeded;
        let reopened = retry_task_item(harness.app.handle().clone(), failed.item_id)
            .await
            .expect("the retry reopens the run");
        assert_eq!(reopened, start.run_id, "FR-SC-01-A2: no new run row");
        // One task, one run — the history did not grow.
        assert_eq!(harness.store.runs_of_task(start.task_id).unwrap().len(), 1);

        // The retried item heals inside the original run; the row's
        // stats follow through the query surface.
        let terminal = await_run_state(&harness, start.run_id, RunState::Succeeded);
        assert_eq!(terminal.stats.succeeded, 2);
        assert_eq!(terminal.stats.failed, 0);
        assert_eq!(terminal.stats.retries, 1, "the backjump counted");
        let row = get_task_run(harness.app.handle().clone(), start.run_id)
            .await
            .expect("the row reads")
            .expect("the run is known");
        assert_eq!(row.state, "succeeded");
        assert_eq!(row.stats.completed, 2);
        assert_eq!(row.stats.retries, 1);
        assert_eq!(row.title, "示例作者");
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// The retry refusal is readable: a succeeded item's retry (nothing
/// failed to retry) answers the action-level `task_state_changed`
/// code — the row's inline notice stays i18n-mappable.
#[test]
fn ipc_retry_task_item_refusal_is_a_readable_code() {
    tauri::async_runtime::block_on(async {
        let harness = harness("retry-refused").await;
        let start = lumicatch_lib::ui::acquisition::start_single_work(
            harness.app.handle().clone(),
            "tq://work/w-001".to_owned(),
            None,
            None,
        )
        .await
        .expect("the run starts");
        await_run_state(&harness, start, RunState::Succeeded);
        let items = task_run_items(harness.app.handle().clone(), start)
            .await
            .expect("the items read");
        let refused = retry_task_item(harness.app.handle().clone(), items[0].item_id)
            .await
            .expect_err("a succeeded item never retries");
        assert_eq!(refused.code, "task_state_changed");
        assert!(!refused.message.is_empty(), "the log side keeps the detail");
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

// ---------------------------------------------------------------------------
// The cancel action
// ---------------------------------------------------------------------------

/// The cancel pair through the IPC: a running run cancels (the store
/// row flips, the hub face stays cancelled — the T 2.1 late-race
/// guard's end-to-end face), and a second cancel on the now-terminal
/// run answers the readable action-level code (the state machine's own
/// rejection).
#[test]
fn ipc_cancel_task_run_cancels_and_rejects_readably() {
    tauri::async_runtime::block_on(async {
        let harness = harness("cancel").await;
        let gate = Arc::new(tokio::sync::Notify::new());
        harness
            .adapter
            .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
        let start = lumicatch_lib::ui::acquisition::start_single_work(
            harness.app.handle().clone(),
            "tq://work/w-001".to_owned(),
            None,
            None,
        )
        .await
        .expect("the run starts");

        // Wait until the run is definitively running (the item parked
        // at the gated fetch).
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let items = harness.store.items_of_run(start).unwrap();
            if items.len() == 1 && items[0].state == ItemState::FetchingMeta {
                break;
            }
            assert!(Instant::now() < deadline, "the item never parked");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        cancel_task_run(harness.app.handle().clone(), start)
            .await
            .expect("the running run cancels");
        assert_eq!(harness.store.run(start).unwrap().state, RunState::Cancelled);

        // Release the executor: it unwinds — the hub face stays
        // cancelled (the sticky-terminal guard, no done ghost).
        gate.notify_one();
        tokio::time::sleep(Duration::from_millis(250)).await;
        let row = get_task_run(harness.app.handle().clone(), start)
            .await
            .expect("the row reads")
            .expect("the run is known");
        assert_eq!(row.state, "cancelled");
        let hub = harness
            .app
            .state::<Arc<WorkEngine>>()
            .run_status(start)
            .expect("the hub retains the run");
        assert!(
            matches!(&hub.status,
                lumicatch_lib::core::acquisition::WorkStatus::Failed { code }
                    if code == "cancelled"),
            "the cancelled hub face is sticky (got {:?})",
            hub.status
        );

        // The second cancel (a terminal run) is the state machine's
        // own rejection — the readable action-level code.
        let refused = cancel_task_run(harness.app.handle().clone(), start)
            .await
            .expect_err("terminal runs cannot cancel");
        assert_eq!(refused.code, "task_state_changed");

        // The cancelled task re-executes with a fresh run (the mutex
        // dissolved with the terminal state).
        harness.adapter.set("w-001", WorkBehavior::Serve);
        let respawn = harness
            .app
            .state::<Arc<WorkEngine>>()
            .spawn_run(harness.store.run(start).unwrap().task_id)
            .await
            .expect("the re-execution starts");
        assert!(matches!(respawn, SpawnOutcome::Started(_)));
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// The queued-run rejection (the UX's disabled+hint case's engine
/// truth): a run parked on the concurrency gate is `queued`, and its
/// cancel is refused by the state machine (`queued → cancelled` is not
/// an edge) with the readable code — the gate-queued run reaches
/// running first and cancels there.
#[test]
fn ipc_cancel_task_run_rejects_a_queued_run() {
    tauri::async_runtime::block_on(async {
        let harness = harness("cancel-queued").await;
        let engine = Arc::clone(harness.app.state::<Arc<WorkEngine>>().inner());
        // Shrink the gate to one permit and park a holder on it: the
        // second run stays `queued` behind the holder.
        engine.set_concurrency(1).expect("the gate shrinks");
        let holder = Arc::new(tokio::sync::Notify::new());
        harness
            .adapter
            .set("w-holder", WorkBehavior::Gate(Arc::clone(&holder)));
        let first = lumicatch_lib::ui::acquisition::start_single_work(
            harness.app.handle().clone(),
            "tq://work/w-holder".to_owned(),
            None,
            None,
        )
        .await
        .expect("the holder starts");
        // Wait until the holder is running (parked at its gated fetch —
        // it holds the one permit).
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if harness.store.run(first).unwrap().state == RunState::Running {
                break;
            }
            assert!(Instant::now() < deadline, "the holder never started");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let second = lumicatch_lib::ui::acquisition::start_single_work(
            harness.app.handle().clone(),
            "tq://work/w-001".to_owned(),
            None,
            None,
        )
        .await
        .expect("the second run enqueues");
        // The second run is queued behind the holder.
        assert_eq!(harness.store.run(second).unwrap().state, RunState::Queued);

        // The queued cancel is the state machine's rejection — the
        // readable code (the page's disabled+hint is the UX half).
        let refused = cancel_task_run(harness.app.handle().clone(), second)
            .await
            .expect_err("queued runs cancel at running, not before");
        assert_eq!(refused.code, "task_state_changed");
        assert_eq!(harness.store.run(second).unwrap().state, RunState::Queued);

        // Cleanup: release the holder so the queued run proceeds and
        // the harness drops without a parked task.
        holder.notify_one();
        await_run_state(&harness, first, RunState::Succeeded);
        await_run_state(&harness, second, RunState::Succeeded);
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}
