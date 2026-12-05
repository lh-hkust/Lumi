//! Platform-agnostic contract types crossing the adapter boundary.
//!
//! These shapes are the anti-corruption layer's vocabulary (context map:
//! Acquisition → PlatformAdapter, 防腐层): adapters normalize platform
//! payloads into them, and no platform semantic — response structs, raw
//! error codes, URL formats — crosses back out for interpretation. The
//! one raw thing that does cross is audit data, not semantics: a
//! [`WorkMeta`]'s `raw_json` carries the raw platform response as an
//! opaque payload for retention. The core contexts (acquisition,
//! library, UI) know a platform only through [`PlatformId`] and the
//! values below.
//!
//! Terms follow the ubiquitous language: Work 作品, Author 作者, target
//! kinds (`single_work` / `author_posts` / …), page 翻页.

use std::fmt;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Platform and identity
// ---------------------------------------------------------------------------

/// A platform's stable identifier (UL #18), e.g. `douyin` / `tiktok` /
/// `wechat`. Together with a [`WorkId`] it uniquely identifies a work
/// (UL #1). Adapters declare theirs as a compile-time constant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PlatformId(&'static str);

impl PlatformId {
    /// Wraps a static platform identifier string.
    pub const fn new(id: &'static str) -> Self {
        Self(id)
    }

    /// The identifier as a static string (storage keys, IPC, logs).
    pub const fn as_str(self) -> &'static str {
        self.0
    }
}

impl fmt::Display for PlatformId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// A platform-side work identifier (UL #1): unique only within its
/// platform, so the pair `(platform, work_id)` is the global key of a
/// work.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct WorkId(String);

impl WorkId {
    /// Wraps the platform's work id string.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The platform-side id string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A platform-side author identifier (UL #2; douyin: sec_uid).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AuthorId(String);

impl AuthorId {
    /// Wraps the platform's author id string.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The platform-side id string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

// IPC-shaped (the J2 probe's answer carries the author profile whole);
// one direction only — the renderer never sends one back.
impl serde::Serialize for AuthorId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl fmt::Display for AuthorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

// ---------------------------------------------------------------------------
// Target kinds (UL #5)
// ---------------------------------------------------------------------------

/// What a download target points at (UL #5 目标种类): one work, or one
/// of the platform-side lists. The `code()` strings are the stable
/// storage/IPC identifiers — the ubiquitous language's spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TargetKind {
    /// 单个作品 — one work (video, image gallery, or single image).
    SingleWork,
    /// 某作者的作品列表.
    AuthorPosts,
    /// 某作者公开的点赞列表.
    AuthorLikes,
    /// 某作者公开的收藏夹列表.
    AuthorCollections,
    /// 登录账号自己的点赞列表.
    MyLikes,
    /// 登录账号自己的收藏夹列表.
    MyCollections,
    /// 登录账号关注作者的作品选集.
    FollowingSelection,
}

impl TargetKind {
    /// Every target kind, in declaration order.
    pub const ALL: [TargetKind; 7] = [
        TargetKind::SingleWork,
        TargetKind::AuthorPosts,
        TargetKind::AuthorLikes,
        TargetKind::AuthorCollections,
        TargetKind::MyLikes,
        TargetKind::MyCollections,
        TargetKind::FollowingSelection,
    ];

    /// The stable snake_case code (`single_work`, `author_posts`, …).
    pub fn code(self) -> &'static str {
        match self {
            TargetKind::SingleWork => "single_work",
            TargetKind::AuthorPosts => "author_posts",
            TargetKind::AuthorLikes => "author_likes",
            TargetKind::AuthorCollections => "author_collections",
            TargetKind::MyLikes => "my_likes",
            TargetKind::MyCollections => "my_collections",
            TargetKind::FollowingSelection => "following_selection",
        }
    }

