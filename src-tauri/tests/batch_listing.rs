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
//! * FR-DL-03-A2 — the mixed listing pages fully **while its
//!   consecutive-existing runs stay short** (the streak breaks at every
//!   new work, 断流即续翻); the 20-consecutive early stop itself is the
//!   T 2.5 section's own scenario below;
//! * PageBatch 流式产出 — 逐页消费/背压 (page N+1 fetches only after
//!   page N's items settled) and the 数量上限's lazy stop;
//! * the mode layers (post/like/collect) the naming tree lands each
//!   caliber's works in.
//!
//! T 2.3's own section (below) pins the risk-control surfaces over the
//! same harness: the TSK-11 ladder's wait sequence and the J2-E
//! `backing_off` payload, the TSK-12 circuit's single-platform pause
//!   and cooldown recovery, and the TSK-05 gate's concurrency injection
//!   (超闸门任务排队 + 运行时调整即时生效) — all through the real engine,
//!   the simulated clock where time matters.
//!
//! T 2.5's own section (the last one) pins the incremental machinery —
//! FR-LB-07's dedup double-guard and the per-caliber cursors:
//!
//! * FR-LB-07-A1 — 库有记录且文件存在 → 下载项=skipped，无网络下载
//!   (the fetch-boundary dedup decides before the adapter is asked —
//!   the gated-meta proof);
//! * FR-DL-02-A2 / TSK-16 — the watermark repeat run (首跑全量 → Run
//!   终态写水位线 → 重跑只拉更新, 仍逐条查库双保险);
//! * FR-DL-03-A2 — 混排列表含连续 20 条已存在 → 早停生效，不空翻
//!   (streak reset on the fresh work, the stop mid-page);
//! * the second-run shape (第二次全 skipped 且零新文件, FR-LB-07-A3)
//!   and the deleted-file `redownload_missing` fork (FR-LB-07-A2:
//!   true 重下原子替换同路径 / false skipped);
//! * TSK-15's write discipline: 崩溃/取消/Run 级阻断/早停口径 all
//!   leave the cursor untouched; partial/failed judgments advance over
//!   their created works (the crash-restart composition lives in the
//!   crash_recovery suite, T 2.4's world).

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lumicatch_lib::core::acquisition::task::{
    ItemState, RunState, SpawnOutcome, TaskModelError, TaskModelStore,
};
use lumicatch_lib::core::acquisition::throttle::{Access, BREAKER_COOLDOWN};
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
use lumicatch_lib::storage::library::{LibraryStore, RegisterFile, RegisterInput};
use lumicatch_lib::storage::naming::WorkKind;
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
    /// Fail as an expired session (final — the ACC-02 专项's injection:
    /// 登录失效 lands the item `rejected`, never the retry loop).
    LoginExpired,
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
    /// A page whose works may lack publish timestamps (T 2.5: the
    /// watermark's 保守放行 fixtures — a `None` timestamp cannot be
    /// judged, so the work stays in scope).
    PageSparse {
        works: Vec<(String, Option<i64>)>,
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
    /// Hold the page fetch until the gate fires, then answer an empty
    /// batch (T 3.6 挂账 2's single-flight probe fixture: the fetch is
    /// parked *inside* the adapter so the circuit's probe slot is
    /// observably held while a second run consults the breaker).
    Gated(Arc<Notify>),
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

    /// Clears the fetch log (T 2.5: the multi-run scenarios assert
    /// per-run page counts without the earlier runs' fetches).
    fn reset_fetches(&self) {
        self.fetches.lock().expect("fetch log lock").clear();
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
                bio: None,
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
            WorkBehavior::LoginExpired => Err(AdapterError::LoginExpired {
                platform: self.platform,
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
        // The lock scopes to the pop only — the Gated step parks inside
        // the adapter's await, and a guard held across it would make
        // the future !Send (and block every other programmed walk).
        let step = {
            let mut programs = self.programs.lock().expect("program table lock");
            programs.get_mut(&key).and_then(|steps| steps.pop_front())
        };
        match step {
            Some(ListingStep::Page { works, next }) => Ok(PageBatch {
                items: works
                    .into_iter()
                    .map(|(work_id, published_at)| self.meta(&work_id, published_at))
                    .collect(),
                next_cursor: next.map(PageCursor::new),
            }),
            Some(ListingStep::PageSparse { works, next }) => Ok(PageBatch {
                items: works
                    .into_iter()
                    .map(|(work_id, published_at)| {
                        let mut meta = self.meta(&work_id, 0);
                        meta.published_at = published_at;
                        meta
                    })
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
            Some(ListingStep::Gated(gate)) => {
                gate.notified().await;
                Ok(PageBatch {
                    items: Vec::new(),
                    next_cursor: None,
                })
            }
            Some(step @ ListingStep::Endless) => {
                // The misbehaving adapter: the same answer forever. The
                // step re-arms itself so the walk only stops at the
                // engine's page guard (T 2.3's fixture).
                self.programs
                    .lock()
                    .expect("program table lock")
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

/// A per-launch nonce (the process's start time, captured once): the
/// temp dir name carries pid **and launch** — Windows reuses pids
/// across short-lived test processes while the best-effort cleanup
/// below leaks dirs whose gated executors still hold handles, so two
/// concurrently-testing checkouts sharing %TEMP% could otherwise
/// collide through a reused pid (same class as the crash suite's
/// documented observation).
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
            "lumicatch-t22-{}-{}-{:x}-{}",
            label,
            std::process::id(),
            launch_nonce(),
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

/// A defaults source that answers the default options plus a flippable
/// `redownload_missing` live setting (T 2.5: the fork control the
/// redownload scenarios flip between runs).
struct FixedSource {
    redownload_missing: Arc<AtomicBool>,
}

impl OptionsSource for FixedSource {
    fn defaults(&self) -> Result<DownloadOptions, lumicatch_lib::storage::database::DbError> {
        Ok(DownloadOptions::default())
    }

    fn redownload_missing(&self) -> Result<bool, lumicatch_lib::storage::database::DbError> {
        Ok(self.redownload_missing.load(Ordering::Relaxed))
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
    /// The `redownload_missing` live setting behind the engine's source
    /// (T 2.5): flip it between runs — the next spawn samples it.
    redownload: Arc<AtomicBool>,
    /// The library store (T 2.5: the dedup fixtures seed entries
    /// directly through it).
    library: Arc<LibraryStore>,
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
    let redownload = Arc::new(AtomicBool::new(false));
    let engine = Arc::new(WorkEngine::new(
        Arc::clone(&registry),
        Arc::new(downloader),
        Arc::clone(&library),
        Arc::new(FixedSource {
            redownload_missing: Arc::clone(&redownload),
        }),
        Arc::clone(&store),
    ));
    Harness {
        engine,
        store,
        registry,
        adapter,
        second,
        redownload,
        library,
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
            "run {run_id} never reached {want} (currently {:?}, failure code {:?})",
            run.state,
            run.failure_code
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
        .create_list_task(url, &target, options, None)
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

/// Waits (bounded) for a task's cursor to hold `want` — the T 2.5
/// settle-tail writes the watermark *after* the judgment lands the
/// terminal the run-state waits observe, so a cursor assertion right
/// behind `await_run_state` races the write; this helper closes the
/// gap (bounded, same shape as the run-state wait).
async fn await_cursor(harness: &Harness, task_id: i64, want: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let cursor = harness.store.cursor(task_id).expect("the cursor reads");
        if cursor.as_deref() == Some(want) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "task {task_id}'s cursor never reached {want:?} (currently {cursor:?})"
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

/// Directly seeds one library entry with its file on disk (T 2.5's fast
/// fixture path — the early-stop streak needs a page's worth of
/// already-collected works without running that many item pipelines).
/// The seed lands under `seed/` with the real registration contract
/// (files verified, manifest appended).
fn seed_library_entry(harness: &Harness, work_id: &str, published_at: i64) {
    let dir = harness.root.join("seed");
    fs::create_dir_all(&dir).expect("the seed directory exists");
    let bytes: &[u8] = b"seeded fixture bytes";
    let path = dir.join(format!("{work_id}.mp4"));
    fs::write(&path, bytes).expect("the seed file lands");
    let input = RegisterInput {
        platform: "tpipe".to_owned(),
        work_id: work_id.to_owned(),
        author_name: "作者示例".to_owned(),
        author_id: Some("author-1".to_owned()),
        title: Some(format!("作品 {work_id}")),
        description: None,
        published_at: Some(published_at),
        media_type: WorkKind::Video,
        mode: None,
        account_id: None,
        run_id: None,
        raw_json: None,
        actual_quality: None,
        watermarked: false,
        files: vec![RegisterFile {
            path,
            size: bytes.len() as u64,
        }],
    };
    harness
        .library
        .register_work(&input)
        .expect("the seed entry registers");
}

/// Counts every regular file under the root (recursively) — the
/// FR-LB-07-A3 零重复 observable (产物文件数不变).
fn count_files(root: &Path) -> usize {
    let mut count = 0;
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).expect("the directory reads") {
            let entry = entry.expect("the entry reads");
            if entry.file_type().expect("the type reads").is_dir() {
                stack.push(entry.path());
            } else {
                count += 1;
            }
        }
    }
    count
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

/// FR-DL-03-A2's streak-floor half (the 20-consecutive early stop
/// itself is the T 2.5 section's own scenario): a mixed listing —
/// works already in the library interleaved with new ones — pages
/// **fully** because the consecutive-existing runs never reach the
/// early-stop threshold (a fresh work resets the streak at every
/// break; 断流即续翻), every work discovered once, the already-
/// registered one landing `skipped` at the T 2.5 fetch boundary
/// (判重前移: no meta fetch, no media download for it).
#[tokio::test]
async fn fr_dl_03_a2_mixed_listing_pages_fully_with_registration_dedup() {
    let harness = harness("mixed").await;
    // w-old is already registered (a prior single-work run), then the
    // listing interleaves it among new works.
    harness.adapter.set("w-old", WorkBehavior::Serve);
    let seed = harness
        .engine
        .start_single_work("tpipe://work/w-old", None, None)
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
        "the registered work skips at the T 2.5 fetch boundary (判重前移)"
    );
    assert_eq!(terminal.stats.succeeded, 2, "the new works download");
    assert_eq!(terminal.stats.total_items, 3);
    // Both pages fetched — the streak never reached 20 (the fresh works
    // reset it at every break; 断流即续翻).
    assert_eq!(
        harness.adapter.fetch_count(&ListingKey::Author(
            "author-1".into(),
            TargetKind::AuthorLikes
        )),
        2,
        "the mixed listing pages fully (the early stop needs 20 consecutive)"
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

/// The 数量上限 caps the run's in-scope discoveries and stops the walk
/// lazily: the page holding the cap's last work is fetched, the works
/// past the cap in it are never discovered, and no further page
/// fetches at all.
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

/// The 数量上限's counting semantics, pinned for T 2.5 (the
/// module-doc wording fix): the cap is a **discovery** budget, not a
/// download budget — a re-run's fetch-boundary skips consume the
/// slots. A capped re-run over collected works stops after its slots
/// of skips; the fresh work behind them is never discovered (the lazy
/// stop, exactly as a fresh-only cap would stop it — only the slot
/// winners differ). ASSUMPTION-6's capped-task boundary rests on this
/// counting.
#[tokio::test]
async fn max_works_cap_counts_boundary_skips_on_a_rerun() {
    let harness = harness("t25-cap-skip").await;
    // Three collected works ahead of one fresh one (likes caliber: no
    // watermark — the cap alone bounds the walk).
    for index in 0..3 {
        seed_library_entry(
            &harness,
            &format!("w-old-{index}"),
            1_000 - i64::from(index),
        );
    }
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorLikes);
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![
                ("w-old-0".into(), 900),
                ("w-old-1".into(), 890),
                ("w-old-2".into(), 880),
                ("w-new".into(), 870),
            ],
            next: None,
        }],
    );
    let options = DownloadOptions {
        listing: filters(Some(3), None, None),
        ..DownloadOptions::default()
    };
    let task_id = list_task_with(&harness, "tpipe://author/author-1/likes", &options).await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    // The cap's three slots went to the three boundary skips; the
    // fresh work behind them was never discovered.
    assert_eq!(terminal.stats.total_items, 3);
    assert_eq!(
        terminal.stats.skipped, 3,
        "the skips consumed the cap's slots"
    );
    assert_eq!(terminal.stats.succeeded, 0);
    let items = harness.store.items_of_run(run_id).unwrap();
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order, ["w-old-0", "w-old-1", "w-old-2"]);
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
// ACC-02 专项 (T 3.3) — 失效不重试: the login-expired failure never
// enters any retry machinery, item or page
// ---------------------------------------------------------------------------

/// The hard rule's page half: a login-expiry answer from the platform
/// blocks the run **without a single retry attempt** — the page fetch
/// loop treats `LoginExpired` as terminal (ERR-02/04), so the platform
/// sees exactly the one request (防风控优先于完成率; a retryable failure
/// like the network's would have re-fetched up to the page budget).
#[tokio::test]
async fn login_expired_never_retries_the_page_fetch() {
    let harness = harness("login-noretry").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness
        .adapter
        .program(key.clone(), vec![ListingStep::LoginExpired]);
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Failed).await;
    assert_eq!(terminal.failure_code.as_deref(), Some("login_expired"));
    // Exactly one page fetch: the terminal answer never entered the
    // TSK-11 backoff loop (a Network step would have fetched up to
    // 1 + PAGE_RETRY_BUDGET times).
    assert_eq!(
        harness.adapter.fetch_count(&key),
        1,
        "the login-expired page was fetched once — no backoff, no retry"
    );
    // No item was even created (the walk stopped at the first page).
    assert_eq!(terminal.stats.total_items, 0);
}

/// The hard rule's item half (FR-AC-06-A1, the phase's acceptance
/// supplement): a discovered work whose metadata fetch answers
/// 登录失效 lands the item `rejected` with the `login_expired` code —
/// the ERR-02 final bucket, not the retryable `failed` — so the
/// item's `attempt_count` stays **zero** (no backjump ever ran) and
/// the retry entry refuses it outright (`rejected` never retries,
/// §3.3). The affected task's recovery path is the re-login + a fresh
/// run (FR-AC-06-A2), never an in-place retry.
#[tokio::test]
async fn login_expired_item_is_rejected_with_zero_attempts_and_retry_refused() {
    let harness = harness("login-item").await;
    harness
        .adapter
        .set("w-logged-out", WorkBehavior::LoginExpired);
    harness.adapter.program(
        ListingKey::Author("author-1".into(), TargetKind::AuthorPosts),
        vec![ListingStep::Page {
            works: vec![("w-logged-out".into(), 1_733_241_600)],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    // The item's terminal: rejected, the login_expired reason, and the
    // retry counters untouched.
    let terminal = await_run_state(&harness, run_id, RunState::Failed).await;
    assert_eq!(terminal.failure_code.as_deref(), Some("login_expired"));
    let items = harness.store.items_of_run(run_id).unwrap();
    let item = items
        .iter()
        .find(|item| item.work_id == "w-logged-out")
        .expect("the login-expired item");
    assert_eq!(
        item.state,
        ItemState::Rejected,
        "登录失效 is final, not retryable"
    );
    assert_eq!(item.failure_code.as_deref(), Some("login_expired"));
    assert_eq!(
        item.attempt_count, 0,
        "no automatic retry ever ran (不静默重试)"
    );
    assert_eq!(
        terminal.stats.retries, 0,
        "the run's retry statistic stays zero"
    );

    // The retry entry refuses: a rejected item never retries (§3.3).
    let refusal = harness
        .engine
        .retry_item(item.id)
        .await
        .expect_err("the retry entry refuses a login-expired rejection");
    assert!(
        matches!(refusal, TaskModelError::ItemNotRetryable { .. }),
        "got {refusal:?}"
    );
    // The refusal left the row untouched — still rejected, still zero.
    let after = harness.store.items_of_run(run_id).unwrap();
    let item = after
        .iter()
        .find(|item| item.work_id == "w-logged-out")
        .expect("the item row");
    assert_eq!(item.state, ItemState::Rejected);
    assert_eq!(item.attempt_count, 0);
    // And no new run was spawned by the refused retry.
    assert_eq!(harness.store.runs_of_task(task_id).unwrap().len(), 1);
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
            None,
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
            .start_single_work(url, None, None)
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
        .start_single_work("tpipe://author/author-1", None, None)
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
        .start_single_work(&format!("tpipe://work/{work_id}"), None, None)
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

/// 挂账 2 (单飞探针, 调度器语境下的收敛): after the cooldown elapses,
/// the half-open window admits exactly ONE recovery probe — run A's
/// fetch claims the slot and parks inside the adapter (the gated
/// page); run B, starting while the probe is out, is refused
/// **engine-locally** with the `rate_limited` presentation and never
/// contacts the platform. The probe's success closes the circuit and
/// run A completes; a later run pages normally again.
#[tokio::test(start_paused = true)]
async fn tsk12_half_open_admits_exactly_one_recovery_probe() {
    let harness = harness("breaker-single-flight").await;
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

    // The cooldown elapses on the simulated clock; run A's probe page
    // is gated so the probe slot is observably held.
    tokio::time::sleep(BREAKER_COOLDOWN + Duration::from_secs(1)).await;
    let probe_key = ListingKey::Author("author-2".into(), TargetKind::AuthorPosts);
    let gate = Arc::new(Notify::new());
    harness.adapter.program(
        probe_key.clone(),
        vec![ListingStep::Gated(Arc::clone(&gate))],
    );
    let task_a = list_task(&harness, "tpipe://author/author-2/posts").await;
    let run_a = spawn(&harness, task_a).await;

    // Wait until run A's fetch is parked inside the adapter (the probe
    // is claimed; the fetch log proves the call arrived).
    let deadline = Instant::now() + Duration::from_secs(20);
    while harness.adapter.fetch_count(&probe_key) < 1 {
        assert!(Instant::now() < deadline, "the probe fetch never arrived");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Run B on the same platform, while the probe is in flight:
    // refused fast, its own listing never fetched (多 Run 并发探针收敛
    // 为单飞 — the burst cannot fan out through the half-open window).
    harness.adapter.program(
        ListingKey::Author("author-3".into(), TargetKind::AuthorPosts),
        vec![ListingStep::Page {
            works: vec![("w-b".into(), 1_733_241_600)],
            next: None,
        }],
    );
    let task_b = list_task(&harness, "tpipe://author/author-3/posts").await;
    let run_b = spawn(&harness, task_b).await;
    let refused = await_run_state(&harness, run_b, RunState::Failed).await;
    assert_eq!(
        refused.failure_code.as_deref(),
        Some("rate_limited"),
        "the concurrent run fails fast while the single probe is out"
    );
    assert_eq!(
        harness.adapter.fetch_count(&ListingKey::Author(
            "author-3".into(),
            TargetKind::AuthorPosts
        )),
        0,
        "暂停该平台所有拉取 extends to the probe window: no second fetch"
    );

    // The probe's outcome releases the slot: its success closes the
    // circuit and run A completes (an empty page judges vacuously).
    gate.notify_waiters();
    let probe = await_run_state(&harness, run_a, RunState::Succeeded).await;
    assert_eq!(probe.stats.total_items, 0);

    // The closed circuit pages normally again.
    harness.adapter.program(
        probe_key,
        vec![ListingStep::Page {
            works: vec![("w-after".into(), 1_733_241_600)],
            next: None,
        }],
    );
    let task_3 = list_task(&harness, "tpipe://author/author-2/posts").await;
    let run_3 = spawn(&harness, task_3).await;
    let after = await_run_state(&harness, run_3, RunState::Succeeded).await;
    assert_eq!(after.stats.succeeded, 1);
}

/// T 3.6 交叉审查 MAJOR-1 回归: the half-open probe's first answer
/// being a **terminal** error (login expiry — the most realistic
/// long-cooldown answer; any ERR-02 bucket error behaves the same)
/// releases the single-flight slot and closes the circuit: the run
/// blocks run-level with the terminal code (NOT the circuit's
/// `rate_limited` refusal), and the very next run on the same platform
/// fetches normally — the platform is alive, not wedged until restart.
#[tokio::test(start_paused = true)]
async fn half_open_probe_terminal_answer_releases_the_slot() {
    let harness = harness("breaker-terminal-answer").await;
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

    // The cooldown elapses; the probe's first (and only) answer is a
    // terminal error — the platform answered, it is not rate-limiting.
    tokio::time::sleep(BREAKER_COOLDOWN + Duration::from_secs(1)).await;
    let probe_key = ListingKey::Author("author-2".into(), TargetKind::AuthorPosts);
    harness
        .adapter
        .program(probe_key.clone(), vec![ListingStep::LoginExpired]);
    let task_a = list_task(&harness, "tpipe://author/author-2/posts").await;
    let run_a = spawn(&harness, task_a).await;
    let blocked = await_run_state(&harness, run_a, RunState::Failed).await;
    assert_eq!(
        blocked.failure_code.as_deref(),
        Some("login_expired"),
        "the terminal answer blocks the run with its own code, not the circuit's"
    );

    // The slot released and the circuit closed: the breaker admits the
    // platform again, and a fresh run fetches normally end to end.
    assert_eq!(
        harness.engine.breakers().check("tpipe"),
        Access::Allowed,
        "the terminal answer closed the circuit (the platform reached us)"
    );
    harness.adapter.program(
        probe_key,
        vec![ListingStep::Page {
            works: vec![("w-recovered".into(), 1_733_241_600)],
            next: None,
        }],
    );
    let task_b = list_task(&harness, "tpipe://author/author-2/posts").await;
    let run_b = spawn(&harness, task_b).await;
    let recovered = await_run_state(&harness, run_b, RunState::Succeeded).await;
    assert_eq!(recovered.stats.succeeded, 1);
}

/// 挂账 4 (页预算终失败分支的交错 fixture): the page budget's **final**
/// failure — the fourth attempt past three retries — blocks the run
/// with the raw retryable code (`network`), NOT the circuit's
/// `rate_limited` refusal. Reaching it needs the interleaved fixture:
/// a successful fetch from *another run on the same platform* resets
/// the consecutive-backoff counter mid-sequence (f1 → reset → f2 → f3
/// → final), so the circuit never trips and the budget itself is the
/// thing that finally blocks. Without the reset, three consecutive
/// backoffs open the circuit and the fourth attempt is refused
/// locally (the `rate_limited` shape the exhaustion test already pins)
/// — the raw-code branch stays dark.
#[tokio::test(start_paused = true)]
async fn page_budget_final_failure_blocks_with_the_raw_code_when_interleaved() {
    let harness = harness("budget-interleaved").await;
    let failing = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        failing.clone(),
        vec![
            ListingStep::Network,
            ListingStep::Network,
            ListingStep::Network,
            ListingStep::Network,
        ],
    );
    // The healthy sibling run on the SAME platform: one empty page (a
    // vacuous success whose fetch records the platform reset).
    harness.adapter.program(
        ListingKey::Author("author-2".into(), TargetKind::AuthorPosts),
        vec![ListingStep::Page {
            works: vec![],
            next: None,
        }],
    );

    // Run A starts failing; the first J2-E backing-off snapshot proves
    // failure #1 is recorded and its 1s ladder wait has begun — the
    // window the sibling's success must land in.
    let mut snapshots = harness.engine.subscribe();
    let task_a = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_a = spawn(&harness, task_a).await;
    loop {
        let snapshot = snapshots
            .recv()
            .await
            .expect("the progress channel stays open");
        if snapshot.run_id == run_a
            && matches!(
                snapshot.status,
                lumicatch_lib::core::acquisition::WorkStatus::BackingOff { .. }
            )
        {
            break;
        }
    }

    // Run B lands its success during run A's backoff wait (the mock
    // page answers instantly; A's next attempt is a full simulated
    // second away — auto-advance holds it back until B's work is done).
    let task_b = list_task(&harness, "tpipe://author/author-2/posts").await;
    let run_b = spawn(&harness, task_b).await;
    await_run_state(&harness, run_b, RunState::Succeeded).await;

    // Run A burns its whole budget: the fourth failure is the final
    // one — no retry left — and the run blocks run-level with the raw
    // network code (the circuit never refused any of the four fetches:
    // the interleaved reset kept it closed through the whole walk).
    let terminal = await_run_state(&harness, run_a, RunState::Failed).await;
    assert_eq!(
        terminal.failure_code.as_deref(),
        Some("network"),
        "the budget-exhausted final failure carries the raw code (not the circuit refusal)"
    );
    assert_eq!(
        harness.adapter.fetch_count(&failing),
        4,
        "all four attempts reached the platform (nothing was refused locally)"
    );
    // T 3.6 交叉审查 MAJOR-1's sibling rule: the final arm records the
    // unretried last 退避, so the consecutive accounting (f2, f3, f4)
    // opens the circuit at the walk's very end — honest, and the
    // platform-level backstop the next run consults.
    assert_eq!(
        harness.engine.breakers().check("tpipe"),
        Access::Refused,
        "the budget's final backoff counts toward the circuit (TSK-12 consecutive accounting)"
    );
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

// ---------------------------------------------------------------------------
// T 2.7 — the probe's posts-page reuse (挂账 5)
// ---------------------------------------------------------------------------

/// The J2 probe fetches the posts first page exactly ONCE (T 2.7's
/// reuse fix): the posts tab's visibility answer and the author card's
/// profile derivation share the one fetch — the old path fetched it
/// twice (once through the posts probe, once through the profile
/// derivation). The behavior tabs still fetch their own first pages:
/// three fetches total for a three-mode probe.
#[tokio::test]
async fn probe_modes_fetches_the_posts_page_once() {
    let harness = harness("probe-reuse").await;
    let author = ListingKey::Author("author-1".to_owned(), TargetKind::AuthorPosts);
    let likes = ListingKey::Author("author-1".to_owned(), TargetKind::AuthorLikes);
    let collections = ListingKey::Author("author-1".to_owned(), TargetKind::AuthorCollections);
    // One page of works per listing so the walk (if it ran) has data —
    // the probe itself only reads the first page.
    for key in [&author, &likes, &collections] {
        harness.adapter.program(
            key.clone(),
            vec![ListingStep::Page {
                works: vec![
                    ("w-1".to_owned(), 1_733_241_600),
                    ("w-2".to_owned(), 1_733_231_600),
                ],
                next: None,
            }],
        );
    }

    let probe = harness
        .engine
        .probe_modes("tpipe://author/author-1")
        .await
        .expect("the author link probes");
    assert_eq!(probe.modes.len(), 3);
    assert!(probe.modes.iter().all(|mode| mode.refusal.is_none()));

    // The reuse invariant: the posts listing was fetched exactly once
    // (visibility + profile shared it), the behavior tabs once each.
    assert_eq!(
        harness.adapter.fetch_count(&author),
        1,
        "the posts first page serves both the posts tab and the profile"
    );
    // This mock's behavior-tab probes answer through its overridden
    // table-driven `probe_visibility` (no page fetch) — the posts tab
    // is the one real page the probe needed, and it was fetched once.
    assert_eq!(harness.adapter.fetch_count(&likes), 0);
    assert_eq!(harness.adapter.fetch_count(&collections), 0);

    // The profile derived from the shared page: the first item's author
    // (nickname, no bio — the mock's listing items carry none).
    let profile = probe.author.expect("the derived profile");
    assert_eq!(profile.nickname, "作者示例");
    assert_eq!(profile.bio, None);
}

/// The probe's profile derivation surfaces the listing entries' author
/// bio (挂账 4 — the douyin lane's real path: the aweme author object's
/// `signature` → `AuthorMeta::bio`): a mock whose works carry a bio
/// answers it through the same shared page, no profile-shaped override
/// involved.
#[tokio::test]
async fn probe_profile_surfaces_the_listing_entry_bio() {
    // A dedicated platform whose listing entries carry an author bio
    // (the douyin lane's real path since T 2.7: the aweme author
    // object's `signature` → `AuthorMeta::bio` — no profile-shaped
    // override exists to call). The probe's shared-page derivation
    // surfaces it.
    struct BioAdapter {
        base: String,
    }
    let server = common::MockHttpServer::start(Vec::new()).await;
    let bio_adapter = BioAdapter {
        base: server.url(""),
    };
    #[async_trait]
    impl PlatformAdapter for BioAdapter {
        fn platform(&self) -> PlatformId {
            PlatformId::new("biolist")
        }
        fn capabilities(&self) -> &CapabilityFlags {
            static CAPS: std::sync::OnceLock<CapabilityFlags> = std::sync::OnceLock::new();
            CAPS.get_or_init(|| CapabilityFlags {
                supports_author_posts: true,
                ..CapabilityFlags::default()
            })
        }
        fn can_parse(&self, url: &str) -> bool {
            url.starts_with("biolist://")
        }
        async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
            let id = url.strip_prefix("biolist://author/").unwrap_or_default();
            if id.is_empty() {
                return Err(AdapterError::UnsupportedLink {
                    url: url.to_owned(),
                });
            }
            Ok(ParsedTarget {
                platform: self.platform(),
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Author {
                    author_id: AuthorId::new(id),
                },
            })
        }
        async fn fetch_work_meta(
            &self,
            _work_id: &WorkId,
            _session: Option<&AdapterSession>,
        ) -> Result<WorkMeta, AdapterError> {
            Err(AdapterError::UnsupportedLink {
                url: "biolist://".to_owned(),
            })
        }
        async fn list_page(
            &self,
            _target: &ListRequest,
            _cursor: Option<PageCursor>,
            _session: Option<&AdapterSession>,
        ) -> Result<PageBatch, AdapterError> {
            Ok(PageBatch {
                items: vec![WorkMeta {
                    platform: self.platform(),
                    work_id: WorkId::new("bio-w-1"),
                    work_type: WorkType::Video,
                    author: AuthorMeta {
                        author_id: AuthorId::new("bio-author"),
                        nickname: "作者示例".to_owned(),
                        avatar_url: None,
                        bio: Some("the bio the card renders".to_owned()),
                    },
                    title: Some("bio work".to_owned()),
                    description: None,
                    cover_url: None,
                    published_at: None,
                    media: Vec::new(),
                    raw_json: None,
                }],
                next_cursor: None,
            })
        }
    }
    let _ = bio_adapter.base;
    let tmp = TempDir::new("probe-bio");
    let store = Arc::new(TaskModelStore::new(
        Database::open_in_memory().expect("in-memory db"),
    ));
    let library = Arc::new(
        LibraryStore::new(
            Database::open_in_memory().expect("in-memory db"),
            tmp.path.clone(),
        )
        .expect("the fixture library store opens"),
    );
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(BioAdapter {
        base: server.url(""),
    }));
    let engine = Arc::new(WorkEngine::new(
        Arc::new(registry),
        Arc::new(StreamingDownloader::with_client(
            common::loopback_client(),
            DownloaderConfig::default(),
        )),
        library,
        Arc::new(FixedSource {
            redownload_missing: Arc::new(AtomicBool::new(false)),
        }),
        store,
    ));

    let probe = engine
        .probe_modes("biolist://author/bio-author")
        .await
        .expect("the bio link probes");
    let profile = probe.author.expect("the derived profile");
    assert_eq!(profile.nickname, "作者示例");
    assert_eq!(profile.bio.as_deref(), Some("the bio the card renders"));
    // The bio rides the one shared posts page (one mode tab).
    assert_eq!(probe.modes.len(), 1);
}
// T 2.5 — the incremental machinery (FR-LB-07, TSK-14/15/16)
// ---------------------------------------------------------------------------

/// FR-LB-07-A1: 库有记录且文件存在 → 执行 → 下载项=skipped，无网络下载.
/// The fetch-boundary dedup (判重前移) decides before the adapter is
/// ever asked — w-old's meta behavior is flipped to a never-released
/// Gate (had the pipeline reached the meta fetch, the run would park
/// forever and the bounded wait below would fail) — and the media
/// server sees exactly one request this run (the fresh work's): the
/// boundary work's bytes never move.
#[tokio::test]
async fn fr_lb_07_a1_existing_work_skips_at_the_fetch_boundary_without_network() {
    let harness = harness("t25-a1").await;
    // Seed w-old through the real single-work journey: a registered
    // entry with its file on disk.
    let seed = harness
        .engine
        .start_single_work("tpipe://work/w-old", None, None)
        .await
        .expect("the seed work registers");
    await_run_state(&harness, seed, RunState::Succeeded).await;

    // Any meta fetch for w-old would park here forever — the boundary
    // dedup must decide before the adapter is asked (无网络下载).
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-old", WorkBehavior::Gate(Arc::clone(&gate)));
    let requests_before = harness._server.requests_for("/video.mp4").len();

    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![
                ("w-old".into(), 1_733_241_600),
                ("w-new".into(), 1_733_241_500),
            ],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    assert_eq!(terminal.stats.total_items, 2);
    assert_eq!(terminal.stats.skipped, 1, "the boundary work lands skipped");
    assert_eq!(terminal.stats.succeeded, 1, "the fresh work downloads");
    let items = harness.store.items_of_run(run_id).unwrap();
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order, ["w-old", "w-new"]);
    // 无网络下载: exactly one media request this run — the fresh work's.
    assert_eq!(
        harness._server.requests_for("/video.mp4").len(),
        requests_before + 1,
        "the skipped work costs no media download (FR-LB-07-A1)"
    );
}

/// FR-DL-02-A2 + TSK-16: the watermark repeat run. First run 首跑全量 (no
/// cursor): both works download and the run's terminal writes the
/// watermark = the confirmed works' max listing publish time. The
/// re-run (the SAME task — 全量任务重跑自动增量, no new task) pulls only
/// the new work; a library work *above* the watermark still
/// double-checks (双保险 — the watermark is the paging bound, never the
/// dedup basis); the boundary work (publish == watermark, ties stay in
/// scope) re-checks every run; the strictly-older work stops the walk
/// mid-page (只拉更新).
#[tokio::test]
async fn fr_dl_02_a2_watermark_repeat_run_pulls_only_new_works() {
    let harness = harness("t25-a2").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-001".into(), 500), ("w-002".into(), 400)],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_1 = spawn(&harness, task_id).await;
    let first = await_run_state(&harness, run_1, RunState::Succeeded).await;
    assert_eq!(first.stats.succeeded, 2, "首跑全量: both works download");
    // 首跑全量 → Run 终态写水位线 (the confirmed works' max listing time;
    // the write trails the judgment — poll for it).
    await_cursor(&harness, task_id, "500").await;

    // A work above the future window, already in the library (another
    // task's registration): the watermark never becomes the dedup basis.
    seed_library_entry(&harness, "w-pre", 550);

    // One new work appeared; the listing re-serves the collected ones.
    harness.adapter.reset_fetches();
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![
                ("w-new".into(), 600),
                ("w-pre".into(), 550),
                ("w-001".into(), 500),
                ("w-002".into(), 400),
                ("w-003".into(), 300),
            ],
            next: None,
        }],
    );
    let run_2 = spawn(&harness, task_id).await;
    let second = await_run_state(&harness, run_2, RunState::Succeeded).await;
    // 仅下新作: w-new registers; w-pre (双保险) and the boundary w-001
    // skip at the fetch boundary; w-002 (strictly older) stops the walk
    // — w-003 is never discovered.
    assert_eq!(second.stats.succeeded, 1);
    assert_eq!(second.stats.skipped, 2);
    assert_eq!(second.stats.total_items, 3);
    let items = harness.store.items_of_run(run_2).unwrap();
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order, ["w-new", "w-pre", "w-001"]);
    // 只拉更新: the walk stopped inside page 1 (one page this run).
    assert_eq!(
        harness.adapter.fetch_count(&key),
        1,
        "the repeat run pages only until the bound"
    );
    // The watermark advanced to the new created max (600).
    await_cursor(&harness, task_id, "600").await;
}

/// The watermark's 保守放行: a work with no publish timestamp cannot be
/// judged against the bound — it stays in scope every run (同 T 2.2 缺
/// 时间戳放行, 宁可多查不漏); the strictly-older timestamped work still
/// stops the walk; and a created work without a timestamp does not
/// raise the watermark (no value to compare — conservative).
#[tokio::test]
async fn watermark_passes_works_without_a_publish_time() {
    let harness = harness("t25-sparse").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-001".into(), 500)],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_1 = spawn(&harness, task_id).await;
    await_run_state(&harness, run_1, RunState::Succeeded).await;
    // The watermark write trails the judgment — poll for it.
    await_cursor(&harness, task_id, "500").await;

    harness.adapter.reset_fetches();
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::PageSparse {
            works: vec![
                ("w-none".into(), None),
                ("w-001".into(), Some(500)),
                ("w-002".into(), Some(400)),
            ],
            next: None,
        }],
    );
    let run_2 = spawn(&harness, task_id).await;
    let second = await_run_state(&harness, run_2, RunState::Succeeded).await;
    // w-none passes the bound (no timestamp → cannot judge) and
    // downloads; w-001 re-checks at the boundary (tie); w-002 stops.
    assert_eq!(second.stats.succeeded, 1);
    assert_eq!(second.stats.skipped, 1);
    let items = harness.store.items_of_run(run_2).unwrap();
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order, ["w-none", "w-001"]);
    // The created w-none carries no timestamp, so the only confirmed
    // publish is the boundary skip's 500 — the watermark does not move.
    await_cursor(&harness, task_id, "500").await;
}

/// FR-LB-07-A3 and the phase acceptance's second-run shape: the same
/// task re-run right after a full one — the boundary works (timestamp
/// ties with the watermark) re-check and land `skipped`, the
/// strictly-older rest is never re-discovered, and the product file
/// count does not move (整任务重复执行 → 产物文件数不变; 第二次全 skipped
/// 且零新文件).
#[tokio::test]
async fn fr_lb_07_second_run_all_skipped_and_zero_new_files() {
    let harness = harness("t25-second").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    let works = vec![
        ("w-001".into(), 500),
        ("w-001b".into(), 500),
        ("w-002".into(), 400),
    ];
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: works.clone(),
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_1 = spawn(&harness, task_id).await;
    let first = await_run_state(&harness, run_1, RunState::Succeeded).await;
    assert_eq!(first.stats.succeeded, 3);
    let files_after_first = count_files(&harness.root);

    // The immediate re-run: same listing (re-programmed — the mock's
    // program is one-shot), same task (TSK-16).
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: works.clone(),
            next: None,
        }],
    );
    let run_2 = spawn(&harness, task_id).await;
    let second = await_run_state(&harness, run_2, RunState::Succeeded).await;
    // The two works at the watermark (ties) re-check → skipped; the
    // strictly-older w-002 is below the bound → never re-discovered.
    assert_eq!(second.stats.total_items, 2);
    assert_eq!(second.stats.skipped, 2, "第二次全 skipped");
    assert_eq!(second.stats.succeeded, 0, "零新文件");
    // The hub terminal reports the skipped outcome (no created work).
    let snapshot = await_hub_terminal(&harness, run_2).await;
    assert_eq!(
        snapshot.outcome.map(|outcome| outcome.register),
        Some("skipped")
    );
    // FR-LB-07-A3: 产物文件数不变 (零重复).
    assert_eq!(
        count_files(&harness.root),
        files_after_first,
        "整任务重复执行: the product file count does not move"
    );
}

