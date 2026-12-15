//! Platform plugin layer — the engine's only extension point (AGENTS.md)
//! and the PlatformAdapter bounded context's module root (context map).
//!
//! # 新平台接入轨 (the new-platform on-rail)
//!
//! Integrating a platform touches **one** context only — this one
//! (FR-PL-06; context map's extension commitment):
//!
//! 1. create `platform/<name>/` implementing [`PlatformAdapter`] below:
//!    URL parsing, API client, metadata normalization, signing when
//!    needed (salts come from `sign_config.toml`, never hardcoded);
//! 2. register it — the [`AdapterRegistry`] in this file is the *only*
//!    existing file a new platform is allowed to touch;
//! 3. pass the adapter contract suite (`tests/platform_contract.rs`):
//!    fixed fixture inputs must produce the standard
//!    [`WorkMeta`]/[`PageBatch`]/[`FollowingBatch`]/[`AdapterError`]
//!    outputs.
//!
//! Scheduling, acquisition, library, account, and the UI stay untouched
//! (FR-PL-06-A2): platform differences surface exclusively through each
//! adapter's [`CapabilityFlags`] declaration, which the UI trims its
//! options against.

pub mod contract;
pub mod douyin;
pub mod kuaishou;
pub mod tiktok;
pub mod wechat;
pub mod xiaohongshu;

pub use contract::{
    AdapterError, AdapterSession, AuditPayload, AuthorId, AuthorMeta, AuthorProfile,
    CapabilityFlags, DeferredCategory, FollowedAuthor, FollowingBatch, ListId, ListRequest,
    ListingRef, ListingVariant, MediaKind, MediaResource, PageBatch, PageCursor, ParsedTarget,
    PlatformId, ShortLinkFailure, TargetKind, TargetKindFlags, TargetRef, WorkId, WorkMeta,
    WorkType,
};

use async_trait::async_trait;

/// The platform adapter (平台适配器, UL #18): the anti-corruption
/// boundary that shields platform differences from the core engine —
/// URL parsing, API access, signing, and metadata normalization live
/// behind it, and only platform-neutral contract types cross out.
///
/// Implementations are stateless (context map: no adapter-owned storage;
/// signing parameters read `sign_config.toml`), `Send + Sync` so one
/// instance serves every tokio task, and receive sessions per call from
/// the Identity context — an adapter never holds Cookie storage (UL #4).
#[async_trait]
pub trait PlatformAdapter: Send + Sync {
    /// The platform this adapter serves.
    fn platform(&self) -> PlatformId;

    /// The capability declaration; the UI trims target options against
    /// it, so no platform branch ever appears in UI code.
    fn capabilities(&self) -> &CapabilityFlags;

    /// Whether this adapter claims the URL — the cheap check (scheme or
    /// host) the registry routes by. Claiming implies `parse_url` accepts
    /// the URL or explains why not.
    fn can_parse(&self, url: &str) -> bool;

    /// Parses a supported URL into a normalized target — the identity
    /// half of a download target (UL #5). Short links that need a network
    /// round-trip to resolve may await inside.
    async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError>;

