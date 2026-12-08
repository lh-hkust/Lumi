//! Single-work pipeline integration suite (T 1.8 / FR-DL-01, FR-DL-08,
//! FR-DL-09, FR-DL-10, FR-DL-11).
//!
//! Fully offline, three mocks around the real engine:
//!
//! * a **mock platform adapter** (`pipe://`, the T 1.1 contract suite's
//!   mock pattern and fixtures — work details, the watermarked-only
//!   fallback case, the paid/DRM error bodies — with the fixture media
//!   URLs rewritten onto the local mock HTTP server);
//! * the T 1.5 suite's **loopback mock HTTP server** (`common/`) for
//!   the media bytes — the recorded request log is what pins
//!   FR-DL-09-A1 (the highest tier is requested) and FR-DL-10-A1 (the
//!   unwatermarked URL is requested);
//! * the **real** naming engine, streaming downloader, and library
//!   store (T 1.6/T 1.5/T 1.7) over a temp library root and an
//!   in-memory SQLite — the full chain from a pasted link to the three
//!   storage layers (file bytes ↔ SQLite row ↔ Manifest line).
//!
//! FR-DL-01-A1 additionally runs the real douyin adapter over a local
//! 302 short-link mock (the T 1.3 fixture) *through the pipeline
//! entry*, pinning the ≤1s parse budget at the registry + engine level.

// The shared helper module serves the downloader suite's full surface;
// this suite uses a subset of it.
#[allow(dead_code)]
mod common;

use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use lumicatch_lib::core::acquisition::error::PipelineError;
use lumicatch_lib::core::acquisition::ListingFilters;
use lumicatch_lib::core::acquisition::TaskModelStore;
use lumicatch_lib::core::acquisition::{
    ContentSwitches, DownloadOptions, OptionsSource, QualityChoice, ALL_CODES,
};
use lumicatch_lib::core::acquisition::{RunId, WorkEngine, WorkRunSnapshot, WorkStatus};
use lumicatch_lib::platform::douyin::DouyinAdapter;
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AdapterSession, AuditPayload, AuthorId, AuthorMeta,
    CapabilityFlags, ListRequest, MediaKind, MediaResource, PageBatch, PageCursor, ParsedTarget,
    PlatformAdapter, PlatformId, TargetKind, TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::storage::database::Database;
use lumicatch_lib::storage::download::{DownloaderConfig, StreamingDownloader};
use lumicatch_lib::storage::library::LibraryStore;
use lumicatch_lib::storage::manifest::ManifestRecord;
use lumicatch_lib::storage::settings::SettingsStore;
use serde_json::Value;
use tauri::Manager;
use tokio::sync::broadcast;

// ---------------------------------------------------------------------------
// Fixtures (compile-time embedded — a missing or malformed one fails the build)
// ---------------------------------------------------------------------------

const VIDEO_DETAIL: &str = include_str!("fixtures/mock_work_video.json");
const GALLERY_DETAIL: &str = include_str!("fixtures/mock_work_gallery.json");
const WATERMARKED_DETAIL: &str = include_str!("fixtures/mock_work_watermarked.json");
const TIERS_DETAIL: &str = include_str!("fixtures/mock_work_video_tiers.json");
const VIDEO_720_ONLY: &str = include_str!("fixtures/mock_work_video_720_only.json");
const GALLERY_WATERMARKED: &str = include_str!("fixtures/mock_work_gallery_watermarked.json");
const ERROR_PAID: &str = include_str!("fixtures/mock_error_paid.json");
const ERROR_DRM: &str = include_str!("fixtures/mock_error_drm.json");
const SHORT_LINK_SHARE: &str = include_str!("fixtures/douyin_short_link_share.json");

const ZH_CN_LOCALE: &str = include_str!("../../src/locales/zh-CN.json");
const EN_US_LOCALE: &str = include_str!("../../src/locales/en-US.json");

// ---------------------------------------------------------------------------
// The mock platform (the T 1.1 mock pattern, media URLs onto the mock server)
// ---------------------------------------------------------------------------

/// The mock platform's id.
const PLATFORM_PIPE: PlatformId = PlatformId::new("pipe");

/// A stand-in platform adapter exercising the pipeline end to end: the
/// T 1.1 contract mock's fixture table and error translation, with every
/// media/cover/avatar URL rewritten onto the local mock HTTP server so
/// the real downloader fetches real (loopback) bytes.
struct PipeAdapter {
    base: String,
    capabilities: CapabilityFlags,
}

impl PipeAdapter {
    /// The adapter over the mock HTTP server's base URL
    /// (`http://127.0.0.1:<port>`).
    fn new(base: String) -> Self {
        Self {
            base,
            capabilities: CapabilityFlags {
                supports_single_work: true,
                ..CapabilityFlags::default()
            },
        }
    }

    fn fixture(raw: &'static str) -> Value {
        serde_json::from_str(raw).expect("fixture JSON parses")
    }

    /// Rewrites a fixture CDN URL onto the mock HTTP server.
    fn rewrite(url: &str, base: &str) -> String {
        url.replace("https://cdn.mock.example", base)
    }

    /// Raw work item → standard `WorkMeta` (the normalization every
    /// adapter owns). `raw` is the response text the audit channel
    /// retains, exactly as received.
    fn normalize_work(item: &Value, base: &str, raw: &str) -> WorkMeta {
        let author = &item["author"];
        WorkMeta {
            platform: PLATFORM_PIPE,
            work_id: WorkId::new(item["id"].as_str().expect("item.id")),
            work_type: match item["type"].as_str().expect("item.type") {
                "video" => WorkType::Video,
                "gallery" => WorkType::ImageGallery,
                "image" => WorkType::Image,
                other => panic!("pipe: unknown work type {other}"),
            },
            author: AuthorMeta {
                author_id: AuthorId::new(author["id"].as_str().expect("author.id")),
                nickname: author["nickname"]
                    .as_str()
                    .expect("author.nickname")
                    .to_owned(),
                avatar_url: author["avatar"]
                    .as_str()
                    .map(|url| Self::rewrite(url, base)),
                bio: None,
            },
            title: item["title"].as_str().map(str::to_owned),
            description: item["desc"].as_str().map(str::to_owned),
            cover_url: item["cover"].as_str().map(|url| Self::rewrite(url, base)),
            published_at: item["create_time"].as_i64(),
            media: item["media"]
                .as_array()
                .expect("item.media")
                .iter()
                .flat_map(|entry| {
                    let kind = match entry["type"].as_str().expect("media.type") {
                        "video" => MediaKind::Video,
                        "image" => MediaKind::Image,
                        "audio" => MediaKind::Audio,
                        other => panic!("pipe: unknown media type {other}"),
                    };
                    let quality = entry["quality"].as_str().map(str::to_owned);
                    let position = entry["position"].as_u64().map(|p| p as u32);
                    let watermarked = entry["watermarked"].as_bool().unwrap_or(false);
                    // `url_list` mirrors one tier's candidates; a bare
                    // `url` is a single-candidate resource.
                    let urls: Vec<String> = entry["url_list"]
                        .as_array()
                        .map(|list| {
                            list.iter()
                                .filter_map(|url| url.as_str().map(str::to_owned))
                                .collect()
                        })
                        .or_else(|| entry["url"].as_str().map(|url| vec![url.to_owned()]))
                        .unwrap_or_default();
                    urls.into_iter().map(move |url| MediaResource {
                        kind,
                        url: Self::rewrite(&url, base),
                        quality: quality.clone(),
                        position,
                        watermarked,
                    })
                })
                .collect(),
            raw_json: Some(AuditPayload::new(raw)),
        }
    }

