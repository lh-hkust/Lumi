//! The following-selection suite (T 3.5 / FR-DL-07, J7): the J7 lane
//! over the real engine and the real account service — the delivery
//! workflow's L3 lane, fully offline.
//!
//! The harness composes the task-binding suite's shape (a programmable
//! mock platform over the loopback media server, the real library
//! store, the in-memory task store, the real `AccountService` with a
//! scripted probe as the engine's session source) with the
//! following-listing surface: the mock platform's `list_following`
//! serves programmed pages and records every carried session, the
//! expansion creates `author_posts` tasks through the real creation
//! lane (parse + insert + resolve + spawn).
//!
//! Acceptance rows pinned here:
//!
//! * **FR-DL-07-A1 / J7 steps 1–4** — the two-page pull (the cursor
//!   advances exactly the batch's `next_cursor`), the N-selection
//!   expansion: N task rows, each `author_posts` with the author
//!   reference and the seeded display name, **no account binding**, one
//!   shared options snapshot, and N task-page rows (the runs spawn and
//!   walk the real chain to a terminal);
//! * **FR-DL-07-A2 / J7-E** — the second page's platform
//!   login-expired answer: the stable `login_expired` code (the
//!   banner's signal — the loaded pages staying is the client's own
//!   state, pinned in the vitest suite), and the entry gate's refusal
//!   (an expired account answers the same code before any adapter
//!   call);
//! * **the session chain red line** — every pull carries the account's
//!   unsealed cookie header into the adapter (the `provide_session`
//!   contract), and the **expansion never consults the session**: the
//!   probe's call count is untouched by the create (the design's
//!   self-consistent reading — the expanded tasks are public, the
//!   account is the discovery context only);
//! * the expansion's guards — an empty selection and a non-author link
//!   refuse before any row lands.

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::collections::VecDeque;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use lumicatch_lib::account::cookies::KeyCookies;
use lumicatch_lib::account::{
    AccountCipher, AccountService, AccountStore, NoAccountBindings, ProbeOutcome, SessionEvent,
    SessionProbe, StaticKeyProvider,
};
use lumicatch_lib::core::acquisition::task::{RunState, TaskModelStore, TaskRecord};
use lumicatch_lib::core::acquisition::{DownloadOptions, OptionsSource, WorkEngine};
use lumicatch_lib::platform::contract::TargetKindFlags;
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AdapterSession, AuthorId, AuthorProfile, CapabilityFlags,
    FollowedAuthor, FollowingBatch, ListRequest, MediaKind, MediaResource, PageBatch, PageCursor,
    ParsedTarget, PlatformAdapter, PlatformId, TargetKind, TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;

use lumicatch_lib::storage;

// ---------------------------------------------------------------------------
// The programmable mock platform (the following surface)
// ---------------------------------------------------------------------------

const PLATFORM_FPIPE: PlatformId = PlatformId::new("fpipe");

/// One programmed following step: a page of authors, the continuation,
/// or the A2 injection (the platform's login-expired answer).
#[derive(Clone)]
enum FollowingStep {
    /// A page: the authors plus the next cursor.
    Page {
        authors: Vec<FollowedAuthor>,
        next: Option<&'static str>,
    },
    /// The platform answered login-required (A2 / J7-E).
    LoginExpired,
}

/// The mock adapter: programmed following pages, the session ledger
/// (what cookie header each pull carried), the cursor log (what
/// continuation each pull passed), and the J2-shaped author listings
/// the expansion's runs walk.
struct FollowingMockAdapter {
    platform: PlatformId,
    base: String,
    following: Arc<Mutex<VecDeque<FollowingStep>>>,
    /// Every following pull's carried cookie header, in arrival order.
    following_sessions: Arc<Mutex<Vec<Option<String>>>>,
    /// Every following pull's received cursor, in arrival order.
    following_cursors: Arc<Mutex<Vec<Option<String>>>>,
    capabilities: CapabilityFlags,
}