    /// The kind for a stable code — the decode side of [`Self::code`],
    /// used by the J2 creation IPC (T 2.6) to map the mode tab the
    /// renderer selected back onto the kind the task row stores. `None`
    /// for any other spelling.
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "single_work" => Some(TargetKind::SingleWork),
            "author_posts" => Some(TargetKind::AuthorPosts),
            "author_likes" => Some(TargetKind::AuthorLikes),
            "author_collections" => Some(TargetKind::AuthorCollections),
            "my_likes" => Some(TargetKind::MyLikes),
            "my_collections" => Some(TargetKind::MyCollections),
            "following_selection" => Some(TargetKind::FollowingSelection),
            _ => None,
        }
    }

    /// Whether the kind pages through a listing (everything but
    /// [`SingleWork`](TargetKind::SingleWork)).
    pub fn is_list_kind(self) -> bool {
        !matches!(self, TargetKind::SingleWork)
    }

    /// Whether the kind refers to another author's list
    /// (`author_posts`/`author_likes`/`author_collections`).
    pub fn is_author_kind(self) -> bool {
        matches!(
            self,
            TargetKind::AuthorPosts | TargetKind::AuthorLikes | TargetKind::AuthorCollections
        )
    }

    /// Whether the kind is bound to the logged-in account's own session
    /// (`my_likes`/`my_collections`/`following_selection`) — no URL
    /// derives these; the UI offers them as selections.
    pub fn is_account_kind(self) -> bool {
        matches!(
            self,
            TargetKind::MyLikes | TargetKind::MyCollections | TargetKind::FollowingSelection
        )
    }
}

impl fmt::Display for TargetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A small set of [`TargetKind`]s — the `requires_login_for` half of a
/// [`CapabilityFlags`] declaration. Backed by one bit per kind (up to 8
/// kinds fit; widening the backing integer is a contract change that
/// ships with a new kind).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TargetKindFlags(u8);

impl TargetKindFlags {
    /// The empty set.
    pub const EMPTY: Self = Self(0);

    /// The bit backing one kind.
    const fn bit(kind: TargetKind) -> u8 {
        1 << (kind as u8)
    }

    /// Builder insert: `TargetKindFlags::EMPTY.with(kind_a).with(kind_b)`.
    pub const fn with(self, kind: TargetKind) -> Self {
        Self(self.0 | Self::bit(kind))
    }

    /// Whether the set holds this kind.
    pub const fn contains(self, kind: TargetKind) -> bool {
        self.0 & Self::bit(kind) != 0
    }

    /// Whether the set holds no kind.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

// ---------------------------------------------------------------------------
// Capability declaration
// ---------------------------------------------------------------------------

/// A platform adapter's capability declaration — how platform differences
/// surface (context map: 新平台接入轨). The UI trims its target options
/// against these flags (FR-PL-02-A2 / FR-PL-03-A2: an undeclared kind
/// never shows its mode entry), so no platform branch ever appears in
/// core or UI code. Flag names follow the context map
/// (`supports_likes`, `supports_collections`, `requires_login_for`, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CapabilityFlags {
    /// Single-work acquisition (`single_work`).
    pub supports_single_work: bool,
    /// Author posts listing (`author_posts`).
    pub supports_author_posts: bool,
    /// Author public likes listing (`author_likes`).
    pub supports_likes: bool,
    /// Author public collections listing (`author_collections`).
    pub supports_collections: bool,
    /// The logged-in account's own likes (`my_likes`).
    pub supports_my_likes: bool,
    /// The logged-in account's own collections (`my_collections`).
    pub supports_my_collections: bool,
    /// The logged-in account's followed-author selection
    /// (`following_selection`).
    pub supports_following_selection: bool,
    /// Which target kinds require a logged-in session on this platform
    /// (`requires_login_for` in the context map) — adapter-declared, so
    /// it varies per platform (e.g. one platform may gate even author
    /// collections behind a login). The pipeline refuses to start such
    /// targets without a session; the UI offers the re-login CTA.
    pub requires_login_for: TargetKindFlags,
}

impl CapabilityFlags {
    /// Whether this platform supports the target kind — the single
    /// lookup the UI and the pipeline trim options against.
    pub fn supports(&self, kind: TargetKind) -> bool {
        match kind {
            TargetKind::SingleWork => self.supports_single_work,
            TargetKind::AuthorPosts => self.supports_author_posts,
            TargetKind::AuthorLikes => self.supports_likes,
            TargetKind::AuthorCollections => self.supports_collections,
            TargetKind::MyLikes => self.supports_my_likes,
            TargetKind::MyCollections => self.supports_my_collections,
            TargetKind::FollowingSelection => self.supports_following_selection,
        }
    }

    /// Whether the kind requires a logged-in session on this platform.
    pub fn requires_login(&self, kind: TargetKind) -> bool {
        self.requires_login_for.contains(kind)
    }
}

// ---------------------------------------------------------------------------
// URL-parse results (UL #5 identity half)
// ---------------------------------------------------------------------------

/// The result of parsing a supported platform URL: target kind +
/// platform + identity reference — the platform-side half of UL #5's
/// download target (no timing, no options; those belong to the task).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTarget {
    /// Which platform's adapter claimed the URL.
    pub platform: PlatformId,
    /// What the URL points at.
    pub kind: TargetKind,
    /// The identity reference the URL carries.
    pub reference: TargetRef,
}

