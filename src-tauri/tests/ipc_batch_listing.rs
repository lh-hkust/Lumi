//! IPC-level tests for the J2 batch creation pair (T 2.6): the
//! `probe_listing` / `create_list_task` command surface, driven by mock
//! platforms over the real engine — the delivery workflow's L2/L3
//! lanes, fully offline (the `ipc_library` suite's pattern: direct
//! call against tauri's mock runtime, no WebView involved).
//!
//! The mock platform (`j2://`) extends the `batch_listing` suite's
//! pattern, trimmed to what the command surface needs: a probe table
//! (the J2-E2 refusals), one fixed page per listing (the run a create
//! starts walks it for real — loopback media server, real downloader,
//! real registration), and **no** `fetch_author_profile` override — so
//! the trait's default derivation (the first listing item's author:
//! nickname + avatar, no bio — the douyin stance) is what the DTO pins.
//! A second tiny platform (`bio://`) overrides `fetch_author_profile`
//! with a bio — the dev-fixture lane's stance, pinned beside it.
//!
//! Pinned here (see each test's doc):
//!
//! * J2 steps 1–2 — the probe DTO: the author card's data
//!   (platform/reference/author profile), the three mode tabs with the
//!   E2 refusal codes, and the variant link's single posts-semantics
//!   mode;
//! * J2 step 4 — the create: the selected mode substitutes onto the
//!   task row, the options snapshot freezes (listing filters included),
//!   the first run starts and finishes over the real chain, and the
//!   variant link creates with posts semantics;
//! * the J1 boundary — a `single_work` link is refused with the
//!   batch-scope code (the J1 preview is that link's surface);
//! * the J2 drawer's naming preview — the sample's mode layer renders
//!   the collect/like directory, the omitted mode the post default.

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
use lumicatch_lib::core::acquisition::task::RunState;
use lumicatch_lib::core::acquisition::task::TaskModelStore;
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
use lumicatch_lib::ui::acquisition::{create_list_task, probe_listing};
use tauri::Manager;

// ---------------------------------------------------------------------------
// The mock platforms
// ---------------------------------------------------------------------------

/// The main mock platform's id.
const PLATFORM_J2: PlatformId = PlatformId::new("j2");

/// The bio-carrying mock platform's id (the fixture lane's stance).
const PLATFORM_BIO: PlatformId = PlatformId::new("bio");

/// The probe table's answer for one listing.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ProbeAnswer {
    /// The listing is visible.
    Public,
    /// The listing is not public (`TargetNotPublic` — J2-E2).
    NotPublic,
}

/// The `j2://` mock: a probe table, one fixed page of two works per
/// listing, and no `fetch_author_profile` override (the trait default
/// derives the profile from the posts listing's first item — the
/// douyin stance the DTO assertions pin).
struct J2Adapter {
    /// The loopback media server's base (the items' media URLs).
    base: String,
    /// The probe table, keyed `"{author}/{kind}"` or `"variant/{id}"`.
    probes: Mutex<HashMap<String, ProbeAnswer>>,
}

