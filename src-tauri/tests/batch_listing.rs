//! Batch listing integration suite (T 2.2 / FR-DL-02/03/04): the batch
//! run's execution path and the J2-E2 probe, driven by a programmable
//! mock platform over the real engine — the delivery workflow's L2/L3
//! lanes, fully offline.
//!
//! The mock (`tpipe://`, plus a second platform `qpipe://` for the
//! T 2.3 isolation scenarios) extends the task-model suite's pattern
//! (T 2.1) with **programmable listing sequences** — pages, injected
//! 429s, final refusals, empty listings — and a **probe table** for the
//! visibility contract. Item execution rides the real chain: loopback
//! media server, real streaming downloader, real library store, real
//! naming engine. Acceptance scenarios pinned here (see each test's
//! doc for the FR row it lands):
//!
//! * FR-DL-02-A1 — 3 页 fixture 且第 2 页返回 429 → 退避后全量完成且
//!   条目零重复 (T 2.3's backoff: the server hint outranks the ladder;
//!   the walk completes past the refusal);
//! * FR-DL-02-A2/A3's本任务侧断言 — the paging caliber (publish-time
//!   descending, order preserved) the T 2.5 cursors build on;
//! * FR-DL-03-A1 / FR-DL-04-A2 — 不公开 fixture → probe 返回
//!   TargetNotPublic 且未创建任务 (J2-E2 前置拦截), plus the run-path
//!   degradation (a hidden listing blocks the run run-level);
//! * FR-DL-04-A1 — 2 个分组收藏夹 fixture，仅选 1 组 → 只下载该组条目
//!   (the group mechanism: a 分组 is a collection-variant listing keyed
//!   by its own id — the T 2.2 classification);
//! * FR-DL-03-A2's本任务侧断言 — mixed listings page fully (the 早停
//!   cursor is T 2.5's; the pre-T 2.5 semantics pinned as-is);
//! * PageBatch 流式产出 — 逐页消费/背压 (page N+1 fetches only after
//!   page N's items settled) and the 数量上限's lazy stop;
//! * the mode layers (post/like/collect) the naming tree lands each
//!   caliber's works in.
//!
//! T 2.3's own section (below) pins the risk-control surfaces over the
//! same harness: the TSK-11 ladder's wait sequence and the J2-E
//! `backing_off` payload, the TSK-12 circuit's single-platform pause
//! and cooldown recovery, and the TSK-05 gate's concurrency injection
//! (超闸门任务排队 + 运行时调整即时生效) — all through the real engine,
//! the simulated clock where time matters.

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lumicatch_lib::core::acquisition::task::{ItemState, RunState, SpawnOutcome, TaskModelStore};
use lumicatch_lib::core::acquisition::throttle::BREAKER_COOLDOWN;
use lumicatch_lib::core::acquisition::{
    DownloadOptions, ListingFilters, OptionsSource, WorkEngine,
};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AdapterSession, AuthorId, AuthorMeta, CapabilityFlags, ListId,
    ListRequest, ListingVariant, MediaKind, MediaResource, PageBatch, PageCursor, ParsedTarget,
    PlatformAdapter, PlatformId, TargetKind, TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use tokio::sync::Notify;

// ---------------------------------------------------------------------------
// The programmable mock platform
// ---------------------------------------------------------------------------

/// The mock platforms' ids (T 2.3 adds the second platform the breaker
/// isolation scenarios need: `tpipe` trips its circuit, `qpipe` must
/// keep working).
const PLATFORM_TPIPE: PlatformId = PlatformId::new("tpipe");
const PLATFORM_QPIPE: PlatformId = PlatformId::new("qpipe");

/// What the adapter does with one work id (item execution).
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

/// One programmed step of a listing walk: a page, an injected failure,
/// or an empty page.
enum ListingStep {
    /// A page: its works' (id, published_at) pairs in listing order,
    /// and the continuation cursor when more follows.
    Page {
        works: Vec<(String, i64)>,
        next: Option<&'static str>,
    },
    /// An injected 429 (retryable, with the server's wait hint).
    RateLimited(Option<Duration>),
    /// An injected transport failure (retryable).
    Network,
    /// The listing is not public (final — J2-E2's signal).
    NotPublic,
    /// The listing requires a session (final).
    LoginExpired,
    /// A page that always answers an empty batch with a continuation
    /// cursor (T 2.3's page-guard fixture: the misbehaving adapter
    /// that answers the same cursor forever — never exhausted, the
    /// step re-arms itself).
    Endless,
}

/// The page-fetch log's entry: which listing, with which cursor.
type FetchLog = Vec<(ListingKey, Option<String>)>;

/// The probe table's answer for one listing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProbeAnswer {
    /// The listing is visible.
    Public,
    /// The listing is not public (`TargetNotPublic`).
    NotPublic,
    /// The listing needs a session (`LoginExpired`).
    LoginRequired,
}

/// Which listing a request walks — the program table's key.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum ListingKey {
    /// An author caliber's listing (`author_id` + kind).
    Author(String, TargetKind),
    /// A collection/music variant listing (its page id).
    Variant(String, ListingVariant),
}

/// The mock adapter: per-work behaviors, per-listing step programs, a
/// probe table, and a page-fetch log — all behind shared tables the
/// tests flip at will. One instance per platform (the URL grammar is
/// `"<platform>://…"`, so the platform id is the scheme).
struct ListingMockAdapter {
    platform: PlatformId,
    /// This platform's URL-scheme prefix (`"<platform>://"`).
    prefix: String,
    base: String,
    behaviors: Arc<Mutex<HashMap<String, WorkBehavior>>>,
    programs: Arc<Mutex<HashMap<ListingKey, VecDeque<ListingStep>>>>,
    probes: Arc<Mutex<HashMap<String, ProbeAnswer>>>,
    /// Every page fetch, in arrival order: (listing key, cursor).
    fetches: Arc<Mutex<FetchLog>>,
    capabilities: CapabilityFlags,
}

impl ListingMockAdapter {
    /// The adapter over the mock HTTP server's base URL.
    fn new(platform: PlatformId, base: String) -> Self {
        Self {
            platform,
            prefix: format!("{platform}://"),
            base,
            behaviors: Arc::new(Mutex::new(HashMap::new())),
            programs: Arc::new(Mutex::new(HashMap::new())),
            probes: Arc::new(Mutex::new(HashMap::new())),
            fetches: Arc::new(Mutex::new(Vec::new())),
            capabilities: CapabilityFlags {
                supports_single_work: true,
                supports_author_posts: true,
                supports_likes: true,
                supports_collections: true,
                ..CapabilityFlags::default()
            },
        }
    }

    /// Sets one work id's item behavior (the fixture table).
    fn set(&self, work_id: &str, behavior: WorkBehavior) {
        self.behaviors
            .lock()
            .expect("behavior table lock")
            .insert(work_id.to_owned(), behavior);
    }

    /// Programs one listing's walk (the page/failure sequence).
    fn program(&self, key: ListingKey, steps: Vec<ListingStep>) {
        self.programs
            .lock()
            .expect("program table lock")
            .insert(key, VecDeque::from(steps));
    }

    /// Answers the probe table for one listing key string (the derived
    /// probe key: `"{author}/{kind}"` or `"variant/{id}"`).
    fn set_probe(&self, probe_key: &str, answer: ProbeAnswer) {
        self.probes
            .lock()
            .expect("probe table lock")
            .insert(probe_key.to_owned(), answer);
    }

    /// How many pages one listing has fetched so far.
    fn fetch_count(&self, key: &ListingKey) -> usize {
        self.fetches
            .lock()
            .expect("fetch log lock")
            .iter()
            .filter(|(fetched, _)| fetched == key)
            .count()
    }