    /// Raw platform error body → standard `AdapterError` (the same
    /// anti-corruption translation table the T 1.1 mock pins).
    fn translate_raw_error(raw: &Value) -> AdapterError {
        match raw["error_code"].as_i64().expect("error_code") {
            40001 => AdapterError::PaidContent {
                platform: PLATFORM_PIPE,
                work_id: WorkId::new(raw["work_id"].as_str().expect("work_id")),
            },
            40002 => AdapterError::DrmContent {
                platform: PLATFORM_PIPE,
                work_id: WorkId::new(raw["work_id"].as_str().expect("work_id")),
            },
            42900 => AdapterError::RateLimited {
                platform: PLATFORM_PIPE,
                retry_after: None,
            },
            40400 => AdapterError::TargetNotFound {
                platform: PLATFORM_PIPE,
                work_id: WorkId::new(raw["work_id"].as_str().expect("work_id")),
            },
            40100 => AdapterError::LoginExpired {
                platform: PLATFORM_PIPE,
            },
            40300 => AdapterError::TargetNotPublic {
                platform: PLATFORM_PIPE,
                kind: TargetKind::AuthorLikes,
            },
            other => AdapterError::Network {
                platform: PLATFORM_PIPE,
                detail: format!("unmapped mock error code {other}"),
            },
        }
    }
}

#[async_trait]
impl PlatformAdapter for PipeAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM_PIPE
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("pipe://")
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        let Some(path) = url.strip_prefix("pipe://") else {
            return Err(AdapterError::UnsupportedLink {
                url: url.to_owned(),
            });
        };
        match path.strip_prefix("work/") {
            Some(work_id) => Ok(ParsedTarget {
                platform: PLATFORM_PIPE,
                kind: TargetKind::SingleWork,
                reference: TargetRef::Work {
                    work_id: WorkId::new(work_id),
                },
            }),
            None => Err(AdapterError::UnsupportedLink {
                url: url.to_owned(),
            }),
        }
    }

    async fn fetch_work_meta(
        &self,
        work_id: &WorkId,
        _session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        let base = &self.base;
        let detail = match work_id.as_str() {
            "w-001" => VIDEO_DETAIL,
            "w-002" => GALLERY_DETAIL,
            "w-007" => WATERMARKED_DETAIL,
            "w-010" => TIERS_DETAIL,
            "w-020" => VIDEO_720_ONLY,
            "w-030" => GALLERY_WATERMARKED,
            "w-paid" => return Err(Self::translate_raw_error(&Self::fixture(ERROR_PAID))),
            "w-drm" => return Err(Self::translate_raw_error(&Self::fixture(ERROR_DRM))),
            _ => {
                return Err(AdapterError::TargetNotFound {
                    platform: PLATFORM_PIPE,
                    work_id: work_id.clone(),
                })
            }
        };
        Ok(Self::normalize_work(
            &Self::fixture(detail)["item"],
            base,
            detail,
        ))
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // Unreachable: the capability declaration trims every list kind
        // and the pipeline refuses them before listing.
        panic!("pipe: list_page is for list kinds, got {}", target.kind)
    }
}

// ---------------------------------------------------------------------------
// Harness: the real engine over the mocks
// ---------------------------------------------------------------------------

/// Unique temporary directory plus recursive cleanup guard (the
/// integration-suite twin of the storage crate's `test_support`).
struct TempDir {
    path: PathBuf,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

impl TempDir {
    fn new(label: &str) -> Self {
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "lumicatch-t18-{}-{}-{}",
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

/// A mutable global-defaults source: what a run samples at creation is
/// whatever the source holds at that moment (FR-DL-08-A2 flips it after
/// a run is created).
struct MutableSource(Mutex<DownloadOptions>);

impl MutableSource {
    fn new(options: DownloadOptions) -> Self {
        Self(Mutex::new(options))
    }

    fn set(&self, options: DownloadOptions) {
        *self.0.lock().expect("mutable source lock") = options;
    }
}

impl OptionsSource for MutableSource {
    fn defaults(&self) -> Result<DownloadOptions, lumicatch_lib::storage::database::DbError> {
        Ok(self.0.lock().expect("mutable source lock").clone())
    }
}

/// The assembled engine plus the handles the assertions need.
struct Harness {
    engine: Arc<WorkEngine>,
    library: Arc<LibraryStore>,
    root: PathBuf,
    _server: common::MockHttpServer,
    _tmp: TempDir,
}

/// Builds the real engine over the mock platform, the loopback
/// downloader, and a real library store rooted at a temp directory.
async fn harness_over(
    label: &str,
    routes: Vec<common::MockRoute>,
    source: Arc<dyn OptionsSource>,
) -> Harness {
    let server = common::MockHttpServer::start(routes).await;
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(PipeAdapter::new(server.url(""))));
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
    let engine = Arc::new(WorkEngine::new(
        Arc::new(registry),
        Arc::new(downloader),
        Arc::clone(&library),
        source,
        Arc::new(TaskModelStore::new(
            Database::open_in_memory().expect("in-memory db"),
        )),
    ));
    Harness {
        engine,
        library,
        root: tmp.path.clone(),
        _server: server,
        _tmp: tmp,
    }
}

/// The default harness: a mutable defaults source holding the
/// documented defaults.
async fn harness(label: &str, routes: Vec<common::MockRoute>) -> Harness {
    harness_over(
        label,
        routes,
        Arc::new(MutableSource::new(DownloadOptions::default())),
    )
    .await
}

/// One `Serve` route over a deterministic body.
fn serve(path: &'static str, body: Vec<u8>) -> common::MockRoute {
    common::MockRoute {
        path,
        behavior: common::Behavior::Serve {
            body: Arc::new(body),
        },
    }
}

/// The standard fixture routes: the w-001 work's video/cover/avatar/
/// music bytes.
fn w001_routes() -> Vec<common::MockRoute> {
    vec![
        serve("/w-001/video.mp4", common::body(4096)),
        serve("/w-001/cover.jpg", common::body(512)),
        serve("/w-001/audio.m4a", common::body(1024)),
        serve("/a-001/avatar.jpg", common::body(256)),
    ]
}

/// Waits for one run's terminal snapshot, collecting every snapshot of
/// the run along the way (the ordered event stream).
async fn run_to_terminal(
    snapshots: &mut broadcast::Receiver<WorkRunSnapshot>,
    run_id: RunId,
) -> (WorkRunSnapshot, Vec<WorkRunSnapshot>) {
    let mut seen = Vec::new();
    loop {
        match snapshots.recv().await {
            Ok(snapshot) => {
                if snapshot.run_id != run_id {
                    continue;
                }
                let terminal = snapshot.status.is_terminal();
                seen.push(snapshot);
                if terminal {
                    return (seen.last().expect("just pushed").clone(), seen);
                }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => {
                panic!("the engine channel closed before a terminal state")
            }
        }
    }
}

/// The terminal `Done` file list, or a panic naming the actual status.
fn done_files(status: &WorkStatus) -> &Vec<lumicatch_lib::storage::library::StoredFile> {
    match status {
        WorkStatus::Done { files } => files,
        other => panic!("expected the done terminal, got {other:?}"),
    }
}

/// The terminal `Failed` code, or a panic naming the actual status.
fn failed_code(status: &WorkStatus) -> &str {
    match status {
        WorkStatus::Failed { code } => code,
        other => panic!("expected the failed terminal, got {other:?}"),
    }
}

/// The library's Manifest lines.
fn manifest_lines(root: &Path) -> Vec<ManifestRecord> {
    let text = fs::read_to_string(root.join("manifest.jsonl")).expect("the Manifest is readable");
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| ManifestRecord::from_line(line).expect("the Manifest line parses"))
        .collect()
}

/// Options with the given switches over the defaults.
fn switches(switches: ContentSwitches) -> DownloadOptions {
    DownloadOptions {
        switches,
        ..DownloadOptions::default()
    }
}

// ---------------------------------------------------------------------------
// FR-DL-01 — single-work download
// ---------------------------------------------------------------------------

/// FR-DL-01-A2 (pipeline level, the whole chain): the w-001 detail
/// fixture downloads its unwatermarked mp4, registers the SQLite entry,
/// and appends the Manifest line — file bytes, row, and line all agree,
/// under the default naming template.
#[tokio::test]
async fn full_chain_lands_all_three_layers() {
    let harness = harness("a2-chain", w001_routes()).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-001", None, None)
        .await
        .expect("the run starts");
    let (terminal, seen) = run_to_terminal(&mut snapshots, run_id).await;

    // The named placement: the default template `{date}_{title}_{id}`
    // under the platform/author/mode layers.
    let base = "2025-10-09_示例视频作品_w-001";
    let work_dir = format!("pipe/拾光示例作者_a-001/post/{base}");
    let video_path = format!("{work_dir}/{base}.mp4");

    // The file layer: exact bytes, and only the requested media (the
    // default snapshot leaves cover/music/avatar/metadata off).
    let bytes = fs::read(harness.root.join(&video_path)).expect("the video file exists");
    assert_eq!(
        bytes,
        common::body(4096),
        "the unwatermarked stream's bytes"
    );
    let dir_entries = fs::read_dir(harness.root.join(&work_dir)).expect("the work dir lists");
    assert_eq!(
        dir_entries.count(),
        1,
        "the default snapshot downloads only the video"
    );

    // The requested URL was the (unwatermarked) first candidate, once.
    assert_eq!(
        harness._server.requests_for("/w-001/video.mp4").len(),
        1,
        "FR-DL-10-A1: the unwatermarked URL is requested"
    );

    // The SQLite layer: the entry with the file, the mode audit, the
    // raw platform response retained, and the download facts (migration
    // 003) — the clean-video case: tier recorded, no watermark mark.
    let entry = harness
        .library
        .lookup("pipe", "w-001")
        .expect("the lookup runs")
        .expect("the entry registered");
    assert_eq!(entry.author_name, "拾光示例作者");
    assert_eq!(entry.author_id.as_deref(), Some("a-001"));
    assert_eq!(entry.published_at, Some(1_760_000_100));
    assert_eq!(entry.files.len(), 1);
    assert_eq!(entry.files[0].path, video_path);
    assert_eq!(entry.files[0].size, 4096);
    assert_eq!(
        entry.raw_json.as_ref().expect("audit retained").as_str(),
        VIDEO_DETAIL,
        "the raw platform response is retained for audit"
    );
    assert_eq!(entry.actual_quality.as_deref(), Some("1080p"));
    assert!(!entry.watermarked);

    // The Manifest layer: one line naming the file and its directory —
    // and carrying both download facts.
    let lines = manifest_lines(&harness.root);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].platform, "pipe");
    assert_eq!(lines[0].work_id, "w-001");
    assert_eq!(lines[0].media_type, "video");
    assert_eq!(lines[0].publish_timestamp, Some(1_760_000_100));
    assert_eq!(lines[0].date.as_deref(), Some("2025-10-09"));
    assert_eq!(lines[0].file_names, [format!("{base}.mp4")]);
    assert_eq!(lines[0].file_paths, [format!("{work_dir}/")]);
    assert_eq!(lines[0].actual_quality.as_deref(), Some("1080p"));
    assert_eq!(lines[0].watermarked, Some(false));

