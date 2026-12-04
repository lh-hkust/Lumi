//! Crash-recovery integration suite (T 2.4 / TSK-17, TSK-18): the
//! startup sweep's behavior against a **file-backed** SQLite database
//! and a real library root, with the "process was killed" moments
//! simulated in-process.
//!
//! # The kill simulation (进程内优先, per the phase's test strategy)
//!
//! The zombie state is what a crash leaves on disk — run rows frozen
//! mid-state-machine, a `.part` holding a byte prefix. This suite
//! reaches it two ways:
//!
//! * **Live phases** (`fetching_meta`, `downloading`) — the real engine
//!   runs a real executor against a gated adapter (a fetch that never
//!   returns) or a trickling media server (a body that sends one burst
//!   then stalls). The executor is *logically dead* from the moment the
//!   state is reached: nothing it holds can write again (the gate never
//!   fires, the trickle never sends), and the runtime dropping the task
//!   at test end is the in-process kill. The "restart" is a fresh
//!   engine + fresh store connection over the same database file —
//!   exactly what the app wiring does at launch, including calling
//!   [`WorkEngine::recover_interrupted_state`] before anything else can
//!   touch the store.
//! * **Narrow windows** (`queued`, `pending`, `finishing`) — the real
//!   crash windows are statements apart (insert-then-die, judge-midway),
//!   so the suite constructs them through the store's own public gated
//!   transitions — the same writes the executor would have made before
//!   dying. The sweep cannot tell the difference: it reads rows, not
//!   history.
//!
//! # What is asserted (the phase's acceptance)
//!
//! * kill at each phase → the run reads `failed{interrupted}` after the
//!   sweep, its non-terminal items land in the retryable `failed` bucket,
//!   terminal items keep their state;
//! * no `.part` residue under the library root after the sweep;
//! * the task re-triggers (`spawn_run` answers `Started`, not
//!   `Coalesced` onto the zombie — TSK-02's mutex dissolved with the
//!   terminal state);
//! * the cursor is untouched (T 2.5's boundary: 启动清扫不得推进/清除游标);
//! * FR-DL-02-A3 (T 2.5): a **batch listing** run crashes mid-walk —
//!   one item registered, the walk parked on a gated meta fetch — so
//!   no cursor exists when the restart's sweep closes the zombie
//!   (TSK-15: the watermark only ever persists behind the live
//!   executor's landed judgment; 游标未推进);
//! * TSK-18 (文件级续传, in-Item): a single-file download whose stream
//!   breaks lands the item `failed` with the `.part` prefix intact, and
//!   the item-level retry resumes with `Range: bytes=<prefix>-` — the
//!   final file is byte-identical to a one-shot download and the server
//!   never re-sends the prefix.
//! * the two T 2.1 review minors: the reopen race's typed
//!   `TaskMutexViolation` mapping and the terminal-stamp clear on
//!   reopen.
//!
//! The loopback mock HTTP server (tests/common) already speaks Range
//! (200/206/416 with `Content-Range`), so no mock extension was needed
//! — the recorded request log is the Range assertion.

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lumicatch_lib::core::acquisition::task::{ItemState, RunState, SpawnOutcome, TaskModelError};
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
// The mock platform ("crash://")
// ---------------------------------------------------------------------------

/// The mock platform's id.
const PLATFORM_CRASH: PlatformId = PlatformId::new("crash");

/// What the adapter does with one work id. The `media_path` on `Serve`
/// is what makes the TSK-18 story possible with immutable mock routes:
/// the media URL is re-fetched on every item execution, so flipping the
/// path between executions models a mirror rotation (PCDN URLs rotate
/// per API call in the real world) while the `.part` on disk carries
/// the resume.
#[derive(Clone)]
enum CrashBehavior {
    /// Serve the work; the single video resource points at `media_path`
    /// on the shared mock HTTP server.
    Serve {
        /// The route path the media URL points at.
        media_path: &'static str,
    },
    /// Hold the fetch until released — the deterministic
    /// killed-while-fetching control. The tests never release it: the
    /// executor is logically dead the moment it parks here.
    Gate(Arc<Notify>),
}

impl CrashBehavior {
    /// The default fixture: serve from the healthy route.
    const SERVE_FULL: CrashBehavior = CrashBehavior::Serve {
        media_path: "/full.mp4",
    };
}

/// One programmed listing page: the works' (id, publish time) pairs.
type ListingPage = Vec<(String, i64)>;

/// The mock adapter: per-work behaviors behind a shared table the tests
/// flip at will (the task-model suite's pattern), plus a one-page
/// listing table (T 2.5's FR-DL-02-A3 batch-crash scenario: the
/// walk's discovery source).
struct CrashAdapter {
    base: String,
    behaviors: Arc<Mutex<HashMap<String, CrashBehavior>>>,
    /// One programmed listing page per author id (T 2.5's A3 fixture).
    listings: Arc<Mutex<HashMap<String, ListingPage>>>,
    capabilities: CapabilityFlags,
}

impl CrashAdapter {
    /// The adapter over the mock HTTP server's base URL.
    fn new(base: String) -> Self {
        Self {
            base,
            behaviors: Arc::new(Mutex::new(HashMap::new())),
            listings: Arc::new(Mutex::new(HashMap::new())),
            capabilities: CapabilityFlags {
                supports_single_work: true,
                supports_author_posts: true,
                ..CapabilityFlags::default()
            },
        }
    }

