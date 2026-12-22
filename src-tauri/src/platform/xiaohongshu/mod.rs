//! Xiaohongshu platform adapter (T 5.4, FR-PL-02) — the fourth real platform
//! on the new-platform on-rail (`platform/mod.rs`'s four steps), landing as
//! the **wall-blocked** face the on-rail directive anticipated: the URL
//! table plus the registration skeleton, with the metadata face honestly
//! walled off (the stop-and-report-Lead caliber below).
//!
//! * [`url`] — the link table (`explore/{id}` and `discovery/item/{id}`
//!   视频/图集 dual paths, `user/profile/{userId}` 主页, `xhslink.com/{code}`
//!   short links) into [`ParsedTarget`] targets, plus the only IO in
//!   parsing: short-link 302/307 expansion;
//! * [`meta`] — the detail face's honest wall lane: the unsigned request
//!   over the real chain, the sampled wall answer translated into the
//!   explicit standard error;
//! * [`list`] — the listing face's own wall lane (the sampled 404 shape);
//! * [`sign`] — the `[xiaohongshu]` table loader of `sign_config.toml`
//!   (the same search order and explicit-error caliber as the kuaishou
//!   loader).
//!
//! # The signature wall (the stop-the-line caliber)
//!
//! Xiaohongshu's web API family (`edith.xiaohongshu.com`) is publicly
//! documented — and was **sampled before this module was written** — as
//! gated behind the **x-s/x-t request-signature family** (the shield
//! algorithm): the note-detail endpoint (`POST /api/sns/web/v1/feed`)
//! answers **406 `{"code":-1,"success":false}`** to an unsigned request,
//! the same answer for a wrong signature (the gate is the signature, not
//! the payload), and the author-posts endpoint (`POST
//! /api/sns/web/v1/user_posted`) answers a plain **404** (the route is
//! hidden from unsigned requests). The signature is a **new algorithm
//! family, not the same origin as `platform/douyin/sign/`** (x-s is no
//! a_bogus/X-Bogus), and the M5 milestone does not implement new
//! signature algorithms — so **no Xiaohongshu signature code exists
//! here, by mandate, and none is ever self-introduced**. The wall is the
//! reported stop-the-line condition (the Lead rules whether the metadata
//! face defers to a design/decision round or the URL-table-only landing
//! stands): [`meta`]/[`list`] send the honest unsigned request and
//! translate the wall's answer into [`AdapterError::SignFailure`] (the
//! kuaishou no-signing caliber's own designated surface for a real
//! signature need), so the wall answers an **explicit standard error**,
//! never a silent nothing.
//!
//! # The capability declaration (能力声明不夸大 — the all-false face)
//!
//! The wall blocks the metadata face whole, so **every capability stays
//! `false`**: the single-work link parses (the URL table below) but its
//! collection cannot be delivered in M5, so `supports_single_work` is
//! `false` — the J1 preview honestly answers the wall's `sign_failure`
//! when a pasted link is fetched; the author-posts listing parses but
//! cannot walk, so `supports_author_posts` is `false` — the J2 mode
//! entries trim to zero against exactly these flags (`listing.rs`'s
//! `if !capabilities.supports(kind) { continue; }` loop; FR-PL-02-A2:
//! the missing options vanish because the declaration says so, never
//! because UI code special-cases the platform away). Xiaohongshu's
//! like/collection/own/following families have no verified lane either
//! — each stays `false` until a real sampling verifies it (L5, on the
//! far side of the Lead's signature ruling). No kind requires a login:
//! none is offered at all. This is the honest declaration of a platform
//! whose URL identity is recognized but whose data face is walled —
//! the URL table keeps xiaohongshu links answering precise targets
//! (the identity half stays useful for the ruling that follows), while
//! nothing unreachable is ever offered.
//!
//! # Registration (the missing-section caliber)
//!
//! [`register`] is the wiring's entry point (on-rail step 2): it
//! registers the adapter when `sign_config.toml` carries its
//! `[xiaohongshu]` table; a config without the section (an older
//! shipped file) is a **loud skip, never a brick** — the loader's
//! explicit error is logged once at startup and the registry simply
//! holds no xiaohongshu adapter, so xiaohongshu links answer
//! `unsupported_link` while douyin, TikTok, Kuaishou, and everything
//! else run unchanged (the kuaishou adapter's deliberate difference
//! from douyin's per-call 启动即报错 caliber — an added platform's
//! absence is a degraded optional capability, never a broken app).
//! The CHANGELOG entry carries the same reasoning.
//!
//! Parsing is stateless and IO-free except short-link expansion;
//! the wall lane rides the injected client, and the anonymous device
//! face belongs to `sign_config.toml` (the [`sign`] loader), never
//! here.

