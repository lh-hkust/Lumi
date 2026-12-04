//! Adapter contract suite (T 1.1 / FR-PL-06-A1).
//!
//! Every platform adapter must turn fixed inputs into the standard
//! outputs: URLs into [`ParsedTarget`], fixture platform responses into
//! [`WorkMeta`]/[`PageBatch`], fixture raw errors into
//! [`AdapterError`] — the anti-corruption translation that keeps platform
//! error codes from leaking past the adapter boundary.
//!
//! The suite runs against a mock adapter standing in for "a newly
//! integrated platform" and walks the exact route the acquisition engine
//! will: registry routing → URL parse → single-work fetch, or paged
//! listing to exhaustion. Douyin (T 1.3/T 1.4) and every later platform
//! run the same shape of suite against their own fixtures — passing it is
//! on-rail step 3 (context map: 新平台接入轨).
//!
//! Fixture inputs live in `tests/fixtures/mock_*.json` (raw
//! mock-platform responses); expected outputs are asserted structurally
//! below so a failure names the field. Byte-exact golden files remain
//! reserved for the signature engine (see `tests/fixtures/README.md`).

use std::time::Duration;

use async_trait::async_trait;
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AdapterSession, AuthorId, CapabilityFlags, ListId, ListRequest,
    ListingVariant, MediaKind, PageBatch, PageCursor, ParsedTarget, PlatformAdapter, PlatformId,
    TargetKind, TargetRef, WorkId, WorkMeta, WorkType,
};

// ---------------------------------------------------------------------------
// The mock platform — a stand-in "newly integrated" adapter
// ---------------------------------------------------------------------------

mod mock {
    //! A stand-in "newly integrated platform" exercising every contract
    //! point end to end against checked-in fixture responses.
    //!
    //! Its wire format is an invented JSON API (`tests/fixtures/mock_*.json`);
    //! the mock's job is not realism but pinning the contract: the URL
    //! table, metadata normalization, cursor-chained paging, capability
    //! declaration, the raw-error → [`AdapterError`] translation that
    //! every real adapter must own, watermark marks, and audit-payload
    //! retention. The audit payload retains the whole detail body for
    //! work fetches and each item's own JSON for listing pages — the
    //! granularity is the adapter's choice; the contract pins only that
    //! it flows through opaquely.

    use std::time::Duration;

    use async_trait::async_trait;
    use lumicatch_lib::platform::{
        AdapterError, AdapterSession, AuditPayload, AuthorId, AuthorMeta, CapabilityFlags,
        ListRequest, MediaKind, MediaResource, PageBatch, PageCursor, ParsedTarget,
        PlatformAdapter, PlatformId, TargetKind, TargetKindFlags, TargetRef, WorkId, WorkMeta,
        WorkType,
    };

    /// The mock platform's id.
    pub const PLATFORM: PlatformId = PlatformId::new("mock");

    // Raw platform responses, embedded at compile time (fixtures README
    // convention) so a missing or malformed fixture fails the build.
    const VIDEO_DETAIL: &str = include_str!("fixtures/mock_work_video.json");
    const GALLERY_DETAIL: &str = include_str!("fixtures/mock_work_gallery.json");
    const WATERMARKED_DETAIL: &str = include_str!("fixtures/mock_work_watermarked.json");
    const POSTS_PAGE1: &str = include_str!("fixtures/mock_author_posts_page1.json");
    const POSTS_PAGE2: &str = include_str!("fixtures/mock_author_posts_page2.json");
    const MY_LIKES_PAGE1: &str = include_str!("fixtures/mock_my_likes_page1.json");
    const ERROR_PAID: &str = include_str!("fixtures/mock_error_paid.json");
    const ERROR_DRM: &str = include_str!("fixtures/mock_error_drm.json");
    const ERROR_RATE_LIMITED: &str = include_str!("fixtures/mock_error_rate_limited.json");
    const ERROR_NOT_FOUND: &str = include_str!("fixtures/mock_error_not_found.json");
    const ERROR_LOGIN: &str = include_str!("fixtures/mock_error_login.json");
    const ERROR_NOT_PUBLIC: &str = include_str!("fixtures/mock_error_not_public.json");

    /// The mock platform's adapter.
    pub struct MockAdapter {
        capabilities: CapabilityFlags,
    }

    impl MockAdapter {
        /// Full capability set; the mock's per-platform quirk is that
        /// author collections need a login here (douyin's do not) — the
        /// point is that `requires_login_for` is adapter-declared.
        pub fn new() -> Self {
            Self {
                capabilities: CapabilityFlags {
                    supports_single_work: true,
                    supports_author_posts: true,
                    supports_likes: true,
                    supports_collections: true,
                    supports_my_likes: true,
                    supports_my_collections: true,
                    supports_following_selection: true,
                    requires_login_for: TargetKindFlags::EMPTY
                        .with(TargetKind::AuthorCollections)
                        .with(TargetKind::MyLikes)
                        .with(TargetKind::MyCollections)
                        .with(TargetKind::FollowingSelection),
                },
            }
        }

        /// Parses a fixture's raw JSON body.
        fn fixture(raw: &'static str) -> serde_json::Value {
            serde_json::from_str(raw).expect("fixture JSON parses")
        }