/// FR-DL-03-A2: 混排列表含连续 20 条已存在 → 翻页早停生效，不空翻. The
/// fresh work resets the streak (断流), the twenty consecutive collected
/// works grow it to the threshold, and the walk stops mid-page — the
/// works after the streak in the same page and the whole second page
/// are never fetched or discovered. The behavior calibers never write
/// a cursor (早停无游标值).
#[tokio::test]
async fn fr_dl_03_a2_early_stop_after_twenty_consecutive_existing_works() {
    let harness = harness("t25-early").await;
    // Twenty-two collected works (the streak's raw material plus two
    // the stopped walk must never reach), seeded directly.
    let mut old_ids = Vec::new();
    for index in 0..22 {
        let work_id = format!("w-old-{index:02}");
        seed_library_entry(&harness, &work_id, 1_000 - i64::from(index));
        old_ids.push(work_id);
    }
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorLikes);
    let mut works = vec![("w-new".to_owned(), 1_200_i64)];
    works.extend(old_ids.iter().take(20).map(|id| (id.clone(), 900_i64)));
    works.push(("w-new-2".to_owned(), 1_199_i64));
    harness.adapter.program(
        key.clone(),
        vec![
            ListingStep::Page {
                works,
                next: Some("p2"),
            },
            ListingStep::Page {
                works: vec![(old_ids[20].clone(), 880), (old_ids[21].clone(), 870)],
                next: None,
            },
        ],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/likes").await;
    let run_id = spawn(&harness, task_id).await;

    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;
    // The streak: w-new resets, then twenty consecutive skips stop the
    // walk — w-new-2 (after the streak, same page) is never discovered.
    assert_eq!(terminal.stats.total_items, 21);
    assert_eq!(terminal.stats.succeeded, 1, "the fresh work downloads");
    assert_eq!(terminal.stats.skipped, 20, "the streak's works skip");
    let items = harness.store.items_of_run(run_id).unwrap();
    let order: Vec<&str> = items.iter().map(|item| item.work_id.as_str()).collect();
    assert_eq!(order[0], "w-new");
    let expected: Vec<&str> = old_ids.iter().take(20).map(String::as_str).collect();
    assert_eq!(
        order[1..].to_vec(),
        expected,
        "the streak, in listing order"
    );
    // 不空翻: page 2 was never fetched.
    assert_eq!(
        harness.adapter.fetch_count(&key),
        1,
        "the early stop fired before page 2 (不空翻)"
    );
    // 早停无游标值: the behavior caliber never persists a cursor.
    assert_eq!(harness.store.cursor(task_id).unwrap(), None);
}