/// The identity reference carried by a parsed URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetRef {
    /// `single_work`: the work the URL points at.
    Work {
        /// The platform's work id.
        work_id: WorkId,
    },
    /// `author_posts` / `author_likes` / `author_collections`: the author
    /// whose list the URL points at (UL #2).
    Author {
        /// The author's platform-side id.
        author_id: AuthorId,
    },
    /// The J2 posts-semantics link variants (T 2.2, 合集/音乐页): a
    /// collection or music page — a works listing keyed by its own id.
    ///
    /// The parsed target's kind is `author_posts` (task-model §2
    /// expresses no variant target kinds; the classification is the
    /// posts pipeline — the phase-2 ruling "目标种类仍归 author_posts
    /// 语义的列出管线"). The variant rides the reference instead of the
    /// kind so the platform adapter routes to its own collection/music
    /// endpoint while the core engine and the item pipeline stay
    /// variant-blind: one listing walk, one item flow, no core-side
    /// variant branch (platform differences stay behind the
    /// anti-corruption layer).
    Listing {
        /// Which variant page the link named.
        variant: ListingVariant,
        /// The page's platform-side id (douyin: the mix/collection or
        /// music id the URL carried).
        list_id: ListId,
    },
    /// The account kinds (T 3.4, `my_likes` / `my_collections` /
    /// `following_selection`): the logged-in account itself is the
    /// identity — no URL derives these targets. The J3 entry selects
    /// the kind, and the task row's `account_id` binding (FR-AC-07)
    /// is the reference the executor's session gate keys on: the
    /// account whose session the listing walks as. Constructed by the
    /// creation flow from the account's record — a URL parse never
    /// produces this reference.
    Account,
}

/// Which J2 posts-semantics link variant a reference keys (T 2.2): the
/// collection (合集) and music-page (音乐页) shapes the douyin parser
/// recognizes. Adapter routing data — which endpoint the listing walks.
/// The stable codes match the M1 [`DeferredCategory`] spellings those
/// shapes carried while they were deferred (the M1 "批量版本支持" moment
/// has arrived); the two enums stay separate because their meanings
/// differ: `DeferredCategory` names a *refusal* (recognized but
/// unsupported in this version), this names a *supported* variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListingVariant {
    /// A collection/playlist page (合集; douyin: `collection`/`mix` id).
    Collection,
    /// A music page (音乐页; douyin: music id).
    MusicPage,
}

impl ListingVariant {
    /// The stable snake_case code (`collection`, `music_page`).
    pub fn code(self) -> &'static str {
        match self {
            ListingVariant::Collection => "collection",
            ListingVariant::MusicPage => "music_page",
        }
    }

    /// The variant for a stable code; any other spelling is unknown.
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "collection" => Some(ListingVariant::Collection),
            "music_page" => Some(ListingVariant::MusicPage),
            _ => None,
        }
    }
}

impl fmt::Display for ListingVariant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// A platform-side listing id for the J2 link variants (T 2.2): a
/// collection (合集) or music (音乐页) page's own id. Distinct from
/// [`AuthorId`] (UL #2) on purpose — the page lists works through the
/// posts pipeline but is keyed by its own identity, and conflating the
/// two would let a list id masquerade as an author wherever an
/// `AuthorId` is expected.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ListId(String);

impl ListId {
    /// Wraps the platform's listing id string.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// The platform-side id string.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ListId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl ParsedTarget {
    /// The listing request this URL-derived target maps to; `None` for
    /// `single_work`, which goes to `fetch_work_meta` instead of
    /// `list_page`.
    pub fn as_list_request(&self) -> Option<ListRequest> {
        match (&self.kind, &self.reference) {
            (kind, TargetRef::Author { author_id }) if kind.is_list_kind() => {
                Some(ListRequest::author(*kind, author_id.clone()))
            }
            (kind, TargetRef::Listing { variant, list_id }) if kind.is_list_kind() => {
                Some(ListRequest::variant(*kind, *variant, list_id.clone()))
            }
            // The account kinds (T 3.4): the listing bound to the
            // logged-in account — the session the caller supplies is
            // the identity.
            (kind, TargetRef::Account) if kind.is_list_kind() => Some(ListRequest::account(*kind)),
            _ => None,
        }
    }