    // The terminal state carries the registered files and the facts.
    let files = done_files(&terminal.status);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].path, video_path);
    assert_eq!(files[0].size, 4096);
    let outcome = terminal.outcome.expect("a done run carries its outcome");
    assert_eq!(outcome.register, "created");
    assert_eq!(outcome.actual_quality.as_deref(), Some("1080p"));
    assert!(!outcome.watermarked);

    // The event stream: the phases, in order, with byte progress.
    let phases: Vec<&str> = seen
        .iter()
        .filter_map(|snapshot| match &snapshot.status {
            WorkStatus::Pending => Some("pending"),
            WorkStatus::Parsing => Some("parsing"),
            WorkStatus::Fetching => Some("fetching"),
            WorkStatus::Downloading { .. } => Some("downloading"),
            WorkStatus::Registering => Some("registering"),
            _ => None,
        })
        .collect();
    let mut deduped: Vec<&str> = Vec::new();
    for phase in phases {
        if deduped.last() != Some(&phase) {
            deduped.push(phase);
        }
    }
    assert_eq!(
        deduped,
        [
            "pending",
            "parsing",
            "fetching",
            "downloading",
            "registering"
        ],
        "the phase sequence, in order"
    );
    let downloading: Vec<&WorkRunSnapshot> = seen
        .iter()
        .filter(|snapshot| matches!(snapshot.status, WorkStatus::Downloading { .. }))
        .collect();
    assert!(
        downloading.len() >= 2,
        "FB-01 byte progress: the initial and final counts, got {}",
        downloading.len()
    );
    let last = downloading.last().expect("progress snapshots exist");
    match &last.status {
        WorkStatus::Downloading {
            file,
            index,
            count,
            downloaded,
            total,
        } => {
            assert_eq!(file, &format!("{base}.mp4"));
            assert_eq!((*index, *count), (1, 1));
            assert_eq!(*downloaded, 4096, "the final byte count");
            assert_eq!(*total, Some(4096));
        }
        other => panic!("unexpected status {other:?}"),
    }
}

/// T 2.8: the registration point announces `library_entry_created` on
/// the engine's channel — exactly one announcement for a created entry,
/// and none for the idempotent re-run (`Skipped` means no new card
/// exists to announce). The app wiring relays this channel into the
/// Tauri event of the same name; this pins the payload at the source.
#[tokio::test]
async fn library_entry_created_is_announced_once_per_created_registration() {
    let harness = harness("t28-entry-event", w001_routes()).await;
    let mut snapshots = harness.engine.subscribe();
    let mut entries = harness.engine.subscribe_library_entries();

    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-001", None, None)
        .await
        .expect("the run starts");
    let (terminal, _seen) = run_to_terminal(&mut snapshots, run_id).await;
    assert_eq!(
        terminal.outcome.expect("done carries the outcome").register,
        "created"
    );

    // The announcement precedes the terminal snapshot (it fires inside
    // execute, before hub.finish) — so it is already queued here.
    let announced = tokio::time::timeout(Duration::from_secs(2), entries.recv())
        .await
        .expect("the announcement arrives")
        .expect("the channel is open");
    assert_eq!(announced.platform, "pipe");
    assert_eq!(announced.work_id, "w-001");

    // The idempotent repeat: `Skipped`, and no second announcement.
    let mut snapshots = harness.engine.subscribe();
    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-001", None, None)
        .await
        .expect("the repeat run starts");
    let (terminal, _seen) = run_to_terminal(&mut snapshots, run_id).await;
    assert_eq!(
        terminal.outcome.expect("done carries the outcome").register,
        "skipped"
    );
    if let Ok(Ok(_)) = tokio::time::timeout(Duration::from_millis(300), entries.recv()).await {
        panic!("a skipped re-registration must not announce");
    }
}