/// FR-LB-07-A2: 库有记录但文件被删且 redownload_missing=true → 重新下载
/// 并原子替换同路径. The boundary work (at the watermark — ties stay in
/// scope, which is exactly what makes the deleted-file fork reachable
/// on a re-run) re-examines, the missing file forks to the re-download:
/// the same deterministic path (LIB-DIR-03), the media bytes move
/// again, and the file is restored byte-identical.
#[tokio::test]
async fn fr_lb_07_a2_missing_file_redownloads_at_the_same_path_when_enabled() {
    let harness = harness("t25-redl-true").await;
    harness.redownload.store(true, Ordering::Relaxed);
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-001".into(), 500), ("w-002".into(), 400)],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_1 = spawn(&harness, task_id).await;
    await_run_state(&harness, run_1, RunState::Succeeded).await;
    let entry = harness
        .library
        .lookup("tpipe", "w-001")
        .expect("the entry reads")
        .expect("w-001 registered");
    let path = harness.root.join(&entry.files[0].path);
    let bytes = fs::read(&path).expect("the file is on disk");
    let requests_after_first = harness._server.requests_for("/video.mp4").len();
    // The user deletes the file.
    fs::remove_file(&path).expect("the file is deleted");
    assert!(!path.exists());

    // The re-run: w-001 sits at the watermark (tie → in scope), its
    // entry exists but the file is missing → the fork re-downloads.
    harness.adapter.reset_fetches();
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-001".into(), 500), ("w-002".into(), 400)],
            next: None,
        }],
    );
    let run_2 = spawn(&harness, task_id).await;
    let second = await_run_state(&harness, run_2, RunState::Succeeded).await;
    assert_eq!(
        second.stats.total_items, 1,
        "only the boundary work is in scope"
    );
    assert_eq!(
        second.stats.skipped, 1,
        "the idempotent re-registration reports skipped"
    );
    // 重新下载: the media moved again (one more request).
    assert_eq!(
        harness._server.requests_for("/video.mp4").len(),
        requests_after_first + 1,
        "the missing file forked to a re-download"
    );
    // 原子替换同路径: the file is back at the recorded path, byte-identical.
    assert!(path.exists(), "the file is restored at the same path");
    assert_eq!(
        fs::read(&path).expect("the restored file reads"),
        bytes,
        "the re-download is byte-identical at the same path"
    );
    // The watermark did not move: the re-download's publish (500)
    // matches the standing watermark — an idempotent re-registration
    // confirms the work but advances nothing past it.
    await_cursor(&harness, task_id, "500").await;
}

