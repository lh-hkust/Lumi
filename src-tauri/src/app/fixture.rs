//! The dev fixture lane (T 1.9 / L4 visual verification): a debug-only
//! second platform adapter plus a loopback media server that drive the
//! **real** preview and download chains with fixture data — the "mock
//! 数据源或本地 fixture 服务" the phase's screenshot requirement names.
//!
//! # What it is and is not
//!
//! * **Not** a test mock: tests run against their own fixtures in
//!   `tests/`; this lane exists for the *running app* — the L4
//!   screenshots (空态/预览/进行中) need the UI in states the real douyin
//!   endpoints cannot be relied upon to produce from a dev machine
//!   (corporate networks, rate limits, and real downloads of strangers'
//!   works).
//! * **Real chain, fixture data**: the smart bar's preview, the engine's
//!   parse + collect, the downloader's streaming + FB-01 progress, and
//!   the library's registration all execute for real — only the
//!   platform behind the URL is the fixture (the platform-plugin
//!   extension point doing exactly what it exists for, FR-PL-06).
//!
//! # Activation
//!
//! Debug builds only (`#[cfg(debug_assertions)]` — release builds never
//! compile this), or release-profile builds with the `bench-fixture`
//! cargo feature (TODO-D-04's measurement-only bench lane — never in
//! shipping binaries), and even then only with `LUMICATCH_DEV_FIXTURES=1`:
//! a normal dev build keeps the douyin-only registry. The lane lives in
//! the app wiring (`app/**`) — `platform/douyin` is untouched.
//!
//! # The fixture link table
//!
//! ```text
//! https://fixture.local/video/demo     → a video work (two quality tiers)
//! https://fixture.local/gallery/demo  → an image gallery (three images)
//! https://fixture.local/paid/demo     → PaidContent (J1-E2's disabled card)
//! https://fixture.local/author/{id}   → an author target (J2: mode tabs
//!                                       + the author info card). `private`
//!                                       hides its likes/collections
//!                                       (J2-E2's greyed tabs + reasons);
//!                                       every other id is all-public.
//! https://fixture.local/collection/{id} → a 合集 variant listing (J2's
//!                                       single posts-semantics mode)
//! https://fixture.local/music/{id}    → a 音乐页 variant listing (J2)
//! anything else                        → UnsupportedLink (J1-E1's inline hint)
//! ```
//!
//! T 3.5's J7 lane adds the **following listing** (not URL-driven — the
//! selection dialog's account-keyed pull): two pages of six followed
//! authors each, the first page answering after a short delay so the
//! FB-02 skeleton is capturable, and a cookie-keyed A2 lane — a session
//! carrying the `fixture-follow-expire` marker answers `LoginExpired`
//! on the second page (J7-E: banner + the retained first page). The
//! dev account seed for the lane (`LUMICATCH_DEV_FOLLOWING_SEED=<n>`,
//! below) lands fixture-**platform** accounts so the pull routes to
//! this adapter through the real account chain; pair it with
//! `LUMICATCH_PROBE_URL` (the t 3.2 dev lane's mock probe, answering
//! valid) so the before-use inspection lets the fake cookies through.
//!
//! Media, cover, and avatar URLs point at the lane's loopback server:
//! `/media/demo.mp4` trickles (so 进行中 holds for a screenshot),
//! everything else answers instantly with a tiny generated body.
//!
//! The **library seed** (`LUMICATCH_DEV_LIBRARY_SEED=<n>`, below) is
//! separate from that server: it writes real files into the library —
//! a playable MP4 clip and five JPEG pages, embedded under
//! `src-tauri/dev-media/` (see [`PREVIEW_CLIP`] / [`GALLERY_PAGES`]) —
//! so the detail panel's video and gallery previews have real media to
//! show (T U.17b / FR-LB-12).

use std::time::Duration;

use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::core::acquisition::task::TaskModelStore;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuditPayload, AuthorId, AuthorMeta, AuthorProfile,
    CapabilityFlags, FollowedAuthor, FollowingBatch, ListRequest, MediaKind, MediaResource,
    PageBatch, PageCursor, ParsedTarget, PlatformId, TargetKind, TargetRef, WorkId, WorkMeta,
    WorkType,
};
use crate::platform::{AdapterRegistry, PlatformAdapter};

/// The fixture platform's id.
pub const FIXTURE_PLATFORM: PlatformId = PlatformId::new("fixture");

// Compile-time guard: the literal 'fixture' hardcoded in
// `app::purge_fixture_rows` (mod.rs) must match this platform id's value.
// If this constant changes, the purge SQL in `app::mod.rs` must be
// updated too — the purge step runs in release builds where this module
// does not exist, so it cannot reference this constant directly.
//
// `&str == &str` is not const-evaluable, so we compare the raw bytes.
#[allow(dead_code)] // used only in the const _ assertion below
const fn bytes_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const _: () = assert!(bytes_eq(FIXTURE_PLATFORM.as_str().as_bytes(), b"fixture"));

/// The fixture link host (not a real DNS name — parse is local, only
/// the media server is real loopback traffic).
const FIXTURE_HOST: &str = "https://fixture.local/";

/// The fixture adapter plus its loopback media server. The base URL the
/// media/cover/avatar URLs rewrite onto.
struct FixtureAdapter {
    base: String,
    /// How many FIRST-page following pulls the `fixture-follow-rate`
    /// marker has refused (T U.11's L4 lane) — one refusal, then the
    /// marker stops firing so the error card's retry entry demonstrably
    /// recovers (a retry that never lands would fake the recovery).
    rate_refusals: std::sync::atomic::AtomicUsize,
}

impl FixtureAdapter {
    /// One fixture work's normalized metadata (the single-work preview
    /// and every listing item share it): a video unless the id names a
    /// gallery, two quality tiers for the quality selector's fixture,
    /// the loopback cover/avatar, the trickling stream that keeps
    /// 进行中 alive. Works discovered under the `private` author carry
    /// that author's own nickname/bio (the J2-E2 card keeps its
    /// distinct identity — the profile derives from the listing
    /// entries since T 2.7).
    fn meta(&self, work_id: &str, published_at: i64) -> WorkMeta {
        let (title, work_type): (String, WorkType) = if work_id.contains("gallery") {
            ("fixture 图集样例".to_owned(), WorkType::ImageGallery)
        } else {
            ("fixture 视频样例".to_owned(), WorkType::Video)
        };
        let (nickname, bio) = if work_id.contains("private") {
            (
                "fixture 私密作者",
                "只公开作品的作者样例——点赞与收藏夹不公开。",
            )
        } else {
            (
                "fixture 作者",
                "fixture 作者简介——驱动 J2 作者信息卡的 L4 截图样例。",
            )
        };
        let media = match work_type {
            WorkType::Video => {
                // Two tiers, unwatermarked first — the quality selector's
                // fixture; the trickling stream keeps 进行中 alive.
                vec![
                    MediaResource {
                        kind: MediaKind::Video,
                        url: format!("{}/media/demo-1080.mp4", self.base),
                        quality: Some("1080p".to_owned()),
                        position: None,
                        watermarked: false,
                    },
                    MediaResource {
                        kind: MediaKind::Video,
                        url: format!("{}/media/demo-720.mp4", self.base),
                        quality: Some("720p".to_owned()),
                        position: None,
                        watermarked: true,
                    },
                ]
            }
            WorkType::ImageGallery | WorkType::Image => (1..=3)
                .map(|position| MediaResource {
                    kind: MediaKind::Image,
                    url: format!("{}/media/demo-{position}.jpg", self.base),
                    quality: None,
                    position: Some(position),
                    watermarked: false,
                })
                .collect(),
            // This arm is unreachable (work_type is one of the two
            // shapes above), but the compiler cannot see it.
            #[allow(unreachable_patterns)]
            _ => Vec::new(),
        };
        WorkMeta {
            platform: FIXTURE_PLATFORM,
            work_id: WorkId::new(work_id),
            work_type,
            author: AuthorMeta {
                author_id: AuthorId::new("fixture-author-sec-uid"),
                nickname: nickname.to_owned(),
                avatar_url: Some(format!("{}/avatar.jpg", self.base)),
                // T 2.7 (挂账 4): the J2 author card's 简介 line renders
                // through the real derivation path (the listing entry's
                // author bio), so the fixture's works carry one.
                bio: Some(bio.to_owned()),
            },
            title: Some(title),
            description: Some("fixture description".to_owned()),
            cover_url: Some(format!("{}/cover.jpg", self.base)),
            published_at: Some(published_at),
            media,
            raw_json: Some(AuditPayload::new("{\"fixture\":true}")),
        }
    }
}

/// Whether the fixture lane is on: debug builds (or bench-fixture
/// feature) + the env flag.
pub fn enabled() -> bool {
    (cfg!(debug_assertions) || cfg!(feature = "bench-fixture"))
        && std::env::var("LUMICATCH_DEV_FIXTURES").ok().as_deref() == Some("1")
}

