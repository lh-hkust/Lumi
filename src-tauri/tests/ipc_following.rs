//! IPC-level tests for the J7 following-selection pair (T 3.5): the
//! `list_following_page` / `create_following_tasks` command surface,
//! driven by a mock platform over the real engine and the real account
//! service — the delivery workflow's L2/L3 lanes, fully offline (the
//! `ipc_*` suites' pattern: direct call against tauri's mock runtime,
//! no WebView involved).
//!
//! Pinned here:
//!
//! * J7 step 1 — the page DTO: the authors' card data
//!   (profile: author_id/nickname/avatar_url/bio + the canonical
//!   posts link) and the continuation cursor, with the wire shape
//!   (the serde layout the renderer's DTO mirrors) serialized;
//! * J7 step 4 / FR-DL-07-A1 — the expansion through the IPC: three
//!   checked authors answer three started tasks (ids + the
//!   `author_posts` rows with the seeded names behind them);
//! * J7-E — the expired account's pull answers the stable
//!   `login_expired` code; an unknown account the same (the gate's
//!   own lane — never a panic, never a wrong shape);
//! * the guards — an empty selection and a non-author link answer
//!   their codes and land no row.

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use lumicatch_lib::account::cookies::KeyCookies;
use lumicatch_lib::account::{
    AccountCipher, AccountService, AccountStore, NoAccountBindings, ProbeOutcome, SessionEvent,
    SessionProbe, StaticKeyProvider,
};
use lumicatch_lib::core::acquisition::task::TaskModelStore;
use lumicatch_lib::core::acquisition::{DownloadOptions, OptionsSource, WorkEngine};
use lumicatch_lib::platform::contract::TargetKindFlags;
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AdapterSession, AuthorId, AuthorMeta, AuthorProfile,
    CapabilityFlags, FollowedAuthor, FollowingBatch, ListRequest, MediaKind, MediaResource,
    PageBatch, PageCursor, ParsedTarget, PlatformAdapter, PlatformId, TargetKind, TargetRef,
    WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use lumicatch_lib::ui::acquisition::{
    create_following_tasks, list_following_page, FollowingAuthorSelectionDto,
};
use tauri::Manager;

// ---------------------------------------------------------------------------
// The mock platform
// ---------------------------------------------------------------------------

const PLATFORM_FP: PlatformId = PlatformId::new("fp");

/// The mock: a fixed two-page following program (the pages keyed by
/// the cursor) and the J2-shaped author listings the expansion's runs
/// walk.
struct FpAdapter {
    base: String,
}

impl FpAdapter {
    /// One fixture followed author.
    fn author(ordinal: usize, base: &str) -> FollowedAuthor {
        FollowedAuthor {
            profile: AuthorProfile {
                author_id: AuthorId::new(format!("fp-follow-{ordinal}")),
                nickname: format!("IPC 关注作者·{ordinal}"),
                avatar_url: Some(format!("{base}/avatar.jpg")),
                bio: Some("IPC 关注简介".to_owned()),
            },
            posts_url: format!("fp://author/fp-follow-{ordinal}"),
        }
    }