/// FR-DL-01-A1 (pipeline level): the douyin short-link fixture resolves
/// through the registry + the pipeline entry within the 1s budget —
/// kind and work id recorded on the run — over the same local 302 mock
/// the T 1.3 suite uses (all douyin hosts resolve onto it, so the
/// metadata attempt fails offline and fast; the parse assertion
/// happens on the recorded parse snapshot, before that).
#[tokio::test]
async fn short_link_parses_within_the_budget_through_the_pipeline() {
    // The 302 chain from the fixture: the short link redirects to the
    // first chain URL, each chain URL redirects to the next, and the
    // last one answers 200 (the landing page).
    let server = RedirectMock::start(|port| {
        let fixture: Value =
            serde_json::from_str(SHORT_LINK_SHARE).expect("the share fixture parses");
        let chain: Vec<String> = fixture["redirect_chain"]
            .as_array()
            .expect("redirect_chain")
            .iter()
            .map(|url| {
                url.as_str()
                    .expect("chain url")
                    .replace("{{port}}", &port.to_string())
            })
            .collect();
        let mut routes = vec![(
            format!(
                "{}{}",
                fixture["short_host"].as_str().expect("short_host"),
                fixture["short_path"]
                    .as_str()
                    .expect("short_path")
                    .trim_end_matches('/')
            ),
            RedirectRoute::Redirect(chain[0].clone()),
        )];
        for (index, url) in chain.iter().enumerate() {
            let route = match chain.get(index + 1) {
                Some(next) => RedirectRoute::Redirect(next.clone()),
                None => RedirectRoute::Ok,
            };
            routes.push((route_key(url), route));
        }
        routes
    });

    // The client the douyin adapter rides: every douyin host (and both
    // App-chain hosts) resolves onto the mock; no redirects, no proxy —
    // the T 1.3 suite's offline determinism recipe. The rustls provider
    // bootstrap first (the same one every client in this tree installs,
    // see the common module's docs).
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Deprecated in rustls 0.23.48 for missing post-quantum support;
        // ring stays the choice (rationale at the Cargo.toml rustls pin).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy();
    let client = DOUYIN_MOCK_HOSTS
        .iter()
        .fold(client, |builder, host| builder.resolve(host, server.addr));
    let client = client.build().expect("the mock client builds");

    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(DouyinAdapter::with_client(client.clone())));
    let downloader =
        StreamingDownloader::with_client(common::loopback_client(), DownloaderConfig::default());
    let tmp = TempDir::new("a1-short-link");
    let library = Arc::new(
        LibraryStore::new(
            Database::open_in_memory().expect("in-memory db"),
            tmp.path.clone(),
        )
        .expect("the fixture library store opens"),
    );
    let engine = Arc::new(WorkEngine::new(
        Arc::new(registry),
        Arc::new(downloader),
        Arc::clone(&library),
        Arc::new(MutableSource::new(DownloadOptions::default())),
        Arc::new(TaskModelStore::new(
            Database::open_in_memory().expect("in-memory db"),
        )),
    ));

    let fixture: Value = serde_json::from_str(SHORT_LINK_SHARE).expect("the share fixture parses");
    let share_text = fixture["share_text"]
        .as_str()
        .expect("share_text")
        .replace("{{port}}", &server.addr.port().to_string());

    let mut snapshots = engine.subscribe();
    let started = Instant::now();
    let run_id = engine
        .start_single_work(&share_text, None, None)
        .await
        .expect("the run starts");

    // Wait for the parse result to land on the run record — that is
    // the moment the parsing phase completed.
    let parsed = loop {
        match snapshots.recv().await {
            Ok(snapshot) if snapshot.run_id == run_id => {
                if let Some(parsed) = &snapshot.parsed {
                    break parsed.clone();
                }
            }
            Ok(_) => {}
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => {
                panic!("the engine channel closed before the parse landed")
            }
        }
    };
    let elapsed = started.elapsed();

    // FR-DL-01-A1: within 1s, the kind and the id.
    assert_eq!(parsed.platform, "douyin");
    assert_eq!(parsed.kind, "single_work");
    assert_eq!(parsed.work_id.as_deref(), Some("7301929012345678901"));
    assert!(
        elapsed < Duration::from_secs(1),
        "FR-DL-01-A1: the parse must stay under 1s, took {elapsed:?}"
    );

    // The metadata attempt is offline and fails fast with the mapped
    // network code (both chains dead) — the parse assertion above
    // already held, so this only pins the error mapping.
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;
    assert_eq!(failed_code(&terminal.status), "network");
}

/// FR-DL-01's 图集 half: a gallery work's images all land, numbered by
/// the adapter's positions, with their exact bytes.
#[tokio::test]
async fn gallery_work_downloads_every_numbered_image() {
    let routes = vec![
        serve("/w-002/1.jpg", common::body(101)),
        serve("/w-002/2.jpg", common::body(102)),
        serve("/w-002/3.jpg", common::body(103)),
    ];
    let harness = harness("gallery", routes).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-002", None, None)
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    let base = "2025-10-09_示例图集作品_w-002";
    let work_dir = format!("pipe/另一位示例作者_a-002/post/{base}");
    for (position, size) in [(1u32, 101u64), (2, 102), (3, 103)] {
        let path = harness
            .root
            .join(format!("{work_dir}/{base}_{position}.jpg"));
        let bytes = fs::read(&path).unwrap_or_else(|_| panic!("image {position} exists"));
        assert_eq!(bytes.len() as u64, size);
    }
    let files = done_files(&terminal.status);
    assert_eq!(files.len(), 3, "every image registered");
    assert_eq!(files[0].path, format!("{work_dir}/{base}_1.jpg"));
    assert_eq!(manifest_lines(&harness.root).len(), 1);
}

// ---------------------------------------------------------------------------
// FR-DL-08 — download options (the snapshot)
// ---------------------------------------------------------------------------

/// FR-DL-08-A1: a fresh install (no stored `download.*` settings)
/// samples exactly the documented defaults — pinned on the created
/// run's frozen snapshot and on what actually downloads.
#[tokio::test]
async fn fresh_install_samples_the_default_snapshot() {
    let harness = harness_over(
        "a1-fresh",
        w001_routes(),
        Arc::new(
            lumicatch_lib::core::acquisition::SettingsOptionsSource::new(
                SettingsStore::open_in_memory().expect("a fresh, empty settings store"),
            ),
        ),
    )
    .await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-001", None, None)
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    // The snapshot the run froze is exactly the documented defaults.
    let run = harness
        .engine
        .run_status(run_id)
        .expect("the run stays queryable");
    assert_eq!(run.options, DownloadOptions::default());
    // And only the video switch's file landed.
    let files = done_files(&terminal.status);
    assert_eq!(files.len(), 1);
    assert!(files[0].path.ends_with(".mp4"));
}