        /// Raw work item → standard `WorkMeta` (the normalization every
        /// adapter owns). `raw` is the response text the audit channel
        /// retains; an absent `watermarked` flag means false.
        fn normalize_work(item: &serde_json::Value, raw: &str) -> WorkMeta {
            let author = &item["author"];
            WorkMeta {
                platform: PLATFORM,
                work_id: WorkId::new(item["id"].as_str().expect("item.id")),
                work_type: match item["type"].as_str().expect("item.type") {
                    "video" => WorkType::Video,
                    "gallery" => WorkType::ImageGallery,
                    "image" => WorkType::Image,
                    other => panic!("mock: unknown work type {other}"),
                },
                author: AuthorMeta {
                    author_id: AuthorId::new(author["id"].as_str().expect("author.id")),
                    nickname: author["nickname"]
                        .as_str()
                        .expect("author.nickname")
                        .to_owned(),
                    avatar_url: author["avatar"].as_str().map(str::to_owned),
                    bio: None,
                },
                title: item["title"].as_str().map(str::to_owned),
                description: item["desc"].as_str().map(str::to_owned),
                cover_url: item["cover"].as_str().map(str::to_owned),
                published_at: item["create_time"].as_i64(),
                media: item["media"]
                    .as_array()
                    .expect("item.media")
                    .iter()
                    .map(|entry| MediaResource {
                        kind: match entry["type"].as_str().expect("media.type") {
                            "video" => MediaKind::Video,
                            "image" => MediaKind::Image,
                            "audio" => MediaKind::Audio,
                            other => panic!("mock: unknown media type {other}"),
                        },
                        url: entry["url"].as_str().expect("media.url").to_owned(),
                        quality: entry["quality"].as_str().map(str::to_owned),
                        position: entry["position"].as_u64().map(|position| position as u32),
                        watermarked: entry["watermarked"].as_bool().unwrap_or(false),
                    })
                    .collect(),
                raw_json: Some(AuditPayload::new(raw)),
            }
        }

        /// Raw listing page → standard `PageBatch`. Each item retains its
        /// own JSON as the audit payload.
        fn normalize_page(raw: &serde_json::Value) -> PageBatch {
            PageBatch {
                items: raw["items"]
                    .as_array()
                    .expect("items")
                    .iter()
                    .map(|item| Self::normalize_work(item, &item.to_string()))
                    .collect(),
                next_cursor: raw["next_cursor"].as_str().map(PageCursor::new),
            }
        }

        /// Raw platform error body → standard `AdapterError`: the
        /// anti-corruption translation every adapter owns, so no raw
        /// platform code ever crosses the boundary.
        fn translate_raw_error(raw: &serde_json::Value) -> AdapterError {
            match raw["error_code"].as_i64().expect("error_code") {
                40001 => AdapterError::PaidContent {
                    platform: PLATFORM,
                    work_id: WorkId::new(raw["work_id"].as_str().expect("work_id")),
                },
                40002 => AdapterError::DrmContent {
                    platform: PLATFORM,
                    work_id: WorkId::new(raw["work_id"].as_str().expect("work_id")),
                },
                42900 => AdapterError::RateLimited {
                    platform: PLATFORM,
                    retry_after: raw["retry_after_seconds"].as_u64().map(Duration::from_secs),
                },
                40400 => AdapterError::TargetNotFound {
                    platform: PLATFORM,
                    work_id: WorkId::new(raw["work_id"].as_str().expect("work_id")),
                },
                40100 => AdapterError::LoginExpired { platform: PLATFORM },
                40300 => AdapterError::TargetNotPublic {
                    platform: PLATFORM,
                    kind: match raw["kind"].as_str().expect("kind") {
                        "author_likes" => TargetKind::AuthorLikes,
                        other => panic!("mock: unexpected hidden list kind {other}"),
                    },
                },
                // Unmapped codes degrade to the retryable network bucket:
                // the run retries with backoff while the raw detail stays
                // in the log for triage.
                other => AdapterError::Network {
                    platform: PLATFORM,
                    detail: format!("unmapped mock error code {other}"),
                },
            }
        }
    }

    #[async_trait]
    impl PlatformAdapter for MockAdapter {
        fn platform(&self) -> PlatformId {
            PLATFORM
        }

        fn capabilities(&self) -> &CapabilityFlags {
            &self.capabilities
        }

        fn can_parse(&self, url: &str) -> bool {
            url.starts_with("mock://")
        }