    /// The normal video work's metadata (its published timestamp drives
    /// the time-range fixtures).
    fn meta(&self, work_id: &str, published_at: i64) -> WorkMeta {
        WorkMeta {
            platform: self.platform,
            work_id: WorkId::new(work_id),
            work_type: WorkType::Video,
            author: AuthorMeta {
                author_id: AuthorId::new("author-1"),
                nickname: "作者示例".to_owned(),
                avatar_url: None,
            },
            title: Some(format!("作品 {work_id}")),
            description: None,
            cover_url: None,
            published_at: Some(published_at),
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

    /// The listing key a request walks.
    fn key_of(request: &ListRequest) -> ListingKey {
        match (&request.variant, &request.author_id) {
            (Some(listing), _) => {
                ListingKey::Variant(listing.list_id.as_str().to_owned(), listing.variant)
            }
            (None, Some(author)) => ListingKey::Author(author.as_str().to_owned(), request.kind),
            (None, None) => ListingKey::Author(String::new(), request.kind),
        }
    }

    /// The probe key a request probes.
    fn probe_key_of(request: &ListRequest) -> String {
        match (&request.variant, &request.author_id) {
            (Some(listing), _) => format!("variant/{}", listing.list_id),
            (None, Some(author)) => format!("{}/{}", author, request.kind.code()),
            (None, None) => request.kind.code().to_owned(),
        }
    }
}

#[async_trait]
impl PlatformAdapter for ListingMockAdapter {
    fn platform(&self) -> PlatformId {
        self.platform
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with(&self.prefix)
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        let rest = url
            .strip_prefix(&self.prefix)
            .ok_or_else(|| AdapterError::UnsupportedLink {
                url: url.to_owned(),
            })?;
        // 单作品
        if let Some(id) = rest.strip_prefix("work/") {
            return Ok(ParsedTarget {
                platform: self.platform,
                kind: TargetKind::SingleWork,
                reference: TargetRef::Work {
                    work_id: WorkId::new(id),
                },
            });
        }
        // 合集/音乐页 variants (T 2.2).
        if let Some(id) = rest.strip_prefix("collection/") {
            return Ok(ParsedTarget {
                platform: self.platform,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Listing {
                    variant: ListingVariant::Collection,
                    list_id: ListId::new(id),
                },
            });
        }
        if let Some(id) = rest.strip_prefix("music/") {
            return Ok(ParsedTarget {
                platform: self.platform,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Listing {
                    variant: ListingVariant::MusicPage,
                    list_id: ListId::new(id),
                },
            });
        }
        // 作者主页 — bare (no mode: the J2 tab choice rides the task
        // row) or mode-carrying: `author/{id}` or `author/{id}/{mode}`.
        if let Some(rest) = rest.strip_prefix("author/") {
            let (author, kind) = match rest.split_once('/') {
                Some((author, mode)) => match mode {
                    "posts" => (author, TargetKind::AuthorPosts),
                    "likes" => (author, TargetKind::AuthorLikes),
                    "collections" => (author, TargetKind::AuthorCollections),
                    _ => {
                        return Err(AdapterError::UnsupportedLink {
                            url: url.to_owned(),
                        });
                    }
                },
                None => (rest, TargetKind::AuthorPosts),
            };
            return Ok(ParsedTarget {
                platform: self.platform,
                kind,
                reference: TargetRef::Author {
                    author_id: AuthorId::new(author),
                },
            });
        }
        Err(AdapterError::UnsupportedLink {
            url: url.to_owned(),
        })
    }

    async fn fetch_work_meta(
        &self,
        work_id: &WorkId,
        _session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        let behavior = self
            .behaviors
            .lock()
            .expect("behavior table lock")
            .get(work_id.as_str())
            .cloned()
            .unwrap_or(WorkBehavior::Serve);
        match behavior {
            WorkBehavior::Serve => Ok(self.meta(work_id.as_str(), 1_733_241_600)),
            WorkBehavior::Paid => Err(AdapterError::PaidContent {
                platform: self.platform,
                work_id: work_id.clone(),
            }),
            WorkBehavior::Network => Err(AdapterError::Network {
                platform: self.platform,
                detail: "injected network failure".to_owned(),
            }),
            WorkBehavior::Gate(gate) => {
                gate.notified().await;
                Ok(self.meta(work_id.as_str(), 1_733_241_600))
            }
        }
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        let key = Self::key_of(target);
        self.fetches.lock().expect("fetch log lock").push((
            key.clone(),
            cursor.as_ref().map(|cursor| cursor.as_str().to_owned()),
        ));
        let mut programs = self.programs.lock().expect("program table lock");
        let step = programs.get_mut(&key).and_then(|steps| steps.pop_front());
        match step {
            Some(ListingStep::Page { works, next }) => Ok(PageBatch {
                items: works
                    .into_iter()
                    .map(|(work_id, published_at)| self.meta(&work_id, published_at))
                    .collect(),
                next_cursor: next.map(PageCursor::new),
            }),
            Some(ListingStep::RateLimited(retry_after)) => Err(AdapterError::RateLimited {
                platform: self.platform,
                retry_after,
            }),
            Some(ListingStep::Network) => Err(AdapterError::Network {
                platform: self.platform,
                detail: "injected listing transport failure".to_owned(),
            }),
            Some(ListingStep::NotPublic) => Err(AdapterError::TargetNotPublic {
                platform: self.platform,
                kind: target.kind,
            }),
            Some(ListingStep::LoginExpired) => Err(AdapterError::LoginExpired {
                platform: self.platform,
            }),
            Some(step @ ListingStep::Endless) => {
                // The misbehaving adapter: the same answer forever. The
                // step re-arms itself so the walk only stops at the
                // engine's page guard (T 2.3's fixture).
                programs
                    .get_mut(&key)
                    .expect("the program table still holds the entry")
                    .push_front(step);
                Ok(PageBatch {
                    items: Vec::new(),
                    next_cursor: Some(PageCursor::new("more")),
                })
            }
            // An unprogrammed or exhausted listing is its end (empty
            // page, no cursor) — the visible-but-empty answer.
            None => Ok(PageBatch {
                items: Vec::new(),
                next_cursor: None,
            }),
        }
    }

    async fn probe_visibility(
        &self,
        target: &ListRequest,
        _session: Option<&AdapterSession>,
    ) -> Result<(), AdapterError> {
        // The table-driven probe (the contract's table-driven test
        // strategy): the default answer is visible; the table overrides.
        let answer = self
            .probes
            .lock()
            .expect("probe table lock")
            .get(&Self::probe_key_of(target))
            .copied()
            .unwrap_or(ProbeAnswer::Public);
        match answer {
            ProbeAnswer::Public => Ok(()),
            ProbeAnswer::NotPublic => Err(AdapterError::TargetNotPublic {
                platform: self.platform,
                kind: target.kind,
            }),
            ProbeAnswer::LoginRequired => Err(AdapterError::LoginExpired {
                platform: self.platform,
            }),
        }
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
            "lumicatch-t22-{}-{}-{}",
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
    registry: Arc<AdapterRegistry>,
    adapter: Arc<ListingMockAdapter>,
    /// The second platform's mock (T 2.3): same harness shape, its own
    /// tables — the breaker-isolation scenarios run tpipe into its
    /// circuit and assert qpipe keeps working.
    second: Arc<ListingMockAdapter>,
    root: PathBuf,
    _server: common::MockHttpServer,
    _tmp: TempDir,
}

/// One registered mock sharing `source`'s tables — the registry needs
/// an owned `Box<dyn PlatformAdapter>` while the test asserts through
/// the shared `Arc`.
fn registered_clone(source: &ListingMockAdapter) -> ListingMockAdapter {
    ListingMockAdapter {
        platform: source.platform,
        prefix: source.prefix.clone(),
        base: source.base.clone(),
        behaviors: Arc::clone(&source.behaviors),
        programs: Arc::clone(&source.programs),
        probes: Arc::clone(&source.probes),
        fetches: Arc::clone(&source.fetches),
        capabilities: source.capabilities,
    }
}

/// Builds the real engine over the mock platforms, the loopback
/// downloader, a real library store, and the in-memory task store.
async fn harness(label: &str) -> Harness {
    let server = common::MockHttpServer::start(vec![common::MockRoute {
        path: "/video.mp4",
        behavior: common::Behavior::Serve {
            body: Arc::new(common::body(256 * 1024)),
        },
    }])
    .await;
    let adapter = Arc::new(ListingMockAdapter::new(PLATFORM_TPIPE, server.url("")));
    let second = Arc::new(ListingMockAdapter::new(PLATFORM_QPIPE, server.url("")));
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(registered_clone(&adapter)));
    registry.register(Box::new(registered_clone(&second)));
    let registry = Arc::new(registry);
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
        Arc::clone(&registry),
        Arc::new(downloader),
        Arc::clone(&library),
        Arc::new(FixedSource),
        Arc::clone(&store),
    ));
    Harness {
        engine,
        store,
        registry,
        adapter,
        second,
        root: tmp.path.clone(),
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

/// Creates a listing task the J2 way (T 2.2): parse the link — its
/// kind is the mode a mode-carrying URL names, `author_posts` for the
/// variants — and persist it with its resolved target and the given
/// options. The product's listing tasks are always created resolved
/// (the J1 entry refuses listing links run-level; `create_manual_task`
/// never carries a mode).
async fn list_task_with(harness: &Harness, url: &str, options: &DownloadOptions) -> i64 {
    let target = harness
        .registry
        .parse_url(url)
        .await
        .expect("the listing link parses");
    harness
        .engine
        .create_list_task(url, &target, options)
        .await
        .expect("the list task persists")
}

/// A listing task over the URL with the default options.
async fn list_task(harness: &Harness, url: &str) -> i64 {
    list_task_with(harness, url, &DownloadOptions::default()).await
}

/// Spawns a run and asserts it started (the single-spawn shape every
/// scenario here uses).
async fn spawn(harness: &Harness, task_id: i64) -> u64 {
    match harness
        .engine
        .spawn_run(task_id)
        .await
        .expect("the spawn resolves")
    {
        SpawnOutcome::Started(run_id) => run_id,
        SpawnOutcome::Coalesced { active_run_id } => {
            panic!("the fresh task spawned into a coalesce: {active_run_id}")
        }
    }
}

/// Waits (bounded) for the run's hub snapshot to reach a terminal.
async fn await_hub_terminal(
    harness: &Harness,
    run_id: u64,
) -> lumicatch_lib::core::acquisition::WorkRunSnapshot {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(snapshot) = harness.engine.run_status(run_id) {
            if snapshot.status.is_terminal() {
                return snapshot;
            }
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} never reached a hub terminal"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The listing filters over the defaults.
fn filters(max_works: Option<u32>, since: Option<i64>, until: Option<i64>) -> ListingFilters {
    ListingFilters {
        max_works,
        since,
        until,
    }
}

// ---------------------------------------------------------------------------
// FR-DL-02-A1 — 3 页 fixture 且第 2 页返回 429 → 退避后全量完成且条目零重复
// ---------------------------------------------------------------------------

/// The A1 fixture: three pages, the second answering 429 once. The
/// page-level backoff (T 2.3's TSK-11 ladder — the server's hint
/// outranks it, so this hinted refusal waits the hint) walks past the
/// refusal, the run completes with every work downloaded, and **no
/// work appears twice**: the retry re-requests the same cursor and
/// discovery is idempotent — six items, six unique ids, zero
/// duplicates.
#[tokio::test]
async fn fr_dl_02_a1_rate_limited_page_retries_to_full_completion() {
    let harness = harness("a1").await;
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![
            ListingStep::Page {
                works: vec![
                    ("w-001".into(), 1_733_241_600),
                    ("w-002".into(), 1_733_241_500),
                ],
                next: Some("p2"),
            },
            // The injected 429 with a short server hint.
            ListingStep::RateLimited(Some(Duration::from_millis(10))),
            ListingStep::Page {
                works: vec![
                    ("w-003".into(), 1_733_241_400),
                    ("w-004".into(), 1_733_241_300),
                    ("w-005".into(), 1_733_241_200),
                    ("w-006".into(), 1_733_241_100),
                ],
                next: None,
            },
        ],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    // 全量完成: all six works discovered and succeeded.
    assert_eq!(terminal.stats.total_items, 6);
    assert_eq!(terminal.stats.succeeded, 6);
    assert_eq!(terminal.stats.failed, 0);
    let items = harness.store.items_of_run(run_id).unwrap();
    assert_eq!(items.len(), 6, "条目零重复: no re-discovered row");
    let mut ids: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["w-001", "w-002", "w-003", "w-004", "w-005", "w-006"]);
    assert!(items.iter().all(|item| item.state == ItemState::Succeeded));
    // The files landed: every item's video under the library root.
    let snapshot = await_hub_terminal(&harness, run_id).await;
    let files = match &snapshot.status {
        lumicatch_lib::core::acquisition::WorkStatus::Done { files } => files.clone(),
        other => panic!("the hub terminal is done, got {other:?}"),
    };
    assert_eq!(files.len(), 6, "one registered file per work");
    for file in &files {
        let path = harness.root.join(&file.path);
        assert!(path.exists(), "the file landed: {}", file.path);
    }
}

// ---------------------------------------------------------------------------
// FR-DL-02-A2/A3 本任务侧断言 — the paging caliber (口径与排序)
// ---------------------------------------------------------------------------

/// The posts caliber's ordering guarantee (task-model §2): pages carry
/// publish-time-descending works, the engine preserves the listing
/// order verbatim (discovery order = item row order), and every
/// discovered work lands under that order. This is the ordering fact
/// the T 2.5 水位线 cursor (A2's 只下新作) and the crash-safety rule
/// (A3's 游标不推进, T 2.4/T 2.5) build on — those scenarios' own
/// acceptance lands with those tasks; here the caliber itself is pinned.
#[tokio::test]
async fn fr_dl_02_paging_caliber_is_publish_time_descending() {
    let harness = harness("caliber").await;
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![
            ListingStep::Page {
                works: vec![("w-100".into(), 3_000), ("w-200".into(), 2_000)],
                next: Some("p2"),
            },
            ListingStep::Page {
                works: vec![("w-300".into(), 1_000)],
                next: None,
            },
        ],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    await_run_state(&harness, run_id, RunState::Succeeded).await;
    let items = harness.store.items_of_run(run_id).unwrap();
    // Discovery order = listing order = publish-time descending.
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order, ["w-100", "w-200", "w-300"]);
    let times: Vec<i64> = items
        .iter()
        .map(|item| {
            3_000
                - 1_000
                    * (item
                        .work_id
                        .trim_start_matches("w-")
                        .parse::<i64>()
                        .unwrap()
                        / 100
                        - 1)
        })
        .collect();
    let mut sorted = times.clone();
    sorted.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(times, sorted, "publish times are descending in item order");
}

/// FR-DL-03-A2's 本任务侧断言 (the 早停 cursor itself is T 2.5's): a
/// mixed listing — works already in the library interleaved with new
/// ones — pages **fully** in M2 (the pre-T 2.5 semantics: no early
/// stop, dedup at registration), every work discovered once, the
/// already-registered ones landing `skipped`.
#[tokio::test]
async fn fr_dl_03_a2_mixed_listing_pages_fully_with_registration_dedup() {
    let harness = harness("mixed").await;
    // w-old is already registered (a prior single-work run), then the
    // listing interleaves it among new works.
    harness.adapter.set("w-old", WorkBehavior::Serve);
    let seed = harness
        .engine
        .start_single_work("tpipe://work/w-old", None)
        .await
        .expect("the seed work registers");
    await_run_state(&harness, seed, RunState::Succeeded).await;

    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorLikes),
        vec![
            ListingStep::Page {
                works: vec![
                    ("w-new-1".into(), 1_733_241_600),
                    ("w-old".into(), 1_733_241_500),
                ],
                next: Some("p2"),
            },
            ListingStep::Page {
                works: vec![
                    ("w-old".into(), 1_733_241_400),
                    ("w-new-2".into(), 1_733_241_300),
                ],
                next: None,
            },
        ],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/likes").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    // The mixed listing walked fully: both pages, four discoveries —
    // the repeated w-old discovered once (idempotence).
    let items = harness.store.items_of_run(run_id).unwrap();
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order, ["w-new-1", "w-old", "w-new-2"]);
    assert_eq!(
        terminal.stats.skipped, 1,
        "the registered work skips at registration"
    );
    assert_eq!(terminal.stats.succeeded, 2, "the new works download");
    assert_eq!(terminal.stats.total_items, 3);
    // Both pages fetched — no early stop in M2 (T 2.5's cursor owns it).
    assert_eq!(
        harness.adapter.fetch_count(&ListingKey::Author(
            "author-1".into(),
            TargetKind::AuthorLikes
        )),
        2,
        "the mixed listing pages fully (早停 is T 2.5's)"
    );
}