    /// The same target with a substituted kind — the J2 creation flow's
    /// tool (T 2.2): a homepage link parses `author_posts`, and the
    /// mode tab the user selected (作品/点赞/收藏) substitutes the
    /// matching list kind onto the parsed identity before task
    /// creation. The reference is kept verbatim; the caller picks a
    /// kind compatible with it (an author reference with an author
    /// list kind, a variant reference with `author_posts`).
    pub fn with_kind(&self, kind: TargetKind) -> Self {
        Self {
            platform: self.platform,
            kind,
            reference: self.reference.clone(),
        }
    }
}

/// A normalized listing request for `PlatformAdapter::list_page`: built
/// from a [`ParsedTarget`] (author targets) or directly from a "my-*"
/// selection (account targets, which have no URL — the account is
/// whichever session the caller supplies).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListRequest {
    /// Which listing to page; always a list kind
    /// ([`TargetKind::is_list_kind`]).
    pub kind: TargetKind,
    /// The author whose list is paged (`author_*` kinds).
    pub author_id: Option<AuthorId>,
    /// The J2 posts-semantics link variant (T 2.2, 合集/音乐页): which
    /// collection/music page the listing walks and its id — present
    /// *instead of* `author_id` for variant requests. Adapter routing
    /// data: the core engine never matches on it (one variant-blind
    /// posts pipeline).
    pub variant: Option<ListingRef>,
}

/// One J2 posts-semantics variant listing (T 2.2): the variant and the
/// page id it keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListingRef {
    /// Which variant page the listing walks.
    pub variant: ListingVariant,
    /// The page's platform-side id.
    pub list_id: ListId,
}

impl ListRequest {
    /// A listing owned by an author (`author_posts` / `author_likes` /
    /// `author_collections`).
    pub fn author(kind: TargetKind, author_id: AuthorId) -> Self {
        Self {
            kind,
            author_id: Some(author_id),
            variant: None,
        }
    }

    /// A J2 posts-semantics variant listing (T 2.2, 合集/音乐页): a
    /// collection or music page's works. The kind is the posts
    /// semantics (`author_posts`).
    pub fn variant(kind: TargetKind, variant: ListingVariant, list_id: ListId) -> Self {
        Self {
            kind,
            author_id: None,
            variant: Some(ListingRef { variant, list_id }),
        }
    }

    /// A listing bound to the logged-in account (`my_likes` /
    /// `my_collections` / `following_selection`).
    pub fn account(kind: TargetKind) -> Self {
        Self {
            kind,
            author_id: None,
            variant: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Normalized work metadata (采集 output)
// ---------------------------------------------------------------------------

/// Normalized metadata for one work (作品, UL #1) — what an adapter
/// returns after collecting a platform payload. Platform-neutral: no
/// platform semantic survives the normalization — the only raw bytes
/// that cross are the audit-only [`raw_json`](WorkMeta::raw_json)
/// payload, retained opaquely and never interpreted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkMeta {
    /// The platform this work lives on.
    pub platform: PlatformId,
    /// The work's platform-side id.
    pub work_id: WorkId,
    /// The content shape.
    pub work_type: WorkType,
    /// The author (作者, UL #2).
    pub author: AuthorMeta,
    /// The work's title, when the platform names it.
    pub title: Option<String>,
    /// The work's description text, when present.
    pub description: Option<String>,
    /// Cover image URL (下载配置: 封面 switch).
    pub cover_url: Option<String>,
    /// Unix-epoch seconds of publication, when the platform reports it.
    pub published_at: Option<i64>,
    /// The downloadable resources in work order: the main video stream,
    /// the gallery's images in order, the music track — whatever the
    /// platform exposes (下载配置: 视频/音乐 switches).
    pub media: Vec<MediaResource>,
    /// The audit-only raw platform response (原始 JSON 留存审计), exactly
    /// as the adapter received it after the adapter redacted sensitive
    /// fields — Cookie/Token fragments never enter this payload.
    /// Opaque to every consumer: never inspected, never rendered
    /// (redacted `Debug`), never part of any decision; the library
    /// stores it alongside the entry for auditing (domain model:
    /// LibraryEntry 元数据含原始 JSON). `None` when the adapter has
    /// nothing to retain.
    pub raw_json: Option<AuditPayload>,
}

/// The audit-only raw payload of a [`WorkMeta`] (原始 JSON): the platform
/// response text an adapter retains for auditing, exactly as received
/// after the adapter redacted sensitive fields.
///
/// Audit data, not business data — the anti-corruption layer keeps
/// platform *semantics* out of the core; raw bytes cross as opaque
/// retention, never for interpretation. Like [`AdapterSession`] it
/// cannot leak through formatting: `Debug` renders a redacted marker,
/// so no payload body reaches a log sink through this type.
#[derive(Clone, PartialEq, Eq)]
pub struct AuditPayload(String);

impl AuditPayload {
    /// Wraps the redacted raw response text.
    pub fn new(payload: impl Into<String>) -> Self {
        Self(payload.into())
    }

    /// The retained text — for audit storage only.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

// Audit payloads must not render.
impl fmt::Debug for AuditPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AuditPayload([redacted])")
    }
}

/// The content shape of a work (UL #1: 视频/图集/图片). Adapters
/// normalize: exactly one image is [`Image`], two or more an
/// [`ImageGallery`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkType {
    /// A single video.
    Video,
    /// An ordered set of two or more images (图集).
    ImageGallery,
    /// Exactly one image.
    Image,
}

