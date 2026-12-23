//! Douyin (抖音) platform adapter, including the native Rust sign engine.
//!
//! T 1.3 landed the URL parser ([`url`] module, FR-DL-01 识别): six link
//! shapes — share short links (302 expansion), videos, galleries (note),
//! user homepages, collections, music pages — recognized into
//! [`ParsedTarget`] targets or the standard adapter errors.
//!
//! T 1.4 lands work metadata collection ([`meta`] module, FR-DL-01 采集 +
//! FR-DL-10/11): the web detail endpoint first with the a_bogus/X-Bogus
//! chain (plus the Argus gate signature when a session carries a uifid
//! cookie), the X-Gorgon-signed App endpoint as the named fallback, paid
//! and DRM/restricted content refused on sight, watermark-first media
//! candidates, and the scrubbed detail response retained for audit.
//!
//! T 2.2 lands the paged listings ([`list`] module, FR-DL-02/03/04 + the
//! 合集/音乐页 variants): the three author listing calibers (posts /
//! likes / collections) and the variant listings over the same signed
//! web chain, the ordering calibers preserved, the J2-E2 visibility
//! signal translated to `TargetNotPublic`. Endpoint behaviors the
//! reference does not pin are ASSUMPTION-flagged in the [`list`] module
//! doc; acceptance is mock contract-driven (the delivery workflow's
//! rule), real chains verify at L5. No app wiring registers this
//! adapter yet — the M2 UI tasks (T 2.6) add the registration.
//!
//! T 3.5 lands the following listing ([`following`] module, FR-DL-07 /
//! J7): the logged-in account's followed authors, paged for the
//! selection dialog, each entry carrying the canonical posts link the
//! expansion's `author_posts` tasks store. The same ASSUMPTION rule —
//! the endpoint facts the reference does not pin are flagged in the
//! [`following`] module doc, acceptance is mock-driven, L5 verifies.
//!
//! T U.18a lands the page-bridge protocol skeleton ([`bridge`] module,
//! FR-DL-05/06/07 gate chain): the Douzy page-bridge protocol's data
//! half — the 14-path whitelist, the request/response faces with
//! SDK-param stripping, the int64-preserving body parse, the
//! Argus-vs-transient retry ladder, the seven-state error machine, and
//! the degrade-switch data plane. All offline, zero WebView, zero
//! callers — pure data and pure functions; the hidden window (T U.19)
//! and the endpoint routing (T U.18b/T U.20) wire onto it, and the
//! design (`phases/page-bridge-design.md` §4.5) drops the loopback
//! server and token the single-process red line forbids.
//!
//! T U.18b lands the routing seam (design §4.3): the
//! [`bridge::PageBridge`] port + the [`bridge::NoBridge`] default (the
//! `with_bridge` injection point) and the shared unsigned-request seam
//! inside [`meta::web_send_soft_refresh`] — every GATED or PLAIN web
//! request routes through the degrade matrix first
//! ([`meta::WebRoute`]); only a `Bridge` verdict (whitelisted path,
//! owner session, live window) leaves the current chain, and the
//! default NoBridge port answers every fact "no bridge", so production
//! behavior stays byte-identical until T U.19/T U.20 inject the
//! hidden-window client. The mock-driven route matrix suite
//! (`tests/douyin_bridge_route.rs`, design §5.2) pins every verdict row
//! offline.

pub mod api;
pub mod bridge;
pub mod following;
pub mod list;
pub mod meta;
pub mod sign;
pub mod url;

pub use api::ApiClientHooks;

pub use url::{recognize, RecognizedLink, UrlParser};

use std::sync::Arc;

use crate::platform::contract::{
    AdapterError, AdapterSession, CapabilityFlags, FollowingBatch, ListRequest, PageBatch,
    PageCursor, ParsedTarget, PlatformId, WorkId, WorkMeta,
};
use crate::platform::PlatformAdapter;
use async_trait::async_trait;

/// The douyin platform id (UL #18).
pub const PLATFORM: PlatformId = PlatformId::new("douyin");

/// The douyin adapter (T 1.3 — URL parsing; T 1.4 — work metadata; T 2.2
/// — paged listings; T 3.5 — the following listing; T U.18b — the
/// page-bridge routing seam). Parsing is stateless and IO-free except
/// short-link expansion; metadata collection and listings ride the same
/// injected client, and signing parameters belong to the sign engine's
/// `sign_config.toml`, never here.
pub struct DouyinAdapter {
    capabilities: CapabilityFlags,
    parser: UrlParser,
    /// The shared HTTP client — short-link expansion and both metadata
    /// chains ride the same one (redirects stay off; the App chain relies
    /// on that for its no-redirect rule, the parser for its hop budget).
    client: reqwest::Client,
    /// T U.18b (design §4.3): the page-bridge port. The default
    /// [`bridge::NoBridge`] answers every routing fact "no bridge", so
    /// every unsigned request walks the current signed chain,
    /// byte-identical — the degrade is the structural default, and the
    /// app-side registration keeps passing it until T U.19/T U.20 inject
    /// the hidden-window client.
    bridge: Arc<dyn bridge::PageBridge>,
    /// T4 (the own-listing fix): the `douyin-api` crate lane's hooks —
    /// the offline suite's base-URL/delay injection for the crate-backed
    /// own-listing lanes (the crate client builds its own transport, so
    /// [`Self::with_client`]'s resolve-onto-mock trick cannot reach it).
    /// Production keeps the defaults (the crate's own base URL and the
    /// reference's 1/2/5 s retry schedule).
    api_hooks: ApiClientHooks,
}