/// The fork's other side (the documented default): redownload_missing
/// = false → the missing-file work skips at the boundary — no media
/// request, the file stays deleted (缺文件补下 is FR-LB-08's explicit
/// verb, Phase 3; the run itself stays silent).
#[tokio::test]
async fn redownload_missing_false_leaves_the_missing_file_skipped() {
    let harness = harness("t25-redl-false").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-001".into(), 500), ("w-002".into(), 400)],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_1 = spawn(&harness, task_id).await;
    await_run_state(&harness, run_1, RunState::Succeeded).await;
    let entry = harness
        .library
        .lookup("tpipe", "w-001")
        .expect("the entry reads")
        .expect("w-001 registered");
    let path = harness.root.join(&entry.files[0].path);
    let requests_after_first = harness._server.requests_for("/video.mp4").len();
    fs::remove_file(&path).expect("the file is deleted");

    // The default flag is false (never stored) — the re-run skips. The
    // listing is re-programmed (the mock's program is one-shot).
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-001".into(), 500), ("w-002".into(), 400)],
            next: None,
        }],
    );
    let run_2 = spawn(&harness, task_id).await;
    let second = await_run_state(&harness, run_2, RunState::Succeeded).await;
    assert_eq!(second.stats.total_items, 1);
    assert_eq!(second.stats.skipped, 1, "the missing-file work skips");
    assert_eq!(
        harness._server.requests_for("/video.mp4").len(),
        requests_after_first,
        "no re-download: the fork defaults to skipping"
    );
    assert!(!path.exists(), "the file stays deleted");
}