pub mod bridge;
pub mod list;
pub mod meta;
pub mod sign;
pub mod url;

use crate::platform::contract::{
    AdapterError, AdapterSession, CapabilityFlags, ListRequest, PageBatch, PageCursor,
    ParsedTarget, PlatformId, TargetKindFlags, WorkId, WorkMeta,
};
use crate::platform::douyin::sign::error::SignError;
use crate::platform::PlatformAdapter;
use async_trait::async_trait;
pub use bridge::{NoBridge, PageBridge};
pub use sign::XiaohongshuSignConfig;
use std::sync::Arc;
pub use url::{recognize, RecognizedLink, UrlParser};

/// The Xiaohongshu platform id (UL #18) — the UI's pre-provisioned key
/// (`PLATFORM_KEYS` / `library.browse.platform.xiaohongshu`).
pub const PLATFORM: PlatformId = PlatformId::new("xiaohongshu");

/// The Xiaohongshu adapter (T 5.4). Stateless per the adapter contract
/// (`platform/mod.rs`: no adapter-owned storage, sessions per call); the
/// shared HTTP client rides short-link expansion and the wall lane.
pub struct XiaohongshuAdapter {
    capabilities: CapabilityFlags,
    parser: UrlParser,
    client: reqwest::Client,
    /// T 5.8 (design §4.6): the page-bridge port. The default
    /// [`bridge::NoBridge`] answers every routing fact "no bridge", so
    /// every unsigned request walks the current wall lane,
    /// byte-identical — the degrade is the structural default, and the
    /// app-side registration keeps passing it until T 5.9/T 5.10 inject
    /// the hidden-window client.
    bridge: Arc<dyn bridge::PageBridge>,
}

impl XiaohongshuAdapter {
    /// The production adapter: the real client, and the `[xiaohongshu]`
    /// config table validated up front — the registration decision's
    /// data (a missing section errors here, explicitly; see
    /// [`register`]). Requests re-load the config per call, so a
    /// parameter swap is a config edit, no restart (换参数改配置即可).
    pub fn new() -> Result<Self, SignError> {
        XiaohongshuSignConfig::load_default()?;
        Ok(Self::with_client(url::expansion_client()))
    }

    /// The adapter with an injected HTTP client — the offline suites'
    /// hook (`tests/xiaohongshu_url_parser.rs` and
    /// `tests/xiaohongshu_work_meta.rs` resolve the Xiaohongshu hosts
    /// onto a local mock server through it). No config validation
    /// happens here: the per-call loads own the request-time caliber
    /// (a missing section fails each collection with `sign_failure`,
    /// the loud per-call cousin of the registration-time skip).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self {
            capabilities: capabilities(),
            parser: UrlParser::with_client(client.clone()),
            client,
            bridge: Arc::new(bridge::NoBridge),
        }
    }

    /// T 5.8 (design §4.6): the optional page-bridge port — the adapter
    /// only carries it. `None` (and the default) keeps
    /// [`bridge::NoBridge`]: every routing fact answers false, every
    /// request stays on the wall lane.
    pub fn with_bridge(mut self, bridge: Option<Arc<dyn bridge::PageBridge>>) -> Self {
        self.bridge = bridge.unwrap_or_else(|| Arc::new(bridge::NoBridge));
        self
    }
}