/// FR-DL-08-A2: a created run keeps its creation-time snapshot — a
/// global-defaults edit made between creation and execution never
/// reaches it.
#[tokio::test]
async fn global_default_edits_never_reach_a_created_run() {
    // A: the documented defaults (video on, everything else off).
    let source = Arc::new(MutableSource::new(DownloadOptions::default()));
    let harness = harness_over("a2-freeze", w001_routes(), source.clone()).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-001", None, None)
        .await
        .expect("the run starts");
    // The run is created and its snapshot sampled; NOW the globals
    // change — maximally differently.
    source.set(DownloadOptions {
        switches: ContentSwitches {
            video: false,
            cover: true,
            music: true,
            avatar: true,
            metadata_json: true,
        },
        quality: QualityChoice::Preferred("720p".to_owned()),
        naming_template: "{id}_{title}".to_owned(),
        listing: ListingFilters::default(),
    });
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    // The run still executed its creation-time snapshot.
    let run = harness
        .engine
        .run_status(run_id)
        .expect("the run stays queryable");
    assert_eq!(
        run.options,
        DownloadOptions::default(),
        "the frozen snapshot, not the edited globals"
    );
    let files = done_files(&terminal.status);
    assert_eq!(files.len(), 1, "only A's video file");
    assert!(files[0]
        .path
        .ends_with("2025-10-09_示例视频作品_w-001/2025-10-09_示例视频作品_w-001.mp4"));
    // The edited globals' files never appeared.
    let dir_entries = fs::read_dir(
        harness
            .root
            .join("pipe/拾光示例作者_a-001/post/2025-10-09_示例视频作品_w-001"),
    )
    .expect("the work dir lists");
    assert_eq!(dir_entries.count(), 1);
    assert_eq!(manifest_lines(&harness.root).len(), 1);
}

/// FR-DL-08-A3: the cover switch adds `{work}_cover.jpg` next to the
/// video, both registered.
#[tokio::test]
async fn cover_switch_adds_the_cover_file() {
    let harness = harness("a3-cover", w001_routes()).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work(
            "pipe://work/w-001",
            Some(switches(ContentSwitches {
                cover: true,
                ..ContentSwitches::default()
            })),
            None,
        )
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    let base = "2025-10-09_示例视频作品_w-001";
    let work_dir = format!("pipe/拾光示例作者_a-001/post/{base}");
    let cover = fs::read(harness.root.join(format!("{work_dir}/{base}_cover.jpg")))
        .expect("the cover file exists");
    assert_eq!(cover, common::body(512));

    let files = done_files(&terminal.status);
    assert_eq!(files.len(), 2, "the mp4 and the cover");
    assert_eq!(
        harness._server.requests_for("/w-001/cover.jpg").len(),
        1,
        "the cover URL was requested"
    );
    let lines = manifest_lines(&harness.root);
    assert_eq!(lines.len(), 1);
    assert_eq!(
        lines[0].file_names,
        [format!("{base}.mp4"), format!("{base}_cover.jpg")]
    );
}