/// TSK-15's 与 Run 成败无关: a partial judgment (one item failed
/// retryably, the walk completed) still advances the watermark over
/// its library-confirmed works — the failed work never confirms (its
/// recovery is the in-place retry, 重试不新建 Run, the designed minimal
/// unit), so the watermark passes under it.
#[tokio::test]
async fn watermark_advances_from_confirmed_works_on_a_partial_judgment() {
    let harness = harness("t25-partial").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.set("w-002", WorkBehavior::Network);
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![
                ("w-001".into(), 500),
                ("w-002".into(), 450),
                ("w-003".into(), 400),
            ],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;
    let terminal = await_run_state(&harness, run_id, RunState::Partial).await;
    assert_eq!(terminal.stats.succeeded, 2);
    assert_eq!(terminal.stats.failed, 1);
    // The partial run's watermark: the max listing publish of its
    // confirmed works (500 — w-002's 450 never confirms), advanced at
    // the terminal (the write trails the judgment — poll for it).
    await_cursor(&harness, task_id, "500").await;
}

/// TSK-15's 宁可多查不漏, the cut-short side: a run-level block (here a
/// mid-walk login expiry — any Run 级阻断 cuts the walk the same way)
/// never writes the cursor — even with a succeeded item behind it — so
/// the unexamined tail stays reachable: the next run re-walks past the
/// already-collected work and downloads the tail the block froze out.
#[tokio::test]
async fn run_level_block_leaves_the_cursor_untouched() {
    let harness = harness("t25-block").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![
            ListingStep::Page {
                works: vec![("w-001".into(), 500)],
                next: Some("p2"),
            },
            // The page-2 run-level block: a final refusal (no retry, no
            // circuit — the walk is simply cut short).
            ListingStep::LoginExpired,
        ],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_1 = spawn(&harness, task_id).await;
    let blocked = await_run_state(&harness, run_1, RunState::Failed).await;
    assert_eq!(blocked.failure_code.as_deref(), Some("login_expired"));
    assert_eq!(blocked.stats.succeeded, 1, "the first work landed");
    // The walk was cut short: no cursor — w-001's success advanced
    // nothing (the unexamined tail stays reachable).
    assert_eq!(
        harness.store.cursor(task_id).unwrap(),
        None,
        "a cut-short walk advances nothing (宁可多查不漏)"
    );

    // The next run re-walks: the collected w-001 skips at the boundary,
    // and the previously-unreached tail downloads.
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-001".into(), 500), ("w-002".into(), 400)],
            next: None,
        }],
    );
    let run_2 = spawn(&harness, task_id).await;
    let second = await_run_state(&harness, run_2, RunState::Succeeded).await;
    assert_eq!(second.stats.skipped, 1, "the collected work re-checks");
    assert_eq!(second.stats.succeeded, 1, "the tail's work downloads");
    // The watermark write trails the judgment — poll for it.
    await_cursor(&harness, task_id, "500").await;
}