impl WorkType {
    /// The stable storage/IPC code.
    pub fn code(self) -> &'static str {
        match self {
            WorkType::Video => "video",
            WorkType::ImageGallery => "image_gallery",
            WorkType::Image => "image",
        }
    }
}

/// The author of a work (作者, UL #2), normalized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorMeta {
    /// The author's platform-side id (douyin: sec_uid).
    pub author_id: AuthorId,
    /// Display name at collection time.
    pub nickname: String,
    /// Avatar URL (下载配置: 头像 switch).
    pub avatar_url: Option<String>,
    /// The author's bio (作者信息卡: 简介), when the platform's work
    /// entries carry one (douyin: the aweme author object's
    /// `signature`). T 2.7 (挂账 4): the J2 probe's profile derivation
    /// surfaces this — a bio is not a work's own metadata (the library
    /// never stores it), it rides the author block for the profile
    /// projections.
    pub bio: Option<String>,
}

/// An author's profile (T 2.6, J2 step 1): the author info card's data
/// — 头像/昵称/简介 — collected once at the J2 creation path's probe
/// (best-effort beside the mode probes; never persisted, like the rest
/// of the probe answer). The per-work [`AuthorMeta`] stays the listing
/// pipeline's own shape; this is the profile the card renders from.
///
/// T 3.5 reuses the shape as the following listing's entry data: one
/// followed author's card is the same 头像/昵称/简介 triple (J7 step 1),
/// carried by [`FollowedAuthor`] — the selection dialog's grid renders
/// from this, not from a work's author block.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AuthorProfile {
    /// The author's platform-side id (douyin: sec_uid).
    pub author_id: AuthorId,
    /// Display name.
    pub nickname: String,
    /// Avatar URL (作者信息卡: 头像), when the platform reports one.
    pub avatar_url: Option<String>,
    /// The author's bio (作者信息卡: 简介), when the platform reports
    /// one.
    pub bio: Option<String>,
}

/// One downloadable resource inside a [`WorkMeta`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaResource {
    /// Which stream this is.
    pub kind: MediaKind,
    /// The platform-supplied URL to fetch.
    pub url: String,
    /// The platform's quality label ("1080p"), when reported.
    pub quality: Option<String>,
    /// 1-based position inside the work — gallery image no. N, or 1 for
    /// the work's primary video/music stream. `None` when the platform
    /// does not order it.
    pub position: Option<u32>,
    /// Whether this address serves a watermarked stream (FR-DL-10):
    /// adapters prefer unwatermarked addresses; when only a watermarked
    /// address exists, the work still collects with this flag true, and
    /// the pipeline records the watermark mark in the library entry's
    /// metadata. Covers, avatars, and music are never watermarked.
    pub watermarked: bool,
}

/// The kind of a media stream (下载配置 switches: 视频/音乐).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// The video stream.
    Video,
    /// One gallery image.
    Image,
    /// The music/audio track.
    Audio,
}

impl MediaKind {
    /// The stable storage/IPC code.
    pub fn code(self) -> &'static str {
        match self {
            MediaKind::Video => "video",
            MediaKind::Image => "image",
            MediaKind::Audio => "audio",
        }
    }
}

// ---------------------------------------------------------------------------
// Paged listing (翻页采集)
// ---------------------------------------------------------------------------