// ---------------------------------------------------------------------------
// PageBatch 流式产出 — 逐页消费 / 背压 / 数量上限的惰性停取
// ---------------------------------------------------------------------------

/// The walk is page-at-a-time: page N+1 fetches only after page N's
/// items settled — the listing producer can never run ahead of item
/// execution (backpressure by construction). The gated first item holds
/// the walk mid-page; the page-2 fetch count stays at one until it
/// releases.
#[tokio::test]
async fn page_walk_is_lazy_with_backpressure() {
    let harness = harness("lazy").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![
            ListingStep::Page {
                works: vec![
                    ("w-001".into(), 1_733_241_600),
                    ("w-002".into(), 1_733_241_500),
                ],
                next: Some("p2"),
            },
            ListingStep::Page {
                works: vec![("w-003".into(), 1_733_241_400)],
                next: None,
            },
        ],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    // Wait until the gated item is executing, then assert page 2 was
    // NOT fetched: the walk holds behind item execution.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let items = harness.store.items_of_run(run_id).unwrap();
        if items
            .iter()
            .any(|item| item.state == ItemState::FetchingMeta)
        {
            break;
        }
        assert!(Instant::now() < deadline, "the gated item never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        harness.adapter.fetch_count(&key),
        1,
        "page 2 never fetched while page 1's item executes (backpressure)"
    );

    // Release: the first page's items settle, then — only then — page 2
    // fetches and its item executes.
    gate.notify_one();
    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.succeeded, 3);
    assert_eq!(
        harness.adapter.fetch_count(&key),
        2,
        "page 2 fetched after page 1's items settled (逐页消费)"
    );
}