impl FollowingMockAdapter {
    fn new(base: String) -> Self {
        Self {
            platform: PLATFORM_FPIPE,
            base,
            following: Arc::new(Mutex::new(VecDeque::new())),
            following_sessions: Arc::new(Mutex::new(Vec::new())),
            following_cursors: Arc::new(Mutex::new(Vec::new())),
            capabilities: CapabilityFlags {
                supports_single_work: true,
                supports_author_posts: true,
                supports_likes: true,
                supports_collections: true,
                supports_following_selection: true,
                requires_login_for: TargetKindFlags::EMPTY.with(TargetKind::FollowingSelection),
                ..CapabilityFlags::default()
            },
        }
    }

    /// Programs the following walk's steps (consumed in order).
    fn program(&self, steps: Vec<FollowingStep>) {
        *self.following.lock().expect("following program lock") = VecDeque::from(steps);
    }

    fn following_sessions(&self) -> Vec<Option<String>> {
        self.following_sessions
            .lock()
            .expect("session ledger")
            .clone()
    }

    fn following_cursors(&self) -> Vec<Option<String>> {
        self.following_cursors.lock().expect("cursor log").clone()
    }

    /// One fixture followed author: the card data plus the canonical
    /// link (the mock's own round-trip spelling).
    fn author(ordinal: usize, base: &str) -> FollowedAuthor {
        FollowedAuthor {
            profile: AuthorProfile {
                author_id: AuthorId::new(format!("fpipe-follow-{ordinal}")),
                nickname: format!("关注作者·{ordinal}"),
                avatar_url: Some(format!("{base}/avatar.jpg")),
                bio: Some(format!("关注简介·{ordinal}")),
            },
            posts_url: format!("fpipe://author/fpipe-follow-{ordinal}"),
        }
    }