        async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
            let Some(path) = url.strip_prefix("mock://") else {
                return Err(AdapterError::UnsupportedLink {
                    url: url.to_owned(),
                });
            };
            if let Some(work_id) = path.strip_prefix("work/") {
                return Ok(ParsedTarget {
                    platform: PLATFORM,
                    kind: TargetKind::SingleWork,
                    reference: TargetRef::Work {
                        work_id: WorkId::new(work_id),
                    },
                });
            }
            if let Some(author_path) = path.strip_prefix("author/") {
                let (author_id, kind) = match author_path.split_once('/') {
                    Some((id, "likes")) => (id, TargetKind::AuthorLikes),
                    Some((id, "collections")) => (id, TargetKind::AuthorCollections),
                    Some((_, _)) => {
                        return Err(AdapterError::UnsupportedLink {
                            url: url.to_owned(),
                        });
                    }
                    None => (author_path, TargetKind::AuthorPosts),
                };
                return Ok(ParsedTarget {
                    platform: PLATFORM,
                    kind,
                    reference: TargetRef::Author {
                        author_id: AuthorId::new(author_id),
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
            match work_id.as_str() {
                "w-001" => Ok(Self::normalize_work(
                    &Self::fixture(VIDEO_DETAIL)["item"],
                    VIDEO_DETAIL,
                )),
                "w-002" => Ok(Self::normalize_work(
                    &Self::fixture(GALLERY_DETAIL)["item"],
                    GALLERY_DETAIL,
                )),
                "w-007" => Ok(Self::normalize_work(
                    &Self::fixture(WATERMARKED_DETAIL)["item"],
                    WATERMARKED_DETAIL,
                )),
                "w-paid" => Err(Self::translate_raw_error(&Self::fixture(ERROR_PAID))),
                "w-drm" => Err(Self::translate_raw_error(&Self::fixture(ERROR_DRM))),
                "w-rate" => Err(Self::translate_raw_error(&Self::fixture(
                    ERROR_RATE_LIMITED,
                ))),
                "w-deleted" => Err(Self::translate_raw_error(&Self::fixture(ERROR_NOT_FOUND))),
                "w-login" => Err(Self::translate_raw_error(&Self::fixture(ERROR_LOGIN))),
                // Works the mock does not know report as deleted.
                _ => Err(AdapterError::TargetNotFound {
                    platform: PLATFORM,
                    work_id: work_id.clone(),
                }),
            }
        }

        async fn list_page(
            &self,
            target: &ListRequest,
            cursor: Option<PageCursor>,
            session: Option<&AdapterSession>,
        ) -> Result<PageBatch, AdapterError> {
            let author = target.author_id.as_ref().map(|id| id.as_str());
            match (target.kind, author) {
                (TargetKind::AuthorPosts, Some("a-001")) => {
                    match cursor.as_ref().map(|cursor| cursor.as_str()) {
                        None => Ok(Self::normalize_page(&Self::fixture(POSTS_PAGE1))),
                        Some("p2") => Ok(Self::normalize_page(&Self::fixture(POSTS_PAGE2))),
                        Some(other) => panic!("mock: unknown cursor {other}"),
                    }
                }
                (TargetKind::AuthorLikes, Some("a-001")) => {
                    Err(Self::translate_raw_error(&Self::fixture(ERROR_NOT_PUBLIC)))
                }
                // Session-required listings stop without a session (the
                // same way the pipeline will refuse to start them).
                (TargetKind::AuthorCollections, _) if session.is_none() => {
                    Err(AdapterError::LoginExpired { platform: PLATFORM })
                }
                (TargetKind::MyLikes, _) if session.is_none() => {
                    Err(AdapterError::LoginExpired { platform: PLATFORM })
                }
                (TargetKind::MyLikes, _) => {
                    Ok(Self::normalize_page(&Self::fixture(MY_LIKES_PAGE1)))
                }
                // Other list targets: the mock reports an empty listing.
                (kind, _) if kind.is_list_kind() => Ok(PageBatch {
                    items: Vec::new(),
                    next_cursor: None,
                }),
                (kind, _) => panic!("mock: list_page is for list kinds, got {kind}"),
            }
        }
    }
}

use mock::MockAdapter;

/// A second, minimal adapter so the registry tests exercise real
/// routing: two platforms with disjoint URL claims and different
/// capability sets (single-work only — TikTok-style trimming).
struct AlphaAdapter {
    capabilities: CapabilityFlags,
}

impl AlphaAdapter {
    fn new() -> Self {
        Self {
            capabilities: CapabilityFlags {
                supports_single_work: true,
                ..CapabilityFlags::default()
            },
        }
    }
}

#[async_trait]
impl PlatformAdapter for AlphaAdapter {
    fn platform(&self) -> PlatformId {
        PlatformId::new("alpha")
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    fn can_parse(&self, url: &str) -> bool {
        url.starts_with("alpha://")
    }

    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        let work_id =
            url.strip_prefix("alpha://work/")
                .ok_or_else(|| AdapterError::UnsupportedLink {
                    url: url.to_owned(),
                })?;
        Ok(ParsedTarget {
            platform: self.platform(),
            kind: TargetKind::SingleWork,
            reference: TargetRef::Work {
                work_id: WorkId::new(work_id),
            },
        })
    }

    async fn fetch_work_meta(
        &self,
        _work_id: &WorkId,
        _session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        panic!("alpha: not exercised by this suite")
    }

    async fn list_page(
        &self,
        _target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        panic!("alpha: not exercised by this suite")
    }
}

/// A registry wired with the mock and alpha adapters, in that order.
fn registry_with_two_platforms() -> AdapterRegistry {
    let mut registry = AdapterRegistry::new();
    assert!(registry.is_empty());
    registry.register(Box::new(MockAdapter::new()));
    registry.register(Box::new(AlphaAdapter::new()));
    registry
}

// ---------------------------------------------------------------------------
// URL parsing → ParsedTarget
// ---------------------------------------------------------------------------

#[tokio::test]
async fn url_table_parses_to_standard_targets() {
    let adapter = MockAdapter::new();

    // (input URL, expected target kind, expected reference)
    let table: [(&str, TargetKind, TargetRef); 4] = [
        (
            "mock://work/w-001",
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("w-001"),
            },
        ),
        (
            "mock://author/a-001",
            TargetKind::AuthorPosts,
            TargetRef::Author {
                author_id: AuthorId::new("a-001"),
            },
        ),
        (
            "mock://author/a-001/likes",
            TargetKind::AuthorLikes,
            TargetRef::Author {
                author_id: AuthorId::new("a-001"),
            },
        ),
        (
            "mock://author/a-001/collections",
            TargetKind::AuthorCollections,
            TargetRef::Author {
                author_id: AuthorId::new("a-001"),
            },
        ),
    ];
    for (url, kind, reference) in table {
        let parsed = adapter.parse_url(url).await.expect("mock URL parses");
        assert_eq!(
            parsed,
            ParsedTarget {
                platform: mock::PLATFORM,
                kind,
                reference,
            },
            "URL {url}"
        );
    }

    // URL-derived author targets map onto their list request; the
    // single-work target does not (it goes to fetch_work_meta).
    let posts = adapter
        .parse_url("mock://author/a-001")
        .await
        .expect("author URL parses");
    assert_eq!(
        posts.as_list_request(),
        Some(ListRequest::author(
            TargetKind::AuthorPosts,
            AuthorId::new("a-001")
        ))
    );
    let single = adapter
        .parse_url("mock://work/w-001")
        .await
        .expect("work URL parses");
    assert_eq!(single.as_list_request(), None);
}

#[tokio::test]
async fn unsupported_urls_carry_the_input_in_the_error() {
    let adapter = MockAdapter::new();
    for url in [
        "mock://garbage",
        "mock://author/a-001/junk",
        "https://douyin.com/video/7",
    ] {
        let err = adapter
            .parse_url(url)
            .await
            .expect_err("unsupported URL errors");
        assert!(
            matches!(err, AdapterError::UnsupportedLink { .. }),
            "URL {url}"
        );
        assert_eq!(err.code(), "unsupported_link", "URL {url}");
        assert!(!err.is_retryable(), "input validation never retries: {url}");
        let AdapterError::UnsupportedLink { url: echoed } = err else {
            unreachable!("matched above");
        };
        assert_eq!(
            echoed, url,
            "the error echoes the input for the inline hint"
        );
    }
}

// ---------------------------------------------------------------------------
// Fixture responses → WorkMeta / PageBatch
// ---------------------------------------------------------------------------

#[tokio::test]
async fn video_work_fixture_normalizes_to_standard_work_meta() {
    let adapter = MockAdapter::new();
    let meta = adapter
        .fetch_work_meta(&WorkId::new("w-001"), None)
        .await
        .expect("video fixture normalizes");

    assert_eq!(meta.platform, mock::PLATFORM);
    assert_eq!(meta.work_id.as_str(), "w-001");
    assert_eq!(meta.work_type, WorkType::Video);
    assert_eq!(meta.author.author_id.as_str(), "a-001");
    assert_eq!(meta.author.nickname, "拾光示例作者");
    assert_eq!(
        meta.author.avatar_url.as_deref(),
        Some("https://cdn.mock.example/a-001/avatar.jpg")
    );
    assert_eq!(meta.title.as_deref(), Some("示例视频作品"));
    assert_eq!(meta.description.as_deref(), Some("mock 平台的示例视频作品"));
    assert_eq!(
        meta.cover_url.as_deref(),
        Some("https://cdn.mock.example/w-001/cover.jpg")
    );
    assert_eq!(meta.published_at, Some(1_760_000_100));
    assert_eq!(meta.media.len(), 2, "video stream plus music track");

    let video = &meta.media[0];
    assert_eq!(video.kind, MediaKind::Video);
    assert_eq!(video.url, "https://cdn.mock.example/w-001/video.mp4");
    assert_eq!(video.quality.as_deref(), Some("1080p"));
    assert_eq!(video.position, None);
    assert!(
        !video.watermarked,
        "the fixture's stream is explicitly clean"
    );

    let music = &meta.media[1];
    assert_eq!(music.kind, MediaKind::Audio);
    assert_eq!(music.url, "https://cdn.mock.example/w-001/audio.m4a");
    assert_eq!(music.quality.as_deref(), Some("standard"));
    assert_eq!(music.position, None);
    assert!(!music.watermarked, "music is never watermarked");
}

#[tokio::test]
async fn gallery_work_fixture_normalizes_to_standard_work_meta() {
    let adapter = MockAdapter::new();
    let meta = adapter
        .fetch_work_meta(&WorkId::new("w-002"), None)
        .await
        .expect("gallery fixture normalizes");

    assert_eq!(meta.work_type, WorkType::ImageGallery);
    assert_eq!(meta.author.author_id.as_str(), "a-002");
    assert_eq!(meta.author.nickname, "另一位示例作者");
    assert_eq!(meta.author.avatar_url, None, "absent avatar stays absent");
    assert_eq!(meta.description, None, "null description stays absent");
    assert_eq!(meta.media.len(), 3);
    for (index, image) in meta.media.iter().enumerate() {
        assert_eq!(image.kind, MediaKind::Image, "image {index}");
        assert_eq!(
            image.position,
            Some(index as u32 + 1),
            "gallery order is kept"
        );
        assert!(!image.watermarked, "an absent watermark flag means clean");
        assert_eq!(
            image.url,
            format!("https://cdn.mock.example/w-002/{}.jpg", index + 1)
        );
        assert_eq!(image.quality, None);
    }
}

#[tokio::test]
async fn watermarked_only_works_still_collect_with_the_fallback_mark() {
    // FR-DL-10-A2: a work whose only address is watermarked still
    // collects successfully, and the mark must flow adapter → pipeline →
    // library entry metadata, so the flag rides on the media resource
    // (the platform-side judgment; the pipeline never infers it).
    let adapter = MockAdapter::new();
    let meta = adapter
        .fetch_work_meta(&WorkId::new("w-007"), None)
        .await
        .expect("watermarked-only work still collects");
    assert_eq!(meta.work_type, WorkType::Video);
    assert_eq!(meta.title.as_deref(), Some("仅有水印地址的作品"));
    assert_eq!(meta.media.len(), 1);
    assert_eq!(
        meta.media[0].url,
        "https://cdn.mock.example/w-007/video-watermarked.mp4"
    );
    assert!(
        meta.media[0].watermarked,
        "the only available stream is marked watermarked"
    );
}

#[tokio::test]
async fn audit_payload_passes_through_opaquely_and_never_renders() {
    let adapter = MockAdapter::new();
    let meta = adapter
        .fetch_work_meta(&WorkId::new("w-001"), None)
        .await
        .expect("detail fetch retains the raw payload");

    // The payload passes through unchanged, byte for byte.
    let raw = meta
        .raw_json
        .as_ref()
        .expect("the audit payload is retained");
    assert_eq!(raw.as_str(), include_str!("fixtures/mock_work_video.json"));

    // Rendering shows only the redacted marker, never the body.
    let rendered = format!("{meta:?}");
    assert!(
        rendered.contains("AuditPayload([redacted])"),
        "got: {rendered}"
    );
    assert!(
        !rendered.contains("\"status\": \"ok\""),
        "the raw body must not render, got: {rendered}"
    );

    // Listing pages retain each item's own JSON the same opaque way.
    let request = ListRequest::author(TargetKind::AuthorPosts, AuthorId::new("a-001"));
    let page = adapter
        .list_page(&request, None, None)
        .await
        .expect("page items retain their raw payload");
    assert!(page.items.iter().all(|item| item.raw_json.is_some()));
}

#[tokio::test]
async fn listing_pages_through_cursors_until_exhausted() {
    let adapter = MockAdapter::new();
    let request = ListRequest::author(TargetKind::AuthorPosts, AuthorId::new("a-001"));

    let first = adapter
        .list_page(&request, None, None)
        .await
        .expect("first page");
    assert_eq!(
        first
            .items
            .iter()
            .map(|meta| meta.work_id.as_str())
            .collect::<Vec<_>>(),
        ["w-003", "w-004"]
    );
    assert_eq!(
        first.items[0].title.as_deref(),
        Some("作者作品列表第一页之一")
    );
    let cursor = first.next_cursor.expect("page 1 announces page 2");
    assert_eq!(cursor.as_str(), "p2");

    let second = adapter
        .list_page(&request, Some(cursor), None)
        .await
        .expect("second page");
    assert_eq!(
        second
            .items
            .iter()
            .map(|meta| meta.work_id.as_str())
            .collect::<Vec<_>>(),
        ["w-005"]
    );
    assert!(
        second.next_cursor.is_none(),
        "an empty next_cursor ends the listing"
    );
}

// ---------------------------------------------------------------------------
// Raw platform errors → AdapterError (anti-corruption translation)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn raw_platform_errors_translate_to_standard_adapter_errors() {
    let adapter = MockAdapter::new();