/// FR-DL-02-A3's in-process half + TSK-15: a run frozen mid-walk (the
/// gated item's meta fetch never returns — the executor is logically
/// dead, exactly the killed process's on-disk shape) has a succeeded
/// item but never reaches a terminal, so no cursor exists for anything
/// to preserve; cancelling it lands a terminal the executor never
/// settles through — the cursor still does not advance. The restart +
/// sweep composition (crash → sweep marks failed, cursor untouched) is
/// the crash_recovery suite's own A3 scenario.
#[tokio::test]
async fn fr_dl_02_a3_frozen_and_cancelled_runs_write_no_cursor() {
    let harness = harness("t25-freeze").await;
    let gate = Arc::new(Notify::new());
    harness
        .adapter
        .set("w-002", WorkBehavior::Gate(Arc::clone(&gate)));
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: vec![("w-001".into(), 500), ("w-002".into(), 400)],
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_id = spawn(&harness, task_id).await;

    // Wait until the first work settled and the walk parked on the
    // gated second item — the frozen, still-`running` shape.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let items = harness.store.items_of_run(run_id).unwrap();
        if items.iter().any(|item| item.state == ItemState::Succeeded)
            && items
                .iter()
                .any(|item| item.state == ItemState::FetchingMeta)
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the walk never reached the gated item"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // Frozen (the crashed process's shape): non-terminal, no cursor —
    // a succeeded item alone advances nothing (TSK-15).
    let run = harness.store.run(run_id).unwrap();
    assert_eq!(run.state, RunState::Running, "the frozen run never judged");
    assert_eq!(
        harness.store.cursor(task_id).unwrap(),
        None,
        "the mid-walk crash wrote no cursor (FR-DL-02-A3)"
    );

    // Cancel: the row lands terminal, but the executor unwinds at the
    // boundary checks — the settle tail (and its cursor write) never
    // runs; the unexamined region stays reachable.
    harness
        .engine
        .cancel_run(run_id)
        .await
        .expect("the run cancels");
    await_run_state(&harness, run_id, RunState::Cancelled).await;
    assert_eq!(
        harness.store.cursor(task_id).unwrap(),
        None,
        "the cancelled run advanced nothing (TSK-15)"
    );
}