/// One page of a listing: normalized works in the platform's listing
/// order plus the continuation token, if any.
///
/// # Ordering caliber (口径, T 2.2 / task-model §2)
///
/// The listing order is the adapter's guarantee and the engine's
/// contract — the engine preserves it verbatim (discovery order = item
/// order) and never re-sorts:
///
/// * `author_posts` (and the collection/music variants): by
///   `publish_time` descending (newest work first);
/// * `author_likes` / `author_collections` (and the future `my_*` kinds):
///   by the *behavior* time descending (点赞/收藏时间, newest behavior
///   first) — the platform's own listing clock, not publish time.
///
/// The cursor pages that order; a caller walking pages therefore walks
/// the caliber's timeline, which is what the T 2.5 incremental cursors
/// (水位线 for posts, 早停 for likes/collections) build on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageBatch {
    /// This page's works, in listing order.
    pub items: Vec<WorkMeta>,
    /// Pass back to the next `list_page` call to continue the listing;
    /// `None` marks the listing's end. Opaque to every context except
    /// the adapter that produced it.
    pub next_cursor: Option<PageCursor>,
}

/// An opaque paging continuation token produced and consumed by the
/// same adapter. Never persisted: it only lives within one listing walk
/// — the cross-run "which works are new" state is the incremental
/// cursor (UL #11), owned by the acquisition context, not this.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageCursor(String);

impl PageCursor {
    /// Wraps an adapter-produced continuation token.
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// The token string, for the owning adapter's next call.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

// ---------------------------------------------------------------------------
// The following listing (T 3.5, J7 step 1)
// ---------------------------------------------------------------------------

/// One followed author in the logged-in account's following listing
/// (T 3.5, FR-DL-07 / J7 step 1): the author's card data — 头像/昵称/简介,
/// the [`AuthorProfile`] shape the selection grid renders from — plus
/// the **canonical posts link** the expansion's `author_posts` tasks
/// store.
///
/// The link is the adapter's own round-trip spelling: the URL this
/// entry carries must parse back (through the same adapter's
/// `parse_url`) into an `author_posts` target for the entry's author —
/// the expansion (J7 step 4) creates one task per checked author by
/// parsing exactly this URL, so the adapter, not the core and not the
/// renderer, owns how a followed author's works listing is addressed
/// (the anti-corruption rule: no platform URL grammar crosses the
/// boundary as knowledge).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FollowedAuthor {
    /// The author's card data (头像/昵称/简介).
    pub profile: AuthorProfile,
    /// The canonical link to the author's posts listing — the
    /// `author_posts` task the expansion creates for this author
    /// stores and re-parses this URL.
    pub posts_url: String,
}

/// One page of the logged-in account's following listing (T 3.5, J7
/// step 1): the followed authors plus the continuation token, if any.
///
/// Distinct from [`PageBatch`] on purpose: the following listing
/// enumerates *authors*, not works — it never feeds the item pipeline;
/// its consumer is the selection dialog (J7 step 3's 勾选集) and the
/// expansion that turns checked authors into `author_posts` tasks. The
/// page lives only inside the selection flow: the cursor is never
/// persisted (the cross-run state of an expanded task belongs to the
/// task, not to the listing that discovered it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowingBatch {
    /// This page's followed authors, in the platform's listing order.
    pub authors: Vec<FollowedAuthor>,
    /// Pass back to the next `list_following` call to continue the
    /// listing; `None` marks the end. Opaque to every context except
    /// the adapter that produced it.
    pub next_cursor: Option<PageCursor>,
}

// ---------------------------------------------------------------------------
// Parse-side link conditions (T 1.3)
// ---------------------------------------------------------------------------

/// Why a share short link could not be expanded to its target URL (短链展开
/// 失败原因, T 1.3): the sub-cause [`AdapterError::ShortLinkUnresolved`]
/// carries, so the smart bar's inline hint (J1-E1) can name the failure
/// instead of degrading every expansion problem to a network error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortLinkFailure {
    /// A transport-level failure (网络错): connection refused/reset, DNS,
    /// timeout — the only retryable cause, like `AdapterError::Network`.
    Network,
    /// The first hop answered without a redirect (非 302): a share short
    /// link must redirect, so a direct 200/404/… answer marks a dead or
    /// non-share link.
    NotARedirect,
    /// A redirect hop carried no usable `Location` header (无 Location).
    MissingLocation,
    /// The redirect chain exceeded the expansion hop threshold (跳转循环).
    RedirectLoop,
}

/// The category of a link an adapter recognized with its id but cannot
/// offer as a download target in this version — the payload
/// [`AdapterError::DeferredTarget`] carries.
///
/// M1 口径 (T 1.3, phase-1 review ruling): the [`TargetKind`] vocabulary
/// (the seven kinds, UL #5) has no collection/music-page entry in M1 —
/// their full support lands in Phase 2 with the J2 batch variants. The
/// douyin parser still recognizes those link shapes and extracts their
/// ids, so this category lets the UI answer precisely ("合集收藏将在批量
/// 版本支持") instead of the generic 不支持的链接.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeferredCategory {
    /// A collection/playlist page (合集; douyin: `collection`/`mix` id).
    Collection,
    /// A music page (音乐页; douyin: music id).
    MusicPage,
}