    // (work id triggering the raw error, expected code, ERR-01 retryability)
    let table = [
        ("w-paid", "paid_content", false),
        ("w-drm", "drm_content", false),
        ("w-deleted", "target_not_found", false),
        ("w-login", "login_expired", false),
        ("w-rate", "rate_limited", true),
    ];
    for (work_id, code, retryable) in table {
        let err = adapter
            .fetch_work_meta(&WorkId::new(work_id), None)
            .await
            .expect_err("error fixture translates");
        assert_eq!(err.code(), code, "work {work_id}");
        assert_eq!(err.is_retryable(), retryable, "work {work_id}");
    }

    // Payload fidelity: the paid refusal names the refused work.
    let err = adapter
        .fetch_work_meta(&WorkId::new("w-paid"), None)
        .await
        .expect_err("paid fixture translates");
    let AdapterError::PaidContent { platform, work_id } = err else {
        unreachable!("table pinned the variant");
    };
    assert_eq!(platform, mock::PLATFORM);
    assert_eq!(work_id.as_str(), "w-paid");

    // The rate-limit wait hint survives the translation.
    let err = adapter
        .fetch_work_meta(&WorkId::new("w-rate"), None)
        .await
        .expect_err("rate-limit fixture translates");
    let AdapterError::RateLimited {
        platform,
        retry_after,
    } = err
    else {
        unreachable!("table pinned the variant");
    };
    assert_eq!(platform, mock::PLATFORM);
    assert_eq!(retry_after, Some(Duration::from_secs(30)));