/// The snapshot's music / avatar / metadata switches: each adds exactly
/// its own file, under the data-model tree's names.
#[tokio::test]
async fn every_content_switch_adds_its_own_file() {
    let harness = harness("switches", w001_routes()).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work(
            "pipe://work/w-001",
            Some(switches(ContentSwitches {
                music: true,
                avatar: true,
                metadata_json: true,
                ..ContentSwitches::default()
            })),
            None,
        )
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    let base = "2025-10-09_示例视频作品_w-001";
    let work_dir = format!("pipe/拾光示例作者_a-001/post/{base}");
    let expected = [
        format!("{base}.mp4"),
        format!("{base}_music.m4a"),
        format!("{base}_avatar.jpg"),
        format!("{base}_data.json"),
    ];
    let files = done_files(&terminal.status);
    let names: Vec<String> = files
        .iter()
        .map(|file| {
            Path::new(&file.path)
                .file_name()
                .expect("a file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(names, expected, "every switched file, in plan order");

    // The metadata JSON records the actual quality and the file list.
    let document: Value = serde_json::from_str(
        &fs::read_to_string(harness.root.join(format!("{work_dir}/{base}_data.json")))
            .expect("the metadata file exists"),
    )
    .expect("the metadata file parses");
    assert_eq!(document["platform"], "pipe");
    assert_eq!(document["work_id"], "w-001");
    assert_eq!(document["download"]["actual_quality"], "1080p");
    // The metadata document lists the downloaded media files — never
    // itself (it is written after them, and a file cannot embed its
    // own final size).
    assert_eq!(
        document["download"]["files"]
            .as_array()
            .expect("files")
            .len(),
        3
    );

    let entry = harness
        .library
        .lookup("pipe", "w-001")
        .expect("the lookup runs")
        .expect("the entry registered");
    assert_eq!(entry.files.len(), 4, "all four files registered");
}

/// Review minor 4 (`no_content_available`): switches the work cannot
/// satisfy (music for an audio-less gallery, primary media off) are
/// refused with a readable classification — not a misleading
/// `disk_error` from registration's minimum-one-file rule.
#[tokio::test]
async fn content_the_work_does_not_carry_is_refused_readably() {
    // w-002 is a gallery without an audio track; with the primary-media
    // switch off and music on, nothing can land.
    let harness = harness("no-content", vec![]).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work(
            "pipe://work/w-002",
            Some(switches(ContentSwitches {
                video: false,
                music: true,
                ..ContentSwitches::default()
            })),
            None,
        )
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    assert_eq!(failed_code(&terminal.status), "no_content_available");
    assert!(terminal.outcome.is_none());
    // Nothing registered and no Manifest.
    assert!(harness
        .library
        .lookup("pipe", "w-002")
        .expect("the lookup runs")
        .is_none());
    assert!(fs::read_to_string(harness.root.join("manifest.jsonl")).is_err());
}

/// 补充验收: only the cover (plus the metadata JSON) — no video file.
#[tokio::test]
async fn cover_only_downloads_the_cover_and_metadata() {
    let harness = harness("cover-only", w001_routes()).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work(
            "pipe://work/w-001",
            Some(switches(ContentSwitches {
                video: false,
                cover: true,
                metadata_json: true,
                ..ContentSwitches::default()
            })),
            None,
        )
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    let base = "2025-10-09_示例视频作品_w-001";
    let work_dir = format!("pipe/拾光示例作者_a-001/post/{base}");
    let files = done_files(&terminal.status);
    assert_eq!(files.len(), 2, "the cover and the metadata JSON only");
    let names: Vec<String> = files
        .iter()
        .map(|file| {
            Path::new(&file.path)
                .file_name()
                .expect("a file name")
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        names,
        [format!("{base}_cover.jpg"), format!("{base}_data.json")]
    );
    // No video file anywhere in the work dir — the video switch was off.
    assert!(
        !harness.root.join(format!("{work_dir}/{base}.mp4")).exists(),
        "no video file with the video switch off"
    );
    assert_eq!(manifest_lines(&harness.root).len(), 1, "still registered");
    let entry = harness
        .library
        .lookup("pipe", "w-001")
        .expect("the lookup runs")
        .expect("the entry registered");
    assert_eq!(entry.files.len(), 2);
}

/// The snapshot's naming template drives the placement (the default
/// template elsewhere; here a custom one).
#[tokio::test]
async fn the_snapshots_naming_template_drives_the_path() {
    let harness = harness("template", w001_routes()).await;
    let mut snapshots = harness.engine.subscribe();

    let options = DownloadOptions {
        naming_template: "{id}".to_owned(),
        ..DownloadOptions::default()
    };
    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-001", Some(options), None)
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    let files = done_files(&terminal.status);
    assert_eq!(
        files[0].path,
        "pipe/拾光示例作者_a-001/post/w-001/w-001.mp4"
    );
    let lines = manifest_lines(&harness.root);
    assert_eq!(lines[0].file_names, ["w-001.mp4"]);
}

// ---------------------------------------------------------------------------
// FR-DL-09 — quality selection
// ---------------------------------------------------------------------------

/// FR-DL-09-A1 (+ FR-DL-10-A1): with multiple tiers offered, the
/// default requests the highest tier — its first (unwatermarked)
/// candidate, and nothing else.
#[tokio::test]
async fn default_quality_takes_the_highest_tier() {
    let routes = vec![
        serve("/w-010/video-1080p.mp4", common::body(8192)),
        serve("/w-010/video-1080p-mirror.mp4", common::body(9001)),
        serve("/w-010/video-720p.mp4", common::body(4096)),
    ];
    let harness = harness("a1-quality", routes).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-010", None, None)
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    // The highest tier's first (unwatermarked) candidate is the one
    // requested — exactly once; neither the mirror nor the lower tier.
    assert_eq!(
        harness._server.requests_for("/w-010/video-1080p.mp4").len(),
        1,
        "FR-DL-10-A1: the first, unwatermarked mirror of the top tier"
    );
    assert_eq!(
        harness
            ._server
            .requests_for("/w-010/video-1080p-mirror.mp4")
            .len(),
        0
    );
    assert_eq!(
        harness._server.requests_for("/w-010/video-720p.mp4").len(),
        0
    );

    let base = "2025-10-09_多档位示例视频_w-010";
    let bytes = fs::read(
        harness
            .root
            .join(format!("pipe/多档位示例作者_a-010/post/{base}/{base}.mp4")),
    )
    .expect("the video file exists");
    assert_eq!(bytes, common::body(8192), "the top tier's stream bytes");

    let outcome = terminal.outcome.expect("a done run carries its outcome");
    assert_eq!(outcome.actual_quality.as_deref(), Some("1080p"));
    assert!(!outcome.watermarked);
}

/// FR-DL-09-A2: a preferred tier that is not offered falls back to the
/// next-highest available one, and the tier actually served is
/// recorded in the run outcome and the metadata JSON.
#[tokio::test]
async fn missing_preferred_tier_falls_back_and_records_the_actual() {
    let routes = vec![serve("/w-020/video-720p.mp4", common::body(4096))];
    let harness = harness("a2-quality", routes).await;
    let mut snapshots = harness.engine.subscribe();

    let options = DownloadOptions {
        quality: QualityChoice::Preferred("1080p".to_owned()),
        ..switches(ContentSwitches {
            metadata_json: true,
            ..ContentSwitches::default()
        })
    };
    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-020", Some(options), None)
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    // Fallback: the only available tier is the one requested.
    assert_eq!(
        harness._server.requests_for("/w-020/video-720p.mp4").len(),
        1
    );
    // The actual tier is recorded on the outcome…
    let outcome = terminal.outcome.expect("a done run carries its outcome");
    assert_eq!(outcome.actual_quality.as_deref(), Some("720p"));
    // …and in the metadata JSON.
    let base = "2025-10-09_仅720p档位示例视频_w-020";
    let work_dir = format!("pipe/回退示例作者_a-020/post/{base}");
    let document: Value = serde_json::from_str(
        &fs::read_to_string(harness.root.join(format!("{work_dir}/{base}_data.json")))
            .expect("the metadata file exists"),
    )
    .expect("the metadata file parses");
    assert_eq!(document["download"]["actual_quality"], "720p");
    assert_eq!(document["download"]["watermarked"], false);
    let files = done_files(&terminal.status);
    assert_eq!(files.len(), 2, "the video and the metadata JSON");
}

// ---------------------------------------------------------------------------
// FR-DL-10 — watermark preference
// ---------------------------------------------------------------------------

/// FR-DL-10-A2: a watermarked-only work still succeeds and carries the
/// watermark mark in the outcome and the metadata JSON.
#[tokio::test]
async fn watermarked_only_work_records_the_watermark_mark() {
    let routes = vec![serve("/w-007/video-watermarked.mp4", common::body(2048))];
    let harness = harness("a2-watermark", routes).await;
    let mut snapshots = harness.engine.subscribe();

    // Default options — metadata switch off: the facts must land in the
    // registration itself (migration 003), not only in the optional
    // metadata JSON file.
    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-007", None, None)
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    let outcome = terminal.outcome.expect("a done run carries its outcome");
    assert!(outcome.watermarked, "FR-DL-10-A2: the mark is recorded");
    assert_eq!(outcome.actual_quality.as_deref(), Some("720p"));

    let base = "2025-10-09_仅有水印地址的作品_w-007";
    let work_dir = format!("pipe/水印示例作者_a-004/post/{base}");
    let bytes = fs::read(harness.root.join(format!("{work_dir}/{base}.mp4")))
        .expect("the watermarked stream downloaded");
    assert_eq!(bytes, common::body(2048));

    // The SQLite entry carries both facts (watermarked=1, the tier).
    let entry = harness
        .library
        .lookup("pipe", "w-007")
        .expect("the lookup runs")
        .expect("the entry registered");
    assert!(entry.watermarked, "watermarked=1 lands in SQLite");
    assert_eq!(entry.actual_quality.as_deref(), Some("720p"));
    assert_eq!(entry.files.len(), 1, "the default snapshot: only the video");

    // And the Manifest line carries both, too.
    let lines = manifest_lines(&harness.root);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].actual_quality.as_deref(), Some("720p"));
    assert_eq!(lines[0].watermarked, Some(true));
}

/// FR-DL-10-A2, the metadata-JSON half: with the metadata switch on, the
/// `{work}_data.json` carries the same mark — the optional file is the
/// user-browsable twin of the registered facts above.
#[tokio::test]
async fn watermarked_metadata_json_carries_the_mark() {
    let routes = vec![serve("/w-007/video-watermarked.mp4", common::body(2048))];
    let harness = harness("a2-watermark-json", routes).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work(
            "pipe://work/w-007",
            Some(switches(ContentSwitches {
                metadata_json: true,
                ..ContentSwitches::default()
            })),
            None,
        )
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;
    assert_eq!(done_files(&terminal.status).len(), 2, "video + data.json");

    let base = "2025-10-09_仅有水印地址的作品_w-007";
    let work_dir = format!("pipe/水印示例作者_a-004/post/{base}");
    let document: Value = serde_json::from_str(
        &fs::read_to_string(harness.root.join(format!("{work_dir}/{base}_data.json")))
            .expect("the metadata file exists"),
    )
    .expect("the metadata file parses");
    assert_eq!(document["download"]["watermarked"], true);
    assert_eq!(document["download"]["actual_quality"], "720p");
}

/// FR-DL-10-A2 (the gallery half, review minor 2): a gallery whose every
/// image has only a watermarked address aggregates the mark across the
/// image channels — not just the video ones — into the outcome, the
/// SQLite entry, and the Manifest line.
#[tokio::test]
async fn watermarked_gallery_aggregates_the_image_marks() {
    let routes = vec![
        serve("/w-030/1-watermarked.jpg", common::body(201)),
        serve("/w-030/2-watermarked.jpg", common::body(202)),
    ];
    let harness = harness("a2-watermark-gallery", routes).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-030", None, None)
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    let outcome = terminal.outcome.expect("a done run carries its outcome");
    assert!(
        outcome.watermarked,
        "the image channels' marks aggregate into the outcome"
    );
    assert_eq!(outcome.actual_quality, None, "no video tier was selected");
    let files = done_files(&terminal.status);
    assert_eq!(files.len(), 2, "both images downloaded");

    let entry = harness
        .library
        .lookup("pipe", "w-030")
        .expect("the lookup runs")
        .expect("the entry registered");
    assert!(entry.watermarked, "watermarked=1 lands in SQLite");
    assert_eq!(entry.actual_quality, None);
    let lines = manifest_lines(&harness.root);
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].watermarked, Some(true));
    assert_eq!(lines[0].actual_quality, None);
}