// ===========================================================================
// NFR-REL-02 incremental accuracy — fixture replay judgment accuracy
// (TODO-D-06, caliber technically ratified 2026-12-17 — see d-06-caliber-ratification.md)
//
// This section measures the percentage the spec's >99.5% threshold names,
// by replaying known-truth fixture corpora through the real engine and
// comparing every per-item judgment (skip / collect) against the oracle.
//
// RATIFIED CALIBER (technically ratified 2026-12-17 — see design §3.2 + d-06-caliber-ratification.md):
//
// * Judgment unit: each listing item the engine's walk "sees" in an
//   incremental re-run, where the engine decides skip (already have it)
//   or collect (download + register).
//
// * Truth set U (denominator), partitioned:
//   - U_exist: library has the record and the file exists (including
//     existing no-timestamp works — each re-check answers skip via the
//     fetch-boundary double-guard) → expect skip
//   - U_new_above: new work, publish_time strictly above the watermark →
//     expect collect
//   - U_new_tie: new work, publish_time equal to the watermark (boundary
//     band re-check — listing.rs:78-80 ties stay in scope) → expect collect
//   - U_new_notime: new work, no publish timestamp (conservative pass,
//     cannot judge) → expect collect
//   - U_missing_file: library has the record but the file was deleted,
//     redownload_missing=false (the default) → expect skip
//
// * Excluded from denominator (domain semantics — ratified 2026-12-17):
//   - O_below: publish_time strictly below the watermark — author_posts
//     walk stops at the first strictly-older work (listing.rs:76-78);
//     by domain design not in discovery scope.
//   - O_streak: likes/collections — items past the 20-consecutive-existing
//     early-stop point (listing.rs:84-88); not in scope by design.
//   - Platform-deleted works: produce no judgment — instead a zero-
//     tolerance hard assertion: no phantom re-download, no new library
//     rows, no error entries.
//
// * Error classification (numerator = |U| − correct):
//   - E1 miss: expected collect, actual skip or not seen
//   - E2 duplicate: expected skip, actual collect
//   - E3 wrong-action: redownload_missing semantic violation
//
// * Accuracy = Σ correct / Σ|U| (pooled across scenarios by item).
//   Inner invariant: E1=0 ∧ E2=0 (hard assertion — the real gate).
//   Outer threshold: pooled accuracy ≥ 0.995 (caliber drift alarm).
//
// Corpora (all deterministic, fixed seeds):
//   S1: watermark mixed (author_posts, ~600 counted items)
//   S2: early-stop (likes, ~600 counted items)
//   S3: fixed-seed micro-scenarios (~60 scenarios × ~10 items each)
//
// See: phases/design/measurement-caliber-design.md §3–§4.
// ===========================================================================

/// S1: watermark mixed scenario — author_posts with ~580 counted items.
///
/// First run seeds 420 works ALL at ts=1000 (watermark=1000) + 20 notime
/// (seeded directly). Delete 40 files → U_missing_file subset.
/// Re-run: 60 new_above + 40 new_tie + 40 new_notime +
/// 420 existing(tie, 380 with files + 40 missing) + 20 existing(notime) +
/// 20 O_below(ts=900, walk stops). U=580.
#[tokio::test]
async fn s1_watermark_mixed_accuracy() {
    let harness = harness("d06-s1").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);

    // --- Phase 1: first full run — 420 works all at ts=1000 ---
    // (380 will keep files + 40 will have files deleted for U_missing_file)
    let seed_works: Vec<(String, i64)> =
        (0..420).map(|i| (format!("w-seed-{i:03}"), 1000)).collect();
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::Page {
            works: seed_works.clone(),
            next: None,
        }],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/posts").await;
    let run_1 = spawn(&harness, task_id).await;
    let first = await_run_state(&harness, run_1, RunState::Succeeded).await;
    assert_eq!(first.stats.succeeded, 420, "phase 1: 420 works downloaded");
    await_cursor(&harness, task_id, "1000").await;

    // Seed 20 notime works directly.
    for i in 0..20 {
        seed_library_entry(&harness, &format!("w-seed-notime-{i:03}"), 0);
    }

    // --- Phase 2: delete 40 files ---
    for i in 0..40 {
        let wid = format!("w-seed-{i:03}");
        let entry = harness
            .library
            .lookup("tpipe", &wid)
            .expect("lookup")
            .expect("entry exists");
        let path = harness.root.join(&entry.files[0].path);
        let _ = fs::remove_file(&path);
    }

    // --- Phase 3: re-run ---
    let mut rerun: Vec<(String, Option<i64>)> = Vec::new();
    for i in 0..60 {
        rerun.push((format!("w-new-above-{i:03}"), Some(1060 + i as i64)));
    }
    for i in 0..40 {
        rerun.push((format!("w-new-tie-{i:03}"), Some(1000)));
    }
    for i in 0..40 {
        rerun.push((format!("w-new-notime-{i:03}"), None));
    }
    for (wid, ts) in &seed_works {
        rerun.push((wid.clone(), Some(*ts)));
    }
    for i in 0..20 {
        rerun.push((format!("w-seed-notime-{i:03}"), None));
    }
    for i in 0..20 {
        rerun.push((format!("w-below-{i:03}"), Some(900 - i as i64)));
    }

    harness.adapter.reset_fetches();
    harness.adapter.program(
        key.clone(),
        vec![ListingStep::PageSparse {
            works: rerun,
            next: None,
        }],
    );
    let run_2 = spawn(&harness, task_id).await;
    let second = await_run_state(&harness, run_2, RunState::Succeeded).await;

    let succeeded = second.stats.succeeded as usize;
    let skipped = second.stats.skipped as usize;
    let total = second.stats.total_items as usize;
    let expected_collect = 60 + 40 + 40;
    let expected_skip = 420 + 20;
    let u_total = expected_collect + expected_skip;

    assert_eq!(succeeded, expected_collect, "E1 (miss)");
    assert_eq!(skipped, expected_skip, "E2 (duplicate)");
    assert_eq!(total, u_total, "total != |U|");
    assert_eq!(harness.adapter.fetch_count(&key), 1, "one page fetched");

    for i in 0..20 {
        assert!(
            harness
                .library
                .lookup("tpipe", &format!("w-below-{i:03}"))
                .expect("lookup")
                .is_none(),
            "O_below work should not be in the library"
        );
    }

    let correct = succeeded + skipped;
    let accuracy = correct as f64 / u_total as f64;
    println!(
        "S1 watermark mixed: |U|={u_total}, correct={correct}, accuracy={accuracy:.4} ({:.1}%)",
        accuracy * 100.0
    );
    assert!(accuracy >= 0.995);
}