impl J2Adapter {
    /// One work's metadata (the listing items and the per-item
    /// re-collection share it — the same work id, so the item pipeline
    /// re-fetches what discovery found).
    fn work(&self, work_id: &str, published_at: i64) -> WorkMeta {
        WorkMeta {
            platform: PLATFORM_J2,
            work_id: WorkId::new(work_id),
            work_type: WorkType::Video,
            author: AuthorMeta {
                author_id: AuthorId::new("a-1"),
                nickname: "Mock Author".to_owned(),
                avatar_url: Some(format!("{}/avatar.jpg", self.base)),
                bio: None,
            },
            title: Some(format!("work {work_id}")),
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

    /// The two works every `j2://` listing serves (one page, no
    /// cursor — the create's run walks them for real).
    fn works(&self, prefix: &str) -> Vec<WorkMeta> {
        vec![
            self.work(&format!("{prefix}-1"), 1_733_241_600),
            self.work(&format!("{prefix}-2"), 1_733_231_600),
        ]
    }
}

#[async_trait]
impl PlatformAdapter for J2Adapter {
    fn platform(&self) -> PlatformId {
        PLATFORM_J2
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
        url.starts_with("j2://")
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        let path = url.strip_prefix("j2://").unwrap_or_default();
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
                platform: PLATFORM_J2,
                kind: TargetKind::SingleWork,
                reference: TargetRef::Work {
                    work_id: WorkId::new(id),
                },
            }),
            "author" => Ok(ParsedTarget {
                platform: PLATFORM_J2,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Author {
                    author_id: AuthorId::new(id),
                },
            }),
            "collection" => Ok(ParsedTarget {
                platform: PLATFORM_J2,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Listing {
                    variant: ListingVariant::Collection,
                    list_id: ListId::new(id),
                },
            }),
            "music" => Ok(ParsedTarget {
                platform: PLATFORM_J2,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Listing {
                    variant: ListingVariant::MusicPage,
                    list_id: ListId::new(id),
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
        _session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        Ok(self.work(work_id.as_str(), 1_733_241_600))
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // The hidden listings refuse here too — the default probe (the
        // first page) and a created task's run both see the same
        // J2-E2 signal.
        let key = match (&target.variant, &target.author_id) {
            (Some(listing), _) => format!("variant/{}", listing.list_id),
            (None, Some(author)) => format!("{}/{}", author, target.kind.code()),
            (None, None) => target.kind.code().to_owned(),
        };
        let answer = self
            .probes
            .lock()
            .expect("probe table lock")
            .get(&key)
            .copied()
            .unwrap_or(ProbeAnswer::Public);
        if matches!(answer, ProbeAnswer::NotPublic) {
            return Err(AdapterError::TargetNotPublic {
                platform: PLATFORM_J2,
                kind: target.kind,
            });
        }
        let prefix = match &target.variant {
            Some(listing) => format!("{}-{}", listing.list_id, listing.variant),
            None => target
                .author_id
                .as_ref()
                .map(|author| author.as_str().to_owned())
                .unwrap_or_default(),
        };
        Ok(PageBatch {
            items: self.works(&prefix),
            next_cursor: None,
        })
    }
}

/// The `bio://` mock: the bio-carrying stance since T 2.7 — the
/// listing entries' author block carries the bio (the aweme author
/// object's `signature` → `AuthorMeta::bio`, the douyin lane's real
/// path), and the probe's page-derived profile surfaces it. The old
/// `fetch_author_profile` override stance is gone with the probe's
/// page reuse (挂账 5): the profile derives from the one posts page
/// the probe already fetched.
struct BioAdapter;

#[async_trait]
impl PlatformAdapter for BioAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM_BIO
    }

    fn capabilities(&self) -> &CapabilityFlags {
        static CAPS: std::sync::OnceLock<CapabilityFlags> = std::sync::OnceLock::new();
        CAPS.get_or_init(|| CapabilityFlags {
            supports_author_posts: true,
            ..CapabilityFlags::default()
        })
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("bio://")
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        let id = url.strip_prefix("bio://author/").unwrap_or_default();
        if id.is_empty() {
            return Err(AdapterError::UnsupportedLink {
                url: url.to_owned(),
            });
        }
        Ok(ParsedTarget {
            platform: PLATFORM_BIO,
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
            url: "bio://".to_owned(),
        })
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // One item whose author block carries the bio — the probe's
        // page-derived profile reads exactly this (nickname + avatar +
        // bio).
        let author_id = target
            .author_id
            .clone()
            .unwrap_or_else(|| AuthorId::new("a-9"));
        Ok(PageBatch {
            items: vec![WorkMeta {
                platform: PLATFORM_BIO,
                work_id: WorkId::new("bio-work-1"),
                work_type: WorkType::Video,
                author: AuthorMeta {
                    author_id,
                    nickname: "Bio Author".to_owned(),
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

// ---------------------------------------------------------------------------
// The harness
// ---------------------------------------------------------------------------

/// Unique temp directory guard (the sibling suites' pattern).
struct TempRoot {
    base: PathBuf,
}

impl TempRoot {
    fn new(label: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "lumicatch-ipc-j2-{}-{}-{}",
            label,
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed),
        ));
        fs::create_dir_all(&base).expect("create the scratch directory");
        Self { base }
    }

    fn root(&self) -> PathBuf {
        let root = self.base.join("collections");
        fs::create_dir_all(&root).expect("create the library root");
        root
    }
}

impl Drop for TempRoot {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.base);
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A defaults source that always answers the default options.
struct FixedSource;

impl OptionsSource for FixedSource {
    fn defaults(&self) -> Result<DownloadOptions, lumicatch_lib::storage::database::DbError> {
        Ok(DownloadOptions::default())
    }
}

/// The mock app managing a real engine over the mocks (the
/// `ipc_library` pattern), plus the task store the assertions read.
struct Harness {
    app: tauri::App<tauri::test::MockRuntime>,
    store: Arc<TaskModelStore>,
    /// The loopback media server must outlive the run's executor (its
    /// tasks abort on drop — the sibling suites keep it the same way).
    _server: common::MockHttpServer,
    _tmp: TempRoot,
}

/// Builds the harness: loopback media server, both mock platforms, the
/// real downloader/library/task-store collaborators, one managed
/// engine. The `probes` map seeds the J2 adapter's probe table (the
/// J2-E2 refusals under test).
async fn harness(label: &str, probes: HashMap<String, ProbeAnswer>) -> Harness {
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
            tmp.root(),
        )
        .expect("the library store opens"),
    );
    let store = Arc::new(TaskModelStore::new(
        Database::open_in_memory().expect("in-memory db"),
    ));
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(J2Adapter {
        base: server.url(""),
        probes: Mutex::new(probes),
    }));
    registry.register(Box::new(BioAdapter));
    let downloader =
        StreamingDownloader::with_client(common::loopback_client(), DownloaderConfig::default());
    let engine = Arc::new(WorkEngine::new(
        Arc::new(registry),
        Arc::new(downloader),
        Arc::clone(&library),
        Arc::new(FixedSource),
        Arc::clone(&store),
    ));
    let app = tauri::test::mock_app();
    app.manage(engine);
    Harness {
        app,
        store,
        _server: server,
        _tmp: tmp,
    }
}

/// Waits (bounded, off any async context) for a run to reach a state,
/// then returns its record — the create tests' terminal assertion.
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
// J2 steps 1–2: the probe DTO
// ---------------------------------------------------------------------------

/// J2 step 1 + E2: the probe command answers the author card's DTO —
/// platform, reference id, the derived author profile (the first
/// listing item's author: nickname + avatar, no bio — the douyin
/// stance), and the three mode tabs with the hidden one carrying its
/// refusal code.
#[test]
fn ipc_probe_listing_answers_the_author_card_dto() {
    let probes = HashMap::from([("a-2/author_likes".to_owned(), ProbeAnswer::NotPublic)]);
    let run = tauri::async_runtime::block_on(async {
        let harness = harness("probe-dto", probes).await;
        let probe = probe_listing(harness.app.handle().clone(), "j2://author/a-2".to_owned())
            .await
            .expect("the author link probes");
        (probe, harness)
    });
    let (probe, _harness) = run;
    assert_eq!(probe.platform, "j2");
    assert_eq!(probe.reference_id, "a-2");
    // The derived profile: the posts listing's first item's author.
    let author = probe.author.as_ref().expect("the derived profile");
    assert_eq!(author.author_id.as_str(), "a-1");
    assert_eq!(author.nickname, "Mock Author");
    assert!(author.avatar_url.is_some());
    assert_eq!(author.bio, None, "a derived profile carries no bio");
    // The three J2 tabs in order, the hidden one greyed with its code.
    assert_eq!(probe.modes.len(), 3);
    assert_eq!(probe.modes[0].kind, "author_posts");
    assert_eq!(probe.modes[0].refusal, None);
    assert_eq!(probe.modes[1].kind, "author_likes");
    assert_eq!(
        probe.modes[1].refusal.as_deref(),
        Some("target_not_public"),
        "J2-E2: the refusal's stable code"
    );
    assert_eq!(probe.modes[2].kind, "author_collections");
    assert_eq!(probe.modes[2].refusal, None);
}

/// A bio-carrying adapter (the dev-fixture lane's stance): the profile
/// surfaces whole in the DTO — the card's bio line renders from it.
#[test]
fn ipc_probe_listing_surfaces_a_bio_carrying_profile() {
    tauri::async_runtime::block_on(async {
        let harness = harness("probe-bio", HashMap::new()).await;
        let probe = probe_listing(harness.app.handle().clone(), "bio://author/a-9".to_owned())
            .await
            .expect("the bio link probes");
        let author = probe.author.as_ref().expect("the overridden profile");
        assert_eq!(author.nickname, "Bio Author");
        assert_eq!(author.bio.as_deref(), Some("the bio the card renders"));
        // The bio platform declares only posts: one tab.
        assert_eq!(probe.modes.len(), 1);
        assert_eq!(probe.modes[0].kind, "author_posts");
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// The variant link (合集): the probe answers the single
/// posts-semantics mode and no author (the link names a listing page).
#[test]
fn ipc_probe_listing_answers_the_variant_single_mode() {
    tauri::async_runtime::block_on(async {
        let harness = harness("probe-variant", HashMap::new()).await;
        let probe = probe_listing(
            harness.app.handle().clone(),
            "j2://collection/g-9".to_owned(),
        )
        .await
        .expect("the variant link probes");
        assert_eq!(probe.platform, "j2");
        assert_eq!(probe.reference_id, "g-9");
        assert!(probe.author.is_none(), "a variant link names no author");
        assert_eq!(probe.modes.len(), 1);
        assert_eq!(probe.modes[0].kind, "collection");
        assert_eq!(probe.modes[0].refusal, None);
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// The J1 boundary: a single-work link is refused with the batch-scope
/// code — the J1 preview is that link's surface; the probe never
/// answers it.
#[test]
fn ipc_probe_listing_refuses_single_work_links() {
    tauri::async_runtime::block_on(async {
        let harness = harness("probe-j1", HashMap::new()).await;
        let refused = probe_listing(harness.app.handle().clone(), "j2://work/w-1".to_owned())
            .await
            .expect_err("a single work is not a listing probe");
        assert_eq!(refused.code, "deferred_target");
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

// ---------------------------------------------------------------------------
// J2 step 4: the create
// ---------------------------------------------------------------------------

/// J2 step 4: the create persists the selected mode (the tab choice
/// substitutes onto the task row — a homepage parses `author_posts`
/// whatever tab the user picked), freezes the options snapshot (the
/// listing filters ride inside), and starts the first run — which
/// walks the mock listing for real and finishes over the real chain.
#[test]
fn ipc_create_list_task_persists_the_mode_and_starts_the_run() {
    let options = DownloadOptions {
        listing: ListingFilters {
            max_works: Some(50),
            since: Some(1_700_000_000),
            until: None,
        },
        ..DownloadOptions::default()
    };
    tauri::async_runtime::block_on(async {
        let harness = harness("create", HashMap::new()).await;
        let start = create_list_task(
            harness.app.handle().clone(),
            "j2://author/a-1".to_owned(),
            "author_likes".to_owned(),
            Some(options.clone()),
            None,
        )
        .await
        .expect("the create resolves");
        assert!(start.task_id > 0);
        assert!(start.run_id > 0);

        // The task row: the selected mode (likes) substituted onto the
        // parsed author identity; the snapshot frozen with the filters.
        let task = harness.store.task(start.task_id).expect("the task row");
        let target = task.target.expect("the target resolved at creation");
        assert_eq!(target.kind, TargetKind::AuthorLikes);
        assert_eq!(target.author_id.as_deref(), Some("a-1"));
        assert_eq!(task.options.listing.max_works, Some(50));
        assert_eq!(task.options.listing.since, Some(1_700_000_000));

        // The first run is executing; over the mock listing it
        // discovers the two works and finishes succeeded.
        let terminal = await_run_state(&harness, start.run_id, RunState::Succeeded);
        assert_eq!(terminal.stats.total_items, 2);
        assert_eq!(terminal.stats.succeeded, 2);
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// The variant link creates with posts semantics (the parse's own
/// kind — the reference rides verbatim): the run walks the collection
/// listing and finishes; `options: None` samples the defaults at the
/// creation moment, exactly like the J1 entry.
#[test]
fn ipc_create_list_task_variant_uses_posts_semantics() {
    tauri::async_runtime::block_on(async {
        let harness = harness("create-variant", HashMap::new()).await;
        let start = create_list_task(
            harness.app.handle().clone(),
            "j2://collection/g-9".to_owned(),
            "author_posts".to_owned(),
            None,
            None,
        )
        .await
        .expect("the variant create resolves");
        let task = harness.store.task(start.task_id).expect("the task row");
        let target = task.target.expect("the target resolved");
        assert_eq!(target.kind, TargetKind::AuthorPosts);
        // The variant's page id rides the author slot (the flat task
        // row's J2 ruling — the run re-parses the URL for the variant).
        assert_eq!(target.author_id.as_deref(), Some("g-9"));
        assert_eq!(task.options, DownloadOptions::default());

        let terminal = await_run_state(&harness, start.run_id, RunState::Succeeded);
        assert_eq!(terminal.stats.total_items, 2);
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// An unknown mode code is refused before anything is created.
#[test]
fn ipc_create_list_task_rejects_unknown_mode_codes() {
    tauri::async_runtime::block_on(async {
        let harness = harness("create-bad-mode", HashMap::new()).await;
        let refused = create_list_task(
            harness.app.handle().clone(),
            "j2://author/a-1".to_owned(),
            "not-a-mode".to_owned(),
            None,
            None,
        )
        .await
        .expect_err("the unknown mode refuses");
        assert_eq!(refused.code, "unsupported_link");
        // Nothing was created: the first rowid a task would take is
        // absent.
        assert!(matches!(
            harness.store.task(1),
            Err(lumicatch_lib::core::acquisition::task::TaskModelError::TaskNotFound { .. })
        ));
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

/// The empty-switch snapshot is refused (nothing to save) and no task
/// is created — the same readable error the J1 entry surfaces.
#[test]
fn ipc_create_list_task_surfaces_the_empty_switch_snapshot() {
    let options = DownloadOptions {
        switches: lumicatch_lib::core::acquisition::ContentSwitches {
            video: false,
            cover: false,
            music: false,
            avatar: false,
            metadata_json: false,
        },
        ..DownloadOptions::default()
    };
    tauri::async_runtime::block_on(async {
        let harness = harness("create-empty", HashMap::new()).await;
        let refused = create_list_task(
            harness.app.handle().clone(),
            "j2://author/a-1".to_owned(),
            "author_posts".to_owned(),
            Some(options),
            None,
        )
        .await
        .expect_err("the empty snapshot refuses");
        assert_eq!(refused.code, "no_content_selected");
        assert!(matches!(
            harness.store.task(1),
            Err(lumicatch_lib::core::acquisition::task::TaskModelError::TaskNotFound { .. })
        ));
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}

// ---------------------------------------------------------------------------
// The J2 drawer's naming preview (the sample's mode layer)
// ---------------------------------------------------------------------------

/// The naming preview renders the selected mode tab's directory layer
/// (the J2 drawer's path preview), and the omitted mode falls back to
/// the post layer — the J1 spelling.
#[test]
fn ipc_preview_naming_renders_the_mode_layer() {
    let sample = |mode: Option<&str>| lumicatch_lib::ui::acquisition::NamingSample {
        platform: "j2".to_owned(),
        work_id: "7123456789012345678".to_owned(),
        title: Some("sample".to_owned()),
        author_nickname: "Mock Author".to_owned(),
        author_id: "a-1".to_owned(),
        published_at: Some(1_733_241_600),
        mode: mode.map(str::to_owned),
    };
    tauri::async_runtime::block_on(async {
        let harness = harness("naming", HashMap::new()).await;
        let collect = lumicatch_lib::ui::acquisition::preview_naming(
            harness.app.handle().clone(),
            "{date}_{title}_{id}".to_owned(),
            Some(sample(Some("collect"))),
        )
        .expect("the collect preview resolves");
        assert!(
            collect.relative_path.contains("/collect/"),
            "the collect layer renders: {}",
            collect.relative_path
        );

        // the like layer
        let like = lumicatch_lib::ui::acquisition::preview_naming(
            harness.app.handle().clone(),
            "{date}_{title}_{id}".to_owned(),
            Some(sample(Some("like"))),
        )
        .expect("the like preview resolves");
        assert!(
            like.relative_path.contains("/like/"),
            "the like layer renders: {}",
            like.relative_path
        );

        // the omitted mode (the post default)
        let post = lumicatch_lib::ui::acquisition::preview_naming(
            harness.app.handle().clone(),
            "{date}_{title}_{id}".to_owned(),
            Some(sample(None)),
        )
        .expect("the default preview resolves");
        assert!(
            post.relative_path.contains("/post/"),
            "the omitted mode falls back to the post layer: {}",
            post.relative_path
        );
        Ok::<(), ()>(())
    })
    .expect("the block completes");
}