    // Works the mock does not know degrade to target_not_found.
    let err = adapter
        .fetch_work_meta(&WorkId::new("w-unknown"), None)
        .await
        .expect_err("unknown work reports deleted");
    assert!(matches!(err, AdapterError::TargetNotFound { .. }));
    assert_eq!(err.code(), "target_not_found");
}

#[tokio::test]
async fn non_public_listings_intercept_as_target_not_public() {
    let adapter = MockAdapter::new();
    let request = ListRequest::author(TargetKind::AuthorLikes, AuthorId::new("a-001"));

    let err = adapter
        .list_page(&request, None, None)
        .await
        .expect_err("hidden likes error translates");
    let AdapterError::TargetNotPublic { platform, kind } = err else {
        panic!("hidden likes must translate to TargetNotPublic, got {err:?}");
    };
    assert_eq!(platform, mock::PLATFORM);
    assert_eq!(kind, TargetKind::AuthorLikes);
    assert_eq!(err.code(), "target_not_public");
    assert!(!err.is_retryable());
}

// ---------------------------------------------------------------------------
// Session supply (UL #4) and capability declaration
// ---------------------------------------------------------------------------

/// The probe contract (T 2.2 可见性探测, J2-E2): the trait's default
/// probe asks for the listing's first page — a listing that answers a
/// page (even an empty one) is visible; a refusal passes through with
/// its own standard code (`TargetNotPublic` for a hidden list,
/// `LoginExpired` when a session is required and the probe supplied
/// none). The creation path greys its mode tabs on exactly these
/// answers.
#[tokio::test]
async fn probe_visibility_defaults_to_the_first_page_answer() {
    let adapter = MockAdapter::new();

    // An answerable listing is visible: the posts listing's first page.
    adapter
        .probe_visibility(
            &ListRequest::author(TargetKind::AuthorPosts, AuthorId::new("a-001")),
            None,
        )
        .await
        .expect("an answerable listing is visible");

    // A hidden list refuses with the J2-E2 signal.
    let refused = adapter
        .probe_visibility(
            &ListRequest::author(TargetKind::AuthorLikes, AuthorId::new("a-001")),
            None,
        )
        .await
        .expect_err("the hidden listing refuses");
    assert!(
        matches!(refused, AdapterError::TargetNotPublic { .. }),
        "got {refused:?}"
    );
    assert_eq!(refused.code(), "target_not_public");

    // A session-gated listing probed without one names the login reason
    // (a different grey hint than 不公开).
    let login = adapter
        .probe_visibility(
            &ListRequest::author(TargetKind::AuthorCollections, AuthorId::new("a-001")),
            None,
        )
        .await
        .expect_err("the session-gated listing refuses");
    assert!(
        matches!(login, AdapterError::LoginExpired { .. }),
        "got {login:?}"
    );
    assert_eq!(login.code(), "login_expired");

    // An empty-but-visible listing answers an empty page — visible.
    let session = AdapterSession::new("msToken=x");
    adapter
        .probe_visibility(
            &ListRequest::account(TargetKind::MyCollections),
            Some(&session),
        )
        .await
        .expect("an empty visible listing is visible");
}

/// The J2 variant vocabulary (T 2.2): the codes round-trip, the variant
/// request carries the page id instead of an author, and `with_kind`
/// substitutes the J2 tab choice while keeping the parsed reference —
/// the creation flow's substitution tool.
#[test]
fn listing_variant_vocabulary_and_request_shapes() {
    for variant in [ListingVariant::Collection, ListingVariant::MusicPage] {
        assert_eq!(ListingVariant::from_code(variant.code()), Some(variant));
    }
    assert_eq!(ListingVariant::from_code("deferred"), None);
    assert_eq!(ListingVariant::Collection.to_string(), "collection");

    // The variant request: posts semantics, the page id in the variant
    // slot (never the author slot), the author slot empty.
    let request = ListRequest::variant(
        TargetKind::AuthorPosts,
        ListingVariant::MusicPage,
        ListId::new("7299123456789012345"),
    );
    assert_eq!(request.kind, TargetKind::AuthorPosts);
    assert_eq!(request.author_id, None);
    let listing = request
        .variant
        .as_ref()
        .expect("the variant rides the request");
    assert_eq!(listing.variant, ListingVariant::MusicPage);
    assert_eq!(listing.list_id.as_str(), "7299123456789012345");

    // The plain author request carries no variant.
    let plain = ListRequest::author(TargetKind::AuthorPosts, AuthorId::new("a-001"));
    assert!(plain.variant.is_none());

    // `with_kind`: the J2 tab substitution keeps the reference verbatim.
    let parsed = ParsedTarget {
        platform: PlatformId::new("mock"),
        kind: TargetKind::AuthorPosts,
        reference: TargetRef::Author {
            author_id: AuthorId::new("a-001"),
        },
    };
    let selected = parsed.with_kind(TargetKind::AuthorLikes);
    assert_eq!(selected.kind, TargetKind::AuthorLikes);
    assert_eq!(selected.reference, parsed.reference);
    assert_eq!(selected.platform, parsed.platform);
}

#[tokio::test]
async fn session_required_listings_stop_without_a_session() {
    let adapter = MockAdapter::new();
    let my_likes = ListRequest::account(TargetKind::MyLikes);

    let err = adapter
        .list_page(&my_likes, None, None)
        .await
        .expect_err("my likes without a session");
    assert!(matches!(err, AdapterError::LoginExpired { .. }));
    assert_eq!(err.code(), "login_expired");
    assert!(
        !err.is_retryable(),
        "ERR-04: login expiry never silently retries"
    );

    // With the session supplied by the caller — the way the pipeline
    // will, per call from the Identity context — the listing proceeds.
    let session = AdapterSession::new("sessionid=synthetic-placeholder");
    let batch = adapter
        .list_page(&my_likes, None, Some(&session))
        .await
        .expect("sessioned my-likes listing");
    assert_eq!(
        batch
            .items
            .iter()
            .map(|meta| meta.work_id.as_str())
            .collect::<Vec<_>>(),
        ["w-006"]
    );
    assert!(batch.next_cursor.is_none());
}

#[tokio::test]
async fn login_requirements_follow_the_capability_declaration() {
    let adapter = MockAdapter::new();

    // The mock's per-platform quirk: author collections need a session
    // here — requires_login_for is adapter-declared, not hard-coded.
    let request = ListRequest::author(TargetKind::AuthorCollections, AuthorId::new("a-001"));
    let err = adapter
        .list_page(&request, None, None)
        .await
        .expect_err("author collections stop without a session");
    assert!(matches!(err, AdapterError::LoginExpired { .. }));

    let session = AdapterSession::new("sessionid=synthetic-placeholder");
    let batch = adapter
        .list_page(&request, None, Some(&session))
        .await
        .expect("sessioned author collections proceed");
    assert!(batch.items.is_empty());
    assert!(batch.next_cursor.is_none());
}

#[test]
fn capability_declaration_drives_option_trimming() {
    let adapter = MockAdapter::new();
    let caps = adapter.capabilities();

    // The mock supports every target kind.
    for kind in TargetKind::ALL {
        assert!(caps.supports(kind), "mock supports {kind}");
    }

    // (target kind, requires a session on this platform)
    let table = [
        (TargetKind::SingleWork, false),
        (TargetKind::AuthorPosts, false),
        (TargetKind::AuthorLikes, false),
        (TargetKind::AuthorCollections, true),
        (TargetKind::MyLikes, true),
        (TargetKind::MyCollections, true),
        (TargetKind::FollowingSelection, true),
    ];
    for (kind, requires_login) in table {
        assert_eq!(caps.requires_login(kind), requires_login, "{kind}");
    }
}

#[test]
fn platforms_declare_different_capabilities() {
    let mock = MockAdapter::new();
    let alpha = AlphaAdapter::new();

    // FR-PL-02-A2 / FR-PL-03-A2: a UI trimming mode entries against these
    // flags shows no author-posts entry for alpha and the full set for
    // mock — without either platform touching UI code.
    assert!(alpha.capabilities().supports(TargetKind::SingleWork));
    assert!(!alpha.capabilities().supports(TargetKind::AuthorPosts));
    assert!(mock.capabilities().supports(TargetKind::AuthorPosts));
    assert_eq!(
        alpha.capabilities(),
        &CapabilityFlags {
            supports_single_work: true,
            ..CapabilityFlags::default()
        }
    );
}

#[test]
fn session_formatting_never_exposes_the_credential() {
    let session = AdapterSession::new("sessionid=synthetic-cookie-value; msToken=placeholder");

    let rendered = format!("{session:?}");
    assert!(
        !rendered.contains("synthetic-cookie-value"),
        "Debug must not leak the credential, got: {rendered}"
    );
    assert!(rendered.contains("[redacted]"), "got: {rendered}");

    // The accessor still hands the raw header to request attachment.
    assert_eq!(
        session.as_cookie_header(),
        "sessionid=synthetic-cookie-value; msToken=placeholder"
    );
}

// ---------------------------------------------------------------------------
// Registry: registration and lookup (table-driven)
// ---------------------------------------------------------------------------

#[test]
fn registry_routes_urls_to_the_claiming_adapter() {
    let registry = registry_with_two_platforms();

    let table = [
        ("mock://work/w-001", Some(mock::PLATFORM)),
        ("mock://author/a-001", Some(mock::PLATFORM)),
        ("alpha://work/z-1", Some(PlatformId::new("alpha"))),
        ("https://douyin.com/video/7", None),
        ("", None),
    ];
    for (url, expected) in table {
        assert_eq!(
            registry.find_by_url(url).map(|adapter| adapter.platform()),
            expected,
            "URL {url}"
        );
    }
}

#[test]
fn registry_looks_adapters_up_by_platform() {
    let registry = registry_with_two_platforms();

    assert_eq!(
        registry
            .get(mock::PLATFORM)
            .map(|adapter| adapter.platform()),
        Some(mock::PLATFORM)
    );
    assert_eq!(
        registry
            .get(PlatformId::new("alpha"))
            .map(|adapter| adapter.platform()),
        Some(PlatformId::new("alpha"))
    );
    // Nothing is registered for a skeleton platform yet (douyin lands in
    // T 1.3/T 1.4).
    assert!(registry.get(PlatformId::new("douyin")).is_none());
    assert!(registry.get(PlatformId::new("tiktok")).is_none());
    assert!(registry.capabilities(PlatformId::new("douyin")).is_none());

    // Capability lookup goes through the registry, the UI's only route.
    let caps = *registry
        .capabilities(PlatformId::new("alpha"))
        .expect("alpha is registered");
    assert!(caps.supports(TargetKind::SingleWork));
    assert!(!caps.supports(TargetKind::AuthorPosts));
}

#[test]
fn registry_lists_platforms_in_registration_order() {
    let registry = registry_with_two_platforms();
    assert_eq!(registry.len(), 2);
    assert!(!registry.is_empty());
    assert_eq!(
        registry.platforms().collect::<Vec<_>>(),
        [mock::PLATFORM, PlatformId::new("alpha")]
    );

    let empty = AdapterRegistry::new();
    assert_eq!(empty.len(), 0);
    assert!(empty.is_empty());
    assert_eq!(empty.platforms().collect::<Vec<_>>(), []);
}

#[test]
#[should_panic(expected = "duplicate platform adapter registration for mock")]
fn registry_rejects_duplicate_platform_registrations() {
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(MockAdapter::new()));
    registry.register(Box::new(MockAdapter::new()));
}