/// The link table's standard video sample link (`/video/demo`, T U.6 /
/// UX-R1-13), when the fixture lane is on — the library empty state's
/// paste button (dev walkthroughs) fills the smart bar with it so the
/// first run walks the whole J1 journey offline. `None` on every other
/// lane (production, plain dev): the caller keeps its default form.
/// Dev/bench-only by module: shipping release builds never compile this
/// fn.
pub fn sample_video_link() -> Option<String> {
    if !enabled() {
        return None;
    }
    Some(format!("{FIXTURE_HOST}video/demo"))
}

/// Whether the J2-E rate-limit injection lane is on (T 2.7): debug
/// builds + `LUMICATCH_DEV_FIXTURE_RATE_LIMIT=1` — the fixture's
/// listings answer 429 (with a 45s `retry_after` hint) from each
/// (author, kind) key's second fetch on, so a created batch run walks
/// into a visible backoff.
fn rate_limit_lane_enabled() -> bool {
    cfg!(debug_assertions)
        && std::env::var("LUMICATCH_DEV_FIXTURE_RATE_LIMIT")
            .ok()
            .as_deref()
            == Some("1")
}

/// The per-(author, kind) call counter behind the 429 injection: the
/// probe's first page passes, the run's walk answers limited.
static RATE_LIMIT_CALLS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<String, u32>>,
> = std::sync::OnceLock::new();

/// One listing request's rate-limit key: the author id (or the variant
/// page id) plus the kind code.
fn rate_limit_key(target: &ListRequest) -> String {
    let identity = target
        .author_id
        .as_ref()
        .map(|author_id| author_id.as_str().to_owned())
        .or_else(|| {
            target
                .variant
                .as_ref()
                .map(|listing| listing.list_id.as_str().to_owned())
        })
        .unwrap_or_default();
    format!("{}/{}", target.kind.code(), identity)
}

#[async_trait]
impl PlatformAdapter for FixtureAdapter {
    fn platform(&self) -> PlatformId {
        FIXTURE_PLATFORM
    }