/// The 数量上限 caps fresh discoveries and stops the walk lazily: the
/// page holding the cap's last work is fetched, the works past the cap
/// in it are never discovered, and no further page fetches at all.
#[tokio::test]
async fn max_works_cap_stops_discovery_lazily() {
    let harness = harness("cap").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![
            ListingStep::Page {
                works: vec![
                    ("w-001".into(), 3_000),
                    ("w-002".into(), 2_900),
                    ("w-003".into(), 2_800),
                ],
                next: Some("p2"),
            },
            ListingStep::Page {
                works: vec![("w-004".into(), 2_700), ("w-005".into(), 2_600)],
                next: Some("p3"),
            },
            ListingStep::Page {
                works: vec![("w-006".into(), 2_500)],
                next: None,
            },
        ],
    );
    let options = DownloadOptions {
        listing: filters(Some(4), None, None),
        ..DownloadOptions::default()
    };
    let task_id = list_task_with(&harness, "tpipe://author/author-1/posts", &options).await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.total_items, 4, "the cap: four works");
    let items = harness.store.items_of_run(run_id).unwrap();
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order, ["w-001", "w-002", "w-003", "w-004"]);
    assert_eq!(
        harness.adapter.fetch_count(&key),
        2,
        "page 3 never fetched (the lazy stop), page 2 fetched for the 4th work"
    );
}

/// The 时间范围 filters discovery: an out-of-window work never becomes
/// an item (it is not the run's scope); an in-window one does; a work
/// with no reported publish time passes (the range cannot judge it —
/// 宁可多查不漏).
#[tokio::test]
async fn time_range_filters_discovery() {
    let harness = harness("range").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key,
        vec![ListingStep::Page {
            works: vec![
                ("w-below".into(), 50),
                ("w-inside".into(), 150),
                ("w-above".into(), 250),
            ],
            next: None,
        }],
    );
    let options = DownloadOptions {
        listing: filters(None, Some(100), Some(200)),
        ..DownloadOptions::default()
    };
    let task_id = list_task_with(&harness, "tpipe://author/author-1/posts", &options).await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.total_items, 1, "only the in-window work");
    let items = harness.store.items_of_run(run_id).unwrap();
    assert_eq!(items[0].work_id, "w-inside");
}

// ---------------------------------------------------------------------------
// FR-DL-03-A1 / FR-DL-04-A2 — 可见性探测 (J2-E2 创建前拦截)
// ---------------------------------------------------------------------------

/// FR-DL-03-A1: the likes listing is not public → the probe answers
/// `TargetNotPublic` per mode (the J2 tab greys with the reason) and
/// **no task is created** — the probe path persists nothing (task id 1,
/// the first rowid a creation would take, does not exist).
#[tokio::test]
async fn fr_dl_03_a1_not_public_probe_refuses_without_creating_a_task() {
    let harness = harness("probe-a1").await;
    harness
        .adapter
        .set_probe("author-2/author_likes", ProbeAnswer::NotPublic);

    let probe = harness
        .engine
        .probe_modes("tpipe://author/author-2")
        .await
        .expect("the author link probes");
    assert_eq!(probe.platform, "tpipe");
    assert_eq!(probe.reference_id, "author-2");
    // The J2 tab order: posts visible, likes greyed with the reason.
    assert_eq!(probe.modes.len(), 3);
    assert_eq!(probe.modes[0].kind, "author_posts");
    assert_eq!(probe.modes[0].refusal, None);
    assert_eq!(probe.modes[1].kind, "author_likes");
    assert_eq!(
        probe.modes[1].refusal.as_deref(),
        Some("target_not_public"),
        "J2-E2: the not-public refusal's stable code"
    );
    assert_eq!(probe.modes[2].kind, "author_collections");
    assert_eq!(probe.modes[2].refusal, None);

    // 未创建任务: the probe path persisted nothing — the first rowid a
    // task creation would have taken answers TaskNotFound.
    assert!(matches!(
        harness.store.task(1),
        Err(lumicatch_lib::core::acquisition::task::TaskModelError::TaskNotFound { .. })
    ));
}

/// FR-DL-04-A2: the collections listing is not public → the probe
/// intercepts the same way (对方未公开收藏列表), with the collections
/// mode's refusal carrying `target_not_public`.
#[tokio::test]
async fn fr_dl_04_a2_not_public_collections_probe_intercepts() {
    let harness = harness("probe-a2").await;
    harness
        .adapter
        .set_probe("author-2/author_collections", ProbeAnswer::NotPublic);

    let probe = harness
        .engine
        .probe_modes("tpipe://author/author-2")
        .await
        .expect("the author link probes");
    let collections = probe
        .modes
        .iter()
        .find(|mode| mode.kind == "author_collections")
        .expect("the collections mode is probed");
    assert_eq!(
        collections.refusal.as_deref(),
        Some("target_not_public"),
        "the collections tab greys with the reason"
    );
    // The probe table is per-mode: the other tabs stay collectable.
    let posts = probe
        .modes
        .iter()
        .find(|mode| mode.kind == "author_posts")
        .expect("the posts mode is probed");
    assert_eq!(posts.refusal, None);
}

/// The probe's full refusal vocabulary (表驱动): visible → `None`;
/// not-public → `target_not_public`; a session-gated listing probed
/// without one → `login_expired` (a different reason, a different grey
/// hint — the J2 tabs name why). Variant links probe their single
/// posts-semantics listing; single-work links are the J1 surface's own
/// refusal (the batch probe is for listings).
#[tokio::test]
async fn probe_visibility_table_driven() {
    let harness = harness("probe-table").await;
    harness
        .adapter
        .set_probe("author-3/author_likes", ProbeAnswer::NotPublic);
    harness
        .adapter
        .set_probe("author-3/author_collections", ProbeAnswer::LoginRequired);
    harness
        .adapter
        .set_probe("variant/g-9", ProbeAnswer::NotPublic);

    let probe = harness
        .engine
        .probe_modes("tpipe://author/author-3")
        .await
        .expect("the author link probes");
    let by_kind = |kind: &str| {
        probe
            .modes
            .iter()
            .find(|mode| mode.kind == kind)
            .unwrap_or_else(|| panic!("the {kind} mode is probed"))
            .refusal
            .clone()
    };
    assert_eq!(by_kind("author_posts"), None);
    assert_eq!(
        by_kind("author_likes").as_deref(),
        Some("target_not_public")
    );
    assert_eq!(
        by_kind("author_collections").as_deref(),
        Some("login_expired")
    );

    // A variant link probes its own listing (the collection page's
    // visibility), answering the single mode entry with its code.
    let variant = harness
        .engine
        .probe_modes("tpipe://collection/g-9")
        .await
        .expect("the variant link probes");
    assert_eq!(variant.reference_id, "g-9");
    assert_eq!(variant.modes.len(), 1);
    assert_eq!(variant.modes[0].kind, "collection");
    assert_eq!(
        variant.modes[0].refusal.as_deref(),
        Some("target_not_public")
    );

    // A single-work link is not a listing probe — the J1 preview is
    // that surface; the probe refuses with the batch-scope code.
    let refused = harness
        .engine
        .probe_modes("tpipe://work/w-001")
        .await
        .expect_err("single works are not listing probes");
    assert_eq!(refused.code(), "deferred_target");
}

/// The run-path degradation: a hidden listing a task was created for
/// anyway (the probe is the *creation-time* gate; a task that slipped
/// past it) blocks the run run-level — `failed` with
/// `target_not_public`, zero items (§3.2's Run 级阻断).
#[tokio::test]
async fn hidden_listing_blocks_the_run_run_level() {
    let harness = harness("hidden-run").await;
    harness.adapter.program(
        ListingKey::Author("author-2".into(), TargetKind::AuthorLikes),
        vec![ListingStep::NotPublic],
    );
    let task_id = list_task(&harness, "tpipe://author/author-2/likes").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Failed).await;
    assert_eq!(
        terminal.failure_code.as_deref(),
        Some("target_not_public"),
        "the run-level block carries the readable reason"
    );
    assert_eq!(terminal.stats.total_items, 0, "nothing was discovered");
}

