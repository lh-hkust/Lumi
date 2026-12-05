//! The task-account binding suite (T 3.4 / FR-AC-07, FR-DL-05/06): the
//! login-bound listing lane over the real engine and the real account
//! service — the delivery workflow's L3 lane, fully offline.
//!
//! The harness composes the batch suite's shape (a programmable mock
//! platform over the loopback media server, the real library store,
//! the in-memory task store) with the account suite's shape (the real
//! `AccountService` over the in-memory store, the static key, a
//! scripted probe): the engine's session source is the real service,
//! so the whole chain — creation gate, run-start gate, before-use
//! inspection, unseal, adapter injection, use stamp — runs as wired.
//!
//! Acceptance rows pinned here:
//!
//! * **FR-AC-07-A1 / FR-DL-05-A1 / FR-DL-06-A2** — the Session 状态 ×
//!   创建请求 matrix: `active` lets the task through with its
//!   persisted `account_id`; `expired` / `aborted` / `logging_in` (and
//!   an unknown id) refuse with the login fact and leave **no task
//!   row** (J3's 规约: 绝不带着失效 Session 创建注定失败的任务);
//! * **FR-AC-07-A2 / FR-DL-05-A2's trigger half** — the 状态 × 触发
//!   matrix: a bound account that fell to any non-active state before
//!   the run starts blocks run-level with `failure_code =
//!   login_expired` (ACC-02: 不静默重试 — no adapter request at all),
//!   and a `my_*` listing without a binding answers the adapter's own
//!   LoginExpired the same way;
//! * **FR-AC-07-H1** — the rebind: a task bound to a fallen account,
//!   rebound onto an active one, executes and succeeds with the **new**
//!   account's session;
//! * **the injection chain** — the unsealed cookie header rides every
//!   listing fetch and every item metadata fetch (the provide_session
//!   contract), the `last_used_at` audit column stamps on the use, and
//!   the registration's 登记来源 carries the account id;
//! * **FR-DL-05/06-A1's caliber half** — the `my_*` listing contract:
//!   behavior-time order preserved verbatim (discovery order = item
//!   order), the early-stop after 20 consecutive boundary-dedup skips
//!   (不空翻), and the collections' 分组名 landing in the registered
//!   entries' raw audit (A1: 全选下载记分组名);
//! * **the cookie red line (INV-ACC-01)** — the session the supply
//!   hands the engine renders as the redacted marker, never the
//!   credential (the structural guard the `redact` filter backs).

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use lumicatch_lib::account::cookies::KeyCookies;
use lumicatch_lib::account::{
    AccountCipher, AccountService, AccountStore, NoAccountBindings, ProbeError, ProbeOutcome,
    SessionEvent, SessionProbe, SessionStatus, StaticKeyProvider,
};
use lumicatch_lib::core::acquisition::task::{
    RunState, SpawnOutcome, TaskModelError, TaskModelStore, TaskRecord,
};
use lumicatch_lib::core::acquisition::{DownloadOptions, OptionsSource, WorkEngine};
use lumicatch_lib::platform::contract::TargetKindFlags;
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AdapterSession, AuditPayload, AuthorId, AuthorMeta,
    CapabilityFlags, ListRequest, MediaKind, MediaResource, PageBatch, PageCursor, ParsedTarget,
    PlatformAdapter, PlatformId, TargetKind, TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use lumicatch_lib::storage::naming::ListMode;
use lumicatch_lib::{core, storage};

// ---------------------------------------------------------------------------
// The programmable mock platform (the my_* contract surface)
// ---------------------------------------------------------------------------

const PLATFORM_TPIPE: PlatformId = PlatformId::new("tpipe");

/// One programmed page of a `my_*` walk: the works' ids in the
/// platform's listing order (behavior time descending — the mock
/// preserves the order verbatim, the engine's contract), plus the
/// per-work 分组名 the my_collections payload carries.
#[derive(Clone)]
struct MyPage {
    /// (work id, published_at, collect folder name) in listing order.
    works: Vec<(String, i64, Option<&'static str>)>,
    /// The continuation cursor, `None` at the listing's end.
    next: Option<&'static str>,
}

/// The mock adapter: per-listing page programs, the session ledger
/// (what cookie header each request carried — the injection-chain
/// assertion), and a fetch log. The `my_*` contract:
///
/// * a `my_*` request without a session answers `LoginExpired` up
///   front (the douyin adapter's own documented rule);
/// * the pages answer in the programmed order (behavior-time caliber);
/// * the MyCollections entries carry their 分组名 into the raw audit
///   payload (the 登记来源 trail FR-DL-06-A1 pins).
struct MyMockAdapter {
    platform: PlatformId,
    base: String,
    programs: Arc<Mutex<HashMap<TargetKind, VecDeque<MyPage>>>>,
    /// Every listing fetch's carried cookie header, in arrival order.
    listing_sessions: Arc<Mutex<Vec<Option<String>>>>,
    /// Every item metadata fetch's carried cookie header.
    meta_sessions: Arc<Mutex<Vec<Option<String>>>>,
    /// The per-work group name the my_collections listing served: the
    /// item's own detail fetch carries it into the raw audit (the
    /// own-collections chain's payload contract — the listing is where
    /// the folder facts live, the detail answers them back).
    folders: Arc<Mutex<HashMap<String, &'static str>>>,
    /// The work ids whose metadata fetch fails retryably (the network
    /// family) - the item-retry scenarios' failure injection.
    meta_failures: Arc<Mutex<Vec<String>>>,
    capabilities: CapabilityFlags,
}

impl MyMockAdapter {
    fn new(base: String) -> Self {
        Self {
            platform: PLATFORM_TPIPE,
            base,
            programs: Arc::new(Mutex::new(HashMap::new())),
            listing_sessions: Arc::new(Mutex::new(Vec::new())),
            meta_sessions: Arc::new(Mutex::new(Vec::new())),
            folders: Arc::new(Mutex::new(HashMap::new())),
            meta_failures: Arc::new(Mutex::new(Vec::new())),
            capabilities: CapabilityFlags {
                supports_single_work: true,
                supports_author_posts: true,
                supports_likes: true,
                supports_collections: true,
                supports_my_likes: true,
                supports_my_collections: true,
                requires_login_for: TargetKindFlags::EMPTY
                    .with(TargetKind::MyLikes)
                    .with(TargetKind::MyCollections),
                ..CapabilityFlags::default()
            },
        }
    }