    /// Sets one work id's behavior (the fixture table).
    fn set(&self, work_id: &str, behavior: CrashBehavior) {
        self.behaviors
            .lock()
            .expect("behavior table lock")
            .insert(work_id.to_owned(), behavior);
    }

    /// Programs one author's listing page (the single page the walk
    /// fetches; no continuation cursor).
    fn program_listing(&self, author: &str, works: ListingPage) {
        self.listings
            .lock()
            .expect("listing table lock")
            .insert(author.to_owned(), works);
    }

    /// The work's metadata: one 720p video resource at the behavior's
    /// media path.
    fn meta(&self, work_id: &str, media_path: &str) -> WorkMeta {
        WorkMeta {
            platform: PLATFORM_CRASH,
            work_id: WorkId::new(work_id),
            work_type: WorkType::Video,
            author: AuthorMeta {
                author_id: AuthorId::new("author-1"),
                nickname: "崩溃作者".to_owned(),
                avatar_url: None,
                bio: None,
            },
            title: Some("崩溃恢复作品".to_owned()),
            description: None,
            cover_url: None,
            published_at: Some(1_733_241_600),
            media: vec![MediaResource {
                kind: MediaKind::Video,
                url: format!("{}{}", self.base, media_path),
                quality: Some("720p".to_owned()),
                position: None,
                watermarked: false,
            }],
            raw_json: None,
        }
    }
}

#[async_trait]
impl PlatformAdapter for CrashAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM_CRASH
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("crash://")
    }

    async fn parse_url(
        &self,
        url: &str,
    ) -> Result<lumicatch_lib::platform::ParsedTarget, AdapterError> {
        // 作者主页 (T 2.5's A3 batch fixture): the listing journey's
        // parse shape.
        if let Some(id) = url.strip_prefix("crash://author/") {
            return Ok(lumicatch_lib::platform::ParsedTarget {
                platform: PLATFORM_CRASH,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Author {
                    author_id: AuthorId::new(id),
                },
            });
        }
        let id =
            url.strip_prefix("crash://work/")
                .ok_or_else(|| AdapterError::UnsupportedLink {
                    url: url.to_owned(),
                })?;
        Ok(lumicatch_lib::platform::ParsedTarget {
            platform: PLATFORM_CRASH,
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
            .unwrap_or(CrashBehavior::SERVE_FULL);
        match behavior {
            CrashBehavior::Serve { media_path } => Ok(self.meta(work_id.as_str(), media_path)),
            CrashBehavior::Gate(gate) => {
                gate.notified().await;
                Ok(self.meta(work_id.as_str(), "/full.mp4"))
            }
        }
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<lumicatch_lib::platform::PageCursor>,
        _session: Option<&lumicatch_lib::platform::AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // The programmed one-page listing (the A3 fixture's source);
        // an unprogrammed author is an empty listing.
        let author = match &target.author_id {
            Some(author_id) => author_id.as_str().to_owned(),
            None => String::new(),
        };
        let works = self
            .listings
            .lock()
            .expect("listing table lock")
            .get(&author)
            .cloned()
            .unwrap_or_default();
        Ok(PageBatch {
            items: works
                .into_iter()
                .map(|(work_id, published_at)| {
                    let mut meta = self.meta(&work_id, "/full.mp4");
                    meta.published_at = Some(published_at);
                    meta
                })
                .collect(),
            next_cursor: None,
        })
    }
}

// ---------------------------------------------------------------------------
// The crash world: file-backed DB + library root + mock server
// ---------------------------------------------------------------------------

/// Unique temporary directory plus recursive cleanup guard.
struct TempDir {
    path: PathBuf,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A per-launch nonce (the process's start time, captured once): the
/// temp dir name carries pid **and launch**, because Windows reuses
/// pids aggressively across short-lived test processes while the
/// best-effort cleanup below leaks dirs whose gated executors still
/// hold handles — two concurrently-testing checkouts sharing %TEMP%
/// could otherwise collide through a reused pid (one checkout's
/// leftover database opening inside the other's world: the schema
/// guard fails as `SchemaNewerThanBuild`, or a stale row set flips a
/// count). Observed live while the T 2.7 worktree's suite ran beside
/// this one.
fn launch_nonce() -> u128 {
    static NONCE: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    *NONCE.get_or_init(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_nanos())
            .unwrap_or_default()
    })
}

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-t24-{}-{}-{:x}-{}",
            label,
            std::process::id(),
            launch_nonce(),
            unique
        ));
        fs::create_dir_all(&path).expect("create the temp world root");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Best effort: a still-hung zombie executor may hold a handle;
        // the leftover (if any) lives in %TEMP% and is the OS's to reap.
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

/// The shared crash world: one mock HTTP server, one behavior table,
/// one file-backed database, one library root. Each "restart" builds a
/// fresh engine over the same durable state (new connections — WAL —
/// new hub, no in-flight runs: exactly the process's view at launch).
struct CrashWorld {
    server: common::MockHttpServer,
    adapter: Arc<CrashAdapter>,
    db_path: PathBuf,
    library_root: PathBuf,
    _tmp: TempDir,
}