// ---------------------------------------------------------------------------
// FR-DL-04-A1 — 分组勾选 (2 个分组收藏夹 fixture，仅选 1 组)
// ---------------------------------------------------------------------------

/// FR-DL-04-A1: two collection groups (分组收藏夹) exist — g-1 with two
/// works, g-2 with two works. Selecting only g-2 (the variant listing
/// keyed by the group's own id) downloads only g-2's items: the group
/// mechanism rides the collection-variant listing, and the unselected
/// group's works never appear.
#[tokio::test]
async fn fr_dl_04_a1_group_selection_downloads_only_the_selected_group() {
    let harness = harness("groups").await;
    harness.adapter.program(
        ListingKey::Variant("g-1".into(), ListingVariant::Collection),
        vec![ListingStep::Page {
            works: vec![
                ("w-g1-a".into(), 1_733_241_600),
                ("w-g1-b".into(), 1_733_241_500),
            ],
            next: None,
        }],
    );
    harness.adapter.program(
        ListingKey::Variant("g-2".into(), ListingVariant::Collection),
        vec![
            ListingStep::Page {
                works: vec![("w-g2-a".into(), 1_733_241_600)],
                next: Some("p2"),
            },
            ListingStep::Page {
                works: vec![("w-g2-b".into(), 1_733_241_500)],
                next: None,
            },
        ],
    );
    let task_id = list_task(&harness, "tpipe://collection/g-2").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    // 只下载该组条目: g-2's two works, g-1's never discovered.
    assert_eq!(terminal.stats.total_items, 2);
    assert_eq!(terminal.stats.succeeded, 2);
    let items = harness.store.items_of_run(run_id).unwrap();
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order, ["w-g2-a", "w-g2-b"]);
    assert_eq!(
        harness.adapter.fetch_count(&ListingKey::Variant(
            "g-1".into(),
            ListingVariant::Collection
        )),
        0,
        "the unselected group's listing was never paged"
    );
    assert_eq!(
        harness.adapter.fetch_count(&ListingKey::Variant(
            "g-2".into(),
            ListingVariant::Collection
        )),
        2,
        "the selected group's listing paged to its end"
    );
}

/// The music-page variant flows the same pipeline (J2 变体: 粘贴合集/
/// 音乐页链接 → 同一流程): the target parses posts-semantics, the task
/// row resolves `author_posts` with the page id, and the run's works
/// land under the `post/` mode layer (a works listing, not a behavior
/// list — the classification note).
#[tokio::test]
async fn music_page_variant_flows_the_same_pipeline() {
    let harness = harness("music").await;
    harness.adapter.program(
        ListingKey::Variant("m-7".into(), ListingVariant::MusicPage),
        vec![ListingStep::Page {
            works: vec![
                ("w-music-1".into(), 1_733_241_600),
                ("w-music-2".into(), 1_733_241_500),
            ],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://music/m-7").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.succeeded, 2);
    // The task row resolved the posts semantics with the page id.
    let run = harness.store.run(run_id).unwrap();
    let task = harness.store.task(run.task_id).unwrap();
    let target = task.target.expect("the target resolved");
    assert_eq!(target.platform, "tpipe");
    assert_eq!(target.kind, TargetKind::AuthorPosts);
    assert_eq!(
        target.author_id.as_deref(),
        Some("m-7"),
        "the page id in the author slot (projection)"
    );
    // The works landed under the post mode layer.
    let snapshot = await_hub_terminal(&harness, run_id).await;
    let files = match &snapshot.status {
        lumicatch_lib::core::acquisition::WorkStatus::Done { files } => files.clone(),
        other => panic!("the hub terminal is done, got {other:?}"),
    };
    assert_eq!(files.len(), 2);
    assert!(
        files.iter().all(|file| file.path.contains("/post/")),
        "variant works land in the post mode layer: {:?}",
        files.iter().map(|file| &file.path).collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// The mode layers (post/like/collect) — 口径 → 目录层
// ---------------------------------------------------------------------------

/// The three calibers land in their mode layers (UL #20): a likes
/// run's works under `like/`, a collections run's under `collect/` —
/// the mode threading survives the whole naming + registration chain.
#[tokio::test]
async fn mode_layers_match_the_listing_caliber() {
    let harness = harness("modes").await;
    for (url, kind, layer) in [
        (
            "tpipe://author/author-1/likes",
            ListingKey::Author("author-1".into(), TargetKind::AuthorLikes),
            "/like/",
        ),
        (
            "tpipe://author/author-1/collections",
            ListingKey::Author("author-1".into(), TargetKind::AuthorCollections),
            "/collect/",
        ),
    ] {
        harness.adapter.program(
            kind,
            vec![ListingStep::Page {
                works: vec![(format!("w-{}", layer.trim_matches('/')), 1_733_241_600)],
                next: None,
            }],
        );
        let task_id = list_task(&harness, url).await;
        let run_id = spawn(&harness, task_id).await;
        await_run_state(&harness, run_id, RunState::Succeeded).await;
        let snapshot = await_hub_terminal(&harness, run_id).await;
        let files = match &snapshot.status {
            lumicatch_lib::core::acquisition::WorkStatus::Done { files } => files.clone(),
            other => panic!("the hub terminal is done, got {other:?}"),
        };
        assert_eq!(files.len(), 1, "layer {layer}");
        assert!(
            files[0].path.contains(layer),
            "the {layer} mode layer: {}",
            files[0].path
        );
    }
}

// ---------------------------------------------------------------------------
// Page failures — the retry budget and the run-level blocks
// ---------------------------------------------------------------------------

/// A persistently rate-limited listing exhausts the page-level budget
/// through T 2.3's circuit: the third consecutive backoff opens the
/// platform's breaker (TSK-12), so the fourth attempt is refused
/// *locally* — the adapter is never contacted again — and the run
/// blocks run-level with the `rate_limited` presentation code. The
/// backoff waits ride the same retry point the M2 budget did (the
/// hint when the platform sends one, else the TSK-11 ladder — here
/// 1ms hint / 2s ladder / 5s ladder, all simulated-clock instant).
#[tokio::test(start_paused = true)]
async fn rate_limited_budget_exhaustion_blocks_the_run() {
    let harness = harness("budget").await;
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![
            // Both retryable failure kinds — the 429 with a hint, and a
            // transport failure (the ladder branch) — mixed: each is one
            // 退避 on the platform's entry.
            ListingStep::RateLimited(Some(Duration::from_millis(1))),
            ListingStep::Network,
            ListingStep::RateLimited(None),
            ListingStep::RateLimited(Some(Duration::from_millis(1))),
        ],
    );
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Failed).await;
    assert_eq!(terminal.failure_code.as_deref(), Some("rate_limited"));
    assert_eq!(terminal.stats.total_items, 0);
    // T 2.3: the third consecutive backoff opened the platform's
    // circuit — the fourth attempt (still inside the page budget) is
    // refused by the engine without a network round-trip.
    assert_eq!(
        harness.adapter.fetch_count(&key),
        3,
        "the circuit refuses the fourth attempt locally (TSK-12 暂停该平台拉取)"
    );
}

/// A mid-run LoginExpired (page 2 of 2) blocks the run run-level with
/// `login_expired` — the items that already landed keep their terminal
/// states (§3.2's freeze, mirroring a cancel), and the run row records
/// the readable reason.
#[tokio::test]
async fn login_expired_mid_run_blocks_the_run() {
    let harness = harness("login").await;
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![
            ListingStep::Page {
                works: vec![
                    ("w-001".into(), 1_733_241_600),
                    ("w-002".into(), 1_733_241_500),
                ],
                next: Some("p2"),
            },
            ListingStep::LoginExpired,
        ],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Failed).await;
    assert_eq!(terminal.failure_code.as_deref(), Some("login_expired"));
    // The landed items keep their terminals (the run-level block never
    // rewrites item states).
    let items = harness.store.items_of_run(run_id).unwrap();
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item.state == ItemState::Succeeded));
    assert_eq!(terminal.stats.succeeded, 2);
}

// ---------------------------------------------------------------------------
// Item-level failures, retries, and the terminal judgments
// ---------------------------------------------------------------------------