    fn capabilities(&self) -> &CapabilityFlags {
        static CAPS: std::sync::OnceLock<CapabilityFlags> = std::sync::OnceLock::new();
        CAPS.get_or_init(|| CapabilityFlags {
            supports_single_work: true,
            supports_author_posts: true,
            supports_likes: true,
            supports_collections: true,
            supports_following_selection: true,
            ..CapabilityFlags::default()
        })
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with(FIXTURE_HOST)
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        let path = url
            .strip_prefix(FIXTURE_HOST)
            .unwrap_or_default()
            .trim_matches('/');
        let (kind, id) = match path.split_once('/') {
            Some((kind, id)) if !id.is_empty() => (kind, id),
            _ => {
                return Err(AdapterError::UnsupportedLink {
                    url: url.to_owned(),
                })
            }
        };
        match kind {
            "video" | "gallery" => Ok(ParsedTarget {
                platform: FIXTURE_PLATFORM,
                kind: TargetKind::SingleWork,
                reference: TargetRef::Work {
                    work_id: WorkId::new(format!("fixture-{id}")),
                },
            }),
            // J1-E2's card: the adapter refuses paid content in the
            // metadata layer, exactly like douyin's adapter would.
            "paid" => Err(AdapterError::PaidContent {
                platform: FIXTURE_PLATFORM,
                work_id: WorkId::new(format!("fixture-{id}")),
            }),
            // The J2 author target (T 2.6): a homepage-shaped link the
            // smart bar routes to the author card + mode tabs.
            "author" => Ok(ParsedTarget {
                platform: FIXTURE_PLATFORM,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Author {
                    author_id: AuthorId::new(id),
                },
            }),
            // The J2 variant links (T 2.2's classification — the M1
            // deferral resolved): posts-semantics listings keyed by the
            // page's own id.
            "collection" => Ok(ParsedTarget {
                platform: FIXTURE_PLATFORM,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Listing {
                    variant: crate::platform::contract::ListingVariant::Collection,
                    list_id: crate::platform::contract::ListId::new(id),
                },
            }),
            "music" => Ok(ParsedTarget {
                platform: FIXTURE_PLATFORM,
                kind: TargetKind::AuthorPosts,
                reference: TargetRef::Listing {
                    variant: crate::platform::contract::ListingVariant::MusicPage,
                    list_id: crate::platform::contract::ListId::new(id),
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
        Ok(self.meta(work_id.as_str(), 1_733_241_600))
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // T 2.7's J2-E lane (`LUMICATCH_DEV_FIXTURE_RATE_LIMIT=1`):
        // listing fetches per (author, kind) key answer 429 with a long
        // `retry_after` hint from the SECOND call on — the probe's
        // first page passes (the author card opens, the create
        // succeeds), then the created run's first page fetch hits the
        // injected limit and the walk backs off (the task center's
        // backing-off row + countdown, the L4 screenshot's subject).
        // Three consecutive backoffs then open the engine's circuit —
        // the rate_limited presentation, also a valid subject.
        if rate_limit_lane_enabled() {
            let key = rate_limit_key(target);
            let calls = *RATE_LIMIT_CALLS
                .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
                .lock()
                .expect("rate-limit call table lock")
                .entry(key)
                .and_modify(|count| *count += 1)
                .or_insert(1);
            if calls > 1 {
                return Err(AdapterError::RateLimited {
                    platform: FIXTURE_PLATFORM,
                    retry_after: Some(std::time::Duration::from_secs(45)),
                });
            }
        }
        // The J2 lane (T 2.6): one page of works per listing — the
        // probe's default visibility check and a created task's run
        // both walk here. The `private` author hides its likes and
        // collections listings (J2-E2: the greyed tabs' reason, and
        // the run-level refusal for a task that slipped past).
        if let Some(author_id) = target.author_id.as_ref() {
            if author_id.as_str() == "private"
                && matches!(
                    target.kind,
                    TargetKind::AuthorLikes | TargetKind::AuthorCollections
                )
            {
                return Err(AdapterError::TargetNotPublic {
                    platform: FIXTURE_PLATFORM,
                    kind: target.kind,
                });
            }
            return Ok(PageBatch {
                items: vec![
                    self.meta(
                        &format!("fixture-batch-{}", author_id.as_str()),
                        1_733_241_600,
                    ),
                    self.meta(
                        &format!("fixture-batch-{}-2", author_id.as_str()),
                        1_733_231_600,
                    ),
                ],
                next_cursor: None,
            });
        }
        if let Some(listing) = target.variant.as_ref() {
            let prefix = match listing.variant {
                crate::platform::contract::ListingVariant::Collection => "fixture-mix",
                crate::platform::contract::ListingVariant::MusicPage => "fixture-music",
            };
            return Ok(PageBatch {
                items: vec![
                    self.meta(&format!("{prefix}-{}", listing.list_id), 1_733_241_600),
                    self.meta(&format!("{prefix}-{}-2", listing.list_id), 1_733_231_600),
                ],
                next_cursor: None,
            });
        }
        Err(AdapterError::UnsupportedLink {
            url: "https://fixture.local/".to_owned(),
        })
    }

    async fn list_following(
        &self,
        cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<FollowingBatch, AdapterError> {
        // T 3.5's J7 lane: two pages of followed authors (the selection
        // dialog's grid), each carrying the canonical fixture author
        // link (`https://fixture.local/author/<id>`) the expansion's
        // author_posts tasks store and re-parse.
        let session = session.ok_or(AdapterError::LoginExpired {
            platform: FIXTURE_PLATFORM,
        })?;
        // FB-02's observable face: the FIRST page answers after a short
        // delay so the skeleton state is capturable (the grid replaces
        // it in place — well under the ≤1s budget).
        if cursor.is_none() {
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        // The A2 lane (cookie-keyed, the mock probe's own pattern): a
        // session carrying the expire marker answers LoginExpired on
        // the SECOND page — the J7-E face (banner + the first page's
        // retained grid).
        if cursor.is_some() && session.as_cookie_header().contains("fixture-follow-expire") {
            return Err(AdapterError::LoginExpired {
                platform: FIXTURE_PLATFORM,
            });
        }
        // T U.11's L4 lane (cookie-keyed, the expire lane's own
        // pattern): a session carrying the rate marker answers
        // RateLimited on the FIRST pull — the J7 failure state's
        // capture driver (error card + retry, the search hidden). The
        // refusal fires ONCE per adapter: the retry lands on the
        // normal pages, so the error card's retry entry demonstrably
        // recovers (the L4 walk's second capture).
        if cursor.is_none()
            && session.as_cookie_header().contains("fixture-follow-rate")
            && self
                .rate_refusals
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                == 0
        {
            return Err(AdapterError::RateLimited {
                platform: FIXTURE_PLATFORM,
                retry_after: Some(Duration::from_secs(1)),
            });
        }
        // T U.11's L4 lane: a session carrying the empty marker
        // answers a genuinely EMPTY first page (next_cursor null) —
        // the true-empty face's capture driver (a pull that succeeds
        // with zero authors; the search box stays — the affordance
        // that separates this state from the failure one).
        if session.as_cookie_header().contains("fixture-follow-empty") {
            return Ok(FollowingBatch {
                authors: Vec::new(),
                next_cursor: None,
            });
        }
        let page = match cursor.as_ref() {
            None => 0,
            Some(cursor) => cursor.as_str().parse::<usize>().unwrap_or(0),
        };
        match page {
            0 => Ok(FollowingBatch {
                authors: following_page(&self.base, 0),
                next_cursor: Some(PageCursor::new("1")),
            }),
            1 => Ok(FollowingBatch {
                authors: following_page(&self.base, 1),
                next_cursor: None,
            }),
            // Past the end: an empty page (a stale continuation the
            // client kept).
            _ => Ok(FollowingBatch {
                authors: Vec::new(),
                next_cursor: None,
            }),
        }
    }
}

/// One fixture following page (the J7 grid's data): six authors per
/// page, two pages — nicknames with real spread (the search filter's
/// L4 subject: 晨曦/海雾 hit, others don't), the loopback avatar, and
/// the canonical author link the expansion re-parses.
fn following_page(base: &str, page: usize) -> Vec<FollowedAuthor> {
    const PAGE_ONE: [&str; 6] = ["晨曦", "北岛", "阿澈", "洱海", "枫桥", "叠山"];
    const PAGE_TWO: [&str; 6] = ["海雾", "过客", "孤山", "青崖", "灯塔", "拾光"];
    let names = if page == 0 { &PAGE_ONE } else { &PAGE_TWO };
    names
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let ordinal = page * names.len() + index;
            FollowedAuthor {
                profile: AuthorProfile {
                    author_id: AuthorId::new(format!("fixture-follow-{ordinal}")),
                    nickname: format!("fixture 关注·{name}"),
                    avatar_url: Some(format!("{base}/avatar.jpg")),
                    bio: Some(format!(
                        "fixture 关注简介——{name}的作品追踪样例（驱动 J7 选择网格）。"
                    )),
                },
                posts_url: format!("https://fixture.local/author/fixture-follow-{ordinal}"),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// The loopback media server
// ---------------------------------------------------------------------------

/// A generated JPEG body: a valid 64x64 gray tile (generated once
/// with Pillow, `Image.new("L", (64, 64), 160).save(JPEG, q=70)`, and
/// embedded verbatim) — the cover/avatar bodies the preview card, the
/// grid thumbnails, and the seed covers all decode. The previous
/// hand-written "smallest JFIF" had a malformed DQT (its declared
/// length overran the table data, desyncing every decoder after the
/// segment walk); browsers surfaced it only once thumbnails went
/// through local decode (T 2.8) instead of remote URLs.
fn tiny_jpeg() -> Vec<u8> {
    vec![
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x0A, 0x07, 0x07, 0x08, 0x07,
        0x06, 0x0A, 0x08, 0x08, 0x08, 0x0B, 0x0A, 0x0A, 0x0B, 0x0E, 0x18, 0x10, 0x0E, 0x0D, 0x0D,
        0x0E, 0x1D, 0x15, 0x16, 0x11, 0x18, 0x23, 0x1F, 0x25, 0x24, 0x22, 0x1F, 0x22, 0x21, 0x26,
        0x2B, 0x37, 0x2F, 0x26, 0x29, 0x34, 0x29, 0x21, 0x22, 0x30, 0x41, 0x31, 0x34, 0x39, 0x3B,
        0x3E, 0x3E, 0x3E, 0x25, 0x2E, 0x44, 0x49, 0x43, 0x3C, 0x48, 0x37, 0x3D, 0x3E, 0x3B, 0xFF,
        0xC0, 0x00, 0x0B, 0x08, 0x00, 0x40, 0x00, 0x40, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00,
        0x1F, 0x00, 0x00, 0x01, 0x05, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B,
        0xFF, 0xC4, 0x00, 0xB5, 0x10, 0x00, 0x02, 0x01, 0x03, 0x03, 0x02, 0x04, 0x03, 0x05, 0x05,
        0x04, 0x04, 0x00, 0x00, 0x01, 0x7D, 0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21,
        0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xA1, 0x08,
        0x23, 0x42, 0xB1, 0xC1, 0x15, 0x52, 0xD1, 0xF0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0A,
        0x16, 0x17, 0x18, 0x19, 0x1A, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x34, 0x35, 0x36, 0x37,
        0x38, 0x39, 0x3A, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x53, 0x54, 0x55, 0x56,
        0x57, 0x58, 0x59, 0x5A, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6A, 0x73, 0x74, 0x75,
        0x76, 0x77, 0x78, 0x79, 0x7A, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8A, 0x92, 0x93,
        0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9A, 0xA2, 0xA3, 0xA4, 0xA5, 0xA6, 0xA7, 0xA8, 0xA9,
        0xAA, 0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6,
        0xC7, 0xC8, 0xC9, 0xCA, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xE1, 0xE2,
        0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF6, 0xF7,
        0xF8, 0xF9, 0xFA, 0xFF, 0xDA, 0x00, 0x08, 0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0xDA, 0xA2,
        0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2,
        0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2,
        0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2, 0x8A, 0x28, 0xA2,
        0x8A, 0x2B, 0xFF, 0xD9,
    ]
}

/// The trickling media body: a 2 MiB pseudo-stream that the downloader
/// keeps reading for ~5 s (32 × 64 KiB chunks at 150 ms) — the 进行中
/// screenshot's subject.
fn trickled_body() -> Vec<u8> {
    // A fake but varied MP4-ish payload: a repeating 251-byte pattern
    // so the body is not one long zero run (compression/entropy is
    // irrelevant here; the bytes only need to exist on disk).
    (0..2 * 1024 * 1024).map(|i| (i % 251) as u8).collect()
}

/// Serves one HTTP request off the fixture's route table.
async fn serve_connection(mut stream: TcpStream) {
    let mut buf = [0u8; 4096];
    if stream.read(&mut buf).await.unwrap_or(0) == 0 {
        return;
    }
    let request = String::from_utf8_lossy(&buf);
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_owned();

    let (content_type, body): (&str, Vec<u8>) = if path.starts_with("/media/demo-") {
        ("video/mp4", trickled_body())
    } else if path.ends_with(".jpg") {
        ("image/jpeg", tiny_jpeg())
    } else {
        ("application/octet-stream", Vec::new())
    };
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if stream.write_all(head.as_bytes()).await.is_err() {
        return;
    }
    if path.starts_with("/media/demo-") {
        // Trickle: hold the download in-flight long enough to observe
        // the byte progress (进行中) — 64 KiB every 150 ms ≈ 5 s.
        for chunk in body.chunks(64 * 1024) {
            if stream.write_all(chunk).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    } else {
        let _ = stream.write_all(&body).await;
    }
    let _ = stream.shutdown().await;
}

/// Starts the fixture media server on an ephemeral loopback port and
/// returns its base URL (`http://localhost:<port>` — AGENTS.md: "use
/// localhost, not 127.0.0.1" for browser tests; the WebView loads the
/// fixture links whose media URLs point here).
pub async fn start_media_server() -> String {
    let listener = TcpListener::bind("localhost:0")
        .await
        .expect("the fixture media server binds an ephemeral loopback port");
    let port = listener
        .local_addr()
        .expect("the listener is bound, so its address is known")
        .port();
    tauri::async_runtime::spawn(async move {
        loop {
            let (stream, _) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(_) => continue,
            };
            tauri::async_runtime::spawn(serve_connection(stream));
        }
    });
    format!("http://localhost:{port}")
}

/// Wires the fixture lane into a registry: registers the fixture adapter
/// over `base` (the running media server's URL). Called from the engine
/// wiring, debug builds only (see [`enabled`]).
pub fn register(registry: &mut AdapterRegistry, base: String) {
    registry.register(Box::new(FixtureAdapter {
        base,
        rate_refusals: std::sync::atomic::AtomicUsize::new(0),
    }));
}

// ---------------------------------------------------------------------------
// The library seed (T 2.8's L4 browse screenshots; T U.17b's real media)
// ---------------------------------------------------------------------------

/// A real, playable video clip for the seeded video entries (T U.17b /
/// FR-LB-12-A1's L4 evidence): a 320x180 H.264 (Constrained Baseline)
/// MP4, about 3.5 s, ten kilobytes — small enough that a thousand-entry
/// seed stays a few megabytes, real enough that the WebView's media
/// element decodes frames and seeks in it. See `dev-media/README.md`
/// for how it was produced.
///
/// Debug builds only: this whole module sits behind
/// `#[cfg(debug_assertions)]`, so a release binary never carries these
/// bytes.
const PREVIEW_CLIP: &[u8] = include_bytes!("../../dev-media/preview-clip.mp4");

/// The seeded gallery's five pages — five distinct, valid JPEGs, named
/// by position. Debug builds only, like [`PREVIEW_CLIP`].
const GALLERY_PAGES: [&[u8]; 5] = [
    include_bytes!("../../dev-media/gallery-page-1.jpg"),
    include_bytes!("../../dev-media/gallery-page-2.jpg"),
    include_bytes!("../../dev-media/gallery-page-3.jpg"),
    include_bytes!("../../dev-media/gallery-page-4.jpg"),
    include_bytes!("../../dev-media/gallery-page-5.jpg"),
];

/// The stride of the unplayable lane below.
const UNPLAYABLE_LANE_EVERY: usize = 100;

/// The offset of the unplayable lane inside its stride — an even index,
/// so the lane always lands on a video entry (the kinds alternate).
const UNPLAYABLE_LANE_AT: usize = 50;

/// Whether the entry at `index` keeps the undecodable placeholder bytes
/// in place of the clip. The lane exists for the L4 hostile state "the
/// video file is there but cannot be played": a small seed has none of
/// it, a thousand-entry seed has a handful.
fn on_unplayable_lane(index: usize) -> bool {
    index % UNPLAYABLE_LANE_EVERY == UNPLAYABLE_LANE_AT
}

/// The seed's filter dimensions — 2 platforms, 8 authors, 3 modes, 2
/// work types, 5 title themes: enough that every filter facet and the
/// 筛选叠加搜索 screenshot state has real spread to select from.
const SEED_PLATFORMS: [&str; 2] = ["douyin", "tiktok"];
const SEED_AUTHORS: [(&str, &str); 8] = [
    ("seed-author-0", "阿澈"),
    ("seed-author-1", "北岛"),
    ("seed-author-2", "晨曦"),
    ("seed-author-3", "叠山"),
    ("seed-author-4", "洱海"),
    ("seed-author-5", "枫桥"),
    ("seed-author-6", "孤山"),
    ("seed-author-7", "过客"),
];
const SEED_THEMES: [&str; 5] = ["旅行见闻", "城市漫步", "教程分享", "夜市美食", "City Walk"];

/// Seeds `count` deterministic library entries through the **real**
/// `register_work` path — real files on disk, real SQLite rows, real
/// Manifest lines — so the browse screenshots' data is exactly what the
/// registration contract produces (file verification included).
///
/// * Idempotent: a re-run over an already-seeded library reports
///   `Skipped` for every entry and writes nothing; the caller skips the
///   walk entirely when the library already holds `count` entries.
/// * Video entries carry the real, playable clip ([`PREVIEW_CLIP`]) as
///   `{base}.mp4` plus the `_cover.jpg` thumbnail — the detail panel's
///   video preview has something to play (T U.17b / FR-LB-12-A1). The
///   entries on the unplayable lane keep the undecodable placeholder
///   text instead (see [`on_unplayable_lane`]).
/// * Gallery entries carry five distinct pictures, `{base}_1.jpg` …
///   `{base}_5.jpg`, named the way the pipeline names a collected
///   gallery's pages — the detail panel's five-page gallery
///   (FR-LB-12-A2). The grid thumbnail falls back to the first page.
/// * Every 20th entry's description carries the keyword `海雾灯塔` — a
///   deterministic search-hit set (50 hits at 1000) for the
///   筛选叠加搜索 screenshot and any ad-hoc search probe.
///
/// Called from the engine wiring when `LUMICATCH_DEV_LIBRARY_SEED=<n>`
/// is set alongside `LUMICATCH_DEV_FIXTURES=1` — dev lanes only, never
/// a shipped path.
pub fn seed_library(library: &crate::storage::library::LibraryStore, count: usize) {
    use std::borrow::Cow;

    use crate::storage::library::{LibraryQuery, RegisterFile, RegisterInput};
    use crate::storage::naming::{ListMode, WorkKind};

    // The skip: an already-seeded library (same fixture, same count)
    // re-registers Skipped for all 1000 — a wasted multi-second walk at
    // startup. One count query short-circuits the repeat runs.
    let probe = LibraryQuery {
        platform: None,
        author_id: None,
        mode: None,
        media_type: None,
        search: None,
        tags: Vec::new(),
        tag_match: None,
        group_id: None,
        offset: 0,
        limit: 1,
    };
    if let Ok(page) = library.query_library(&probe) {
        if page.total >= count as i64 {
            tracing::debug!(
                total = page.total,
                "dev library seed skipped: already populated"
            );
            return;
        }
    }

    let root = library.library_root();
    let modes = [ListMode::Post, ListMode::Like, ListMode::Collect];
    let kinds = [WorkKind::Video, WorkKind::ImageGallery];
    for index in 0..count {
        let platform = SEED_PLATFORMS[index % SEED_PLATFORMS.len()];
        let (author_id, author_name) = SEED_AUTHORS[index % SEED_AUTHORS.len()];
        let mode = modes[index % modes.len()];
        let theme = SEED_THEMES[index % SEED_THEMES.len()];
        let base = format!("seed-{index}");
        let directory = root.join(format!(
            "{platform}/{author_name}_{author_id}/{}/{base}",
            mode.code()
        ));
        if let Err(error) = std::fs::create_dir_all(&directory) {
            tracing::warn!(%error, "dev library seed: cannot create the work directory");
            return;
        }

        // The entry's files, named as the real pipeline names them.
        let mut contents: Vec<(std::path::PathBuf, Cow<'_, [u8]>)> = Vec::new();
        match kinds[index % kinds.len()] {
            WorkKind::Video => {
                let video: Cow<'static, [u8]> = if on_unplayable_lane(index) {
                    Cow::Owned(format!("fixture seed bytes {index}").into_bytes())
                } else {
                    Cow::Borrowed(PREVIEW_CLIP)
                };
                contents.push((directory.join(format!("{base}.mp4")), video));
                contents.push((
                    directory.join(format!("{base}_cover.jpg")),
                    Cow::Owned(tiny_jpeg()),
                ));
            }
            WorkKind::ImageGallery | WorkKind::Image => {
                for (position, page) in GALLERY_PAGES.iter().enumerate() {
                    contents.push((
                        directory.join(format!("{base}_{}.jpg", position + 1)),
                        Cow::Borrowed(page),
                    ));
                }
            }
        }

        let mut files = Vec::with_capacity(contents.len());
        for (path, bytes) in contents {
            if let Err(error) = std::fs::write(&path, bytes.as_ref()) {
                tracing::warn!(%error, "dev library seed: cannot write the work files");
                return;
            }
            files.push(RegisterFile {
                size: bytes.len() as u64,
                path,
            });
        }

        let input = RegisterInput {
            platform: platform.to_owned(),
            work_id: base,
            author_name: author_name.to_owned(),
            author_id: Some(author_id.to_owned()),
            title: Some(format!("{theme} · 第{}期", index + 1)),
            description: Some(if index % 20 == 0 {
                format!("{theme} 的收藏笔记 · 海雾灯塔系列")
            } else {
                format!("{theme} 的收藏笔记")
            }),
            published_at: Some(1_700_000_000 + (index as i64) * 43_200),
            media_type: kinds[index % kinds.len()],
            mode: Some(mode),
            account_id: None,
            run_id: None,
            raw_json: None,
            actual_quality: None,
            watermarked: false,
            files,
        };
        if let Err(error) = library.register_work(&input) {
            tracing::warn!(%error, "dev library seed: the registration failed");
            return;
        }
    }
    tracing::info!(
        count,
        "dev library seed registered (LUMICATCH_DEV_LIBRARY_SEED)"
    );
}

// ---------------------------------------------------------------------------
// The restore seed (T 3.9's L4 evidence — the J6 first-launch state)
// ---------------------------------------------------------------------------

/// Seeds the J6 restore scenario (LUMICATCH_DEV_RESTORE_SEED=1, fixture
/// lane on): the **empty library** plus the old machine's leftovers at
/// the library root — a `manifest.jsonl` with two damaged lines, the
/// files of four complete works, one work missing its cover, one work
/// missing everything, and one unregistered orphan work directory.
/// Nothing registers in SQLite (the whole point: the welcome fork's
/// premise), so the first browse mounts the empty state and the
/// detection offers the restore.
///
/// Idempotent by the two facts it leaves behind: a re-run skips when
/// the library is non-empty (the import already ran) or the manifest
/// already exists (the pre-import state stands). A re-run of the whole
/// screenshot flow wants a fresh data directory — the same reset dance
/// every dev seed documents.
pub fn seed_restore_fixture(library: &crate::storage::library::LibraryStore) {
    use crate::storage::manifest::ManifestRecord;

    if !library.library_is_empty().unwrap_or(false) || library.manifest_exists() {
        tracing::debug!("dev restore seed skipped: library or manifest already present");
        return;
    }
    let root = library.library_root();

    // The works' shape: {platform}/{author}/{mode}/{work}/, the naming
    // engine's real layout, so the verify half (and the orphan's
    // registration) exercise the production path parsing.
    let author_dir = "douyin/恢复样例作者_fixture-sec-1";
    let record = |work: &str, files: Vec<&str>| ManifestRecord {
        date: Some("2024-04-01".to_string()),
        platform: "douyin".to_string(),
        work_id: work.to_string(),
        author_name: "恢复样例作者".to_string(),
        author_id: Some("fixture-sec-1".to_string()),
        desc: Some(format!("恢复样例作品 {work} 的描述")),
        media_type: "video".to_string(),
        actual_quality: Some("1080p".to_string()),
        watermarked: Some(false),
        tags: Vec::new(),
        file_names: files.iter().map(|name| (*name).to_string()).collect(),
        file_paths: vec![format!("{author_dir}/post/{work}/")],
        publish_timestamp: Some(1_719_235_200),
        recorded_at: "2026-12-01T10:00:00Z".to_string(),
    };

    let place = |work: &str, name: &str, bytes: &[u8]| {
        let path = root.join(format!("{author_dir}/post/{work}/{name}"));
        if let Err(error) = std::fs::create_dir_all(path.parent().expect("a parent")) {
            tracing::warn!(%error, "dev restore seed: cannot create the work directory");
        } else if let Err(error) = std::fs::write(&path, bytes) {
            tracing::warn!(%error, "dev restore seed: cannot write the work file");
        }
    };

    // Four complete works (video + cover), one losing its cover, one
    // losing everything — the manifest lists all of them either way.
    for index in 1..=4 {
        let work = format!("restore{index}");
        place(
            &work,
            &format!("{work}.mp4"),
            format!("restore video {index}").as_bytes(),
        );
        place(&work, &format!("{work}_cover.jpg"), &tiny_jpeg());
    }
    place("restore5", "restore5.mp4", b"restore video 5");
    // restore6: nothing on disk.

    // The manifest: 8 lines, the 3rd and the 6th damaged (J6-E's
    // report-by-line-number evidence).
    let lines: String = [
        record("restore1", vec!["restore1.mp4", "restore1_cover.jpg"]).to_line(),
        record("restore2", vec!["restore2.mp4", "restore2_cover.jpg"]).to_line(),
        "{\"date\": \"2024-04-01\", \"platform\": \"do\n".to_string(),
        record("restore3", vec!["restore3.mp4", "restore3_cover.jpg"]).to_line(),
        record("restore4", vec!["restore4.mp4", "restore4_cover.jpg"]).to_line(),
        "not json at all\n".to_string(),
        record("restore5", vec!["restore5.mp4", "restore5_cover.jpg"]).to_line(),
        record("restore6", vec!["restore6.mp4"]).to_line(),
    ]
    .concat();
    if let Err(error) = std::fs::write(
        root.join(crate::storage::manifest::MANIFEST_FILE_NAME),
        lines,
    ) {
        tracing::warn!(%error, "dev restore seed: cannot write the manifest");
        return;
    }

    // The orphan: a work directory no manifest line records (A2's
    // 有文件无记录 + the 登记孤儿 disposal's row).
    let orphan_dir = format!("{author_dir}/like/2024-05-01_孤儿作品_orphan9");
    if let Err(error) = std::fs::create_dir_all(root.join(&orphan_dir)) {
        tracing::warn!(%error, "dev restore seed: cannot create the orphan directory");
        return;
    }
    if let Err(error) = std::fs::write(
        root.join(&orphan_dir).join("orphan9.mp4"),
        b"orphan video bytes",
    ) {
        tracing::warn!(%error, "dev restore seed: cannot write the orphan file");
        return;
    }

    tracing::info!("dev restore seed staged (LUMICATCH_DEV_RESTORE_SEED)");
}

// ---------------------------------------------------------------------------
// The task-run seed (T 2.7's L4 evidence)
// ---------------------------------------------------------------------------

/// The seeded display-name marker (the skip check reads it back).
const SEED_NAME_PREFIX: &str = "示例作者";

/// Seeds `count` deterministic terminal task/run/item triples through
/// the task-model store's own public gated transitions (the
/// crash-recovery suite's "narrow window" construction — the same
/// writes a real executor would have made). Terminal only: a seeded
/// active run would be swept as interrupted on the next start, and the
/// live 进行中 row is driven through the real J2 flow anyway.
///
/// The rows' spread covers the task center's rendering surface:
///
/// * display names seeded per task (挂账 1's realistic case — every
///   created task carries its name);
/// * kinds cycling posts/likes/collections (the mode badges), every
///   7th task a 合集 variant (the list id in the resolve slot);
/// * item states cycling succeeded/skipped/failed/rejected with
///   attempt counts and `errors.*` failure codes (失败原因 rendering,
///   the retry budget's spread);
/// * the run judgment derived from the actual item states
///   (`judge_terminal`) so stats and state stay consistent, plus two
///   special faces: every 13th run the swept-crash face (items frozen
///   mid-walk, `failed{interrupted}` — T 2.4's presentation), every
///   11th a user-cancelled run (frozen stats).
///
/// Called from the engine wiring when `LUMICATCH_DEV_TASK_SEED=<n>` is
/// set alongside `LUMICATCH_DEV_FIXTURES=1`, AFTER the crash-recovery
/// sweep — dev lanes only, never a shipped path.
pub fn seed_task_runs(store: &TaskModelStore, count: usize) {
    use crate::platform::contract::{ListId, ListingVariant};

    // The skip: an already-seeded database re-walks idempotently (the
    // unique indexes hold), but the walk costs seconds at 1000 — one
    // marker check short-circuits the repeat runs.
    if let Ok(rows) = store.runs_with_task_facts(1) {
        if !rows.is_empty()
            && rows[0]
                .1
                .display_name
                .as_deref()
                .is_some_and(|name| name.starts_with(SEED_NAME_PREFIX))
        {
            tracing::debug!("dev task seed skipped: already populated");
            return;
        }
    }

    let options = crate::core::acquisition::DownloadOptions::default();
    let kinds = [
        TargetKind::AuthorPosts,
        TargetKind::AuthorLikes,
        TargetKind::AuthorCollections,
    ];
    let failures = [
        "network",
        "rate_limited",
        "target_not_found",
        "login_expired",
    ];
    let seeded = std::time::Instant::now();
    for index in 0..count {
        let kind = kinds[index % kinds.len()];
        let author = format!("seed-author-{index}");
        let target = ParsedTarget {
            platform: FIXTURE_PLATFORM,
            kind,
            reference: if index % 7 == 3 {
                // A variant (合集) task: the list id occupies the
                // resolve slot, its kind posts.
                TargetRef::Listing {
                    variant: ListingVariant::Collection,
                    list_id: ListId::new(format!("seed-mix-{index}")),
                }
            } else {
                TargetRef::Author {
                    author_id: AuthorId::new(author.clone()),
                }
            },
        };
        let display_name = format!("{SEED_NAME_PREFIX}·{index:04}");
        let source_url = format!("https://fixture.local/author/{author}");
        let task_id = match store.insert_manual_task(&source_url, &options, Some(&display_name)) {
            Ok(task_id) => task_id,
            Err(error) => {
                tracing::warn!(%error, "dev task seed: the task insert failed");
                return;
            }
        };
        if let Err(error) = store.resolve_task_target(task_id, &target) {
            tracing::warn!(%error, "dev task seed: the target resolve failed");
            return;
        }
        let run_id = match store.insert_run(task_id) {
            Ok(run_id) => run_id,
            Err(error) => {
                tracing::warn!(%error, "dev task seed: the run insert failed");
                return;
            }
        };
        if let Err(error) = walk_seeded_run(store, run_id, index, &failures) {
            tracing::warn!(%error, "dev task seed: the run walk failed");
            return;
        }
    }
    // T 3.3's L4 lane (LUMICATCH_DEV_LOGIN_EXPIRED_RUN=1): one extra
    // run row carrying the ACC-02 marker — a run-level login-expiry
    // block, exactly the shape the hard rule pins (failed,
    // `login_expired`, its landed items' attempt counts zero — the
    // retryless terminal). Dev-only; never a shipped path.
    if std::env::var("LUMICATCH_DEV_LOGIN_EXPIRED_RUN")
        .ok()
        .as_deref()
        == Some("1")
    {
        if let Err(error) = seed_login_expired_run(store) {
            tracing::warn!(%error, "dev task seed: the login-expired marker row failed");
        }
    }
    tracing::info!(
        count,
        elapsed_ms = seeded.elapsed().as_millis(),
        "dev task seed registered (LUMICATCH_DEV_TASK_SEED)"
    );
}

/// Seeds the T 3.3 marker row: one manual fixture task whose single
/// run blocked run-level with `login_expired` (§3.2's Run 级阻断 face —
/// the same shape the batch suite pins: the fetch refused, the items
/// that landed keep their terminals, the retry counts stay zero).
fn seed_login_expired_run(
    store: &TaskModelStore,
) -> Result<(), crate::core::acquisition::task::TaskModelError> {
    use crate::core::acquisition::task::{ItemState, RunState};
    use crate::platform::contract::TargetRef;

    let options = crate::core::acquisition::DownloadOptions::default();
    let target = ParsedTarget {
        platform: FIXTURE_PLATFORM,
        kind: TargetKind::AuthorPosts,
        reference: TargetRef::Author {
            author_id: crate::platform::contract::AuthorId::new("seed-login-expired".to_owned()),
        },
    };
    let task_id = store.insert_manual_task(
        "https://fixture.local/author/seed-login-expired",
        &options,
        Some("登录失效·示例"),
    )?;
    store.resolve_task_target(task_id, &target)?;
    let run_id = store.insert_run(task_id)?;
    store.transition_run(run_id, RunState::Running)?;
    // Two landed items keep their terminals (the freeze §3.2 pins);
    // their attempt counts stay zero — the walk stopped at the page
    // fetch, never a retry.
    for item_index in 0..2 {
        let work_id = format!("seed-login-expired-{item_index}");
        let item_id = store.insert_item(run_id, "fixture", &work_id)?;
        store.transition_item(item_id, ItemState::FetchingMeta, None)?;
        store.transition_item(item_id, ItemState::Downloading, None)?;
        store.transition_item(item_id, ItemState::Succeeded, None)?;
    }
    store.finish_run(run_id, RunState::Failed, Some("login_expired"))?;
    Ok(())
}

/// One seeded run's lifecycle walk: `queued → running`, its items
/// through their legal states, and the judged terminal with its
/// failure code.
fn walk_seeded_run(
    store: &TaskModelStore,
    run_id: u64,
    index: usize,
    failures: &[&str],
) -> Result<(), crate::core::acquisition::task::TaskModelError> {
    use crate::core::acquisition::task::{judge_terminal, ItemState, RunState};

    store.transition_run(run_id, RunState::Running)?;
    // The item pattern cycles: the second item's terminal rotates by
    // run index so every judgment combination appears across the seed.
    let second = match index % 3 {
        0 => ItemState::Skipped,
        1 => ItemState::Failed,
        _ => ItemState::Rejected,
    };
    let item_terminals = [ItemState::Succeeded, second, ItemState::Succeeded];
    let swept = index % 13 == 5;
    let cancelled = !swept && index % 11 == 3;
    for (item_index, terminal) in item_terminals.iter().enumerate() {
        let work_id = format!("seed-run-{run_id}-{item_index}");
        let item_id = store.insert_item(run_id, "fixture", &work_id)?;
        store.transition_item(item_id, ItemState::FetchingMeta, None)?;
        if swept {
            // The swept-crash face: the first item completed, the rest
            // froze mid-walk (the startup sweep would land them
            // failed{interrupted}; the seed keeps the run-level
            // presentation — its stats read the frozen counts).
            if item_index == 0 {
                store.transition_item(item_id, ItemState::Downloading, None)?;
                store.transition_item(item_id, ItemState::Succeeded, None)?;
            }
            continue;
        }
        if matches!(terminal, ItemState::Succeeded | ItemState::Skipped) {
            store.transition_item(item_id, ItemState::Downloading, None)?;
        }
        let (code, attempts) = match terminal {
            ItemState::Failed => (
                Some(failures[(index + item_index) % failures.len()]),
                ((index + item_index) % 3) as i64,
            ),
            ItemState::Rejected => (Some("target_not_found"), 0),
            _ => (None, 0),
        };
        store.transition_item(item_id, *terminal, code)?;
        // Backjump bookkeeping: attempts worth of failed →
        // fetching_meta cycles, ending failed (the retry budget's
        // rendered count).
        for _ in 0..attempts {
            store.transition_item(item_id, ItemState::FetchingMeta, None)?;
            store.transition_item(item_id, ItemState::Failed, code)?;
        }
    }
    if swept {
        // TSK-17's presentation: the run closes failed{interrupted}
        // with its items frozen where they stopped.
        store.finish_run(run_id, RunState::Failed, Some("interrupted"))?;
        return Ok(());
    }
    if cancelled {
        // The user-cancel face: items terminal, the run frozen at
        // `cancelled` (the only legal cancel edge is running → …).
        store.transition_run(run_id, RunState::Cancelled)?;
        return Ok(());
    }
    // The judged terminal over the actual item states (§3.2's 汇总
    // 判定 — stats and state stay consistent), with the first negative
    // item's reason riding the row (the single-work pipeline's own
    // rule).
    let items = store.items_of_run(run_id)?;
    let states: Vec<ItemState> = items.iter().map(|item| item.state).collect();
    let terminal = judge_terminal(&states);
    let failure_code = items
        .iter()
        .find(|item| matches!(item.state, ItemState::Failed | ItemState::Rejected))
        .and_then(|item| item.failure_code.clone());
    store.finish_run(run_id, terminal, failure_code.as_deref())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The schedules seed (T 3.8's L4 evidence)
// ---------------------------------------------------------------------------

/// The seeded schedule display-name marker (the skip check reads it back).
const SEED_SCHEDULE_PREFIX: &str = "示例定时";

/// Seeds deterministic scheduled tasks with run history through the
/// task-model store's own public writes (the same rows a real save +
/// real fires would have produced). The matrix the plan page's
/// screenshots need, cycling every 5 tasks:
///
/// * `interval 6h` / `interval 24h` — the readable mode + a future
///   `next_run_at` projection and one walked terminal run (history row
///   with statistics);
/// * `idle 4h` (min_gap) — the idle mode's presentation over a walked
///   run and a future projection;
/// * a **disabled** task (§3.1) — the 启停-off face, projection cleared
///   (TSK-04);
/// * the **merged-wait** task (TSK-03): an interval task whose newest
///   run is deliberately non-terminal (a zombie running row — store
///   rows only, no executor behind it) and whose `next_run_at` is
///   seeded wall-past, so the real scheduler's startup wall scan
///   latches it into the catch-up wave and the ~30s release coalesces
///   onto the active run — the live "上轮进行中，本次已合并" the L4
///   drive waits for (the mechanism is the production one, not a
///   faked projection).
///
/// Called from the engine wiring when
/// `LUMICATCH_DEV_SCHEDULE_SEED=<n>` is set alongside
/// `LUMICATCH_DEV_FIXTURES=1`, AFTER the crash-recovery sweep (the
/// seeded zombie run must not be swept) and BEFORE the scheduler
/// starts (the startup wall scan reads the seeded past projection) —
/// dev lanes only, never a shipped path.
pub fn seed_schedules(store: &TaskModelStore, count: usize) {
    use crate::core::acquisition::task::{TaskState, TriggerKind};
    use crate::core::scheduler::format_wall_utc;

    // The skip: one marker read short-circuits the repeat runs.
    if let Ok(tasks) = store.scheduled_tasks() {
        if tasks.iter().any(|task| {
            task.display_name
                .as_deref()
                .is_some_and(|name| name.starts_with(SEED_SCHEDULE_PREFIX))
        }) {
            tracing::debug!("dev schedule seed skipped: already populated");
            return;
        }
    }

    let options = crate::core::acquisition::DownloadOptions::default();
    let seeded = std::time::Instant::now();
    for index in 0..count {
        let author = format!("seed-schedule-{index}");
        let display_name = format!("{SEED_SCHEDULE_PREFIX}·{index:04}");
        let source_url = format!("https://fixture.local/author/{author}");
        // The matrix (i % 5): interval 6h, interval 24h, idle 4h,
        // disabled interval 12h, merged interval 1h.
        let (trigger, face) = match index % 5 {
            0 => (TriggerKind::Interval { seconds: 6 * 3600 }, "interval-6h"),
            1 => (TriggerKind::Interval { seconds: 24 * 3600 }, "interval-24h"),
            2 => (
                TriggerKind::Idle {
                    min_gap_secs: 4 * 3600,
                },
                "idle-4h",
            ),
            3 => (TriggerKind::Interval { seconds: 12 * 3600 }, "disabled-12h"),
            _ => (TriggerKind::Interval { seconds: 3600 }, "merged-1h"),
        };
        let task_id =
            match store.insert_scheduled_task(&source_url, &options, Some(&display_name), &trigger)
            {
                Ok(task_id) => task_id,
                Err(error) => {
                    tracing::warn!(%error, "dev schedule seed: the task insert failed");
                    return;
                }
            };
        let target = ParsedTarget {
            platform: FIXTURE_PLATFORM,
            kind: TargetKind::AuthorPosts,
            reference: TargetRef::Author {
                author_id: AuthorId::new(author),
            },
        };
        if let Err(error) = store.resolve_task_target(task_id, &target) {
            tracing::warn!(%error, "dev schedule seed: the target resolve failed");
            return;
        }
        // The history row: one walked terminal run (per-face item
        // spread rides the index, exactly like the task seed's walk).
        let run_id = match store.insert_run(task_id) {
            Ok(run_id) => run_id,
            Err(error) => {
                tracing::warn!(%error, "dev schedule seed: the run insert failed");
                return;
            }
        };
        if let Err(error) = walk_seeded_run(store, run_id, index, &["network", "rate_limited"]) {
            tracing::warn!(%error, "dev schedule seed: the run walk failed");
            return;
        }
        match face {
            // The steady faces: a future projection one period out.
            "interval-6h" | "interval-24h" | "idle-4h" => {
                let period = match face {
                    "interval-6h" => 6 * 3600,
                    "interval-24h" => 24 * 3600,
                    _ => 4 * 3600,
                };
                let stamp = format_wall_utc(
                    std::time::SystemTime::now() + std::time::Duration::from_secs(period),
                );
                if let Err(error) = store.set_next_run_at(task_id, Some(&stamp)) {
                    tracing::warn!(%error, "dev schedule seed: the projection write failed");
                    return;
                }
            }
            // The disabled face: TSK-04 — no projection, no triggers.
            "disabled-12h" => {
                if let Err(error) = store.set_task_state(task_id, TaskState::Disabled) {
                    tracing::warn!(%error, "dev schedule seed: the disable failed");
                    return;
                }
            }
            // The merged-wait face: a zombie running run (store rows
            // only) + a wall-past projection the startup scan latches.
            _ => {
                let zombie = match store.insert_run(task_id) {
                    Ok(run_id) => run_id,
                    Err(error) => {
                        tracing::warn!(%error, "dev schedule seed: the zombie insert failed");
                        return;
                    }
                };
                if let Err(error) =
                    store.transition_run(zombie, crate::core::acquisition::task::RunState::Running)
                {
                    tracing::warn!(%error, "dev schedule seed: the zombie walk failed");
                    return;
                }
                let past = format_wall_utc(
                    std::time::SystemTime::now() - std::time::Duration::from_secs(3600),
                );
                if let Err(error) = store.set_next_run_at(task_id, Some(&past)) {
                    tracing::warn!(%error, "dev schedule seed: the past projection failed");
                    return;
                }
            }
        }
    }
    tracing::info!(
        count,
        elapsed_ms = seeded.elapsed().as_millis(),
        "dev schedule seed registered (LUMICATCH_DEV_SCHEDULE_SEED)"
    );
}

// ---------------------------------------------------------------------------
// The account seed (T 3.1's L4 evidence)
// ---------------------------------------------------------------------------

/// The seeded account labels (the INV-ACC-02 story the card list
/// tells: same platform, two accounts, distinct labels).
const SEED_ACCOUNT_LABELS: [&str; 2] = ["个人号", "工作号"];

/// Seeds deterministic same-platform accounts through the account
/// service's own sealing path (the real cipher over the dev vault key;
/// the cookie values below are obviously-fake fixture data) with fixed
/// timestamps so the card list's order and audit line are stable
/// across runs.
///
/// `count` rows, labels cycling through the two seeded labels — the
/// dev lane's value of 2 is the multi-account surface (same platform,
/// distinct labels) the accounts page's screenshots need; a requested
/// 0 clamps to 1 so the lane always has a card to show. The skip
/// check short-circuits when any account already exists (a deleted
/// reseed is fine — the dev run re-populates on the next start).
///
/// Called from the account wiring when `LUMICATCH_DEV_ACCOUNT_SEED=<n>`
/// is set alongside `LUMICATCH_DEV_FIXTURES=1` — dev lanes only, never
/// a shipped path.
pub fn seed_accounts(service: &crate::account::AccountService, count: usize) {
    let labels: Vec<&str> = SEED_ACCOUNT_LABELS
        .iter()
        .cycle()
        .take(count.max(1))
        .copied()
        .collect();
    if let Ok(existing) = service.store.count() {
        if existing > 0 {
            tracing::debug!(existing, "dev account seed skipped: already populated");
            return;
        }
    }
    for (index, label) in labels.iter().enumerate() {
        let account_id = uuid::Uuid::new_v4().to_string();
        // Obviously-fake fixture values, sealed like a real session —
        // the at-rest guarantee holds for the seed rows too.
        let header = format!("sessionid=fixture-{index}-session; ttwid=fixture-{index}-ttwid");
        let sealed = match service.cipher.seal(&account_id, "douyin", &header) {
            Ok(sealed) => sealed,
            Err(error) => {
                tracing::warn!(%error, "dev account seed: the seal failed");
                return;
            }
        };
        let created_at = format!("2026-12-01T08:{index:02}:00Z");
        let account_id = match service.store.insert_active(
            &crate::account::store::NewAccount {
                account_id: account_id.clone(),
                platform: "douyin".to_owned(),
                label: (*label).to_owned(),
                created_at,
            },
            &sealed,
        ) {
            Ok(()) => account_id,
            Err(error) => {
                tracing::warn!(%error, "dev account seed: the insert failed");
                return;
            }
        };
        // T 3.3's L4 lane (LUMICATCH_DEV_ACCOUNT_EXPIRED=1): the LAST
        // seeded card lands expired — the maintenance lane's own
        // transition primitive drives the flip (the same edge the
        // inspector writes), so the accounts page's expired badge and
        // the FR-AC-06-A2 re-login entry render from the real state.
        // Dev-only; never a shipped path.
        if index + 1 == labels.len()
            && std::env::var("LUMICATCH_DEV_ACCOUNT_EXPIRED")
                .ok()
                .as_deref()
                == Some("1")
        {
            if let Err(error) = service.apply_session_event(
                &account_id,
                crate::account::SessionEvent::SessionInvalidated,
            ) {
                tracing::warn!(%error, "dev account seed: the expiry flip failed");
            }
        }
    }
    tracing::info!(
        count = labels.len(),
        "dev account seed registered (LUMICATCH_DEV_ACCOUNT_SEED)"
    );
}

/// The T 3.5 J7 dev seed: fixture-**platform** accounts whose following
/// pulls route to this lane's adapter through the real account chain
/// (the session supply unseals and injects exactly like a douyin
/// account's would). `count` >= 2 lands the second card with the
/// A2 cookie marker (`fixture-follow-expire`) — the J7-E screenshot's
/// account (its second page answers LoginExpired). `count` >= 3 lands
/// the T U.11 L4 cards: the rate card (`fixture-follow-rate`) — its
/// first pull answers RateLimited once (the J7 failure-state
/// screenshot's account; the adapter's one-shot rule makes the error
/// card's retry land) — and the empty card (`fixture-follow-empty`) —
/// its pull succeeds with zero authors (the true-empty face's
/// account). Pair
/// with `LUMICATCH_PROBE_URL` pointing at a mock probe that answers
/// valid, or the before-use inspection expires the fake cookies on
/// page 1.
///
/// Idempotent per **its own** rows: skipped when a fixture-platform
/// account already exists (the douyin dev seeds may coexist — the
/// following lane seeds beside them, not instead of them). Dev-only;
/// never a shipped path.
pub fn seed_following_accounts(service: &crate::account::AccountService, count: usize) {
    if let Ok(existing) = service.store.list() {
        if existing
            .iter()
            .any(|record| record.platform == FIXTURE_PLATFORM.as_str())
        {
            tracing::debug!(
                existing = existing.len(),
                "dev following seed skipped: already populated"
            );
            return;
        }
    }
    let seeds: [(&str, &str); 4] = [
        (
            "fixture·关注演示",
            "sessionid=fixture-follow-demo; ttwid=fixture-follow-ttwid",
        ),
        (
            "fixture·关注失效演示",
            "sessionid=fixture-follow-expire; ttwid=fixture-follow-ttwid",
        ),
        (
            "fixture·关注限流演示",
            "sessionid=fixture-follow-rate; ttwid=fixture-follow-ttwid",
        ),
        (
            "fixture·关注空演示",
            "sessionid=fixture-follow-empty; ttwid=fixture-follow-ttwid",
        ),
    ];
    for (label, header) in seeds.iter().take(count.max(1)) {
        let account_id = uuid::Uuid::new_v4().to_string();
        let sealed = match service
            .cipher
            .seal(&account_id, FIXTURE_PLATFORM.as_str(), header)
        {
            Ok(sealed) => sealed,
            Err(error) => {
                tracing::warn!(%error, "dev following seed: the seal failed");
                return;
            }
        };
        if let Err(error) = service.store.insert_active(
            &crate::account::store::NewAccount {
                account_id: account_id.clone(),
                platform: FIXTURE_PLATFORM.as_str().to_owned(),
                label: (*label).to_owned(),
                created_at: "2026-12-05T09:00:00Z".to_owned(),
            },
            &sealed,
        ) {
            tracing::warn!(%error, "dev following seed: the insert failed");
            return;
        }
    }
    tracing::info!(
        count = count.max(1),
        "dev following account seed registered (LUMICATCH_DEV_FOLLOWING_SEED)"
    );
}

/// The dev lane's task-binding source: the **first** seeded account
/// reports one bound task (the A2 dialog's affected-task list — the
/// production seam returns none until T 3.4's binding column), and
/// unbinding always succeeds. Fixture data only; never a shipped path.
pub struct FixtureAccountBindings;

impl crate::account::AccountBindings for FixtureAccountBindings {
    fn bound_tasks(
        &self,
        _account_id: &str,
    ) -> Result<Vec<crate::account::BoundTaskRef>, crate::account::AccountBindingError> {
        Ok(vec![crate::account::BoundTaskRef {
            task_id: 7,
            display_name: Some("示例任务·每天备份这个作者".to_owned()),
        }])
    }

    fn unbind(&self, _account_id: &str) -> Result<usize, crate::account::AccountBindingError> {
        Ok(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Restores `LUMICATCH_DEV_FIXTURES` (remove) on every exit path —
    /// including assertion failures — so the multi-threaded test binary's
    /// other lanes never observe this test's lane toggling.
    /// SAFETY of env-var juggling: tests in this crate run multi-threaded,
    /// but the env var is read only by `enabled()` (this module's own gate)
    /// and the app wiring (never under test); no other unit test reads it.
    struct FixtureEnvGuard;

    impl Drop for FixtureEnvGuard {
        fn drop(&mut self) {
            std::env::remove_var("LUMICATCH_DEV_FIXTURES");
        }
    }

    /// T U.6 (U6S-A3): the sample link follows the fixture lane env —
    /// `LUMICATCH_DEV_FIXTURES=1` answers the link table's standard
    /// video link, no env answers None (the `cfg!(debug_assertions)`
    /// half of `enabled()` is true in the test profile by definition,
    /// and the compilation gate is `#[cfg(any(debug_assertions, feature
    /// = "bench-fixture"))]`: shipping release builds compile neither
    /// this module nor the command).
    #[test]
    fn sample_video_link_follows_the_fixture_lane_env() {
        let _guard = FixtureEnvGuard;

        std::env::remove_var("LUMICATCH_DEV_FIXTURES");
        assert_eq!(sample_video_link(), None, "no env flag: no sample link");

        std::env::set_var("LUMICATCH_DEV_FIXTURES", "1");
        let link = sample_video_link().expect("the fixture lane answers the sample link");
        assert_eq!(
            link, "https://fixture.local/video/demo",
            "the link table's standard video work link"
        );
    }

    /// T U.11 (U11-H1's driver): the `fixture-follow-rate` marker
    /// refuses the FIRST first-page pull with RateLimited (the error
    /// card's capture lane), then the very next pull lands the normal
    /// pages — the one-shot rule the error card's retry entry rides.
    /// The mock probe's pattern: no network, no store, the adapter's
    /// own scripted answer.
    #[tokio::test]
    async fn the_rate_marker_refuses_once_then_recovers() {
        let mut registry = crate::platform::AdapterRegistry::new();
        register(&mut registry, "http://localhost:0/".to_owned());
        let adapter = registry
            .get(FIXTURE_PLATFORM)
            .expect("the fixture adapter is registered");
        let session =
            AdapterSession::new("sessionid=fixture-follow-rate; ttwid=fixture-follow-ttwid");

        // The first pull refuses RateLimited (the J7 failure state).
        let refusal = adapter
            .list_following(None, Some(&session))
            .await
            .expect_err("the marker's first pull refuses");
        assert!(matches!(refusal, AdapterError::RateLimited { .. }));

        // The very next pull (the error card's retry) lands the normal
        // first page — the recovery the L4 walk captures.
        let recovered = adapter
            .list_following(None, Some(&session))
            .await
            .expect("the retry lands");
        assert!(!recovered.authors.is_empty(), "the pages answer again");
    }

    /// A scratch library root that removes itself on drop.
    struct SeedScratch(std::path::PathBuf);

    impl SeedScratch {
        fn new(label: &str) -> Self {
            let base = std::env::temp_dir().join(format!(
                "lumicatch-fixture-seed-{label}-{}",
                std::process::id()
            ));
            std::fs::create_dir_all(&base).expect("the scratch directory is created");
            Self(base)
        }

        /// An in-memory store over a fresh library root inside the scratch.
        fn store(&self) -> crate::storage::library::LibraryStore {
            let root = self.0.join("collections");
            std::fs::create_dir_all(&root).expect("the library root is created");
            crate::storage::library::LibraryStore::new(
                crate::storage::database::Database::open_in_memory()
                    .expect("the in-memory database opens"),
                root,
            )
            .expect("the store opens")
        }
    }

    impl Drop for SeedScratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// One seeded file's bytes, looked up by the end of its root-relative
    /// path and read under the library root.
    fn seeded_bytes(
        store: &crate::storage::library::LibraryStore,
        entry: &crate::storage::library::LibraryEntry,
        suffix: &str,
    ) -> Vec<u8> {
        let file = entry
            .files
            .iter()
            .find(|file| file.path.ends_with(suffix))
            .unwrap_or_else(|| panic!("the entry has a file ending in {suffix}"));
        std::fs::read(store.library_root().join(&file.path)).expect("the seeded file is readable")
    }

    /// T U.17b (FR-LB-12-A1 / A2's L4 basis): the seeded library carries
    /// real media — the playable clip on every video entry off the
    /// unplayable lane, the undecodable placeholder on it, and five
    /// distinct valid pages on every gallery entry.
    #[test]
    fn the_seeded_library_carries_a_playable_clip_and_gallery_pages() {
        let store = SeedScratch::new("media").store();

        seed_library(&store, UNPLAYABLE_LANE_EVERY + 2);

        // A video entry: the real clip (an MP4 container) and the cover.
        let video = store
            .lookup("douyin", "seed-0")
            .expect("the store reads")
            .expect("seed-0 is registered");
        assert_eq!(video.files.len(), 2);
        assert_eq!(&PREVIEW_CLIP[4..8], b"ftyp", "the clip is an MP4 container");
        assert_eq!(seeded_bytes(&store, &video, ".mp4"), PREVIEW_CLIP);
        assert_eq!(seeded_bytes(&store, &video, "_cover.jpg"), tiny_jpeg());

        // A gallery entry: five pages named by position, each the valid,
        // distinct JPEG it should be — and no separate cover.
        let gallery = store
            .lookup("tiktok", "seed-1")
            .expect("the store reads")
            .expect("seed-1 is registered");
        assert_eq!(gallery.files.len(), 5, "five pages and no separate cover");
        for (position, file) in gallery.files.iter().enumerate() {
            assert!(
                file.path.ends_with(&format!("seed-1_{}.jpg", position + 1)),
                "{}",
                file.path
            );
            let bytes = seeded_bytes(&store, &gallery, &format!("_{}.jpg", position + 1));
            assert_eq!(bytes, GALLERY_PAGES[position]);
            assert_eq!(&bytes[..3], b"\xFF\xD8\xFF", "a JPEG starts with SOI");
            assert_eq!(&bytes[bytes.len() - 2..], b"\xFF\xD9", "and ends with EOI");
        }
        for (first, page) in GALLERY_PAGES.iter().enumerate() {
            assert!(
                GALLERY_PAGES
                    .iter()
                    .skip(first + 1)
                    .all(|other| other != page),
                "the pages differ"
            );
        }

        // The unplayable lane keeps the undecodable placeholder text.
        let lane = store
            .lookup("douyin", &format!("seed-{UNPLAYABLE_LANE_AT}"))
            .expect("the store reads")
            .expect("the lane entry is registered");
        assert_eq!(
            seeded_bytes(&store, &lane, ".mp4"),
            b"fixture seed bytes 50"
        );
    }

    /// The lane lands only on video entries, and the embedded assets stay
    /// inside the sizes the L4 evidence was planned around.
    #[test]
    fn the_unplayable_lane_and_the_assets_stay_in_bounds() {
        assert!(!on_unplayable_lane(0));
        assert!(on_unplayable_lane(UNPLAYABLE_LANE_AT));
        assert!(!on_unplayable_lane(UNPLAYABLE_LANE_AT + 1));
        assert!(on_unplayable_lane(
            UNPLAYABLE_LANE_EVERY + UNPLAYABLE_LANE_AT
        ));
        assert_eq!(UNPLAYABLE_LANE_AT % 2, 0, "even indexes seed video entries");

        // Small enough that a thousand-entry seed is a few megabytes.
        assert!(PREVIEW_CLIP.len() <= 64 * 1024, "{}", PREVIEW_CLIP.len());
        assert!(GALLERY_PAGES.iter().all(|page| page.len() <= 16 * 1024));
    }
}