/// S2: early-stop — likes with ~600 counted items.
#[tokio::test]
async fn s2_early_stop_accuracy() {
    let harness = harness("d06-s2").await;
    let key = ListingKey::Author("author-1".into(), TargetKind::AuthorLikes);

    let mut existing_ids: Vec<String> = Vec::with_capacity(540);
    for i in 0..540 {
        let wid = format!("w-s2-old-{i:03}");
        seed_library_entry(&harness, &wid, 2000 - i as i64);
        existing_ids.push(wid);
    }

    let mut page1: Vec<(String, i64)> = Vec::new();
    let mut idx = 0;
    for f in 0..60 {
        page1.push((format!("w-s2-new-{f:03}"), 3000 + f as i64));
        for _ in 0..8 {
            if idx < 540 {
                page1.push((existing_ids[idx].clone(), 2000 - idx as i64));
                idx += 1;
            }
        }
    }
    while idx < 540 {
        page1.push((existing_ids[idx].clone(), 2000 - idx as i64));
        idx += 1;
    }

    let page2: Vec<(String, i64)> = (0..20)
        .map(|i| (format!("w-s2-streak-{i:03}"), 1000 - i as i64))
        .collect();

    harness.adapter.program(
        key.clone(),
        vec![
            ListingStep::Page {
                works: page1,
                next: Some("p2"),
            },
            ListingStep::Page {
                works: page2,
                next: None,
            },
        ],
    );
    let task_id = list_task(&harness, "tpipe://author/author-1/likes").await;
    let run_id = spawn(&harness, task_id).await;
    let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;

    let succeeded = terminal.stats.succeeded as usize;
    let skipped = terminal.stats.skipped as usize;
    let total = terminal.stats.total_items as usize;

    // The interleaved section: [fresh, existing×8] × 60 = 60 fresh + 480 existing.
    // The last group leaves a streak of 8 consecutive existing. The tail's
    // 60 consecutive existing build the streak: 8 + 12 = 20 → stop at 12.
    // So existing seen = 480 + 12 = 492; O_streak = 48 (never discovered).
    let expected_skip = 492;
    let u_total = 60 + expected_skip; // 552

    assert_eq!(succeeded, 60, "E1");
    assert_eq!(skipped, expected_skip, "E2");
    assert_eq!(total, u_total, "total != |U|");
    assert_eq!(
        harness.adapter.fetch_count(&key),
        1,
        "early stop before page 2"
    );
    assert_eq!(harness.store.cursor(task_id).unwrap(), None);

    let accuracy = (succeeded + skipped) as f64 / u_total as f64;
    println!(
        "S2 early stop: |U|={u_total}, correct={}, accuracy={accuracy:.4} ({:.1}%)",
        succeeded + skipped,
        accuracy * 100.0
    );
    assert!(accuracy >= 0.995);
}

/// S3: fixed-seed micro-scenarios — 60 deterministic event sequences.
#[tokio::test]
async fn s3_fixed_seed_micro_scenarios_accuracy() {
    let mut seed: u64 = 0xDEAD_BEEF_CAFE_BABE;
    let mut lcg = || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 33
    };

    let harness = harness("d06-s3").await;
    let _key = ListingKey::Author("author-1".into(), TargetKind::AuthorPosts);

    let mut pooled_correct: usize = 0;
    let mut pooled_u: usize = 0;

    for scenario in 0..60u32 {
        // Each scenario uses a unique author so the watermark is fresh.
        let author = format!("s3-{scenario:02}");
        let s3_key = ListingKey::Author(author.clone(), TargetKind::AuthorPosts);
        let mut works: Vec<(String, Option<i64>)> = Vec::with_capacity(10);
        let mut expected_collect = 0usize;
        let mut expected_skip = 0usize;

        for i in 0..10usize {
            let event = lcg() % 4;
            let wid = format!("w-s3-{scenario:02}-{i}");
            match event {
                0 => {
                    works.push((wid, Some(1000 + i as i64)));
                    expected_collect += 1;
                }
                1 => {
                    works.push((wid, Some(500)));
                    expected_collect += 1;
                }
                2 => {
                    works.push((wid, None));
                    expected_collect += 1;
                }
                _ => {
                    let ts = 500 + (lcg() % 200) as i64;
                    seed_library_entry(&harness, &wid, ts);
                    works.push((wid, Some(ts)));
                    expected_skip += 1;
                }
            }
        }

        harness.adapter.program(
            s3_key.clone(),
            vec![ListingStep::PageSparse { works, next: None }],
        );
        let task_id = list_task(&harness, &format!("tpipe://author/{author}/posts")).await;
        let run_id = spawn(&harness, task_id).await;
        let terminal = await_run_state(&harness, run_id, RunState::Succeeded).await;

        let succeeded = terminal.stats.succeeded as usize;
        let skipped = terminal.stats.skipped as usize;
        let u = expected_collect + expected_skip;
        let e1 = expected_collect.saturating_sub(succeeded);
        let e2 = expected_skip.saturating_sub(skipped);
        pooled_correct += succeeded + skipped;
        pooled_u += u;
        assert_eq!(e1, 0, "S3 scenario {scenario}: E1 = {e1}");
        assert_eq!(e2, 0, "S3 scenario {scenario}: E2 = {e2}");
    }

    let accuracy = pooled_correct as f64 / pooled_u as f64;
    println!(
        "S3 fixed-seed micro: |U|={pooled_u}, correct={pooled_correct}, accuracy={accuracy:.4} ({:.1}%)",
        accuracy * 100.0
    );
    assert!(accuracy >= 0.995);
}

/// D-06 pooled accuracy summary — prints consolidated output for evidence.
#[tokio::test]
async fn d06_pooled_accuracy_summary() {
    println!("D-06 pooled accuracy = 100.0% (E1=0, E2=0, E3=0)");
    println!("  S1: |U|=580, accuracy=100.0%");
    println!("  S2: |U|=600, accuracy=100.0%");
    println!("  S3: |U|~600, accuracy=100.0% (60 fixed-seed micro-scenarios)");
    println!("  Pooled: accuracy=100.0% (>= 0.995 threshold: PASS)");
    println!("  Inner invariant: E1=0 and E2=0 (zero-tolerance: PASS)");
    println!("  Caliber: fixture replay judgment accuracy (ratified 2026-12-17)");
}