// ---------------------------------------------------------------------------
// FR-DL-11 — paid / DRM rejection
// ---------------------------------------------------------------------------

/// FR-DL-11-A1: paid content is rejected at the metadata gate — the
/// terminal state is the mapped code, nothing downloads, nothing
/// registers.
#[tokio::test]
async fn paid_content_is_rejected_without_downloading() {
    let harness = harness("a1-paid", w001_routes()).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-paid", None, None)
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    assert_eq!(failed_code(&terminal.status), "paid_content");
    assert!(terminal.outcome.is_none(), "a rejected run has no outcome");
    // Nothing downloaded, nothing registered: the library root holds
    // no work directory and no Manifest.
    let entries: Vec<_> = fs::read_dir(&harness.root)
        .expect("the root lists")
        .collect();
    assert!(
        entries.is_empty(),
        "no work directory, no Manifest — the rejection happened before any file work"
    );
    assert!(harness
        .library
        .lookup("pipe", "w-paid")
        .expect("the lookup runs")
        .is_none());
    // No media request was ever made.
    assert_eq!(harness._server.requests_for("/w-001/video.mp4").len(), 0);
}

/// FR-DL-11-A2: DRM-marked content is rejected the same way.
#[tokio::test]
async fn drm_content_is_rejected_without_downloading() {
    let harness = harness("a2-drm", w001_routes()).await;
    let mut snapshots = harness.engine.subscribe();

    let run_id = harness
        .engine
        .start_single_work("pipe://work/w-drm", None, None)
        .await
        .expect("the run starts");
    let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;

    assert_eq!(failed_code(&terminal.status), "drm_content");
    assert!(terminal.outcome.is_none());
    assert!(harness
        .library
        .lookup("pipe", "w-drm")
        .expect("the lookup runs")
        .is_none());
}

/// The pipeline error table: every adapter failure keeps its stable
/// code (the `errors.<code>` key's suffix), the paid/DRM/target-not-
/// found/unsupported shapes are final (rejected, never silently
/// retried — FR-DL-11 / ERR-02), and the network-shaped ones stay
/// auto-retryable (ERR-01).
#[test]
fn pipeline_error_codes_and_retryability_table() {
    let work_id = WorkId::new("w-x");
    let cases: Vec<(AdapterError, &str, bool)> = vec![
        (
            AdapterError::Network {
                platform: PLATFORM_PIPE,
                detail: "connection reset".to_owned(),
            },
            "network",
            true,
        ),
        (
            AdapterError::RateLimited {
                platform: PLATFORM_PIPE,
                retry_after: None,
            },
            "rate_limited",
            true,
        ),
        (
            AdapterError::LoginExpired {
                platform: PLATFORM_PIPE,
            },
            "login_expired",
            false,
        ),
        (
            AdapterError::PaidContent {
                platform: PLATFORM_PIPE,
                work_id: work_id.clone(),
            },
            "paid_content",
            false,
        ),
        (
            AdapterError::DrmContent {
                platform: PLATFORM_PIPE,
                work_id: work_id.clone(),
            },
            "drm_content",
            false,
        ),
        (
            AdapterError::TargetNotPublic {
                platform: PLATFORM_PIPE,
                kind: TargetKind::AuthorLikes,
            },
            "target_not_public",
            false,
        ),
        (
            AdapterError::TargetNotFound {
                platform: PLATFORM_PIPE,
                work_id: work_id.clone(),
            },
            "target_not_found",
            false,
        ),
        (
            AdapterError::UnsupportedLink {
                url: "https://example.com/x".to_owned(),
            },
            "unsupported_link",
            false,
        ),
        (
            AdapterError::ShortLinkUnresolved {
                platform: PLATFORM_PIPE,
                url: "https://v.douyin.com/x/".to_owned(),
                reason: lumicatch_lib::platform::ShortLinkFailure::NotARedirect,
            },
            "short_link_unresolved",
            false,
        ),
        (
            AdapterError::DeferredTarget {
                platform: PLATFORM_PIPE,
                url: "https://www.douyin.com/c/x".to_owned(),
                category: lumicatch_lib::platform::DeferredCategory::Collection,
                target_id: "c-1".to_owned(),
            },
            "deferred_target",
            false,
        ),
        (
            AdapterError::SignFailure {
                platform: PLATFORM_PIPE,
                detail: "algorithm mismatch".to_owned(),
            },
            "sign_failure",
            true,
        ),
    ];
    for (error, code, retryable) in cases {
        let mapped = PipelineError::from(error);
        assert_eq!(mapped.code(), code, "the stable code for {code}");
        assert_eq!(mapped.is_retryable(), retryable, "retryability for {code}");
    }
    // The download-side buckets.
    let exhausted = PipelineError::from(
        lumicatch_lib::storage::download::DownloadError::AllCandidatesFailed {
            attempts: Vec::new(),
        },
    );
    assert_eq!(exhausted.code(), "network");
    assert!(exhausted.is_retryable());
    let disk_full = PipelineError::from(lumicatch_lib::storage::download::DownloadError::Io {
        stage: lumicatch_lib::storage::download::IoStage::WritePart,
        source: std::io::Error::from(std::io::ErrorKind::StorageFull),
    });
    assert_eq!(disk_full.code(), "disk_full");
    assert!(!disk_full.is_retryable());
    // The no-op snapshot refusal and the work-carries-nothing refusal.
    assert_eq!(
        PipelineError::NoContentSelected.code(),
        "no_content_selected"
    );
    assert_eq!(
        PipelineError::NoContentAvailable.code(),
        "no_content_available"
    );

    // Review minor 3: a link that parses to a batch-kind target (an
    // author homepage — legal link, claimed platform, batch-phase kind)
    // maps to the recognized-but-supported-later bucket, the same copy
    // as the collection/music-page deferrals — never "链接不支持".
    let deferred = PipelineError::UnsupportedTarget {
        platform: PLATFORM_PIPE,
        kind: TargetKind::AuthorPosts,
    };
    assert_eq!(deferred.code(), "deferred_target");
    assert!(!deferred.is_retryable());
}

/// 补充验收: every stable error code has readable copy in both locales
/// — the engine-side premise of "失败时预览卡显示原因不白屏" (the UI
/// maps `failed{code}` onto `errors.<code>`).
#[test]
fn every_error_code_has_copy_in_both_locales() {
    let zh: Value = serde_json::from_str(ZH_CN_LOCALE).expect("zh-CN parses");
    let en: Value = serde_json::from_str(EN_US_LOCALE).expect("en-US parses");
    for code in ALL_CODES {
        let zh_copy = zh["errors"][code]
            .as_str()
            .unwrap_or_else(|| panic!("zh-CN.json is missing errors.{code}"));
        let en_copy = en["errors"][code]
            .as_str()
            .unwrap_or_else(|| panic!("en-US.json is missing errors.{code}"));
        assert!(!zh_copy.is_empty(), "errors.{code} has zh-CN copy");
        assert!(!en_copy.is_empty(), "errors.{code} has en-US copy");
    }
    // The compliance boundary sentence rides along with the paid/DRM
    // rejections (error-handling spec §6).
    for code in ["paid_content", "drm_content"] {
        let copy = zh["errors"][code].as_str().expect("the copy exists");
        assert!(
            copy.contains("仅支持下载公开可见的内容"),
            "errors.{code} carries the compliance boundary sentence"
        );
    }
}

// ---------------------------------------------------------------------------
// Incremental re-run
// ---------------------------------------------------------------------------