    /// Collects one work's normalized metadata (采集 — the fetch half of
    /// the pipeline: metadata and play addresses; writing bytes to disk
    /// is the download half, further down the pipeline).
    async fn fetch_work_meta(
        &self,
        work_id: &WorkId,
        session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError>;

    /// Collects one page of a listing target (翻页采集). `cursor` is
    /// `None` for the first page and the previous batch's `next_cursor`
    /// afterwards; a `None` in the returned batch marks the listing's
    /// end.
    async fn list_page(
        &self,
        target: &ListRequest,
        cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError>;

    /// Collects one page of the logged-in account's **following
    /// listing** (T 3.5, FR-DL-07 / J7 step 1): the followed authors'
    /// card data plus the continuation token. This is the selection
    /// flow's own surface — it never feeds the works pipeline; its
    /// consumer is the J7 selection dialog and the expansion that
    /// turns checked authors into `author_posts` tasks.
    ///
    /// Unlike [`Self::list_page`], there is no request to route: the
    /// listing is always *the session's own* following list — the
    /// session the caller supplies (per-call, UL #4) is the identity.
    /// A session-less call is therefore a login failure, not an
    /// anonymous shape: implementations answer
    /// [`AdapterError::LoginExpired`] up front.
    ///
    /// The **default refuses** ([`AdapterError::UnsupportedLink`]):
    /// the method is the capability `supports_following_selection`'s
    /// execution half — a platform that does not declare the kind has
    /// no following lane, and the refusal keeps every existing adapter
    /// (and the skeleton platforms) honest without each implementing
    /// a stub. Declaring adapters (`douyin`, the dev fixture) override
    /// it.
    async fn list_following(
        &self,
        cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<FollowingBatch, AdapterError> {
        // The parameters are the overriding implementations' business;
        // the default touches neither (the refusal is unconditional).
        let _ = (cursor, session);
        Err(AdapterError::UnsupportedLink {
            url: "following_selection".to_owned(),
        })
    }

    /// Probes whether a listing target is visible to this client (T 2.2
    /// 可见性探测, J2-E2): `Ok(())` — collectable — or the standard
    /// refusal, [`AdapterError::TargetNotPublic`] chief among them (the
    /// creation path intercepts: a non-public list never becomes a task,
    /// 不可见模式置灰且说明原因).
    ///
    /// The default probe asks for the listing's first page: a listing
    /// that answers a page — even an empty one — is visible; a refusal
    /// passes through with its own standard code
    /// ([`AdapterError::LoginExpired`] when the listing needs a session
    /// the caller did not supply). Adapters with a cheaper
    /// visibility-only endpoint (a profile-tab check, say) override
    /// this; the default keeps every simple adapter honest with one
    /// round-trip.
    ///
    /// Sessions follow the per-call rule ([`AdapterSession`]): the
    /// probe is the *creation-time* gate (J2 step 2), so the public
    /// listing path probes without one — `author_*` kinds never require
    /// a login on platforms that declare them public-capable.
    async fn probe_visibility(
        &self,
        target: &ListRequest,
        session: Option<&AdapterSession>,
    ) -> Result<(), AdapterError> {
        self.list_page(target, None, session).await.map(|_| ())
    }

    /// Collects one author's profile (T 2.6, J2 step 1's 作者信息卡:
    /// 头像/昵称/简介) — the J2 probe path's best-effort side answer.
    /// The default derives it from the author's posts listing first
    /// page: an author with any public work answers
    /// nickname/avatar/bio there (the entry's [`AuthorMeta`] — douyin's
    /// aweme author object carries the bio as `signature`, surfaced
    /// since T 2.7). An author whose listing answers empty (no public
    /// works, or the page's author info missing) is
    /// [`AdapterError::TargetNotFound`]: the probe maps that to
    /// "no profile" and the card falls back to the reference id, never
    /// failing the mode probes it rides beside.
    ///
    /// **The J2 probe does not call this on the happy path** (T 2.7's
    /// reuse fix, 挂账 5): `probe_modes` already fetched the posts first
    /// page for the posts tab's visibility answer, so it derives the
    /// profile from that one page directly — this method is the
    /// fallback (the posts page refused or the platform declares no
    /// posts) and the standalone entry for any future non-probe caller.
    ///
    /// Sessions follow the per-call rule: the J2 probe is the
    /// creation-time gate on the public path, so this is called without
    /// one.
    async fn fetch_author_profile(
        &self,
        author_id: &AuthorId,
        session: Option<&AdapterSession>,
    ) -> Result<AuthorProfile, AdapterError> {
        let request = ListRequest::author(TargetKind::AuthorPosts, author_id.clone());
        let batch = self.list_page(&request, None, session).await?;
        let Some(first) = batch.items.first() else {
            // An empty first page carries no author to derive from. The
            // author id rides the work_id slot (the closest
            // "named thing not found" shape); the probe path maps every
            // profile failure to "no profile", so this never crosses to
            // the UI — the card falls back to the reference id.
            return Err(AdapterError::TargetNotFound {
                platform: self.platform(),
                work_id: WorkId::new(author_id.as_str()),
            });
        };
        Ok(AuthorProfile {
            author_id: first.author.author_id.clone(),
            nickname: first.author.nickname.clone(),
            avatar_url: first.author.avatar_url.clone(),
            bio: first.author.bio.clone(),
        })
    }
}

/// The adapter registry — the single existing file a new platform's
/// integration touches (on-rail step 2 above).
///
/// Holds every registered [`PlatformAdapter`] and routes either by URL
/// claim (registration order is the precedence order) or by platform id.
/// The pipeline and the UI resolve platforms only through it. Douyin,
/// TikTok, and WeChat are skeleton modules until their adapters land —
/// douyin in Phase 1 (T 1.3/T 1.4), TikTok and WeChat in Phase 5
/// (FR-PL-02/03) — nothing is registered yet; the first real adapter
/// adds its `register` call in the wiring that builds the app's registry.
#[derive(Default)]
pub struct AdapterRegistry {
    adapters: Vec<Box<dyn PlatformAdapter>>,
}

impl AdapterRegistry {
    /// An empty registry; adapters join in wiring order.
    pub fn new() -> Self {
        Self {
            adapters: Vec::new(),
        }
    }

    /// Registers an adapter for its platform. Panics if the platform id
    /// is already taken: two adapters for one platform is a wiring bug
    /// that must fail fast at startup, not a runtime condition.
    pub fn register(&mut self, adapter: Box<dyn PlatformAdapter>) {
        let platform = adapter.platform();
        assert!(
            self.get(platform).is_none(),
            "duplicate platform adapter registration for {platform}"
        );
        self.adapters.push(adapter);
    }

    /// The adapter claiming this URL, first in registration order.
    pub fn find_by_url(&self, url: &str) -> Option<&dyn PlatformAdapter> {
        self.adapters
            .iter()
            .find(|adapter| adapter.can_parse(url))
            .map(|adapter| &**adapter)
    }

    /// The adapter serving a platform id.
    pub fn get(&self, platform: PlatformId) -> Option<&dyn PlatformAdapter> {
        self.adapters
            .iter()
            .find(|adapter| adapter.platform() == platform)
            .map(|adapter| &**adapter)
    }

    /// The adapter serving a platform *name* — the persisted spelling of
    /// a [`PlatformId`] (task-model rows and library entries store
    /// platform as text; T 2.1's retry path resolves them back to their
    /// adapter through this lookup).
    pub fn find(&self, platform: &str) -> Option<&dyn PlatformAdapter> {
        self.adapters
            .iter()
            .find(|adapter| adapter.platform().as_str() == platform)
            .map(|adapter| &**adapter)
    }

    /// Routes a pasted URL to its adapter and parses it — the smart
    /// bar's input-validation entry. [`AdapterError::UnsupportedLink`]
    /// carries the input when no registered adapter claims it.
    pub async fn parse_url(&self, url: &str) -> Result<ParsedTarget, AdapterError> {
        match self.find_by_url(url) {
            Some(adapter) => adapter.parse_url(url).await,
            None => Err(AdapterError::UnsupportedLink {
                url: url.to_owned(),
            }),
        }
    }

    /// The capability declaration of a platform, for UI option
    /// trimming.
    pub fn capabilities(&self, platform: PlatformId) -> Option<&CapabilityFlags> {
        self.get(platform).map(|adapter| adapter.capabilities())
    }

    /// Every registered platform, in registration order.
    pub fn platforms(&self) -> impl Iterator<Item = PlatformId> + '_ {
        self.adapters.iter().map(|adapter| adapter.platform())
    }

    /// The number of registered adapters.
    pub fn len(&self) -> usize {
        self.adapters.len()
    }

    /// Whether no adapter is registered.
    pub fn is_empty(&self) -> bool {
        self.adapters.is_empty()
    }
}