impl CrashWorld {
    /// The standard world: a healthy `/full.mp4` route serving the
    /// fixture body.
    async fn new(label: &str) -> Self {
        Self::with_routes(
            label,
            vec![common::MockRoute {
                path: "/full.mp4",
                behavior: common::Behavior::Serve {
                    body: Arc::new(common::body(256 * 1024)),
                },
            }],
        )
        .await
    }

    /// A world with caller-chosen routes.
    async fn with_routes(label: &str, routes: Vec<common::MockRoute>) -> Self {
        let server = common::MockHttpServer::start(routes).await;
        let adapter = Arc::new(CrashAdapter::new(server.url("")));
        let tmp = TempDir::new(label);
        Self {
            server,
            adapter,
            db_path: tmp.path.join("lumicatch.db"),
            library_root: tmp.path.join("library"),
            _tmp: tmp,
        }
    }

    /// A fresh engine (and its task-model store) over the shared
    /// database file and library root — the "restart": the new engine
    /// sees the durable rows and an empty hub, which is precisely the
    /// state the app wiring's startup sweep runs against.
    fn engine(
        &self,
    ) -> (
        Arc<WorkEngine>,
        Arc<lumicatch_lib::core::acquisition::TaskModelStore>,
    ) {
        let mut registry = AdapterRegistry::new();
        registry.register(Box::new(CrashAdapter {
            base: self.adapter.base.clone(),
            behaviors: Arc::clone(&self.adapter.behaviors),
            listings: Arc::clone(&self.adapter.listings),
            capabilities: self.adapter.capabilities,
        }));
        let downloader = StreamingDownloader::with_client(
            common::loopback_client(),
            DownloaderConfig::default(),
        );
        let library = Arc::new(
            LibraryStore::new(
                Database::open(&self.db_path).expect("the file-backed library db opens"),
                self.library_root.clone(),
            )
            .expect("the fixture library store opens"),
        );
        let store = Arc::new(lumicatch_lib::core::acquisition::TaskModelStore::new(
            Database::open(&self.db_path).expect("the file-backed task db opens"),
        ));
        let engine = Arc::new(WorkEngine::new(
            Arc::new(registry),
            Arc::new(downloader),
            Arc::clone(&library),
            Arc::new(FixedSource),
            Arc::clone(&store),
        ));
        (engine, store)
    }

    /// A manual task over `crash://work/<id>` with the default options.
    async fn manual_task(&self, engine: &WorkEngine, work_id: &str) -> i64 {
        engine
            .create_manual_task(
                &format!("crash://work/{work_id}"),
                &DownloadOptions::default(),
                None,
            )
            .await
            .expect("the manual task persists")
    }

    /// The library root (the `.part` assertions walk it).
    fn root(&self) -> &Path {
        &self.library_root
    }
}

// ---------------------------------------------------------------------------
// Polling and inspection helpers
// ---------------------------------------------------------------------------

/// Waits (bounded) for the run's single item to reach `want`, then
/// returns its record.
async fn await_item_state(
    store: &lumicatch_lib::core::acquisition::TaskModelStore,
    run_id: u64,
    want: ItemState,
) -> lumicatch_lib::core::acquisition::task::ItemRecord {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let items = store.items_of_run(run_id).expect("the items load");
        if let [item] = items.as_slice() {
            if item.state == want {
                return item.clone();
            }
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id}'s item never reached {want:?} (currently {items:?})"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Waits (bounded) for a `.part` file under the library root to hold at
/// least `minimum` bytes, then returns its path — the on-disk evidence
/// a downloading run leaves before the kill.
async fn await_part_bytes(root: &Path, minimum: u64) -> PathBuf {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(part) = find_part_files(root).first() {
            let len = fs::metadata(part).map(|meta| meta.len()).unwrap_or(0);
            if len >= minimum {
                return part.clone();
            }
        }
        assert!(
            Instant::now() < deadline,
            "no .part under {} reached {minimum} bytes",
            root.display()
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Every `*.part` file under `root`, recursively (the test-side twin of
/// the sweep's walker — an independent implementation so the assertion
/// is not the code under test echoing itself).
fn find_part_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    walk_files(root, &mut |path| {
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(".part"))
        {
            found.push(path.to_path_buf());
        }
    });
    found
}

/// Every file under `root` whose name ends with `ext` (e.g. the
/// finished `.mp4`).
fn find_files_by_ext(root: &Path, ext: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    walk_files(root, &mut |path| {
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with(ext))
        {
            found.push(path.to_path_buf());
        }
    });
    found
}

/// Depth-first walk delivering every regular file below `root`.
fn walk_files(dir: &Path, visit: &mut impl FnMut(&Path)) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            walk_files(&path, visit);
        } else {
            visit(&path);
        }
    }
}

/// Asserts the swept run's post-restart shape: `failed` with the
/// interrupted code, both lifecycle stamps present.
fn assert_interrupted_run(store: &lumicatch_lib::core::acquisition::TaskModelStore, run_id: u64) {
    let run = store.run(run_id).expect("the swept run loads");
    assert_eq!(run.state, RunState::Failed, "TSK-17: 标记为 failed");
    assert_eq!(
        run.failure_code.as_deref(),
        Some("interrupted"),
        "the sweep's 程序中断 reason code"
    );
    assert!(run.finished_at.is_some(), "the terminal stamp landed");
    assert!(run.started_at.is_some(), "the walk stamped the lifecycle");
}