#[tokio::test]
async fn registry_parse_url_routes_and_parses() {
    let registry = registry_with_two_platforms();

    let parsed = registry
        .parse_url("alpha://work/z-1")
        .await
        .expect("registry routes to the claiming adapter");
    assert_eq!(
        parsed,
        ParsedTarget {
            platform: PlatformId::new("alpha"),
            kind: TargetKind::SingleWork,
            reference: TargetRef::Work {
                work_id: WorkId::new("z-1"),
            },
        }
    );
}

#[tokio::test]
async fn registry_parse_url_rejects_unclaimed_links() {
    let registry = registry_with_two_platforms();

    let err = registry
        .parse_url("https://example.com/not-a-platform")
        .await
        .expect_err("unclaimed links are input errors");
    assert_eq!(err.code(), "unsupported_link");
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("unclaimed link must be UnsupportedLink, got {err:?}");
    };
    assert_eq!(url, "https://example.com/not-a-platform");
}

// ---------------------------------------------------------------------------
// The mock walks the full pipeline the acquisition engine will run
// ---------------------------------------------------------------------------

#[tokio::test]
async fn full_pipeline_walks_from_url_to_normalized_works() {
    // The mock platform walks the exact route the acquisition engine
    // will (T 1.2): registry routing → URL parse → paged listing to
    // exhaustion / single-work fetch — all through the platform-neutral
    // contract only.
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(MockAdapter::new()));
    let session = AdapterSession::new("sessionid=synthetic-placeholder");

    // Listing target: URL → parse → list request → pages to exhaustion.
    let target = registry
        .parse_url("mock://author/a-001")
        .await
        .expect("author URL parses through the registry");
    // The pipeline gates a target against the platform's declared
    // capabilities before starting it (the UI trims on the same flags).
    let caps = *registry
        .capabilities(target.platform)
        .expect("the parsed platform is registered");
    assert!(
        caps.supports(target.kind),
        "the platform declares the target kind"
    );
    let adapter = registry.get(target.platform).expect("adapter resolved");
    let request = target
        .as_list_request()
        .expect("author target yields a list request");

    let mut collected = Vec::new();
    let mut cursor = None;
    loop {
        let batch = adapter
            .list_page(&request, cursor, None)
            .await
            .expect("page fetches through the contract");
        collected.extend(batch.items);
        match batch.next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    assert_eq!(
        collected
            .iter()
            .map(|meta| meta.work_id.as_str())
            .collect::<Vec<_>>(),
        ["w-003", "w-004", "w-005"],
        "both pages in listing order, cursor chain ends the walk"
    );
    assert!(collected.iter().all(|meta| meta.platform == mock::PLATFORM));
    assert_eq!(
        collected[0].title.as_deref(),
        Some("作者作品列表第一页之一")
    );

    // Account-bound target: no URL — built directly from the UI
    // selection and the session the Identity context supplies.
    let my_likes = ListRequest::account(TargetKind::MyLikes);
    let batch = adapter
        .list_page(&my_likes, None, Some(&session))
        .await
        .expect("sessioned account listing fetches");
    assert_eq!(
        batch
            .items
            .iter()
            .map(|meta| meta.work_id.as_str())
            .collect::<Vec<_>>(),
        ["w-006"]
    );

    // Single-work target: URL → parse → fetch the normalized meta.
    let single = registry
        .parse_url("mock://work/w-001")
        .await
        .expect("work URL parses through the registry");
    let TargetRef::Work { work_id } = &single.reference else {
        panic!(
            "single-work target carries a work ref, got {:?}",
            single.reference
        );
    };
    let meta = adapter
        .fetch_work_meta(work_id, None)
        .await
        .expect("work meta fetches through the contract");
    assert_eq!(meta.work_type, WorkType::Video);
    assert_eq!(meta.title.as_deref(), Some("示例视频作品"));
    assert_eq!(meta.media.len(), 2);
}