/// A mixed batch (one paid work, one healthy one) judges `partial`:
/// the paid item lands `rejected` with the `paid_content` reason (its
/// own fetch refuses it — never the page), the healthy one succeeds,
/// and the run row's failure code names the first negative item's
/// reason.
#[tokio::test]
async fn mixed_batch_judges_partial() {
    let harness = harness("partial").await;
    harness.adapter.set("w-paid", WorkBehavior::Paid);
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![ListingStep::Page {
            works: vec![
                ("w-paid".into(), 1_733_241_600),
                ("w-healthy".into(), 1_733_241_500),
            ],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Partial).await;
    assert_eq!(terminal.stats.rejected, 1);
    assert_eq!(terminal.stats.succeeded, 1);
    assert_eq!(terminal.failure_code.as_deref(), Some("paid_content"));
    let items = harness.store.items_of_run(run_id).unwrap();
    assert_eq!(items[0].state, ItemState::Rejected);
    assert_eq!(items[0].failure_code.as_deref(), Some("paid_content"));
    assert_eq!(items[1].state, ItemState::Succeeded);
}

/// An empty listing (a visible author with no public works yet) judges
/// `succeeded` vacuously — the run did its job and found nothing.
#[tokio::test]
async fn empty_listing_judges_succeeded() {
    let harness = harness("empty").await;
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![ListingStep::Page {
            works: vec![],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.total_items, 0);
    // The hub terminal landed too (done with no files).
    let snapshot = await_hub_terminal(&harness, run_id).await;
    assert!(snapshot.status.is_terminal());
}

/// A failed batch item retries **inside the original run** through the
/// T 2.1 retry primitive (重试不新建 Run): the network-failing item
/// lands `failed`, the run judges `partial`; the platform recovers, one
/// `retry_item` re-executes the item through the same per-item
/// pipeline (its ledger preset — the exact retry-path shape), and the
/// run re-judges `succeeded` with the backjump counted. This is the
/// item-retry half of FR-DL-02-A1's M2 satisfaction (the automatic
/// in-run backoff loop is T 2.3's).
#[tokio::test]
async fn batch_items_retry_in_place_within_the_original_run() {
    let harness = harness("retry").await;
    harness.adapter.set("w-flaky", WorkBehavior::Network);
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![ListingStep::Page {
            works: vec![
                ("w-flaky".into(), 1_733_241_600),
                ("w-healthy".into(), 1_733_241_500),
            ],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    // The flaky item fails (retryable bucket); the run judges partial.
    let partial = await_run_state(&harness, run_id, RunState::Partial).await;
    assert_eq!(partial.stats.failed, 1);
    assert_eq!(partial.stats.succeeded, 1);
    let items = harness.store.items_of_run(run_id).unwrap();
    let flaky = items
        .iter()
        .find(|item| item.work_id == "w-flaky")
        .expect("the flaky item");
    assert_eq!(flaky.state, ItemState::Failed);
    assert_eq!(flaky.failure_code.as_deref(), Some("network"));

    // The platform recovers; the retry re-executes in place.
    harness.adapter.set("w-flaky", WorkBehavior::Serve);
    let reopened = harness
        .engine
        .retry_item(flaky.id)
        .await
        .expect("the retry reopens");
    assert_eq!(reopened, run_id, "重试不新建 Run");
    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.succeeded, 2);
    assert_eq!(terminal.stats.retries, 1, "the backjump counted");
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);
    let after = harness.store.items_of_run(run_id).unwrap();
    assert!(
        after
            .iter()
            .find(|item| item.work_id == "w-flaky")
            .expect("the flaky item")
            .state
            == ItemState::Succeeded
    );
}

// ---------------------------------------------------------------------------
// The mode-selection mechanism (create_list_task — the T 2.6 entry)
// ---------------------------------------------------------------------------

/// The creation entry persists the selected mode: a homepage link
/// parses `author_posts`, the J2 tab choice (`author_likes`) rides the
/// task row via `create_list_task` + `ParsedTarget::with_kind`, and the
/// run pages the **likes** listing — on every re-run (the first
/// resolution wins; a homepage re-parse never clobbers the mode).
#[tokio::test]
async fn create_list_task_with_selected_mode_pages_that_mode() {
    let harness = harness("mode-select").await;
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![ListingStep::Page {
            works: vec![("w-post-only".into(), 1_733_241_600)],
            next: None,
        }],
    );
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorLikes),
        vec![
            ListingStep::Page {
                works: vec![("w-like-1".into(), 1_733_241_600)],
                next: Some("p2"),
            },
            ListingStep::Page {
                works: vec![("w-like-2".into(), 1_733_241_500)],
                next: None,
            },
        ],
    );

    // The J2 creation flow: parse the homepage, substitute the selected
    // tab, persist the task with its resolved target.
    let target = harness
        .registry
        .parse_url("tpipe://author/author-1")
        .await
        .expect("the homepage parses");
    assert_eq!(target.kind, TargetKind::AuthorPosts);
    let selected = target.with_kind(TargetKind::AuthorLikes);
    let task_id = harness
        .engine
        .create_list_task(
            "tpipe://author/author-1",
            &selected,
            &DownloadOptions::default(),
        )
        .await
        .expect("the list task persists");
    let task = harness.store.task(task_id).unwrap();
    assert_eq!(
        task.target.expect("resolved at creation").kind,
        TargetKind::AuthorLikes,
        "the mode selection lives in the task row"
    );

    // The run pages the selected listing, not the URL's parse default.
    let run_id = spawn(&harness, task_id).await;
    await_run_state(&harness, run_id, RunState::Succeeded).await;
    let items = harness.store.items_of_run(run_id).unwrap();
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order, ["w-like-1", "w-like-2"]);
    assert_eq!(
        harness.adapter.fetch_count(&ListingKey::Author(
            "author-1".into(),
            TargetKind::AuthorPosts
        )),
        0,
        "the posts listing was never paged"
    );

    // A re-run keeps the mode (the first resolution wins). The mock's
    // listing answers are per-run fixtures — the second run's pages are
    // programmed fresh, still the likes listing.
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorLikes),
        vec![
            ListingStep::Page {
                works: vec![("w-like-1".into(), 1_733_241_600)],
                next: Some("p2"),
            },
            ListingStep::Page {
                works: vec![("w-like-2".into(), 1_733_241_500)],
                next: None,
            },
        ],
    );
    let run_id_2 = spawn(&harness, task_id).await;
    await_run_state(&harness, run_id_2, RunState::Succeeded).await;
    let items_2 = harness.store.items_of_run(run_id_2).unwrap();
    let order_2: Vec<&str> = items_2.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(
        order_2,
        ["w-like-1", "w-like-2"],
        "the re-run still pages likes"
    );
    assert_eq!(
        harness.adapter.fetch_count(&ListingKey::Author(
            "author-1".into(),
            TargetKind::AuthorPosts
        )),
        0,
        "the re-run never paged the posts listing"
    );
}

// ---------------------------------------------------------------------------
// Cancellation mid-batch (§3.2's only cancel edge, batch-shaped)
// ---------------------------------------------------------------------------