impl DeferredCategory {
    /// The stable snake_case code (`collection`, `music_page`) — the i18n
    /// parameter for category-specific copy.
    pub fn code(self) -> &'static str {
        match self {
            DeferredCategory::Collection => "collection",
            DeferredCategory::MusicPage => "music_page",
        }
    }
}

// Log-side rendering only; user-facing copy comes from the i18n keys.
impl fmt::Display for DeferredCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

// ---------------------------------------------------------------------------
// Session supply (UL #4)
// ---------------------------------------------------------------------------

/// The anti-corruption view of a logged-in session (UL #4) as the
/// adapter contract sees it: the raw Cookie header value an adapter
/// attaches to platform requests.
///
/// Supplied by the Identity context per call (`provide_session`,
/// context map) — adapters never hold Cookie storage. The credential
/// cannot leak through formatting: `Debug` renders a redacted marker and
/// there is no `Display`, so no accidental Cookie plaintext can reach a
/// log sink through this type (AGENTS.md red line; the `redact` filter
/// stays the second line of defense).
#[derive(Clone)]
pub struct AdapterSession {
    cookies: String,
}

impl AdapterSession {
    /// Wraps a raw Cookie header value.
    pub fn new(cookie_header: impl Into<String>) -> Self {
        Self {
            cookies: cookie_header.into(),
        }
    }

    /// The raw Cookie header value — for attaching to a platform request
    /// only, never for logging.
    pub fn as_cookie_header(&self) -> &str {
        &self.cookies
    }
}

// Red line: the credential must not render.
impl fmt::Debug for AdapterSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AdapterSession([redacted])")
    }
}

// ---------------------------------------------------------------------------
// Standard adapter error (防腐层)
// ---------------------------------------------------------------------------

/// The anti-corruption standard error (防腐层标准错误枚举): every
/// platform failure an adapter reports is already translated into one of
/// these variants — no platform-native error type or raw code crosses
/// the boundary. The variant set mirrors the interaction spec's error
/// table; disk-side failures (`DiskFull`/`DiskError`) are deliberately
/// absent: they never originate inside a platform adapter. T 1.3 adds
/// the parse-side pair `ShortLinkUnresolved`/`DeferredTarget` — link
/// conditions the smart bar surfaces inline — as additive evolution of
/// this contract.
///
/// User-facing copy never comes from here: each variant carries a stable
/// snake_case [`code`](AdapterError::code) mapping one-to-one to the
/// i18n key `errors.<code>` (locale README convention); `Display` lines
/// are for logs only. Retry semantics follow the interaction spec:
/// ERR-01 marks Network/RateLimited/SignFailure auto-retryable; ERR-02
/// the rest final; ERR-04 LoginExpired stops the run and asks for a
/// re-login.
#[derive(Debug, thiserror::Error)]
pub enum AdapterError {
    /// A network-level failure reaching the platform (网络失败).
    #[error("network request to {platform} failed: {detail}")]
    Network {
        /// The platform being contacted.
        platform: PlatformId,
        /// Log-side technical detail; never shown to users.
        detail: String,
    },

    /// The platform rate-limited the request (风控限流) — automatic
    /// backoff applies (TSK-11/12), with the server's wait hint when it
    /// reports one.
    #[error("rate limited by {platform}; retry after {retry_after:?}")]
    RateLimited {
        /// The platform that applied the limit.
        platform: PlatformId,
        /// The server's suggested wait, when it reports one.
        retry_after: Option<Duration>,
    },

    /// The session is no longer valid (登录失效) — the run stops and the
    /// user is pointed to re-login (ERR-04); never silently retried.
    /// Which account it was is known to the caller that supplied the
    /// session, so the error carries no account reference.
    #[error("session for {platform} expired")]
    LoginExpired {
        /// The platform the session belongs to.
        platform: PlatformId,
    },

    /// The work is paid content (付费内容) — rejected for good: the
    /// compliance red line forbids touching paid content.
    #[error("{work_id} on {platform} is paid content")]
    PaidContent {
        /// The platform.
        platform: PlatformId,
        /// The work that was refused.
        work_id: WorkId,
    },

    /// The work is DRM-protected or otherwise restricted (DRM/受限) —
    /// same treatment as paid content.
    #[error("{work_id} on {platform} is DRM-protected content")]
    DrmContent {
        /// The platform.
        platform: PlatformId,
        /// The work that was refused.
        work_id: WorkId,
    },