/// Re-running the same work registers `skipped` and never appends a
/// second Manifest line (INV-LIB-01's idempotent repeat; 增量是默认).
#[tokio::test]
async fn re_running_the_same_work_registers_skipped() {
    let harness = harness("re-run", w001_routes()).await;
    let mut snapshots = harness.engine.subscribe();

    let first = harness
        .engine
        .start_single_work("pipe://work/w-001", None, None)
        .await
        .expect("the first run starts");
    let (first_terminal, _) = run_to_terminal(&mut snapshots, first).await;
    assert_eq!(first_terminal.outcome.expect("outcome").register, "created");

    let second = harness
        .engine
        .start_single_work("pipe://work/w-001", None, None)
        .await
        .expect("the second run starts");
    let (second_terminal, _) = run_to_terminal(&mut snapshots, second).await;
    assert_eq!(
        second_terminal.outcome.expect("outcome").register,
        "skipped",
        "the re-run is an idempotent repeat"
    );
    assert_eq!(manifest_lines(&harness.root).len(), 1);
}

// ---------------------------------------------------------------------------
// The IPC layer (mock runtime, direct command calls)
// ---------------------------------------------------------------------------

/// The IPC commands drive a run end to end: `start_single_work`
/// returns the id the status queries answer, without a WebView.
#[test]
fn ipc_commands_drive_a_single_work_run() {
    tauri::async_runtime::block_on(async {
        let server = common::MockHttpServer::start(w001_routes()).await;
        let mut registry = AdapterRegistry::new();
        registry.register(Box::new(PipeAdapter::new(server.url(""))));
        let downloader = StreamingDownloader::with_client(
            common::loopback_client(),
            DownloaderConfig::default(),
        );
        let tmp = TempDir::new("ipc");
        let library = Arc::new(
            LibraryStore::new(
                Database::open_in_memory().expect("in-memory db"),
                tmp.path.clone(),
            )
            .expect("the fixture library store opens"),
        );
        let engine = Arc::new(WorkEngine::new(
            Arc::new(registry),
            Arc::new(downloader),
            Arc::clone(&library),
            Arc::new(MutableSource::new(DownloadOptions::default())),
            Arc::new(TaskModelStore::new(
                Database::open_in_memory().expect("in-memory db"),
            )),
        ));
        let app = tauri::test::mock_app();
        app.manage(Arc::clone(&engine));
        let handle = app.handle().clone();

        let mut snapshots = engine.subscribe();
        let run_id = lumicatch_lib::ui::acquisition::start_single_work(
            handle.clone(),
            "pipe://work/w-001".to_owned(),
            None,
            None,
        )
        .await
        .expect("the command starts the run");
        let (terminal, _) = run_to_terminal(&mut snapshots, run_id).await;
        assert_eq!(done_files(&terminal.status).len(), 1);

        // The status queries answer through the same engine state.
        let status = lumicatch_lib::ui::acquisition::get_work_status(handle.clone(), run_id)
            .expect("the run is queryable");
        assert_eq!(status.status, terminal.status);
        assert!(lumicatch_lib::ui::acquisition::get_work_status(handle.clone(), 99_999).is_none());
        let listed = lumicatch_lib::ui::acquisition::list_work_runs(handle.clone());
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].run_id, run_id);

        // A paste no adapter claims is refused by the run itself: the
        // parse is a pipeline phase, so the rejection lands as the
        // terminal `failed{code}` state (the engine-side premise of
        // "失败时预览卡显示原因不白屏" — the UI renders `errors.<code>`).
        let refused = lumicatch_lib::ui::acquisition::start_single_work(
            handle.clone(),
            "https://example.com/not-a-platform".to_owned(),
            None,
            None,
        )
        .await
        .expect("the run starts");
        let (refused_terminal, _) = run_to_terminal(&mut snapshots, refused).await;
        assert_eq!(failed_code(&refused_terminal.status), "unsupported_link");
        assert!(refused_terminal.outcome.is_none());
        assert!(
            lumicatch_lib::ui::acquisition::get_work_status(handle.clone(), refused)
                .expect("the run is queryable")
                .parsed
                .is_none(),
            "nothing was parsed"
        );
    });
}

// ---------------------------------------------------------------------------
// The douyin 302 short-link mock (std::net, the T 1.3 suite's shape)
// ---------------------------------------------------------------------------

/// The hosts the douyin adapter contacts — all resolved onto the local
/// mock so the whole run stays offline.
const DOUYIN_MOCK_HOSTS: [&str; 6] = [
    "v.douyin.com",
    "v.iesdouyin.com",
    "www.iesdouyin.com",
    "www.douyin.com",
    "log.snssdk.com",
    "api.amemv.com",
];

/// What the 302 mock answers for one (host, path) route.
enum RedirectRoute {
    /// A 302 carrying the given absolute `Location`.
    Redirect(String),
    /// A plain 200 (the landing page).
    Ok,
}

/// A scripted local HTTP/1.1 server on 127.0.0.1: the T 1.3 suite's
/// mock, extended with one rule this suite needs — anything that is
/// not a matched route (including the TLS garbage the metadata chain
/// sends at it) is answered with an immediate 404, so the offline
/// metadata failure is fast instead of a read-timeout stall.
struct RedirectMock {
    addr: SocketAddr,
}

impl RedirectMock {
    fn start(build_routes: impl FnOnce(u16) -> Vec<(String, RedirectRoute)>) -> Self {
        let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .expect("the mock binds an ephemeral port");
        let addr = listener.local_addr().expect("the mock reports its address");
        let routes: HashMap<String, RedirectRoute> =
            build_routes(addr.port()).into_iter().collect();
        let routes = Arc::new(routes);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let routes = Arc::clone(&routes);
                std::thread::spawn(move || serve_redirect(stream, &routes));
            }
        });
        Self { addr }
    }
}

/// Serves one connection: read a request head (short deadline — see the
/// type docs), route it, answer.
fn serve_redirect(mut stream: std::net::TcpStream, routes: &HashMap<String, RedirectRoute>) {
    stream
        .set_read_timeout(Some(Duration::from_millis(300)))
        .expect("the mock sets a read timeout");
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                buffer.extend_from_slice(&chunk[..read]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") || buffer.len() > 64 * 1024
                {
                    break;
                }
            }
            Err(_) => break, // the short deadline fired: not an HTTP head
        }
    }
    let text = String::from_utf8_lossy(&buffer);
    let mut request_line = text
        .split("\r\n")
        .next()
        .unwrap_or_default()
        .split_whitespace();
    let _method = request_line.next();
    let Some(path) = request_line.next() else {
        return; // nothing routeable arrived
    };
    let path = path
        .split('?')
        .next()
        .unwrap_or_default()
        .trim_end_matches('/');
    let Some(host) = text.split("\r\n").find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if !name.trim().eq_ignore_ascii_case("host") {
            return None;
        }
        let value = value.trim();
        Some(
            value
                .split_once(':')
                .map_or(value, |(host, _)| host)
                .to_ascii_lowercase(),
        )
    }) else {
        return;
    };
    let response = match routes.get(&format!("{host}{path}")) {
        Some(RedirectRoute::Redirect(location)) => format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        Some(RedirectRoute::Ok) => {
            "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
        }
        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_owned(),
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// The mock's route key for a URL: host + path with trailing slashes
/// trimmed (`serve_redirect` trims the request path the same way).
fn route_key(url: &str) -> String {
    let parsed = url::Url::parse(url).expect("route URLs parse");
    let path = parsed.path().trim_end_matches('/');
    format!(
        "{}{}",
        parsed.host_str().expect("route URLs carry a host"),
        path
    )
}