/// Asserts the swept item's shape: the retryable `failed` bucket with
/// the interrupted code and an untouched backjump budget.
fn assert_interrupted_item(store: &lumicatch_lib::core::acquisition::TaskModelStore, run_id: u64) {
    let items = store.items_of_run(run_id).expect("the items load");
    let [item] = items.as_slice() else {
        panic!("the single-work fixture holds one item, got {items:?}")
    };
    assert_eq!(item.state, ItemState::Failed, "可重试 bucket (§3.3)");
    assert_eq!(item.failure_code.as_deref(), Some("interrupted"));
    assert_eq!(
        item.attempt_count, 0,
        "the sweep is not a retry — the budget is untouched"
    );
}

// ---------------------------------------------------------------------------
// TSK-17 — kill at each phase → failed{interrupted}
// ---------------------------------------------------------------------------

/// Killed while `queued` (the crash window between the queued-run
/// insert and the executor's pickup): the sweep — run by the
/// *restarted* engine over the reopened database file — closes it as
/// `failed{interrupted}`, and the task re-triggers: a fresh `Started`
/// run that executes to a real terminal (`succeeded`), proving the
/// zombie neither blocks the mutex nor leaves the task unusable.
#[tokio::test]
async fn sweep_fails_a_run_killed_while_queued() {
    let world = CrashWorld::new("queued").await;
    let (engine, store) = world.engine();
    let task_id = world.manual_task(&engine, "w-001").await;

    // The crash state: the run row exists (queued), the executor never
    // picked it up — the insert committed, the process died.
    let run_id = store.insert_run(task_id).expect("the run queues");
    assert_eq!(store.run(run_id).unwrap().state, RunState::Queued);

    // Restart: a fresh engine over the same database file, sweep first.
    let (engine2, store2) = world.engine();
    let report = engine2
        .recover_interrupted_state()
        .await
        .expect("the sweep runs");
    assert_eq!(report.runs_failed, vec![run_id]);
    assert!(report.parts_removed.is_empty());
    assert_interrupted_run(&store2, run_id);

    // 任务可重触发: no Coalesced onto the zombie — a fresh run starts
    // and completes against the healthy route.
    let SpawnOutcome::Started(restarted) = engine2
        .spawn_run(task_id)
        .await
        .expect("the re-trigger spawns")
    else {
        panic!("the swept zombie must not coalesce a fresh trigger");
    };
    assert_ne!(restarted, run_id);
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let run = store2.run(restarted).unwrap();
        if run.state.is_terminal() {
            assert_eq!(run.state, RunState::Succeeded);
            assert_eq!(run.stats.succeeded, 1);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the restarted run hangs at {run:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Killed with the item still `pending` (the window between discovery
/// and the fetch start): the item walks
/// `pending → fetching_meta → failed` (the §3.3 table's only path) and
/// lands in the retryable bucket with the interrupted code.
#[tokio::test]
async fn sweep_fails_a_run_killed_with_its_item_pending() {
    let world = CrashWorld::new("pending").await;
    let (engine, store) = world.engine();
    let task_id = world.manual_task(&engine, "w-001").await;

    let run_id = store.insert_run(task_id).expect("the run queues");
    store
        .transition_run(run_id, RunState::Running)
        .expect("the run starts");
    let item_id = store
        .insert_item(run_id, "crash", "w-001")
        .expect("the item is discovered — and never started");

    // Restart + sweep.
    let (engine2, store2) = world.engine();
    let report = engine2
        .recover_interrupted_state()
        .await
        .expect("the sweep runs");
    assert_eq!(report.runs_failed, vec![run_id]);
    assert_interrupted_run(&store2, run_id);
    assert_interrupted_item(&store2, run_id);
    assert_eq!(store2.item(item_id).unwrap().state, ItemState::Failed);

    // The task re-triggers.
    let outcome = engine2.spawn_run(task_id).await.expect("re-trigger");
    assert!(matches!(outcome, SpawnOutcome::Started(_)));
}

/// Killed while `fetching_meta` — the *real* executor: the gated fetch
/// parks the item at `fetching_meta` with the run `running`, then the
/// "restart" sweeps from a second engine over the same database file.
/// The gated executor can never write again (the gate is never
/// released), which is exactly the dead-process precondition.
#[tokio::test]
async fn sweep_fails_a_run_killed_while_fetching_meta() {
    let world = CrashWorld::new("fetching").await;
    let (engine, store) = world.engine();
    let gate = Arc::new(Notify::new());
    world
        .adapter
        .set("w-001", CrashBehavior::Gate(Arc::clone(&gate)));
    let task_id = world.manual_task(&engine, "w-001").await;

    let SpawnOutcome::Started(run_id) = engine.spawn_run(task_id).await.expect("the run starts")
    else {
        panic!("the spawn starts");
    };
    await_item_state(&store, run_id, ItemState::FetchingMeta).await;

    // — the process "dies" here (the executor parks on the gate
    // forever) — restart: a fresh engine, sweep first.
    let (engine2, store2) = world.engine();
    let report = engine2
        .recover_interrupted_state()
        .await
        .expect("the sweep runs");
    assert_eq!(report.runs_failed, vec![run_id]);
    assert_interrupted_run(&store2, run_id);
    assert_interrupted_item(&store2, run_id);

    // 任务可重触发 on the restarted engine: a fresh run (the zombie is
    // terminal now). Its executor also parks on the gate — unasserted;
    // the acceptance is the spawn's answer.
    let outcome = engine2.spawn_run(task_id).await.expect("re-trigger");
    assert!(
        matches!(outcome, SpawnOutcome::Started(_)),
        "the swept zombie must not coalesce: {outcome:?}"
    );
}

/// Killed while `downloading` — the *real* executor against a trickling
/// media server: one burst lands on disk (a `.part` with real bytes),
/// the stream stalls, and the "restart" sweep closes the run and
/// removes the `.part`. No `.part` residue remains under the library
/// root, and the task re-triggers.
#[tokio::test]
async fn sweep_fails_a_run_killed_while_downloading_and_removes_the_part() {
    let world = CrashWorld::with_routes(
        "downloading",
        vec![common::MockRoute {
            path: "/trickle.mp4",
            behavior: common::Behavior::Trickle {
                body: Arc::new(common::body(512 * 1024)),
                burst: 300 * 1024,
                // Long past the test's life: the executor parks mid-
                // body (the kill); the 60s read-gap watchdog may fire
                // after the test is over — irrelevant.
                interval: Duration::from_secs(60),
            },
        }],
    )
    .await;
    // The default behavior serves from the trickling route.
    world.adapter.set(
        "w-001",
        CrashBehavior::Serve {
            media_path: "/trickle.mp4",
        },
    );
    let (engine, store) = world.engine();
    let task_id = world.manual_task(&engine, "w-001").await;

    let SpawnOutcome::Started(run_id) = engine.spawn_run(task_id).await.expect("the run starts")
    else {
        panic!("the spawn starts");
    };
    // The item reaches `downloading` and a full 256KB chunk lands on
    // disk — the half-product a crash at this phase leaves behind.
    await_item_state(&store, run_id, ItemState::Downloading).await;
    let part = await_part_bytes(world.root(), 256 * 1024_u64).await;

    // — the process "dies" mid-file — restart: fresh engine, sweep
    // first. The zombie's open handle does not save the `.part`: the
    // sweep unlinks it (delete-pending semantics on Windows).
    let (engine2, store2) = world.engine();
    let report = engine2
        .recover_interrupted_state()
        .await
        .expect("the sweep runs");
    assert_eq!(report.runs_failed, vec![run_id]);
    assert_eq!(
        report.parts_removed,
        vec![part],
        "the orphaned .part is the sweep's one removal"
    );
    assert!(
        find_part_files(world.root()).is_empty(),
        "无 .part 残留 under the library root"
    );
    assert_interrupted_run(&store2, run_id);
    assert_interrupted_item(&store2, run_id);

    // 任务可重触发: the zombie no longer holds the TSK-02 mutex.
    let outcome = engine2.spawn_run(task_id).await.expect("re-trigger");
    assert!(matches!(outcome, SpawnOutcome::Started(_)));
}

/// Killed in `finishing` (the window inside the judgment: items all
/// terminal, the terminal state not yet written): the sweep closes the
/// run `failed{interrupted}` — 不续跑半途 Run means the interrupted
/// judgment is not completed, even with every item already green — and
/// the genuinely-finished item keeps its terminal state.
#[tokio::test]
async fn sweep_fails_a_run_killed_in_finishing_and_keeps_terminal_items() {
    let world = CrashWorld::new("finishing").await;
    let (engine, store) = world.engine();
    let task_id = world.manual_task(&engine, "w-001").await;

    let run_id = store.insert_run(task_id).expect("the run queues");
    store
        .transition_run(run_id, RunState::Running)
        .expect("the run starts");
    let item_id = store
        .insert_item(run_id, "crash", "w-001")
        .expect("the item is discovered");
    for state in [
        ItemState::FetchingMeta,
        ItemState::Downloading,
        ItemState::Succeeded,
    ] {
        store
            .transition_item(item_id, state, None)
            .expect("the item walks to its terminal");
    }
    store
        .transition_run(run_id, RunState::Finishing)
        .expect("the judgment begins — and never lands");

    // Restart + sweep.
    let (engine2, store2) = world.engine();
    let report = engine2
        .recover_interrupted_state()
        .await
        .expect("the sweep runs");
    assert_eq!(report.runs_failed, vec![run_id]);
    assert_interrupted_run(&store2, run_id);
    let item = store2.item(item_id).unwrap();
    assert_eq!(
        item.state,
        ItemState::Succeeded,
        "the item genuinely finished — the crash did not un-finish it"
    );
    assert_eq!(item.failure_code, None);
    let run = store2.run(run_id).unwrap();
    assert_eq!(run.stats.succeeded, 1, "the stats reflect the kept item");
}

/// The sweep's discipline: terminal runs, the cursor, and a healthy
/// database are untouched; an orphaned `.part` from the crashed session
/// is removed even when no run was non-terminal; the sweep is
/// idempotent (a second sweep has nothing to do).
#[tokio::test]
async fn sweep_leaves_terminal_runs_and_the_cursor_alone() {
    let world = CrashWorld::new("healthy").await;
    let (engine, store) = world.engine();
    let task_id = world.manual_task(&engine, "w-001").await;

    // A first launch against a fresh database: nothing to sweep.
    let fresh = engine
        .recover_interrupted_state()
        .await
        .expect("the fresh sweep runs");
    assert!(fresh.runs_failed.is_empty());
    assert!(fresh.parts_removed.is_empty());
    assert_eq!(fresh.part_failures, 0);

    // A healthy terminal run (its item succeeded) plus a persisted
    // cursor (T 2.5's boundary: the sweep never advances or clears it).
    let run_id = store.insert_run(task_id).expect("the run queues");
    store
        .transition_run(run_id, RunState::Running)
        .expect("the run starts");
    let item_id = store
        .insert_item(run_id, "crash", "w-001")
        .expect("the item is discovered");
    for state in [
        ItemState::FetchingMeta,
        ItemState::Downloading,
        ItemState::Succeeded,
    ] {
        store
            .transition_item(item_id, state, None)
            .expect("the item succeeds");
    }
    let terminal = store
        .finish_run(run_id, RunState::Succeeded, None)
        .expect("the run judges");
    store
        .upsert_cursor(task_id, "1733241600")
        .expect("the cursor persists");

    // An orphaned `.part` from the crashed session — its run is
    // terminal (a failed download's resume entry), but the process is
    // gone: the sweep removes it (the recovery module's documented
    // trade-off — resume entries do not outlive the session).
    let orphan_dir = world.root().join("author/post/w-001");
    fs::create_dir_all(&orphan_dir).expect("the work dir exists");
    let orphan = orphan_dir.join("w-001.mp4.part");
    fs::write(&orphan, b"a stale prefix from the crashed session").expect("the .part exists");

    let report = engine
        .recover_interrupted_state()
        .await
        .expect("the sweep runs");
    assert!(report.runs_failed.is_empty(), "no zombie to close");
    assert_eq!(report.parts_removed, vec![orphan.clone()]);
    assert!(!orphan.exists());

    // The terminal run and the cursor are untouched.
    let after = store.run(run_id).unwrap();
    assert_eq!(after.state, RunState::Succeeded);
    assert_eq!(after.finished_at, terminal.finished_at);
    assert_eq!(
        store.cursor(task_id).unwrap().as_deref(),
        Some("1733241600")
    );

    // Idempotent: the second sweep has nothing left to do.
    let again = engine
        .recover_interrupted_state()
        .await
        .expect("the second sweep runs");
    assert!(again.runs_failed.is_empty());
    assert!(again.parts_removed.is_empty());
}

// ---------------------------------------------------------------------------
// T 2.5 — FR-DL-02-A3: the batch run's crash leaves the cursor unadvanced
// ---------------------------------------------------------------------------

/// FR-DL-02-A3 (TSK-15/17): a batch listing run crashes mid-walk — the
/// first work registers, the second parks on a never-released meta
/// gate (the executor is logically dead: exactly the killed process's
/// durable state, a `running` run with a half-walked item set) — so
/// the settle tail never runs and **no cursor exists**. The restart
/// (a fresh engine over the same file-backed database, the app wiring's
/// own launch shape) sweeps the zombie to `failed{interrupted}` and
/// the cursor row still does not appear: the sweep never writes
/// cursors, and the watermark only ever persists behind a landed
/// judgment (TSK-15: 宁可下次多查几页，不可漏作品 — the unexamined tail
/// stays reachable for the re-triggered task).
#[tokio::test]
async fn fr_dl_02_a3_batch_crash_leaves_the_cursor_unadvanced() {
    let world = CrashWorld::new("t25-a3").await;
    // The walk's page: the first work serves (registers), the second
    // parks on the gate forever — the in-process kill.
    world.adapter.program_listing(
        "author-1",
        vec![("w-001".to_owned(), 500), ("w-002".to_owned(), 400)],
    );
    let gate = Arc::new(Notify::new());
    world
        .adapter
        .set("w-002", CrashBehavior::Gate(Arc::clone(&gate)));

    let (engine, store) = world.engine();
    let target = lumicatch_lib::platform::ParsedTarget {
        platform: PLATFORM_CRASH,
        kind: TargetKind::AuthorPosts,
        reference: TargetRef::Author {
            author_id: AuthorId::new("author-1"),
        },
    };
    let task_id = engine
        .create_list_task(
            "crash://author/author-1",
            &target,
            &DownloadOptions::default(),
            None,
        )
        .await
        .expect("the batch task persists");
    let run_id = match engine.spawn_run(task_id).await.expect("the spawn resolves") {
        SpawnOutcome::Started(run_id) => run_id,
        SpawnOutcome::Coalesced { active_run_id } => {
            panic!("the fresh task spawned into a coalesce: {active_run_id}")
        }
    };

    // The crash moment: the first item settled, the walk parked on the
    // gated second item — the executor is logically dead from here.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let items = store.items_of_run(run_id).expect("the items load");
        let first_done = items
            .iter()
            .any(|item| item.work_id == "w-001" && item.state == ItemState::Succeeded);
        let second_parked = items
            .iter()
            .any(|item| item.work_id == "w-002" && item.state == ItemState::FetchingMeta);
        if first_done && second_parked {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the walk never reached the gated item (currently {items:?})"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // 游标未推进: the mid-walk crash wrote nothing — a succeeded item
    // alone never advances the watermark (only the settle tail writes,
    // and the executor died before it).
    assert!(
        store.cursor(task_id).expect("the cursor reads").is_none(),
        "the crashed run persisted no cursor (FR-DL-02-A3)"
    );

    // The restart: a fresh engine over the same database — the sweep
    // marks the zombie failed and still touches no cursor.
    let (engine2, store2) = world.engine();
    let report = engine2
        .recover_interrupted_state()
        .await
        .expect("the sweep runs");
    assert_eq!(report.runs_failed, vec![run_id], "the zombie closed");
    let swept = store2.run(run_id).expect("the run row exists");
    assert_eq!(swept.state, RunState::Failed, "Run 标记 failed");
    assert_eq!(swept.failure_code.as_deref(), Some("interrupted"));
    assert!(
        store2.cursor(task_id).expect("the cursor reads").is_none(),
        "the sweep advanced no cursor (TSK-15/17: 启动清扫不得推进/清除游标)"
    );
    // The task re-triggers: the terminal zombie no longer coalesces
    // (TSK-17), and the re-run re-walks the whole listing — the
    // unexamined tail is still reachable because nothing advanced.
    match engine2
        .spawn_run(task_id)
        .await
        .expect("the re-trigger resolves")
    {
        SpawnOutcome::Started(_) => {}
        SpawnOutcome::Coalesced { active_run_id } => {
            panic!("the swept task re-triggered into a coalesce: {active_run_id}")
        }
    }
    assert!(
        store2.cursor(task_id).expect("the cursor reads").is_none(),
        "the fresh re-run's cursor is still untouched at spawn"
    );
}

// ---------------------------------------------------------------------------
// TSK-18 — 单文件中断续传不重头 (in-Item, no restart involved)
// ---------------------------------------------------------------------------

/// A single-file download whose stream breaks mid-body: the item lands
/// `failed{network}` (the retryable bucket) with the `.part` prefix
/// intact, and the **item retry** (重试不新建 Run) resumes — the media
/// request carries `Range: bytes=<prefix>-`, the server never re-sends
/// the prefix, and the final file is byte-identical to the one-shot
/// body. The media URL flips to the healthy mirror for the retry (the
/// meta is re-collected), which is exactly the PCDN mirror-rotation
/// reality the `.part` prefix is designed to survive.
#[tokio::test]
async fn interrupted_download_resumes_via_range_on_item_retry() {
    let full = Arc::new(common::body(256 * 1024));
    let world = CrashWorld::with_routes(
        "range",
        vec![
            common::MockRoute {
                path: "/break.mp4",
                behavior: common::Behavior::DropAfter {
                    body: Arc::clone(&full),
                    after: 96 * 1024,
                },
            },
            common::MockRoute {
                path: "/full.mp4",
                behavior: common::Behavior::Serve {
                    body: Arc::clone(&full),
                },
            },
        ],
    )
    .await;
    world.adapter.set(
        "w-001",
        CrashBehavior::Serve {
            media_path: "/break.mp4",
        },
    );
    let (engine, store) = world.engine();
    let task_id = world.manual_task(&engine, "w-001").await;

    // — the stream breaks at 96KB —
    let SpawnOutcome::Started(run_id) = engine.spawn_run(task_id).await.expect("the run starts")
    else {
        panic!("the spawn starts");
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let run = store.run(run_id).unwrap();
        if run.state.is_terminal() {
            assert_eq!(run.state, RunState::Failed);
            assert_eq!(
                run.failure_code.as_deref(),
                Some("network"),
                "the every-mirror-failed bucket (ERR-01)"
            );
            break;
        }
        assert!(Instant::now() < deadline, "the broken run hangs at {run:?}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let item_id = store.items_of_run(run_id).unwrap()[0].id;
    assert_eq!(store.item(item_id).unwrap().state, ItemState::Failed);
    // The prefix survived the failure (the downloader's retry entry).
    let parts = find_part_files(world.root());
    let [part] = parts.as_slice() else {
        panic!("the interrupted download left exactly one .part, got {parts:?}")
    };
    assert_eq!(
        fs::metadata(part).unwrap().len(),
        96 * 1024_u64,
        "the surviving prefix is the 96KB already received"
    );

    // — the retry: the mirror healed (the meta re-collect lands on the
    // healthy route); the item backjumps inside the original run —
    let world_adapter = world.adapter.clone();
    world_adapter.set(
        "w-001",
        CrashBehavior::Serve {
            media_path: "/full.mp4",
        },
    );
    let reopened = engine.retry_item(item_id).await.expect("the retry reopens");
    assert_eq!(reopened, run_id, "重试不新建 Run");

    // — and the resumed transfer completes. —
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let run = store.run(run_id).unwrap();
        if run.state.is_terminal() {
            assert_eq!(run.state, RunState::Succeeded);
            assert_eq!(run.stats.succeeded, 1);
            assert_eq!(run.stats.retries, 1, "one backjump counted");
            assert_eq!(run.failure_code, None, "the green re-judgment cleared it");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the retried run hangs at {run:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(store.item(item_id).unwrap().state, ItemState::Succeeded);
    assert_eq!(store.runs_of_task(task_id).unwrap().len(), 1);

    // The Range assertion: the first attempt asked for the whole file
    // (no Range header), the resumed attempt asked for exactly the
    // surviving prefix — nothing re-downloaded from byte zero.
    let broken = world.server.requests_for("/break.mp4");
    assert_eq!(broken.len(), 1);
    assert!(
        broken[0].range.is_none(),
        "the fresh download sends no Range header"
    );
    let resumed = world.server.requests_for("/full.mp4");
    assert_eq!(resumed.len(), 1, "the retry is one resumed request");
    assert_eq!(
        resumed[0].range.as_deref(),
        Some("bytes=98304-"),
        "the resume continues from the .part's 96KB prefix"
    );

    // 产物与一次性下载一致: exactly one finished file, byte-identical to
    // the served body, and no .part residue.
    let finished = find_files_by_ext(world.root(), ".mp4");
    assert_eq!(finished.len(), 1, "one video file registered");
    assert_eq!(
        fs::read(&finished[0]).unwrap(),
        full.as_slice(),
        "the resumed file equals the one-shot body"
    );
    assert!(find_part_files(world.root()).is_empty());
}

// ---------------------------------------------------------------------------
// T 2.1 review minors (the reopen fixes' regressions)
// ---------------------------------------------------------------------------

/// Review minor 1: the retry reopen does not hold the engine's spawn
/// lock, so a fresh spawn can win the TSK-02 insert first — the
/// reopen's `UPDATE` then trips the partial unique index, and the error
/// surface must be the typed `TaskMutexViolation` (not a generic
/// `Storage(DbError::Query)`). The invariant holds either way: the
/// losing reopen is rejected and nothing moved.
#[tokio::test]
async fn reopen_racing_a_fresh_spawn_maps_to_task_mutex_violation() {
    let world = CrashWorld::new("race").await;
    let (engine, store) = world.engine();
    let task_id = world.manual_task(&engine, "w-001").await;

    // A failed run with one retryable item (the retry's subject).
    let run_id = store.insert_run(task_id).expect("the run queues");
    store
        .transition_run(run_id, RunState::Running)
        .expect("the run starts");
    let item_id = store
        .insert_item(run_id, "crash", "w-001")
        .expect("the item is discovered");
    store
        .transition_item(item_id, ItemState::FetchingMeta, None)
        .expect("the item fetches");
    store
        .transition_item(item_id, ItemState::Failed, Some("network"))
        .expect("the item fails");
    store
        .finish_run(run_id, RunState::Failed, Some("network"))
        .expect("the run judges failed");

    // The race: the fresh spawn wins the insert (the task looked free —
    // the failed run is terminal), *then* the reopen writes `running`.
    let racer = store
        .insert_run(task_id)
        .expect("a terminal task spawns freely");
    let refused = store
        .reopen_for_retry(run_id, item_id)
        .expect_err("the reopen loses the race");
    assert!(
        matches!(refused, TaskModelError::TaskMutexViolation { task_id: id } if id == task_id),
        "the typed TSK-02 mutex error, got {refused}"
    );

    // Nothing moved: the failed run was not reopened, the item did not
    // backjump.
    let run = store.run(run_id).unwrap();
    assert_eq!(run.state, RunState::Failed);
    assert!(run.started_at.is_some());
    let item = store.item(item_id).unwrap();
    assert_eq!(item.state, ItemState::Failed);
    assert_eq!(item.attempt_count, 0, "the losing reopen never backjumped");

    // Cleanup: free the task's mutex for the next caller.
    store
        .transition_run(racer, RunState::Running)
        .expect("the racer starts");
    store
        .transition_run(racer, RunState::Cancelled)
        .expect("the racer cancels");
}

/// Review minor 2: a reopened run (retry) must not keep its previous
/// terminal's stamps — `finished_at` and `failure_code` clear on
/// entering `running`, or a timestamp-based reader would mistake the
/// reopened run for a finished one.
#[tokio::test]
async fn reopen_clears_the_terminal_stamps() {
    let world = CrashWorld::new("stamps").await;
    let (engine, store) = world.engine();
    let task_id = world.manual_task(&engine, "w-001").await;

    let run_id = store.insert_run(task_id).expect("the run queues");
    store
        .transition_run(run_id, RunState::Running)
        .expect("the run starts");
    let item_id = store
        .insert_item(run_id, "crash", "w-001")
        .expect("the item is discovered");
    store
        .transition_item(item_id, ItemState::FetchingMeta, None)
        .expect("the item fetches");
    store
        .transition_item(item_id, ItemState::Failed, Some("network"))
        .expect("the item fails");
    let failed = store
        .finish_run(run_id, RunState::Failed, Some("network"))
        .expect("the run judges failed");
    assert!(failed.finished_at.is_some());
    assert_eq!(failed.failure_code.as_deref(), Some("network"));

    store
        .reopen_for_retry(run_id, item_id)
        .expect("the reopen applies");
    let reopened = store.run(run_id).unwrap();
    assert_eq!(reopened.state, RunState::Running);
    assert!(reopened.started_at.is_some());
    assert_eq!(
        reopened.finished_at, None,
        "the previous terminal's stamp is cleared (minor 2)"
    );
    assert_eq!(
        reopened.failure_code, None,
        "the previous terminal's reason is cleared (minor 2)"
    );
    let item = store.item(item_id).unwrap();
    assert_eq!(item.state, ItemState::FetchingMeta);
    assert_eq!(item.attempt_count, 1);
}