/// Cancelling mid-batch marks the run `cancelled`; the gated item keeps
/// the state it stopped at (no re-judgment overwrites the terminal),
/// and the pages already consumed stay consumed.
#[tokio::test]
async fn cancellation_mid_batch_freezes_items() {
    let harness = harness("cancel").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-001", WorkBehavior::Gate(Arc::clone(&gate)));
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![
            ListingStep::Page {
                works: vec![("w-001".into(), 1_733_241_600)],
                next: Some("p2"),
            },
            ListingStep::Page {
                works: vec![("w-002".into(), 1_733_241_500)],
                next: None,
            },
        ],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    // Wait until the item is executing (gated mid-fetch), then cancel.
    let deadline = Instant::now() + Duration::from_secs(10);
    let item_id = loop {
        let items = harness.store.items_of_run(run_id).unwrap();
        if let Some(item) = items
            .iter()
            .find(|item| item.state == ItemState::FetchingMeta)
        {
            break item.id;
        }
        assert!(Instant::now() < deadline, "the gated item never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    harness
        .engine
        .cancel_run(run_id)
        .await
        .expect("the running run cancels");

    // Release the gate: the executor unwinds — no judgment overwrites
    // the cancelled terminal, the item keeps its frozen state.
    gate.notify_one();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        harness.store.run(run_id).unwrap().state,
        RunState::Cancelled
    );
    let item = harness.store.item(item_id).unwrap();
    assert!(
        matches!(item.state, ItemState::FetchingMeta | ItemState::Downloading),
        "the cancelled run's item is frozen mid-flight (got {:?})",
        item.state
    );
}

// ---------------------------------------------------------------------------
// The J1 boundary preserved (single-work entries refuse list kinds)
// ---------------------------------------------------------------------------

/// The J1-refused listing task never flips into the batch journey
/// (T 2.2 cross-review major): the single-work guard runs BEFORE the
/// target resolution, so a refused paste never persists a list-kind
/// target — and the journey router (the task row's stored kind) can
/// never route the task's re-execution into the batch walk with the
/// paste-time default snapshot. Both listing link shapes pin the same
/// chain: first run refused (`deferred_target`, 0 items), the task row
/// unresolved, the re-run refused the same way, the listing never
/// paged, no batch item rows.
#[tokio::test]
async fn j1_refused_listing_task_never_flips_into_the_batch_journey() {
    let harness = harness("j1-refuse-rerun").await;
    let posts_key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        posts_key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-never".into(), 1_733_241_600)],
            next: None,
        }],
    );
    let group_key = ListingKey::Variant("g-1".into(), ListingVariant::Collection);
    harness.adapter.program(
        group_key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-also-never".into(), 1_733_241_600)],
            next: None,
        }],
    );

    for url in ["tpipe://author/author-1", "tpipe://collection/g-1"] {
        // The J1 paste starts the run; the single-work journey refuses
        // it run-level — and never resolves the task's target.
        let run_id = harness
            .engine
            .start_single_work(url, None)
            .await
            .unwrap_or_else(|error| panic!("the J1 entry starts the run ({url}): {error}"));
        let first = await_run_state(&harness, run_id, RunState::Failed).await;
        assert_eq!(
            first.failure_code.as_deref(),
            Some("deferred_target"),
            "the first run refuses ({url})"
        );
        assert_eq!(first.stats.total_items, 0, "no batch started ({url})");
        let task = harness.store.task(first.task_id).unwrap();
        assert!(
            task.target.is_none(),
            "the refused paste never resolves a list-kind target ({url})"
        );

        // Re-executing the refused task: still the single-work
        // journey's refusal — never the batch walk.
        let run_id_2 = spawn(&harness, first.task_id).await;
        let second = await_run_state(&harness, run_id_2, RunState::Failed).await;
        assert_eq!(
            second.failure_code.as_deref(),
            Some("deferred_target"),
            "the re-run refuses the same way ({url})"
        );
        assert_eq!(second.stats.total_items, 0, "still no batch ({url})");
        let items = harness.store.items_of_run(run_id_2).unwrap();
        assert!(items.is_empty(), "no batch item rows exist ({url})");
    }

    // The listings were never paged — neither the author's posts nor
    // the collection group.
    assert_eq!(harness.adapter.fetch_count(&posts_key), 0);
    assert_eq!(harness.adapter.fetch_count(&group_key), 0);
}

/// The J1 surfaces still refuse listing links the M1 way (the J1
/// journey is single-work; the J2 creation flow is the listing entry):
/// `start_single_work` on an author link starts the run, and the run's
/// own guard refuses it run-level — `failed{deferred_target}`, zero
/// items — the shape the J1 error surfaces have rendered since M1
/// (T 2.2 must not let the batch dispatch silently swallow it).
#[tokio::test]
async fn j1_single_work_entry_still_refuses_listing_links() {
    let harness = harness("j1-boundary").await;
    let run_id = harness
        .engine
        .start_single_work("tpipe://author/author-1", None)
        .await
        .expect("the J1 entry starts the run (the refusal is the run's)");
    let terminal = await_run_state(&harness, run_id, RunState::Failed).await;
    assert_eq!(terminal.failure_code.as_deref(), Some("deferred_target"));
    assert_eq!(terminal.stats.total_items, 0, "no batch was started");
}

// ---------------------------------------------------------------------------
// T 2.3 — the concurrency gate (TSK-05), backoff ladder (TSK-11), and
// platform circuit breaker (TSK-12) over the real engine
// ---------------------------------------------------------------------------

/// TSK-05's range authority through the engine surface (1–8 legal, both
/// bounds in, 0/9 rejected) and the spec's default: a fresh engine runs
/// the gate at 3, and a move the engine accepts is the value it reports.
#[tokio::test]
async fn engine_concurrency_default_and_range() {
    let harness = harness("gate-range").await;
    assert_eq!(
        harness.engine.concurrency(),
        3,
        "TSK-05: the gate defaults to 3"
    );
    for legal in [1, 8, 4] {
        harness
            .engine
            .set_concurrency(legal)
            .expect("the legal limit moves");
        assert_eq!(harness.engine.concurrency(), legal);
    }
    for rejected in [0, 9] {
        let error = harness
            .engine
            .set_concurrency(rejected)
            .expect_err("outside 1..=8");
        assert_eq!(error.requested, rejected);
    }
    // A rejected move leaves the standing limit untouched.
    assert_eq!(harness.engine.concurrency(), 4);
}

/// Starts one gated single-work run (the concurrency-injection pin):
/// the work's metadata fetch parks on `gate` until released, so the
/// run holds its concurrency-gate slot indefinitely.
async fn gated_single_work(harness: &Harness, work_id: &str, gate: &Arc<Notify>) -> u64 {
    harness
        .adapter
        .set(work_id, WorkBehavior::Gate(Arc::clone(gate)));
    harness
        .engine
        .start_single_work(&format!("tpipe://work/{work_id}"), None)
        .await
        .expect("the gated run starts")
}

/// How many of the given runs currently sit in the state.
fn runs_in_state(harness: &Harness, run_ids: &[u64], state: RunState) -> usize {
    run_ids
        .iter()
        .filter(|id| harness.store.run(**id).is_ok_and(|run| run.state == state))
        .count()
}