/// The capability declaration (module doc 诚实口径 — the all-false
/// face): the wall blocks the metadata face whole, so every kind stays
/// undeclared until the Lead's signature ruling lands and a real
/// sampling verifies its lane (L5). No kind requires a login: none is
/// offered at all. The UI trims its mode entries against exactly these
/// flags (FR-PL-02-A2) — zero mode entries for this platform, arriving
/// automatically, never through a UI special case.
fn capabilities() -> CapabilityFlags {
    CapabilityFlags {
        supports_single_work: false,
        supports_author_posts: false,
        supports_likes: false,
        supports_collections: false,
        supports_my_likes: false,
        supports_my_collections: false,
        supports_following_selection: false,
        // The offered set is empty, so no login requirement rides
        // anywhere (an undeclared kind is never offered, with or
        // without a login).
        requires_login_for: TargetKindFlags::EMPTY,
    }
}

/// On-rail step 2 (the wiring calls this — the `registry.register` site in
/// `app/mod.rs`): registers the adapter when the `[xiaohongshu]` section
/// is present; a missing section is a loud skip (module doc 注册口径):
/// the explicit error is logged and the registry holds no xiaohongshu
/// adapter, so xiaohongshu links answer `unsupported_link` while the
/// rest of the app runs unchanged — never a brick, never a silent
/// default.
pub fn register(registry: &mut crate::platform::AdapterRegistry) {
    register_with(registry, XiaohongshuAdapter::new());
}

/// The registration decision over an already-resolved construction
/// outcome — the seam the offline suite pins (it feeds `Ok`/`Err`
/// constructions directly, no environment juggling in the parallel test
/// harness; the loader's own suite pins the shared search behavior).
pub fn register_with(
    registry: &mut crate::platform::AdapterRegistry,
    adapter: Result<XiaohongshuAdapter, SignError>,
) {
    match adapter {
        Ok(adapter) => registry.register(Box::new(adapter)),
        Err(error) => tracing::error!(
            %error,
            "the Xiaohongshu adapter is not registered: sign_config.toml was unreachable, \
             unparseable, or carries no [xiaohongshu] section — the error above names \
             which; Xiaohongshu links will report unsupported until the config is \
             restored (T 6.3 / FR-MD-03-A5: never a brick, never a wrong salt)"
        ),
    }
}

#[async_trait]
impl PlatformAdapter for XiaohongshuAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    /// Claims any mention of a Xiaohongshu host — the cheap host check
    /// the registry routes pasted text by. Claiming implies `parse_url`
    /// accepts or explains; a mention that is no Xiaohongshu link
    /// degrades to `UnsupportedLink` there.
    fn can_parse(&self, input: &str) -> bool {
        url::is_xiaohongshu_input(input)
    }

    async fn parse_url(&self, input: &str) -> Result<ParsedTarget, AdapterError> {
        self.parser.parse(input).await
    }

    async fn fetch_work_meta(
        &self,
        work_id: &WorkId,
        session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        // The wall lane, the translation table, and the stop-the-line
        // caliber live in the [`meta`] module doc. The bridge route seam
        // (T 5.8) runs before `web_answer` — NoBridge default keeps the
        // wall lane byte-identical.
        meta::fetch_work_meta(&self.client, &self.bridge, work_id, session).await
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // The route, the wall lane, and the translation live in the
        // [`list`] module doc. The bridge route seam (T 5.8) runs before
        // `web_answer` — NoBridge default keeps the wall lane
        // byte-identical.
        list::list_page(&self.client, &self.bridge, target, cursor, session).await
    }

    // probe_visibility: the trait's default (first page) is this
    // adapter's probe — on the walled listing face it surfaces the
    // wall's own `sign_failure` (the J2 mode entries never reach it:
    // the all-false declaration trims every tab first).
    // fetch_author_profile: the trait's default derives the profile
    // from the posts listing first page — on the walled face that
    // surfaces `TargetNotFound`'s "no profile" mapping after the wall
    // refusal (the probe path maps every profile failure to "no
    // profile", the card falls back to the reference id).
}