impl DouyinAdapter {
    /// The production adapter: a real short-link expansion client.
    pub fn new() -> Self {
        Self::with_client(url::expansion_client())
    }

    /// The adapter with an injected HTTP client — the offline suite's hook
    /// (`tests/douyin_url_parser.rs` and `tests/douyin_work_meta.rs` resolve
    /// the douyin hosts onto a local mock server through it).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self {
            capabilities: listing_capabilities(),
            parser: UrlParser::with_client(client.clone()),
            client,
            bridge: Arc::new(bridge::NoBridge),
            api_hooks: ApiClientHooks::default(),
        }
    }

    /// T4: the crate lane's offline hooks — the base-URL override and
    /// retry delays the `douyin-api` client is configured with (both
    /// `None` in production; the offline suites point the crate client
    /// at a loopback mock with a near-zero retry schedule — the
    /// `with_client` counterpart for the crate-backed lanes).
    pub fn with_api_hooks(mut self, hooks: ApiClientHooks) -> Self {
        self.api_hooks = hooks;
        self
    }

    /// T U.18b (design §4.3): the optional page-bridge port — the
    /// `RunSessionSource` context-map pattern (the port is defined by the
    /// platform layer, implemented app-side; the adapter only carries
    /// it). `None` (and the default) keeps [`bridge::NoBridge`]: every
    /// routing fact answers false, every request stays on the direct
    /// chain.
    pub fn with_bridge(mut self, bridge: Option<Arc<dyn bridge::PageBridge>>) -> Self {
        self.bridge = bridge.unwrap_or_else(|| Arc::new(bridge::NoBridge));
        self
    }
}

impl Default for DouyinAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// The capability declaration (T 2.2's author kinds + T 3.4's own
/// kinds + T 3.5's following): the single-work link, the three author
/// listing kinds — the J2 mode tabs the UI offers against douyin —
/// the account kinds `my_likes`/`my_collections` (J3's account-card
/// entries, FR-DL-05/06), and `following_selection` (J7's entry,
/// FR-DL-07 — the selection dialog's pull, login-required like the
/// other account kinds). The 合集/音乐页 variants ride `author_posts`
/// semantics (the [`url`] module's classification note), so no
/// separate flag exists for them.
fn listing_capabilities() -> CapabilityFlags {
    CapabilityFlags {
        supports_single_work: true,
        supports_author_posts: true,
        supports_likes: true,
        supports_collections: true,
        supports_my_likes: true,
        supports_my_collections: true,
        supports_following_selection: true,
        requires_login_for: crate::platform::contract::TargetKindFlags::EMPTY
            .with(crate::platform::contract::TargetKind::MyLikes)
            .with(crate::platform::contract::TargetKind::MyCollections)
            .with(crate::platform::contract::TargetKind::FollowingSelection),
    }
}

#[async_trait]
impl PlatformAdapter for DouyinAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    /// Claims any mention of a douyin host — the cheap host check the
    /// registry routes pasted text by. Claiming implies `parse_url`
    /// accepts or explains; a mention that is no douyin link degrades to
    /// `UnsupportedLink` there.
    fn can_parse(&self, input: &str) -> bool {
        url::is_douyin_input(input)
    }

    async fn parse_url(&self, input: &str) -> Result<ParsedTarget, AdapterError> {
        self.parser.parse(input).await
    }

    async fn fetch_work_meta(
        &self,
        work_id: &WorkId,
        session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        // T 1.4 (FR-DL-01 采集 + FR-DL-10/11): the web-first dual chain,
        // paid/DRM refusal, watermark-first candidates, audit retention —
        // the [`meta`] module doc holds the full decision table. T U.18b:
        // the call's routing context (the degrade switch gathered once,
        // where the session is in hand).
        let route = meta::WebRoute::for_call(&self.bridge, session);
        meta::fetch_work_meta(&self.client, &route, work_id, session).await
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // T 2.2 (FR-DL-02/03/04): the three calibers + the variants over
        // the signed web chain — the [`list`] module doc holds the
        // endpoint table and the ASSUMPTION ledger. T U.18b: the call's
        // routing context.
        let route = meta::WebRoute::for_call(&self.bridge, session);
        list::list_page(
            &self.client,
            &route,
            &self.api_hooks,
            target,
            cursor,
            session,
        )
        .await
    }

    async fn list_following(
        &self,
        cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<FollowingBatch, AdapterError> {
        // T 3.5 (FR-DL-07 / J7 step 1): the logged-in account's followed
        // authors over the same signed web chain — the [`following`]
        // module doc holds the endpoint ASSUMPTION ledger. T U.18b: the
        // call's routing context.
        let route = meta::WebRoute::for_call(&self.bridge, session);
        following::list_following(&route, &self.api_hooks, cursor, session).await
    }

    // probe_visibility: the trait's default (first page) is this
    // adapter's probe — a listing that answers a page is visible; the
    // TargetNotPublic translation (module doc) answers the J2-E2 greys.
}