/// Waits (bounded, real time — these tests hold runs on mock gates, not
/// timers) until the run rows show `running` running and `queued`
/// queued.
async fn await_gate_shape(
    harness: &Harness,
    run_ids: &[u64],
    running: usize,
    queued: usize,
    label: &str,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let now_running = runs_in_state(harness, run_ids, RunState::Running);
        let now_queued = runs_in_state(harness, run_ids, RunState::Queued);
        if now_running == running && now_queued == queued {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the gate never reached {running} running / {queued} queued ({label}); \
             currently {now_running} running / {now_queued} queued"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The concurrency-injection core (TSK-05, 并发注入): with the gate at 2,
/// three concurrent runs show exactly 2 `running` and the third parked
/// `queued` — the §3.2 `获得并发闸门` edge is a real wait. Releasing one
/// holder admits the queued run; every run completes.
#[tokio::test]
async fn gate_bounds_concurrent_runs_and_queues_the_overflow() {
    let harness = harness("gate-overflow").await;
    harness
        .engine
        .set_concurrency(2)
        .expect("pin the gate at 2");

    let gate_a = Arc::new(Notify::new());
    let gate_b = Arc::new(Notify::new());
    let gate_c = Arc::new(Notify::new());
    let run_a = gated_single_work(&harness, "w-hold-a", &gate_a).await;
    let run_b = gated_single_work(&harness, "w-hold-b", &gate_b).await;
    let run_c = gated_single_work(&harness, "w-hold-c", &gate_c).await;
    let run_ids = [run_a, run_b, run_c];

    // 2 running, 1 queued — the third never started executing.
    await_gate_shape(&harness, &run_ids, 2, 1, "full gate").await;

    // Release one holder: the queued run is admitted.
    gate_a.notify_one();
    await_run_state(&harness, run_a, RunState::Succeeded).await;
    await_gate_shape(&harness, &run_ids, 2, 0, "after the first release").await;

    // Release the rest: every run completes.
    gate_b.notify_one();
    gate_c.notify_one();
    for run_id in run_ids {
        await_run_state(&harness, run_id, RunState::Succeeded).await;
    }
}

/// A gate move takes effect immediately (闸门调整即时生效不重启): growth
/// admits the queued run the moment `set_concurrency` returns (no slot
/// was released); a following shrink re-bounds the gate — the queued
/// newcomer stays queued until BOTH in-flight runs finish (the reclaim
/// consumes the first release), then proceeds.
#[tokio::test]
async fn gate_moves_take_effect_immediately() {
    let harness = harness("gate-move").await;
    harness
        .engine
        .set_concurrency(1)
        .expect("pin the gate at 1");

    let gate_a = Arc::new(Notify::new());
    let gate_b = Arc::new(Notify::new());
    let gate_c = Arc::new(Notify::new());
    let run_a = gated_single_work(&harness, "w-move-a", &gate_a).await;
    let run_b = gated_single_work(&harness, "w-move-b", &gate_b).await;
    await_gate_shape(&harness, &[run_a, run_b], 1, 1, "the full 1-gate").await;

    // Growth: run B is admitted immediately — nothing was released, the
    // resize alone let it through.
    harness.engine.set_concurrency(2).expect("grow to 2");
    await_gate_shape(&harness, &[run_a, run_b], 2, 0, "grown gate").await;

    // Shrink back to 1 with both slots held; a third run queues.
    harness.engine.set_concurrency(1).expect("shrink to 1");
    let run_c = gated_single_work(&harness, "w-move-c", &gate_c).await;
    await_gate_shape(&harness, &[run_a, run_b, run_c], 2, 1, "post-shrink").await;

    // Releasing A feeds the shrink's reclaimer — C must stay queued
    // (bounded negative window, real time).
    gate_a.notify_one();
    await_run_state(&harness, run_a, RunState::Succeeded).await;
    let deadline = Instant::now() + Duration::from_millis(300);
    while Instant::now() < deadline {
        assert_eq!(
            runs_in_state(&harness, &[run_c], RunState::Queued),
            1,
            "the reclaimed slot does not admit a new run (limit 1, B still in flight)"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Releasing B returns the slot: C proceeds and every run completes.
    gate_b.notify_one();
    gate_c.notify_one();
    for run_id in [run_b, run_c] {
        await_run_state(&harness, run_id, RunState::Succeeded).await;
    }
}

/// TSK-11's ladder through the real walk (simulated clock): two
/// consecutive hint-less 429s back off 1s then 2s — each wait published
/// as the J2-E `backing_off{platform, remaining_secs}` payload on the
/// `run_progress` channel — and the third attempt succeeds, resetting
/// the platform's gauge so the run completes fully (退避后全量完成).
#[tokio::test(start_paused = true)]
async fn tsk11_ladder_waits_publish_the_j2e_backing_off_payload() {
    let harness = harness("ladder").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![
            ListingStep::RateLimited(None),
            ListingStep::RateLimited(None),
            ListingStep::Page {
                works: vec![
                    ("w-001".into(), 1_733_241_600),
                    ("w-002".into(), 1_733_241_500),
                ],
                next: None,
            },
        ],
    );
    let mut snapshots = harness.engine.subscribe();
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.succeeded, 2, "退避后全量完成");
    assert_eq!(
        harness.adapter.fetch_count(&key),
        3,
        "the two refusals plus the successful third attempt"
    );

    // The J2-E payload: one backing_off snapshot per wait, each carrying
    // the platform and the remaining seconds (the ladder's steps 1 and
    // 2 — the data face T 2.7 renders as 平台限流，自动退避中…预计 mm:ss).
    let mut waits = Vec::new();
    while let Ok(snapshot) = snapshots.try_recv() {
        if snapshot.run_id != run_id {
            continue;
        }
        if let lumicatch_lib::core::acquisition::WorkStatus::BackingOff {
            platform,
            remaining_secs,
        } = snapshot.status
        {
            assert_eq!(platform, "tpipe");
            waits.push(remaining_secs);
        }
    }
    assert_eq!(waits, vec![1, 2], "the TSK-11 ladder: 1s then 2s");
}

/// TSK-12's single-platform pause (熔断只影响单平台): run 1's three
/// consecutive backoffs open tpipe's circuit; a second tpipe run is
/// then blocked `rate_limited` **without a single page fetch** (the
/// refusal is engine-local), while a qpipe run on the same engine
/// completes normally — the tripped entry is never consulted for it.
#[tokio::test(start_paused = true)]
async fn tsk12_open_circuit_pauses_only_the_tripped_platform() {
    let harness = harness("breaker-isolate").await;
    let tripped_key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        tripped_key.clone(),
        vec![
            ListingStep::RateLimited(None),
            ListingStep::RateLimited(None),
            ListingStep::RateLimited(None),
        ],
    );
    // The second tpipe run's listing: programmed to succeed — proving
    // the block happens before any fetch.
    harness.adapter.program(
        ListingKey::Author("author-2".into(), TargetKind::AuthorPosts),
        vec![ListingStep::Page {
            works: vec![("w-never".into(), 1_733_241_600)],
            next: None,
        }],
    );
    // The qpipe run's listing: a healthy page.
    harness.second.program(
        ListingKey::Author("author-9".into(), TargetKind::AuthorPosts),
        vec![ListingStep::Page {
            works: vec![("w-q-001".into(), 1_733_241_600)],
            next: None,
        }],
    );

    // Run 1 trips the circuit: the third consecutive backoff opens it.
    let task_1 = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_1 = spawn(&harness, task_1).await;
    let blocked = await_run_state(&harness, run_1, RunState::Failed).await;
    assert_eq!(blocked.failure_code.as_deref(), Some("rate_limited"));
    assert_eq!(
        harness.adapter.fetch_count(&tripped_key),
        3,
        "the three refusals that tripped the circuit (the fourth attempt was refused locally)"
    );

    // Run 2 on the SAME platform: blocked fast, never fetched.
    let task_2 = list_task(&harness, "tpipe://author/author-2/posts").await;
    let run_2 = spawn(&harness, task_2).await;
    let fast_fail = await_run_state(&harness, run_2, RunState::Failed).await;
    assert_eq!(
        fast_fail.failure_code.as_deref(),
        Some("rate_limited"),
        "Run 标记 rate_limited (the TSK-12 presentation)"
    );
    assert_eq!(
        harness.adapter.fetch_count(&ListingKey::Author(
            "author-2".into(),
            TargetKind::AuthorPosts
        )),
        0,
        "暂停该平台所有拉取: the open circuit refused the fetch engine-locally"
    );

    // The qpipe run on the same engine completes — unaffected.
    let task_q = list_task(&harness, "qpipe://author/author-9/posts").await;
    let run_q = spawn(&harness, task_q).await;
    let healthy = await_run_state(&harness, run_q, RunState::Succeeded).await;
    assert_eq!(healthy.stats.succeeded, 1, "其他平台不受影响");
    assert_eq!(
        harness.second.fetch_count(&ListingKey::Author(
            "author-9".into(),
            TargetKind::AuthorPosts
        )),
        1
    );
}

/// TSK-12's auto-recovery (下周期自动恢复): after the cooldown elapses
/// (simulated clock — the M2 stand-in for the scheduler's next cycle),
/// the paused platform's circuit half-opens, the recovery probe is
/// allowed, and its success closes the circuit — a fresh run on the
/// platform completes normally again.
#[tokio::test(start_paused = true)]
async fn tsk12_circuit_recovers_after_the_cooldown() {
    let harness = harness("breaker-recover").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![
            ListingStep::RateLimited(None),
            ListingStep::RateLimited(None),
            ListingStep::RateLimited(None),
        ],
    );
    let task_1 = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_1 = spawn(&harness, task_1).await;
    await_run_state(&harness, run_1, RunState::Failed).await;

    // The cooldown elapses on the simulated clock (a fresh run inside
    // the window would still be refused — the same fast-fail as the
    // isolation scenario; the window here simply passes).
    tokio::time::sleep(BREAKER_COOLDOWN + Duration::from_secs(1)).await;

    // The platform recovered: the next run probes (half-open), succeeds,
    // and the run completes — 自动恢复, no user action.
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-recovered".into(), 1_733_241_600)],
            next: None,
        }],
    );
    let task_2 = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_2 = spawn(&harness, task_2).await;
    let recovered = await_run_state(&harness, run_2, RunState::Succeeded).await;
    assert_eq!(recovered.stats.succeeded, 1);

    // And the closed circuit stays closed: yet another run pages
    // normally (no refusal residue from the old trip).
    harness.adapter.program(
        key,
        vec![ListingStep::Page {
            works: vec![("w-after".into(), 1_733_241_600)],
            next: None,
        }],
    );
    let task_3 = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_3 = spawn(&harness, task_3).await;
    let after = await_run_state(&harness, run_3, RunState::Succeeded).await;
    assert_eq!(after.stats.succeeded, 1);
}

/// The page guard's dedicated code (T 2.2's review finding, landed with
/// T 2.3): a misbehaving adapter answering the same cursor forever hits
/// the engine's page ceiling and blocks run-level with
/// `page_limit_exceeded` — never the `network` code (an adapter
/// contract violation is not a network fault).
#[tokio::test(start_paused = true)]
async fn page_guard_blocks_with_the_dedicated_code() {
    let harness = harness("page-guard").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness
        .adapter
        .program(key.clone(), vec![ListingStep::Endless]);
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Failed).await;
    assert_eq!(
        terminal.failure_code.as_deref(),
        Some("page_limit_exceeded"),
        "the adapter-contract violation carries its own code"
    );
    assert_eq!(terminal.stats.total_items, 0);
    assert_eq!(
        harness.adapter.fetch_count(&key),
        10_000,
        "the guard tripped exactly at the ceiling"
    );
}