    /// One author-listing work (the expansion's runs walk these).
    fn work(&self, author_id: &str) -> WorkMeta {
        WorkMeta {
            platform: PLATFORM_FP,
            work_id: WorkId::new(format!("fp-work-{author_id}")),
            work_type: WorkType::Video,
            author: AuthorMeta {
                author_id: AuthorId::new(author_id),
                nickname: "IPC 作者".to_owned(),
                avatar_url: None,
                bio: None,
            },
            title: Some("IPC 作品".to_owned()),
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
impl PlatformAdapter for FpAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM_FP
    }

    fn capabilities(&self) -> &CapabilityFlags {
        static CAPS: std::sync::OnceLock<CapabilityFlags> = std::sync::OnceLock::new();
        CAPS.get_or_init(|| CapabilityFlags {
            supports_single_work: true,
            supports_author_posts: true,
            supports_following_selection: true,
            requires_login_for: TargetKindFlags::EMPTY.with(TargetKind::FollowingSelection),
            ..CapabilityFlags::default()
        })
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("fp://")
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        let rest = url
            .strip_prefix("fp://")
            .ok_or_else(|| AdapterError::UnsupportedLink {
                url: url.to_owned(),
            })?;
        if let Some(author) = rest.strip_prefix("author/") {
            return Ok(ParsedTarget {
                platform: PLATFORM_FP,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Author {
                    author_id: AuthorId::new(author),
                },
            });
        }
        if let Some(work_id) = rest.strip_prefix("work/") {
            return Ok(ParsedTarget {
                platform: PLATFORM_FP,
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
        Ok(self.work(work_id.as_str()))
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        let author_id = target.author_id.as_ref().map(|id| id.as_str().to_owned());
        Ok(PageBatch {
            items: author_id
                .map(|author_id| vec![self.work(&author_id)])
                .unwrap_or_default(),
            next_cursor: None,
        })
    }

    async fn list_following(
        &self,
        cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<FollowingBatch, AdapterError> {
        // The following contract's session rule (the douyin adapter's
        // own): no session, no following list.
        session.ok_or(AdapterError::LoginExpired {
            platform: PLATFORM_FP,
        })?;
        match cursor.as_ref().map(|cursor| cursor.as_str().to_owned()) {
            None => Ok(FollowingBatch {
                authors: (0..3)
                    .map(|ordinal| Self::author(ordinal, &self.base))
                    .collect(),
                next_cursor: Some(PageCursor::new("ipc-2")),
            }),
            Some(_) => Ok(FollowingBatch {
                authors: (3..6)
                    .map(|ordinal| Self::author(ordinal, &self.base))
                    .collect(),
                next_cursor: None,
            }),
        }
    }
}

// ---------------------------------------------------------------------------
// The account fixtures + the harness
// ---------------------------------------------------------------------------

/// A scripted probe: one fixed answer.
struct ScriptedProbe {
    answer: ProbeOutcome,
}

#[async_trait]
impl SessionProbe for ScriptedProbe {
    async fn probe(
        &self,
        _cookies: &KeyCookies,
    ) -> Result<ProbeOutcome, lumicatch_lib::account::ProbeError> {
        Ok(self.answer)
    }
}

/// A defaults source answering the default options.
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

struct TempRoot {
    path: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        static UNIQUE: AtomicU64 = AtomicU64::new(0);
        let unique = UNIQUE.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-ipc-t35-{}-{}-{}",
            label,
            std::process::id(),
            unique
        ));
        fs::create_dir_all(&path).expect("create the temp library root");
        Self { path }
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// The harness: the real engine over the mock platform, the real
/// account service over ONE shared in-memory store (the engine's
/// session source and the tests' expiry edge write the same rows),
/// managed on a mock app, plus one landed active fp account.
struct Harness {
    app: tauri::App<tauri::test::MockRuntime>,
    store: Arc<TaskModelStore>,
    accounts: Arc<AccountStore>,
    cipher: Arc<AccountCipher>,
    account_id: String,
    _server: common::MockHttpServer,
    _tmp: TempRoot,
}

impl Harness {
    fn handle(&self) -> tauri::AppHandle<tauri::test::MockRuntime> {
        self.app.handle().clone()
    }

    /// A service over the harness's own store/cipher (the expiry
    /// edge's writer — the same rows the engine's service reads).
    fn service(&self) -> Arc<AccountService> {
        Arc::new(AccountService::with_parts(
            Arc::clone(&self.accounts),
            Arc::clone(&self.cipher),
            Arc::new(NoAccountBindings),
            Arc::new(ScriptedProbe {
                answer: ProbeOutcome::Valid,
            }),
        ))
    }
}

async fn harness(label: &str) -> Harness {
    let server = common::MockHttpServer::start(vec![common::MockRoute {
        path: "/video.mp4",
        behavior: common::Behavior::Serve {
            body: Arc::new(common::body(256 * 1024)),
        },
    }])
    .await;
    let tmp = TempRoot::new(label);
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
    // One account store shared by the engine's service and the
    // harness's own service (the expiry edge writes the row the
    // engine's gate reads).
    let accounts = Arc::new(AccountStore::open_in_memory().expect("store"));
    let cipher = Arc::new(AccountCipher::new(&StaticKeyProvider::zero()).expect("cipher"));
    let cookies = KeyCookies::from_pairs([
        ("sessionid".to_owned(), format!("{label}-sessionid")),
        ("ttwid".to_owned(), format!("{label}-ttwid")),
    ]);
    let account_id = uuid::Uuid::new_v4().to_string();
    let sealed = cipher
        .seal(
            &account_id,
            PLATFORM_FP.as_str(),
            &cookies.to_cookie_header(),
        )
        .expect("seal");
    accounts
        .insert_active(
            &lumicatch_lib::account::NewAccount {
                account_id: account_id.clone(),
                platform: PLATFORM_FP.as_str().to_owned(),
                label: label.to_owned(),
                created_at: "2026-12-05T08:00:00Z".to_owned(),
            },
            &sealed,
        )
        .expect("insert");
    let service = Arc::new(AccountService::with_parts(
        Arc::clone(&accounts),
        Arc::clone(&cipher),
        Arc::new(NoAccountBindings),
        Arc::new(ScriptedProbe {
            answer: ProbeOutcome::Valid,
        }),
    ));
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(FpAdapter {
        base: server.url(""),
    }));
    let engine = Arc::new(
        WorkEngine::new(
            Arc::new(registry),
            Arc::new(StreamingDownloader::with_client(
                common::loopback_client(),
                DownloaderConfig::default(),
            )),
            library,
            Arc::new(FixedSource {
                redownload_missing: Arc::new(AtomicBool::new(false)),
            }),
            Arc::clone(&store),
        )
        .with_session_source(service),
    );
    let app = tauri::test::mock_app();
    app.manage(engine);
    Harness {
        app,
        store,
        accounts,
        cipher,
        account_id,
        _server: server,
        _tmp: tmp,
    }
}

// ---------------------------------------------------------------------------
// The command surface
// ---------------------------------------------------------------------------

/// J7 step 1 through the IPC: the page DTO carries the authors' card
/// data and the cursor — the wire shape (the serde layout the
/// renderer's DTO mirrors) serialized, the nested profile spelling
/// included.
#[test]
fn ipc_list_following_page_returns_the_author_cards() {
    tauri::async_runtime::block_on(async {
        let harness = harness("page").await;
        let handle = harness.handle();
        let page = list_following_page(handle.clone(), harness.account_id.clone(), None)
            .await
            .expect("the first page");
        assert_eq!(page.authors.len(), 3);
        assert_eq!(page.next_cursor.as_deref(), Some("ipc-2"));
        let first = &page.authors[0];
        assert_eq!(first.profile.author_id.as_str(), "fp-follow-0");
        assert_eq!(first.profile.nickname, "IPC 关注作者·0");
        assert!(first.profile.avatar_url.is_some());
        assert_eq!(first.profile.bio.as_deref(), Some("IPC 关注简介"));
        assert_eq!(first.posts_url, "fp://author/fp-follow-0");
        // The wire shape: the profile nests, the cursor is a plain
        // string.
        let wire = serde_json::to_value(&page).expect("serializes");
        assert_eq!(
            wire["authors"][0]["profile"]["author_id"],
            serde_json::json!("fp-follow-0")
        );
        assert_eq!(
            wire["authors"][0]["posts_url"],
            serde_json::json!("fp://author/fp-follow-0")
        );
        assert_eq!(wire["next_cursor"], serde_json::json!("ipc-2"));
        // The second page continues (the cursor's string round-trip).
        let second =
            list_following_page(handle, harness.account_id.clone(), page.next_cursor.clone())
                .await
                .expect("the second page");
        assert_eq!(second.authors.len(), 3);
        assert_eq!(second.next_cursor, None);
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// J7-E through the IPC: the expired account's pull answers the stable
/// `login_expired` code (the banner's signal); an unknown id answers
/// the same lane (the gate's own refusal — never a panic).
#[test]
fn ipc_list_following_page_refuses_the_expired_account() {
    tauri::async_runtime::block_on(async {
        let harness = harness("expired").await;
        // The expiry edge through the service's own transition
        // primitive — the same rows the engine's gate reads (the
        // shared store).
        harness
            .service()
            .apply_session_event(&harness.account_id, SessionEvent::SessionInvalidated)
            .expect("the expiry edge");
        let error = list_following_page(harness.handle(), harness.account_id.clone(), None)
            .await
            .expect_err("the expired account refuses");
        assert_eq!(error.code, "login_expired");
        // The unknown id answers the same lane (the gate's Missing
        // arm).
        let unknown = list_following_page(harness.handle(), "no-such-account".to_owned(), None)
            .await
            .expect_err("the unknown account refuses");
        assert_eq!(unknown.code, "login_expired");
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// J7 step 4 / FR-DL-07-A1 through the IPC: three checked authors
/// answer three started tasks — ids on the wire, `author_posts` rows
/// with the seeded names and no binding behind them.
#[test]
fn ipc_create_following_tasks_expands_the_checked_authors() {
    tauri::async_runtime::block_on(async {
        let harness = harness("create").await;
        let handle = harness.handle();
        let page = list_following_page(handle.clone(), harness.account_id.clone(), None)
            .await
            .expect("the page");
        let selections: Vec<FollowingAuthorSelectionDto> = page
            .authors
            .iter()
            .map(|author| FollowingAuthorSelectionDto {
                author_id: author.profile.author_id.to_string(),
                display_name: author.profile.nickname.clone(),
                posts_url: author.posts_url.clone(),
            })
            .collect();
        let started = create_following_tasks(handle, selections, None)
            .await
            .expect("the expansion");
        assert_eq!(started.len(), 3);
        for (task, author) in started.iter().zip(&page.authors) {
            let record = harness.store.task(task.task_id).expect("the row");
            let target = record.target.as_ref().expect("resolved at creation");
            assert_eq!(target.kind, TargetKind::AuthorPosts);
            assert!(record.account_id.is_none(), "no binding on the wire");
            assert_eq!(
                record.display_name.as_deref(),
                Some(author.profile.nickname.as_str()),
                "the seeded name is the author's own"
            );
        }
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// The guards through the IPC: an empty selection answers the
/// no-content code; a non-author link the deferred-target code —
/// neither lands a run.
#[test]
fn ipc_create_following_tasks_refuses_the_guards() {
    tauri::async_runtime::block_on(async {
        let harness = harness("guards").await;
        let handle = harness.handle();
        let empty = create_following_tasks(handle.clone(), Vec::new(), None)
            .await
            .expect_err("the empty selection refuses");
        assert_eq!(empty.code, "no_content_selected");
        let bad = create_following_tasks(
            handle,
            vec![FollowingAuthorSelectionDto {
                author_id: "fp-follow-0".to_owned(),
                display_name: "whatever".to_owned(),
                posts_url: "fp://work/not-an-author".to_owned(),
            }],
            None,
        )
        .await
        .expect_err("the non-author link refuses");
        assert_eq!(bad.code, "deferred_target");
        assert!(
            harness
                .store
                .runs_with_task_facts(10)
                .expect("rows")
                .is_empty(),
            "no run landed"
        );
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}