    /// One author-listing work (the expansion's runs walk these).
    fn work(&self, author_id: &str, ordinal: usize) -> WorkMeta {
        WorkMeta {
            platform: self.platform,
            work_id: WorkId::new(format!("fpipe-work-{author_id}-{ordinal}")),
            work_type: WorkType::Video,
            author: lumicatch_lib::platform::AuthorMeta {
                author_id: AuthorId::new(author_id),
                nickname: format!("关注作者·{author_id}"),
                avatar_url: None,
                bio: None,
            },
            title: Some(format!("作品 {ordinal}")),
            description: None,
            cover_url: None,
            published_at: Some(1_733_241_600 - ordinal as i64),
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
impl PlatformAdapter for FollowingMockAdapter {
    fn platform(&self) -> PlatformId {
        self.platform
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("fpipe://")
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        let rest = url
            .strip_prefix("fpipe://")
            .ok_or_else(|| AdapterError::UnsupportedLink {
                url: url.to_owned(),
            })?;
        if let Some(author) = rest.strip_prefix("author/") {
            return Ok(ParsedTarget {
                platform: self.platform,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Author {
                    author_id: AuthorId::new(author),
                },
            });
        }
        if let Some(work_id) = rest.strip_prefix("work/") {
            return Ok(ParsedTarget {
                platform: self.platform,
                kind: TargetKind::SingleWork,
                reference: TargetRef::Work {
                    work_id: WorkId::new(work_id),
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
        Ok(self.work(work_id.as_str(), 0))
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // The expansion's runs: two works per author (the J2 shape).
        let author_id = target.author_id.as_ref().map(|id| id.as_str().to_owned());
        match author_id {
            Some(author_id) => Ok(PageBatch {
                items: vec![self.work(&author_id, 0), self.work(&author_id, 1)],
                next_cursor: None,
            }),
            None => Ok(PageBatch {
                items: Vec::new(),
                next_cursor: None,
            }),
        }
    }

    async fn list_following(
        &self,
        cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<FollowingBatch, AdapterError> {
        // The following contract's first rule (the douyin adapter's own):
        // no session, no following list — the login's own data has no
        // anonymous shape.
        let session = session.ok_or(AdapterError::LoginExpired {
            platform: self.platform,
        })?;
        self.following_sessions
            .lock()
            .expect("session ledger")
            .push(Some(session.as_cookie_header().to_owned()));
        self.following_cursors
            .lock()
            .expect("cursor log")
            .push(cursor.as_ref().map(|cursor| cursor.as_str().to_owned()));
        let step = self
            .following
            .lock()
            .expect("following program lock")
            .pop_front();
        match step {
            Some(FollowingStep::Page { authors, next }) => Ok(FollowingBatch {
                authors,
                next_cursor: next.map(PageCursor::new),
            }),
            Some(FollowingStep::LoginExpired) => Err(AdapterError::LoginExpired {
                platform: self.platform,
            }),
            // An exhausted program is the listing's end.
            None => Ok(FollowingBatch {
                authors: Vec::new(),
                next_cursor: None,
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// The account fixtures + the harness
// ---------------------------------------------------------------------------

/// A scripted probe: one fixed answer, counted — the count is the
/// provide_session lane's own assertion surface (the expansion must
/// not touch it).
struct CountingProbe {
    answer: ProbeOutcome,
    calls: AtomicU64,
}

impl CountingProbe {
    fn valid() -> Arc<Self> {
        Arc::new(Self {
            answer: ProbeOutcome::Valid,
            calls: AtomicU64::new(0),
        })
    }

    fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl SessionProbe for CountingProbe {
    async fn probe(
        &self,
        _cookies: &KeyCookies,
    ) -> Result<ProbeOutcome, lumicatch_lib::account::ProbeError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.answer)
    }
}

/// Lands one active fpipe account with the given cookie header,
/// returning its id.
fn land_account(store: &Arc<AccountStore>, cipher: &AccountCipher, label: &str) -> String {
    let cookies = KeyCookies::from_pairs([
        ("sessionid".to_owned(), format!("t35-{label}-sessionid")),
        ("ttwid".to_owned(), format!("t35-{label}-ttwid")),
    ]);
    let header = cookies.to_cookie_header();
    let account_id = uuid::Uuid::new_v4().to_string();
    let sealed = cipher
        .seal(&account_id, PLATFORM_FPIPE.as_str(), &header)
        .expect("seal");
    store
        .insert_active(
            &lumicatch_lib::account::NewAccount {
                account_id: account_id.clone(),
                platform: PLATFORM_FPIPE.as_str().to_owned(),
                label: label.to_owned(),
                created_at: "2026-12-05T08:00:00Z".to_owned(),
            },
            &sealed,
        )
        .expect("insert");
    account_id
}

/// A defaults source answering the default options (the engine's
/// sampling lane for the expansion's shared snapshot).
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
            "lumicatch-t35-{}-{}-{}",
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
/// the real account service (the session source as wired).
struct Harness {
    engine: Arc<WorkEngine>,
    store: Arc<TaskModelStore>,
    adapter: Arc<FollowingMockAdapter>,
    accounts: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    account_id: String,
    probe: Arc<CountingProbe>,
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
    let adapter = Arc::new(FollowingMockAdapter::new(server.url("")));
    let mut registry = AdapterRegistry::new();
    // The registry needs an owned adapter while the assertions read the
    // shared Arc — a second handle over the same tables.
    registry.register(Box::new(FollowingMockAdapter {
        platform: adapter.platform,
        base: adapter.base.clone(),
        following: Arc::clone(&adapter.following),
        following_sessions: Arc::clone(&adapter.following_sessions),
        following_cursors: Arc::clone(&adapter.following_cursors),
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
    let probe = CountingProbe::valid();
    let service = Arc::new(AccountService::with_parts(
        Arc::clone(&accounts),
        Arc::clone(&cipher),
        Arc::new(NoAccountBindings),
        Arc::clone(&probe) as Arc<dyn SessionProbe>,
    ));
    let account_id = land_account(&accounts, &cipher, "demo");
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
        .with_session_source(service),
    );
    Harness {
        engine,
        store,
        adapter,
        accounts,
        cipher,
        account_id,
        probe,
        _server: server,
        _tmp: tmp,
    }
}

/// Waits (bounded) for a run to reach a state, then returns its task.
async fn await_run_terminal(harness: &Harness, run_id: u64) -> TaskRecord {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let run = harness.store.run(run_id).expect("the run row exists");
        if matches!(
            run.state,
            RunState::Succeeded | RunState::Partial | RunState::Failed | RunState::Cancelled
        ) {
            return harness.store.task(run.task_id).expect("the task row");
        }
        assert!(
            Instant::now() < deadline,
            "run {run_id} never reached a terminal (currently {:?}, failure code {:?})",
            run.state,
            run.failure_code
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The account's stored cookie header, unsealed (the injection
/// assertion's expected value).
fn stored_header(harness: &Harness, account_id: &str) -> String {
    let sealed = harness
        .accounts
        .sealed_cookies(account_id)
        .expect("sealed")
        .expect("the row holds a sealed set");
    harness
        .cipher
        .open(account_id, PLATFORM_FPIPE.as_str(), &sealed)
        .expect("unseal")
}

/// One selection entry over a followed author.
fn selection(
    author: &FollowedAuthor,
) -> lumicatch_lib::core::acquisition::FollowingAuthorSelection {
    lumicatch_lib::core::acquisition::FollowingAuthorSelection {
        author_id: author.profile.author_id.clone(),
        display_name: author.profile.nickname.clone(),
        posts_url: author.posts_url.clone(),
    }
}

// ---------------------------------------------------------------------------
// FR-DL-07-A1 / J7 steps 1–4: the pull + the N-selection expansion
// ---------------------------------------------------------------------------

/// **A1** — the journey's whole happy lane: two programmed pages pull
/// in order (the cursor passing is exactly the batch's `next_cursor`),
/// three checked authors expand into three `author_posts` tasks — each
/// with the author reference, the seeded display name, **no account
/// binding**, one shared options snapshot — and the task-page rows
/// (the runs) reach terminals over the real chain (N tasks on the
/// task page, the phase's supplementary acceptance row).
#[tokio::test]
async fn following_two_pages_expand_into_n_author_posts_tasks() {
    let harness = harness("a1").await;
    let page_one: Vec<FollowedAuthor> = (0..3)
        .map(|ordinal| FollowingMockAdapter::author(ordinal, &harness.adapter.base))
        .collect();
    let page_two: Vec<FollowedAuthor> = (3..6)
        .map(|ordinal| FollowingMockAdapter::author(ordinal, &harness.adapter.base))
        .collect();
    harness.adapter.program(vec![
        FollowingStep::Page {
            authors: page_one.clone(),
            next: Some("page-2"),
        },
        FollowingStep::Page {
            authors: page_two.clone(),
            next: None,
        },
    ]);

    // J7 step 1: the first pull.
    let first = harness
        .engine
        .list_following_page(&harness.account_id, None)
        .await
        .expect("the first page");
    assert_eq!(first.authors.len(), 3);
    assert_eq!(first.next_cursor.as_deref(), Some("page-2"));
    assert_eq!(
        first.authors[0].profile.nickname, "关注作者·0",
        "the entry shape is the card's own data"
    );
    assert_eq!(
        first.authors[0].posts_url, "fpipe://author/fpipe-follow-0",
        "the entry carries the canonical posts link"
    );

    // J7 step 2: the incremental pull — the cursor passes verbatim.
    let second = harness
        .engine
        .list_following_page(&harness.account_id, first.next_cursor.clone())
        .await
        .expect("the second page");
    assert_eq!(second.authors.len(), 3);
    assert_eq!(second.next_cursor, None);
    assert_eq!(
        harness.adapter.following_cursors(),
        vec![None, Some("page-2".to_owned())],
        "the walk passed exactly the batch's cursors"
    );

    // The session chain (red line): every pull carried the account's
    // unsealed header (the provide_session contract, per page).
    let header = stored_header(&harness, &harness.account_id);
    assert_eq!(
        harness.adapter.following_sessions(),
        vec![Some(header.clone()), Some(header)],
        "both pulls carried the account's session"
    );
    let probes_before_create = harness.probe.calls();
    assert!(
        probes_before_create >= 2,
        "each pull gated through the supply"
    );

    // J7 steps 3–4: three checked authors (one from page 1, two from
    // page 2 — cross-page selections) → three tasks.
    let checked = vec![
        first.authors[2].clone(),
        second.authors[0].clone(),
        second.authors[2].clone(),
    ];
    let started = harness
        .engine
        .start_following_author_tasks(&checked.iter().map(selection).collect::<Vec<_>>(), None)
        .await
        .expect("the expansion");
    assert_eq!(started.len(), 3, "three checked authors, three tasks");

    // The expansion never consults the session (the design reading:
    // public tasks, the account was the discovery context only).
    assert_eq!(
        harness.probe.calls(),
        probes_before_create,
        "the create made no provide_session call"
    );
    // And no adapter request rode a session it did not get.
    assert_eq!(
        harness.adapter.following_sessions().len(),
        2,
        "the create issued no following pull"
    );

    // The task rows: N rows, each author_posts with the reference, the
    // seeded name, no binding, one shared snapshot.
    let tasks: Vec<TaskRecord> = started
        .iter()
        .map(|task| harness.store.task(task.task_id).expect("the task row"))
        .collect();
    for (task, author) in tasks.iter().zip(&checked) {
        let target = task.target.as_ref().expect("resolved at creation");
        assert_eq!(target.kind, TargetKind::AuthorPosts);
        assert_eq!(
            target.author_id.as_deref(),
            Some(author.profile.author_id.as_str()),
            "the target's reference is the author's own id"
        );
        assert_eq!(
            task.display_name.as_deref(),
            Some(author.profile.nickname.as_str()),
            "the display name is the author's own"
        );
        assert_eq!(
            task.source_url, author.posts_url,
            "the row stores the canonical link the run re-parses"
        );
        assert!(
            task.account_id.is_none(),
            "the expanded task carries no account binding"
        );
        assert_eq!(
            task.state,
            lumicatch_lib::core::acquisition::TaskState::Active
        );
    }
    // One shared options snapshot (sampled once for the batch).
    let snapshots: Vec<String> = tasks
        .iter()
        .map(|task| serde_json::to_string(&task.options).expect("serialize"))
        .collect();
    assert!(snapshots.iter().all(|snapshot| snapshot == &snapshots[0]));
    assert!(
        snapshots[0].contains("\"video\":true"),
        "the snapshot is the default options"
    );

    // A1's task-page row: the runs exist (N rows) and reach terminals
    // over the real chain — the phase's supplementary acceptance row.
    let rows = harness.engine.task_run_rows(50).await.expect("the rows");
    assert_eq!(rows.len(), 3, "the task page shows N rows");
    for task in &started {
        let record = await_run_terminal(&harness, task.run_id).await;
        assert_eq!(
            record.target.as_ref().expect("resolved").kind,
            TargetKind::AuthorPosts
        );
    }
}

// ---------------------------------------------------------------------------
// FR-DL-07-A2 / J7-E: the login-expiry lanes
// ---------------------------------------------------------------------------

/// **A2** — the second page's platform login-expired answer resolves
/// with the stable `login_expired` code (the J7-E banner's signal —
/// the engine-side half; the loaded pages staying is the client's own
/// state, pinned in the vitest suite). The first page's data already
/// answered, and the pull's session was carried before the refusal.
#[tokio::test]
async fn the_second_page_login_expiry_answers_the_login_code() {
    let harness = harness("a2").await;
    let page_one: Vec<FollowedAuthor> = (0..3)
        .map(|ordinal| FollowingMockAdapter::author(ordinal, &harness.adapter.base))
        .collect();
    harness.adapter.program(vec![
        FollowingStep::Page {
            authors: page_one,
            next: Some("page-2"),
        },
        FollowingStep::LoginExpired,
    ]);
    let first = harness
        .engine
        .list_following_page(&harness.account_id, None)
        .await
        .expect("the first page");
    let error = harness
        .engine
        .list_following_page(&harness.account_id, first.next_cursor.clone())
        .await
        .expect_err("the second page refuses");
    assert_eq!(
        error.code(),
        "login_expired",
        "the platform's login-expired answer carries the banner's code"
    );
    // The session was carried on the refusing pull too (the request
    // went out; the platform answered login-required).
    assert_eq!(harness.adapter.following_sessions().len(), 2);
}

/// **J7-E at the entry** — an expired account's pull refuses with the
/// login code **before any adapter request** (the execution gate —
/// the J3 lane's own rule, applied per page pull): the session ledger
/// stays empty.
#[tokio::test]
async fn an_expired_account_refuses_the_pull_before_the_adapter() {
    let harness = harness("entry-e").await;
    // The machine-reachable falling edge, through the service's own
    // transition primitive (the edge the maintenance lane drives).
    let service = AccountService::with_parts(
        Arc::clone(&harness.accounts),
        Arc::clone(&harness.cipher),
        Arc::new(NoAccountBindings),
        CountingProbe::valid(),
    );
    service
        .apply_session_event(&harness.account_id, SessionEvent::SessionInvalidated)
        .expect("the expiry edge");
    let error = harness
        .engine
        .list_following_page(&harness.account_id, None)
        .await
        .expect_err("the expired account refuses");
    assert_eq!(error.code(), "login_expired");
    assert!(
        harness.adapter.following_sessions().is_empty(),
        "no adapter request went out"
    );
}

// ---------------------------------------------------------------------------
// The adapter contract + the expansion's guards
// ---------------------------------------------------------------------------

/// The following contract's session rule at the adapter face: a
/// session-less call answers `LoginExpired` (no anonymous shape), the
/// same refusal the douyin adapter documents.
#[tokio::test]
async fn the_adapter_refuses_a_sessionless_following_pull() {
    let harness = harness("sessionless").await;
    harness.adapter.program(vec![FollowingStep::Page {
        authors: vec![FollowingMockAdapter::author(0, &harness.adapter.base)],
        next: None,
    }]);
    let error = harness
        .adapter
        .list_following(None, None)
        .await
        .expect_err("the sessionless pull refuses");
    assert!(matches!(error, AdapterError::LoginExpired { .. }));
    // The ledger never saw a request (the guard fired first).
    assert!(harness.adapter.following_sessions().is_empty());
}

/// The expansion's guard: an empty selection refuses with the
/// no-content code and lands no row.
#[tokio::test]
async fn an_empty_selection_refuses_without_landing_rows() {
    let harness = harness("empty").await;
    let error = harness
        .engine
        .start_following_author_tasks(&[], None)
        .await
        .expect_err("the empty selection refuses");
    assert_eq!(error.code(), "no_content_selected");
    assert_eq!(
        harness.engine.task_run_rows(10).await.expect("rows").len(),
        0
    );
}

/// The expansion's guard: a selection whose link parses to a
/// non-author target (a work link riding the posts field) refuses the
/// whole call **before any row lands** — no partial expansion.
#[tokio::test]
async fn a_non_author_link_refuses_before_any_row_lands() {
    let harness = harness("non-author").await;
    let author = FollowingMockAdapter::author(0, &harness.adapter.base);
    let mut work_selection = selection(&author);
    work_selection.posts_url = "fpipe://work/some-work".to_owned();
    let error = harness
        .engine
        .start_following_author_tasks(&[selection(&author), work_selection], None)
        .await
        .expect_err("the non-author link refuses");
    assert_eq!(error.code(), "deferred_target");
    assert_eq!(
        harness.engine.task_run_rows(10).await.expect("rows").len(),
        0,
        "the fail-fast guard left the task table untouched"
    );
}

/// A platform that does not declare the following capability refuses
/// the pull with the recognized code (the capability is the engine's
/// own guard — an undeclared platform never answers a wrong shape).
#[tokio::test]
async fn an_undeclared_platform_refuses_the_pull() {
    // A minimal harness over a registry holding only the bare adapter
    // (no following declaration) plus an account on its platform.
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(BareAdapter));
    let tmp = TempDir::new("bare");
    let library = Arc::new(
        LibraryStore::new(
            Database::open_in_memory().expect("in-memory db"),
            tmp.path.clone(),
        )
        .expect("library"),
    );
    let store = Arc::new(TaskModelStore::new(
        Database::open_in_memory().expect("in-memory db"),
    ));
    let accounts = Arc::new(AccountStore::open_in_memory().expect("store"));
    let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
    let account_id = land_account_on(&accounts, &cipher, "bare", "t35-bare");
    let service = Arc::new(AccountService::with_parts(
        Arc::clone(&accounts),
        Arc::clone(&cipher),
        Arc::new(NoAccountBindings),
        CountingProbe::valid(),
    ));
    let engine = Arc::new(
        WorkEngine::new(
            Arc::new(registry),
            Arc::new(StreamingDownloader::with_client(
                common::loopback_client(),
                DownloaderConfig::default(),
            )),
            library,
            Arc::new(DefaultSource {
                redownload_missing: Arc::new(AtomicBool::new(false)),
            }),
            store,
        )
        .with_session_source(service),
    );
    let error = engine
        .list_following_page(&account_id, None)
        .await
        .expect_err("the undeclared platform refuses");
    assert_eq!(error.code(), "unsupported_link");
}

/// A minimal adapter declaring no following support.
struct BareAdapter;

#[async_trait]
impl PlatformAdapter for BareAdapter {
    fn platform(&self) -> PlatformId {
        PlatformId::new("bare")
    }

    fn capabilities(&self) -> &CapabilityFlags {
        static CAPS: std::sync::OnceLock<CapabilityFlags> = std::sync::OnceLock::new();
        CAPS.get_or_init(|| CapabilityFlags {
            supports_single_work: true,
            ..CapabilityFlags::default()
        })
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("bare://")
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        Ok(ParsedTarget {
            platform: self.platform(),
            kind: TargetKind::SingleWork,
            reference: TargetRef::Work {
                work_id: WorkId::new(url.trim_start_matches("bare://")),
            },
        })
    }

    async fn fetch_work_meta(
        &self,
        work_id: &WorkId,
        _session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        Ok(WorkMeta {
            platform: self.platform(),
            work_id: work_id.clone(),
            work_type: WorkType::Video,
            author: lumicatch_lib::platform::AuthorMeta {
                author_id: AuthorId::new("bare-author"),
                nickname: "bare".to_owned(),
                avatar_url: None,
                bio: None,
            },
            title: None,
            description: None,
            cover_url: None,
            published_at: None,
            media: Vec::new(),
            raw_json: None,
        })
    }

    async fn list_page(
        &self,
        _target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        Ok(PageBatch {
            items: Vec::new(),
            next_cursor: None,
        })
    }
}

/// Lands an account on a caller-named platform (the undeclared
/// platform's fixture).
fn land_account_on(
    store: &Arc<AccountStore>,
    cipher: &AccountCipher,
    platform: &str,
    label: &str,
) -> String {
    let cookies = KeyCookies::from_pairs([
        ("sessionid".to_owned(), format!("{label}-sessionid")),
        ("ttwid".to_owned(), format!("{label}-ttwid")),
    ]);
    let header = cookies.to_cookie_header();
    let account_id = uuid::Uuid::new_v4().to_string();
    let sealed = cipher.seal(&account_id, platform, &header).expect("seal");
    store
        .insert_active(
            &lumicatch_lib::account::NewAccount {
                account_id: account_id.clone(),
                platform: platform.to_owned(),
                label: label.to_owned(),
                created_at: "2026-12-05T08:00:00Z".to_owned(),
            },
            &sealed,
        )
        .expect("insert");
    account_id
}