    /// The list target is not public (目标不公开) — intercepted before
    /// task creation (J2-E2).
    #[error("{kind} listing on {platform} is not public")]
    TargetNotPublic {
        /// The platform.
        platform: PlatformId,
        /// The list kind that was refused.
        kind: TargetKind,
    },

    /// The work no longer exists (目标不存在) — rejected, no retry.
    #[error("{work_id} on {platform} does not exist")]
    TargetNotFound {
        /// The platform.
        platform: PlatformId,
        /// The work that was not found.
        work_id: WorkId,
    },

    /// No adapter supports the link (链接不支持) — input-time validation
    /// for the smart bar.
    #[error("unsupported link: {url}")]
    UnsupportedLink {
        /// The rejected input, echoed next to the inline hint.
        url: String,
    },

    /// A share short link was claimed but did not resolve to a target URL
    /// (短链展开失败, T 1.3): the 302 round-trip that expands it (douyin:
    /// `v.douyin.com/…` → work page) failed for a named
    /// [`reason`](ShortLinkFailure). ERR-01: retryable only when the
    /// transport failed; a dead link or a redirect loop never silently
    /// retries.
    #[error("short link {url} on {platform} did not resolve ({reason:?})")]
    ShortLinkUnresolved {
        /// The platform the short link belongs to.
        platform: PlatformId,
        /// The short link that failed, echoed next to the inline hint.
        url: String,
        /// The named sub-cause.
        reason: ShortLinkFailure,
    },

    /// The link was recognized and its id extracted, but it names a target
    /// this version does not support (已识别但本版本不支持的收藏目标, T 1.3 M1
    /// 口径): distinct from [`AdapterError::UnsupportedLink`] — recognition
    /// succeeded, so the UI can say precisely what was found and when its
    /// support lands (e.g. "合集收藏将在批量版本支持") instead of the generic
    /// 不支持的链接. Final: support arrives with a later version, never
    /// with a retry.
    #[error(
        "{category} target {target_id} on {platform} recognized but not supported in this version"
    )]
    DeferredTarget {
        /// The platform the link belongs to.
        platform: PlatformId,
        /// The recognized link, echoed next to the inline hint.
        url: String,
        /// What was recognized.
        category: DeferredCategory,
        /// The extracted id (douyin: collection/music id).
        target_id: String,
    },

    /// Signing a platform request failed (签名失败) — auto-retried;
    /// consecutive failures surface as feedback (telemetry default off).
    #[error("signing a {platform} request failed: {detail}")]
    SignFailure {
        /// The platform whose signing failed.
        platform: PlatformId,
        /// Log-side technical detail; never shown to users.
        detail: String,
    },
}

impl AdapterError {
    /// The stable, user-visible error code. The corresponding locale key
    /// is `errors.<code()>` — all-lowercase snake_case, per the key
    /// conventions in `src/locales/README.md` (e.g. `RateLimited` →
    /// `errors.rate_limited`); the `errors.*` keys themselves land with
    /// the first UI task that displays them (T 1.8).
    pub fn code(&self) -> &'static str {
        match self {
            AdapterError::Network { .. } => "network",
            AdapterError::RateLimited { .. } => "rate_limited",
            AdapterError::LoginExpired { .. } => "login_expired",
            AdapterError::PaidContent { .. } => "paid_content",
            AdapterError::DrmContent { .. } => "drm_content",
            AdapterError::TargetNotPublic { .. } => "target_not_public",
            AdapterError::TargetNotFound { .. } => "target_not_found",
            AdapterError::UnsupportedLink { .. } => "unsupported_link",
            AdapterError::ShortLinkUnresolved { .. } => "short_link_unresolved",
            AdapterError::DeferredTarget { .. } => "deferred_target",
            AdapterError::SignFailure { .. } => "sign_failure",
        }
    }

    /// ERR-01 grouping: Network / RateLimited / SignFailure are
    /// auto-retryable with backoff. Every other variant is final for
    /// the item it failed on (ERR-02), except `LoginExpired`, which
    /// stops the run and asks for a re-login (ERR-04). A short link
    /// that failed to expand retries only when the transport failed
    /// (`ShortLinkUnresolved` with `Network`); dead links and redirect
    /// loops are final.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            AdapterError::Network { .. }
                | AdapterError::RateLimited { .. }
                | AdapterError::SignFailure { .. }
                | AdapterError::ShortLinkUnresolved {
                    reason: ShortLinkFailure::Network,
                    ..
                }
        )
    }
}