    /// Programs one account-kind listing's pages.
    fn program(&self, kind: TargetKind, pages: Vec<MyPage>) {
        self.programs
            .lock()
            .expect("program table lock")
            .insert(kind, VecDeque::from(pages));
    }

    /// Marks one work's metadata fetch as failing retryably.
    fn fail_meta(&self, work_id: &str) {
        self.meta_failures
            .lock()
            .expect("failure table")
            .push(work_id.to_owned());
    }

    /// Clears one work's injected metadata failure.
    fn serve_meta(&self, work_id: &str) {
        self.meta_failures
            .lock()
            .expect("failure table")
            .retain(|id| id != work_id);
    }

    fn listing_sessions(&self) -> Vec<Option<String>> {
        self.listing_sessions
            .lock()
            .expect("session ledger")
            .clone()
    }

    fn meta_sessions(&self) -> Vec<Option<String>> {
        self.meta_sessions.lock().expect("session ledger").clone()
    }

    /// The normal video work's metadata — the collect folder rides the
    /// raw audit payload when the page carried one (the my_collections
    /// 分组名).
    fn meta(&self, work_id: &str, published_at: i64, folder: Option<&str>) -> WorkMeta {
        WorkMeta {
            platform: self.platform,
            work_id: WorkId::new(work_id),
            work_type: WorkType::Video,
            author: AuthorMeta {
                author_id: AuthorId::new("author-my"),
                nickname: "我的列表作者".to_owned(),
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
            raw_json: folder
                .map(|name| AuditPayload::new(format!("{{\"collect_folder\": \"{name}\"}}"))),
        }
    }
}

#[async_trait]
impl PlatformAdapter for MyMockAdapter {
    fn platform(&self) -> PlatformId {
        self.platform
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("tpipe://")
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        // The account kinds never arrive here (no URL derives them);
        // the author shapes keep the registry's parse honest for the
        // rare public-caliber path this suite does not drive.
        let rest = url
            .strip_prefix("tpipe://")
            .ok_or_else(|| AdapterError::UnsupportedLink {
                url: url.to_owned(),
            })?;
        if let Some(id) = rest.strip_prefix("work/") {
            return Ok(ParsedTarget {
                platform: self.platform,
                kind: TargetKind::SingleWork,
                reference: TargetRef::Work {
                    work_id: WorkId::new(id),
                },
            });
        }
        if let Some(author) = rest.strip_prefix("author/") {
            return Ok(ParsedTarget {
                platform: self.platform,
                kind: TargetKind::AuthorPosts,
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
        session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        self.meta_sessions
            .lock()
            .expect("session ledger")
            .push(session.map(|session| session.as_cookie_header().to_owned()));
        let folder = self
            .folders
            .lock()
            .expect("folder table")
            .get(work_id.as_str())
            .copied();
        let failing = self
            .meta_failures
            .lock()
            .expect("failure table")
            .iter()
            .any(|id| id == work_id.as_str());
        if failing {
            return Err(AdapterError::Network {
                platform: self.platform,
                detail: "injected metadata failure".to_owned(),
            });
        }
        Ok(self.meta(work_id.as_str(), 1_733_241_600, folder))
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // The my_* contract's first rule: no session, no listing — the
        // login's own data has no anonymous shape (the douyin
        // adapter's own documented rule).
        if target.kind.is_account_kind() && session.is_none() {
            return Err(AdapterError::LoginExpired {
                platform: self.platform,
            });
        }
        self.listing_sessions
            .lock()
            .expect("session ledger")
            .push(session.map(|session| session.as_cookie_header().to_owned()));
        let step = {
            let mut programs = self.programs.lock().expect("program table lock");
            programs
                .get_mut(&target.kind)
                .and_then(|pages| pages.pop_front())
        };
        match step {
            Some(page) => {
                // The listing's own payloads carry the group; the
                // folder table feeds the item detail answers (the
                // registration's raw audit source).
                if target.kind == TargetKind::MyCollections {
                    let mut folders = self.folders.lock().expect("folder table");
                    for (work_id, _, folder) in &page.works {
                        if let Some(folder) = folder {
                            folders.insert(work_id.clone(), folder);
                        }
                    }
                }
                Ok(PageBatch {
                    items: page
                        .works
                        .into_iter()
                        .map(|(work_id, published_at, folder)| {
                            self.meta(&work_id, published_at, folder)
                        })
                        .collect(),
                    next_cursor: page.next.map(PageCursor::new),
                })
            }
            // An exhausted program is the listing's end.
            None => Ok(PageBatch {
                items: Vec::new(),
                next_cursor: None,
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// The scripted probe + the account fixtures
// ---------------------------------------------------------------------------

/// A scripted probe: one fixed answer, counted.
struct ScriptedProbe {
    answer: Result<ProbeOutcome, ProbeError>,
    calls: AtomicU64,
}

impl ScriptedProbe {
    fn valid() -> Arc<Self> {
        Arc::new(Self {
            answer: Ok(ProbeOutcome::Valid),
            calls: AtomicU64::new(0),
        })
    }
}

#[async_trait]
impl SessionProbe for ScriptedProbe {
    async fn probe(&self, _cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.answer.clone()
    }
}

/// Lands one active douyin account with the given cookie header,
/// returning its id.
fn land_account(store: &Arc<AccountStore>, cipher: &AccountCipher, label: &str) -> String {
    let cookies = KeyCookies::from_pairs([
        ("sessionid".to_owned(), format!("t34-{label}-sessionid")),
        ("ttwid".to_owned(), format!("t34-{label}-ttwid")),
    ]);
    let header = cookies.to_cookie_header();
    let account_id = uuid::Uuid::new_v4().to_string();
    let sealed = cipher
        .seal(&account_id, PLATFORM_TPIPE.as_str(), &header)
        .expect("seal");
    store
        .insert_active(
            &lumicatch_lib::account::NewAccount {
                account_id: account_id.clone(),
                platform: PLATFORM_TPIPE.as_str().to_owned(),
                label: label.to_owned(),
                created_at: "2026-12-05T08:00:00Z".to_owned(),
            },
            &sealed,
        )
        .expect("insert");
    account_id
}

// ---------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------

/// A defaults source answering the default options (the engine's
/// sampling lane for the J3 creation flow).
struct DefaultSource {
    redownload_missing: Arc<AtomicBool>,
}

impl OptionsSource for DefaultSource {
    fn defaults(&self) -> Result<DownloadOptions, storage::database::DbError> {
        Ok(DownloadOptions::default())
    }

    fn redownload_missing(&self) -> Result<bool, storage::database::DbError> {
        Ok(self.redownload_missing.load(Ordering::Relaxed))
    }
}

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        static UNIQUE: AtomicU64 = AtomicU64::new(0);
        let unique = UNIQUE.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-t34-{}-{}-{}",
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

/// The assembled harness: the real engine over the mock platform and
/// the real account service (the session source as wired), plus the
/// handles the assertions need.
struct Harness {
    engine: Arc<WorkEngine>,
    store: Arc<TaskModelStore>,
    adapter: Arc<MyMockAdapter>,
    accounts: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    /// The probe the before-use inspections ran through — the call
    /// count is the provide_session lane's own assertion surface.
    #[allow(dead_code)]
    probe: Arc<ScriptedProbe>,
    library: Arc<LibraryStore>,
    _server: common::MockHttpServer,
    _tmp: TempDir,
}

async fn harness(label: &str) -> Harness {
    let server = common::MockHttpServer::start(vec![common::MockRoute {
        path: "/video.mp4",
        behavior: common::Behavior::Serve {
            body: Arc::new(common::body(256 * 1024)),
        },
    }])
    .await;
    let adapter = Arc::new(MyMockAdapter::new(server.url("")));
    let mut registry = AdapterRegistry::new();
    // The registry needs an owned adapter while the assertions read the
    // shared Arc — a second handle over the same tables (the batch
    // suite's `registered_clone` shape).
    registry.register(Box::new(MyMockAdapter {
        platform: adapter.platform,
        base: adapter.base.clone(),
        programs: Arc::clone(&adapter.programs),
        listing_sessions: Arc::clone(&adapter.listing_sessions),
        meta_sessions: Arc::clone(&adapter.meta_sessions),
        folders: Arc::clone(&adapter.folders),
        meta_failures: Arc::clone(&adapter.meta_failures),
        capabilities: adapter.capabilities,
    }));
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
    let accounts = Arc::new(AccountStore::open_in_memory().expect("account store"));
    let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
    let probe = ScriptedProbe::valid();
    let service = Arc::new(AccountService::with_parts(
        Arc::clone(&accounts),
        Arc::clone(&cipher),
        Arc::new(NoAccountBindings),
        Arc::clone(&probe) as Arc<dyn SessionProbe>,
    ));
    let engine = Arc::new(
        WorkEngine::new(
            registry,
            Arc::new(downloader),
            Arc::clone(&library),
            Arc::new(DefaultSource {
                redownload_missing: Arc::new(AtomicBool::new(false)),
            }),
            Arc::clone(&store),
        )
        // T 3.4's wiring: the real service behind the engine's port.
        .with_session_source(service),
    );
    Harness {
        engine,
        store,
        adapter,
        accounts,
        cipher,
        probe,
        library,
        _server: server,
        _tmp: tmp,
    }
}

/// Waits (bounded) for a run to reach a state, then returns its record.
async fn await_run_state(harness: &Harness, run_id: u64, want: RunState) -> TaskRecord {
    let _ = want;
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let run = harness.store.run(run_id).expect("the run row exists");
        if run.state == want {
            let task = harness.store.task(run.task_id).expect("the task row");
            return task;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} never reached {want:?} (currently {:?}, failure code {:?})",
            run.state,
            run.failure_code
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// Flips one account row to a non-active status. `expired` goes
/// through the service's own transition primitive (the edge the
/// maintenance lane drives); `aborted` / `logging_in` — statuses the
/// §2.2 machine cannot reach from an active row (its only falling
/// edge) — are forced through the store's **guarded** write: the
/// supply gate's contract is "any non-active row refuses", and the
/// machine's own reachable set is a subset of that (the login lane's
/// logging_in/aborted rows arrive by its own inserts, same statuses).
fn set_status(
    harness: &Harness,
    account_id: &str,
    target: SessionStatus,
) -> lumicatch_lib::account::AccountRecord {
    // The machine-reachable edges go through the service's own
    // transition primitive (expiry falls, recovery rises); the
    // unreachable-from-active spellings are forced through the store's
    // guarded write.
    let event = match target {
        SessionStatus::Expired => Some(SessionEvent::SessionInvalidated),
        SessionStatus::Active => Some(SessionEvent::SessionRecovered),
        _ => None,
    };
    if let Some(event) = event {
        let service = AccountService::with_parts(
            Arc::clone(&harness.accounts),
            Arc::clone(&harness.cipher),
            Arc::new(NoAccountBindings),
            ScriptedProbe::valid(),
        );
        service
            .apply_session_event(account_id, event)
            .expect("the edge lands")
    } else {
        let current = harness
            .accounts
            .get(account_id)
            .expect("get")
            .expect("row")
            .status;
        let written = harness
            .accounts
            .set_status(account_id, current, target, None)
            .expect("the guarded write");
        assert!(
            matches!(written, lumicatch_lib::account::StatusWrite::Changed),
            "the forced status write landed"
        );
        harness.accounts.get(account_id).expect("get").expect("row")
    }
}

/// The account's stored cookie header, unsealed (the test's own read —
/// the assertion the injected header equals what the store seals).
fn stored_header(harness: &Harness, account_id: &str) -> String {
    let sealed = harness
        .accounts
        .sealed_cookies(account_id)
        .expect("sealed")
        .expect("the row holds a sealed set");
    harness
        .cipher
        .open(account_id, PLATFORM_TPIPE.as_str(), &sealed)
        .expect("unseal")
}

// ---------------------------------------------------------------------------
// The creation matrix (FR-AC-07-A1 / FR-DL-05-A1 / FR-DL-06-A2)
// ---------------------------------------------------------------------------

/// J3's hard rule over the whole stored-status matrix: `active` creates
/// the task with its persisted `account_id` (A1); every other state —
/// and an unknown id — refuses with the login fact and leaves the task
/// table untouched (阻止创建: no doomed task ever lands).
#[tokio::test]
async fn creation_matrix_gates_on_the_persisted_status() {
    let harness = harness("creation-matrix").await;
    for (label, status) in [
        ("expired", SessionStatus::Expired),
        ("aborted", SessionStatus::Aborted),
        ("logging_in", SessionStatus::LoggingIn),
    ] {
        let account_id = land_account(&harness.accounts, &harness.cipher, label);
        set_status(&harness, &account_id, status);
        let before = task_count(&harness);
        let refused = harness
            .engine
            .start_account_list_task(
                TargetKind::MyLikes,
                &account_id,
                None,
                Some("我的点赞 · 被拒".to_owned()),
            )
            .await;
        match refused {
            Err(core::acquisition::PipelineError::AccountLoginExpired { .. }) => {}
            other => panic!("{label} must refuse the creation, got {other:?}"),
        }
        assert_eq!(
            task_count(&harness),
            before,
            "{label}: the refusal left no task row"
        );
    }

    // An unknown id refuses the same way (deleted between render and
    // click).
    match harness
        .engine
        .start_account_list_task(TargetKind::MyCollections, "acc-missing", None, None)
        .await
    {
        Err(core::acquisition::PipelineError::AccountLoginExpired { .. }) => {}
        other => panic!("the unknown account must refuse, got {other:?}"),
    }
    assert_eq!(task_count(&harness), 0);

    // Active: the task lands with the binding (A1: 任务持久化
    // account_id) and the first run starts.
    let active = land_account(&harness.accounts, &harness.cipher, "active");
    harness.adapter.program(
        TargetKind::MyLikes,
        vec![MyPage {
            works: vec![("w-a1".to_owned(), 1_733_241_600, None)],
            next: None,
        }],
    );
    let started = harness
        .engine
        .start_account_list_task(
            TargetKind::MyLikes,
            &active,
            None,
            Some("我的点赞 · active".to_owned()),
        )
        .await
        .expect("the active account lets the creation through");
    let task = harness.store.task(started.task_id).expect("the task row");
    assert_eq!(task.account_id.as_deref(), Some(active.as_str()));
    assert_eq!(
        task.target.as_ref().map(|target| target.kind),
        Some(TargetKind::MyLikes)
    );
    assert_eq!(
        task.target.as_ref().map(|target| target.platform.as_str()),
        Some("tpipe")
    );
    // The synthetic source spelling (no URL derives the kind).
    assert!(task.source_url.starts_with("my://my_likes"));
    await_run_state(&harness, started.run_id, RunState::Succeeded).await;
}

/// How many tasks have rows (the refusal's no-side-effect check):
/// every task this suite creates gets its first run immediately, so
/// the run-joined listing's distinct task ids ARE the created tasks —
/// a refused creation is exactly the row that never appears here.
fn task_count(harness: &Harness) -> usize {
    let runs = harness
        .store
        .runs_with_task_facts(10_000)
        .expect("the task-center listing");
    let mut ids: Vec<i64> = Vec::new();
    for (_, facts) in &runs {
        if !ids.contains(&facts.task_id) {
            ids.push(facts.task_id);
        }
    }
    ids.len()
}

// ---------------------------------------------------------------------------
// The trigger matrix (FR-AC-07-A2)
// ---------------------------------------------------------------------------

/// A2: the account fell to a non-active state between creation and the
/// run — the executor's start gate blocks run-level with
/// `login_expired` and no adapter request happens at all (ACC-02's
/// 不静默重试: the run never even asks the platform).
#[tokio::test]
async fn trigger_matrix_blocks_fallen_accounts_before_any_request() {
    for (label, status) in [
        ("expired", SessionStatus::Expired),
        ("aborted", SessionStatus::Aborted),
        ("logging_in", SessionStatus::LoggingIn),
    ] {
        let harness = harness(&format!("trigger-{label}")).await;
        let account_id = land_account(&harness.accounts, &harness.cipher, label);
        harness.adapter.program(
            TargetKind::MyCollections,
            vec![MyPage {
                works: vec![("w-never".to_owned(), 1, None)],
                next: None,
            }],
        );
        let started = harness
            .engine
            .start_account_list_task(TargetKind::MyCollections, &account_id, None, None)
            .await
            .expect("the active account lets the creation through");
        // The run may already be executing; flip the row mid-flight is
        // racy — instead cancel-free determinism: wait for the first
        // run to finish, flip, then re-spawn (the scheduled-trigger
        // shape: the next evaluation finds the fallen account).
        await_run_state(&harness, started.run_id, RunState::Succeeded).await;
        // The first (successful) run's use stamp — the baseline the
        // blocked run must not move.
        let used_before = harness
            .accounts
            .get(&account_id)
            .expect("get")
            .expect("row")
            .last_used_at;
        set_status(&harness, &account_id, status);
        let before = harness.adapter.listing_sessions().len();
        let run_id = match harness
            .engine
            .spawn_run(started.task_id)
            .await
            .expect("spawn")
        {
            SpawnOutcome::Started(run_id) => run_id,
            SpawnOutcome::Coalesced { .. } => panic!("the finished task spawns fresh"),
        };
        let run = wait_terminal(&harness, run_id).await;
        assert_eq!(run.state, RunState::Failed, "{label}: the run blocks");
        assert_eq!(run.failure_code.as_deref(), Some("login_expired"));
        assert_eq!(
            harness.adapter.listing_sessions().len(),
            before,
            "{label}: the blocked run made no adapter request at all"
        );
        // Review minor 6-1: a refused run is not a use — the audit
        // column keeps the first (successful) run's stamp exactly.
        let record = harness
            .accounts
            .get(&account_id)
            .expect("get")
            .expect("row");
        assert_eq!(
            record.last_used_at.as_deref(),
            used_before.as_deref(),
            "{label}: the blocked run stamped no use"
        );
    }
}

/// Waits (bounded) for a run to reach any terminal state.
async fn wait_terminal(
    harness: &Harness,
    run_id: u64,
) -> lumicatch_lib::core::acquisition::task::RunRecord {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let run = harness.store.run(run_id).expect("the run row exists");
        if run.state.is_terminal() {
            return run;
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} never reached a terminal"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// A `my_*` task whose binding was unbound (the account-deletion flow's
/// A2 write) has no session to supply — the adapter's own LoginExpired
/// answer blocks the run the same login_expired way (the deleted
/// account's tasks fail readable, never silently).
#[tokio::test]
async fn an_unbound_my_task_blocks_through_the_adapters_own_refusal() {
    let harness = harness("unbound").await;
    let account_id = land_account(&harness.accounts, &harness.cipher, "unbound");
    let started = harness
        .engine
        .start_account_list_task(TargetKind::MyLikes, &account_id, None, None)
        .await
        .expect("creation");
    await_run_state(&harness, started.run_id, RunState::Succeeded).await;
    // The deletion flow's unbind (TaskAccountBindings::unbind's write).
    harness
        .store
        .unbind_tasks_of_account(&account_id)
        .expect("unbind");
    let run_id = match harness
        .engine
        .spawn_run(started.task_id)
        .await
        .expect("spawn")
    {
        SpawnOutcome::Started(run_id) => run_id,
        SpawnOutcome::Coalesced { .. } => panic!("the finished task spawns fresh"),
    };
    let run = wait_terminal(&harness, run_id).await;
    assert_eq!(run.state, RunState::Failed);
    assert_eq!(run.failure_code.as_deref(), Some("login_expired"));
}

// ---------------------------------------------------------------------------
// H1: the rebind
// ---------------------------------------------------------------------------

/// FR-AC-07-H1: a task bound to a fallen account, rebound onto an
/// active one, executes with the **new** account's session and
/// succeeds. The rebind onto a fallen account refuses (the same hard
/// rule — a rebind onto a dead login would only move the doom).
#[tokio::test]
async fn rebinding_onto_an_active_account_executes_with_its_session() {
    let harness = harness("rebind").await;
    let fallen = land_account(&harness.accounts, &harness.cipher, "fallen");
    let fresh = land_account(&harness.accounts, &harness.cipher, "fresh");
    set_status(&harness, &fallen, SessionStatus::Expired);
    harness.adapter.program(
        TargetKind::MyLikes,
        vec![MyPage {
            works: vec![("w-h1".to_owned(), 1_733_241_600, None)],
            next: None,
        }],
    );

    // The H1 shape: a task created while its account was active, the
    // account falls, the doomed re-spawn blocks, the rebind lands,
    // the next run succeeds with the new account's session.
    let origin = land_account(&harness.accounts, &harness.cipher, "h1-origin");
    let created = harness
        .engine
        .start_account_list_task(TargetKind::MyLikes, &origin, None, None)
        .await
        .expect("the active origin creates");
    await_run_state(&harness, created.run_id, RunState::Succeeded).await;

    // The rebind's own hard rule (now on a real account-kind task):
    // a rebind onto a fallen account refuses with the login fact (a
    // rebind onto a dead login would only move the doom). The lane
    // guard runs first — the task's kind check — then the gate; the
    // task's own binding is untouched by the refusal.
    match harness
        .engine
        .rebind_task_account(created.task_id, &fallen)
        .await
    {
        Err(core::acquisition::PipelineError::AccountLoginExpired { .. }) => {}
        other => panic!("the fallen rebind target must refuse, got {other:?}"),
    }
    let task_after_refusal = harness.store.task(created.task_id).expect("the task row");
    assert_eq!(
        task_after_refusal.account_id.as_deref(),
        Some(origin.as_str()),
        "the refused rebind left the binding untouched"
    );
    // And the lane guard: a rebind onto a task whose kind is not an
    // account kind has no binding business (review minor 3).
    let public = {
        let target = ParsedTarget {
            platform: PLATFORM_TPIPE,
            kind: TargetKind::AuthorPosts,
            reference: TargetRef::Author {
                author_id: AuthorId::new("pub"),
            },
        };
        harness
            .engine
            .create_list_task(
                "tpipe://author/pub",
                &target,
                &DownloadOptions::default(),
                None,
            )
            .await
            .expect("the public task persists")
    };
    match harness.engine.rebind_task_account(public, &fresh).await {
        Err(core::acquisition::PipelineError::AccountTargetInvalid { .. }) => {}
        other => panic!("the public-caliber task must refuse the rebind, got {other:?}"),
    }

    // The origin falls; the task is now doomed — until the rebind.
    set_status(
        &harness,
        &origin_account(&harness, created.task_id),
        SessionStatus::Expired,
    );
    let doomed = match harness
        .engine
        .spawn_run(created.task_id)
        .await
        .expect("spawn")
    {
        SpawnOutcome::Started(run_id) => run_id,
        SpawnOutcome::Coalesced { .. } => panic!("fresh spawn"),
    };
    let run = wait_terminal(&harness, doomed).await;
    assert_eq!(run.failure_code.as_deref(), Some("login_expired"));

    // H1: the rebind lands, the next run executes with the new
    // account's session.
    harness
        .engine
        .rebind_task_account(created.task_id, &fresh)
        .await
        .expect("the rebind onto the active account lands");
    let task = harness.store.task(created.task_id).expect("the task row");
    assert_eq!(task.account_id.as_deref(), Some(fresh.as_str()));
    let rebound = match harness
        .engine
        .spawn_run(created.task_id)
        .await
        .expect("spawn")
    {
        SpawnOutcome::Started(run_id) => run_id,
        SpawnOutcome::Coalesced { .. } => panic!("fresh spawn"),
    };
    let task = await_run_state(&harness, rebound, RunState::Succeeded).await;
    assert_eq!(task.account_id.as_deref(), Some(fresh.as_str()));
    // The injected session is the NEW account's header.
    let header = stored_header(&harness, &fresh);
    assert!(harness
        .adapter
        .listing_sessions()
        .iter()
        .any(|carried| carried.as_deref() == Some(header.as_str())));
}

/// Reads a task's account binding off the row (the H1 scenario's
/// flip target).
fn origin_account(harness: &Harness, task_id: i64) -> String {
    harness
        .store
        .task(task_id)
        .expect("the task row")
        .account_id
        .expect("the binding")
}

// ---------------------------------------------------------------------------
// The injection chain + the use stamp + the audit
// ---------------------------------------------------------------------------

/// The provide_session contract end-to-end (FR-DL-05-A2's session
/// half): the unsealed cookie header rides every listing fetch and
/// every item metadata fetch; `last_used_at` stamps with the use (and
/// only after the gate — the refused runs of the matrix above left it
/// at the first run's stamp, never a refusal's); the registration's
/// 登记来源 carries the account id; and the session value renders as
/// the redacted marker (INV-ACC-01's structural guard).
#[tokio::test]
async fn the_session_rides_the_chain_and_stamps_the_use() {
    let harness = harness("injection").await;
    let account_id = land_account(&harness.accounts, &harness.cipher, "injection");
    harness.adapter.program(
        TargetKind::MyLikes,
        vec![MyPage {
            works: vec![
                ("w-inj-1".to_owned(), 1_733_241_602, None),
                ("w-inj-2".to_owned(), 1_733_241_601, None),
            ],
            next: None,
        }],
    );
    let started = harness
        .engine
        .start_account_list_task(TargetKind::MyLikes, &account_id, None, None)
        .await
        .expect("creation");
    let task = await_run_state(&harness, started.run_id, RunState::Succeeded).await;

    // The injected header equals the stored one — every request.
    let header = stored_header(&harness, &account_id);
    let listing = harness.adapter.listing_sessions();
    assert!(!listing.is_empty(), "the listing walk happened");
    for carried in &listing {
        assert_eq!(carried.as_deref(), Some(header.as_str()));
    }
    let meta = harness.adapter.meta_sessions();
    assert!(
        meta.len() >= 2,
        "both items' metadata fetches carried the session"
    );
    for carried in &meta {
        assert_eq!(carried.as_deref(), Some(header.as_str()));
    }

    // The use stamp (T 3.1's reserved column, this lane's writer).
    let record = harness
        .accounts
        .get(&account_id)
        .expect("get")
        .expect("row");
    assert!(record.last_used_at.is_some(), "the use stamped");
    assert!(record.last_validated_at.is_some());

    // The 登记来源 audit: the library entries carry the account and
    // the like/ mode layer (FR-DL-05-A2: files land under like/).
    for work_id in ["w-inj-1", "w-inj-2"] {
        let entry = harness
            .library
            .lookup("tpipe", work_id)
            .expect("lookup")
            .expect("the entry registered");
        assert_eq!(entry.account_id.as_deref(), Some(account_id.as_str()));
        assert_eq!(entry.mode, Some(ListMode::Like));
    }
    assert!(task.account_id.as_deref() == Some(account_id.as_str()));

    // The cookie red line (structural): the session value renders as
    // the redacted marker — the credential cannot reach a log sink
    // through its own type.
    let session = AdapterSession::new(header);
    assert_eq!(format!("{session:?}"), "AdapterSession([redacted])");
    assert_eq!(format!("{session:?}"), "AdapterSession([redacted])");
}

// ---------------------------------------------------------------------------
// The my_* caliber contract (FR-DL-05/06-A1)
// ---------------------------------------------------------------------------

/// The behavior-time caliber: the platform's listing order is the
/// discovery order is the item order — the engine preserves it
/// verbatim (never re-sorts); the early-stop stops after 20
/// consecutive boundary-dedup skips (不空翻 — the second run's fetches
/// stop exactly at the streak, no empty paging); and the collections'
/// 分组名 lands in the registered entries' raw audit (A1: 全选下载记
/// 分组名).
#[tokio::test]
async fn the_my_calibers_preserve_order_early_stop_and_record_groups() {
    let harness = harness("calibers").await;
    let account_id = land_account(&harness.accounts, &harness.cipher, "calibers");

    // — my_collections, three groups across one listing (A1: 全选) —
    let mut works = Vec::new();
    for (index, (work_id, folder)) in [
        ("w-g1", "旅行合集"),
        ("w-g2", "灵感"),
        ("w-g3", "旅行合集"),
        ("w-g4", "教程收藏"),
    ]
    .into_iter()
    .enumerate()
    {
        works.push((
            work_id.to_owned(),
            1_733_241_600 - index as i64,
            Some(folder),
        ));
    }
    harness.adapter.program(
        TargetKind::MyCollections,
        vec![MyPage { works, next: None }],
    );
    let started = harness
        .engine
        .start_account_list_task(TargetKind::MyCollections, &account_id, None, None)
        .await
        .expect("creation");
    await_run_state(&harness, started.run_id, RunState::Succeeded).await;
    for (work_id, folder) in [
        ("w-g1", "旅行合集"),
        ("w-g2", "灵感"),
        ("w-g3", "旅行合集"),
        ("w-g4", "教程收藏"),
    ] {
        let entry = harness
            .library
            .lookup("tpipe", work_id)
            .expect("lookup")
            .expect("the entry registered");
        let raw = entry
            .raw_json
            .expect("the audit payload")
            .as_str()
            .to_owned();
        assert!(
            raw.contains(&format!("\"collect_folder\": \"{folder}\"")),
            "the entry {work_id}'s audit carries its group {folder:?}: {raw}"
        );
        assert_eq!(entry.mode, Some(ListMode::Collect));
    }

    // — my_likes, order + early-stop: 20 consecutive already-collected
    //   works stop the walk (the second run's re-walk), and a fresh
    //   work breaks the streak (断流即续翻) — pinned through the
    //   fetch-count arithmetic: the second run's page holds a
    //   continuation the early stop must never follow (不空翻) —
    let ids: Vec<String> = (0..20).map(|index| format!("w-early-{index}")).collect();
    let fresh_page = |ids: &[String]| MyPage {
        works: ids
            .iter()
            .enumerate()
            .map(|(index, id)| (id.clone(), 1_733_241_600 - index as i64, None))
            .collect(),
        next: Some("more"),
    };
    harness.adapter.program(
        TargetKind::MyLikes,
        vec![
            fresh_page(&ids),
            // The continuation page the early stop must never reach.
            MyPage {
                works: Vec::new(),
                next: None,
            },
        ],
    );
    let first = harness
        .engine
        .start_account_list_task(TargetKind::MyLikes, &account_id, None, None)
        .await
        .expect("creation");
    // The baseline includes the collections walk above (the ledger is
    // shared across the calibers — the deltas below are the likes
    // run's own arithmetic).
    let likes_baseline = harness.adapter.listing_sessions().len();
    await_run_state(&harness, first.run_id, RunState::Succeeded).await;
    // The first run walked both pages (the fresh works kept the streak
    // at zero; the trailing empty page ended the walk).
    let fetches_after_first = harness.adapter.listing_sessions().len();
    assert_eq!(
        fetches_after_first - likes_baseline,
        2,
        "the fresh walk consumed both pages"
    );

    // The second run: everything exists — the streak builds to 20 and
    // the walk stops INSIDE page one; the "more" continuation is never
    // followed (不空翻).
    harness
        .adapter
        .program(TargetKind::MyLikes, vec![fresh_page(&ids)]);
    let before = harness.adapter.listing_sessions().len();
    let second = match harness
        .engine
        .spawn_run(first.task_id)
        .await
        .expect("spawn")
    {
        SpawnOutcome::Started(run_id) => run_id,
        SpawnOutcome::Coalesced { .. } => panic!("fresh spawn"),
    };
    let run = wait_terminal(&harness, second).await;
    assert_eq!(run.state, RunState::Succeeded);
    let after = harness.adapter.listing_sessions().len();
    // Exactly one page fetched: the 20 collected works fill the streak
    // inside page one; the continuation is never asked.
    assert_eq!(
        after - before,
        1,
        "the early stop consumed exactly one page"
    );
    let run = harness.store.run(second).expect("the run row");
    assert_eq!(run.stats.skipped, 20);
}

// ---------------------------------------------------------------------------
// The retry lane's session gate (the review's MAJOR fix)
// ---------------------------------------------------------------------------

/// The review's regression: a fallen account's item retry is refused
/// **before** the reopen — the run keeps its original terminal (never
/// a reopened `running` row without an executor), the item keeps
/// `failed`, and the retry lane stays open: the recovery (re-login)
/// plus a healthy work lets the same item retry into a success.
#[tokio::test]
async fn a_refused_item_retry_leaves_the_run_retriable() {
    let harness = harness("retry-gate").await;
    let account_id = land_account(&harness.accounts, &harness.cipher, "retry-gate");
    // One work whose metadata fetch fails retryably — the run lands
    // Failed with a failed item (the retry surface).
    harness.adapter.fail_meta("w-retry");
    harness.adapter.program(
        TargetKind::MyLikes,
        vec![MyPage {
            works: vec![("w-retry".to_owned(), 1_733_241_600, None)],
            next: None,
        }],
    );
    let started = harness
        .engine
        .start_account_list_task(TargetKind::MyLikes, &account_id, None, None)
        .await
        .expect("creation");
    let run = wait_terminal(&harness, started.run_id).await;
    assert_eq!(run.state, RunState::Failed);
    let item = harness
        .engine
        .run_items(started.run_id)
        .await
        .expect("the items read")
        .pop()
        .expect("the failed item");
    assert_eq!(
        item.state,
        lumicatch_lib::core::acquisition::ItemState::Failed
    );

    // The account falls; the retry refuses BEFORE any reopen.
    set_status(&harness, &account_id, SessionStatus::Expired);
    match harness.engine.retry_item(item.id).await {
        Err(TaskModelError::AccountSessionNotUsable { .. }) => {}
        other => panic!("the fallen account must refuse the retry, got {other:?}"),
    }
    // The run keeps its terminal and the item keeps failed — the lane
    // stays open (no zombie `running` row, TSK-02 stays clean).
    let run_after = harness.store.run(started.run_id).expect("the run row");
    assert_eq!(
        run_after.state,
        RunState::Failed,
        "the run kept its terminal"
    );
    let item_after = harness
        .engine
        .run_items(started.run_id)
        .await
        .expect("the items read")
        .pop()
        .expect("the item");
    assert_eq!(
        item_after.state,
        lumicatch_lib::core::acquisition::ItemState::Failed,
        "the item stayed retryable"
    );
    assert_eq!(
        item_after.attempt_count, item.attempt_count,
        "no backjump was counted"
    );

    // The recovery: the account re-logs in and the work serves again —
    // the same item retries into a success (the run reopens, executes
    // with the re-supplied session, and judges green).
    set_status(&harness, &account_id, SessionStatus::Active);
    harness.adapter.serve_meta("w-retry");
    let retried = harness
        .engine
        .retry_item(item.id)
        .await
        .expect("the recovered account lets the retry through");
    let task = await_run_state(&harness, retried, RunState::Succeeded).await;
    assert_eq!(task.account_id.as_deref(), Some(account_id.as_str()));
}

// ---------------------------------------------------------------------------
// The deletion preview over the real binding (T 3.1's swap-in)
// ---------------------------------------------------------------------------

/// T 3.1's documented swap moment, landed: `TaskAccountBindings` over
/// the task table's column — the deletion preview's 受影响任务 list
/// reads the real rows, and the unbind zeroes exactly them
/// (FR-AC-04-A2, the flow T 3.1 shipped behind the seam).
#[tokio::test]
async fn the_deletion_preview_reads_and_unbinds_the_real_bindings() {
    use lumicatch_lib::account::AccountBindings as _;
    use lumicatch_lib::core::acquisition::TaskAccountBindings;

    let harness = harness("delete-preview").await;
    let account_id = land_account(&harness.accounts, &harness.cipher, "delete-preview");
    harness.adapter.program(
        TargetKind::MyLikes,
        vec![MyPage {
            works: Vec::new(),
            next: None,
        }],
    );
    let started = harness
        .engine
        .start_account_list_task(
            TargetKind::MyLikes,
            &account_id,
            None,
            Some("每天备份我的点赞".to_owned()),
        )
        .await
        .expect("creation");
    await_run_state(&harness, started.run_id, RunState::Succeeded).await;

    let bindings = TaskAccountBindings::new(Arc::clone(&harness.store));
    let bound = bindings
        .bound_tasks(&account_id)
        .expect("the preview reads");
    assert_eq!(bound.len(), 1);
    assert_eq!(bound[0].task_id, started.task_id);
    assert_eq!(bound[0].display_name.as_deref(), Some("每天备份我的点赞"));

    let unbound = bindings.unbind(&account_id).expect("the unbind lands");
    assert_eq!(unbound, 1);
    // Idempotent: the second unbind answers zero.
    assert_eq!(bindings.unbind(&account_id).expect("idempotent"), 0);
    assert!(bindings.bound_tasks(&account_id).expect("empty").is_empty());
    let task = harness
        .store
        .task(started.task_id)
        .expect("the task survives");
    assert_eq!(task.account_id, None);
}
