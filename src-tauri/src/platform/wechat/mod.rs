//! WeChat Channels (视频号) platform adapter (T 5.6, FR-PL-02) — the fifth
//! platform on the new-platform on-rail (`platform/mod.rs`'s four steps),
//! landing the **A arm** (the direct-link arm) of the T 5.2 design
//! blueprint: the finder-preview pure HTTP request face behind a
//! `generalToken` gate.
//!
//! * [`url`] — the link table (`weixin.qq.com/sph/{id}` short links and the
//!   `channels.weixin.qq.com/finder-preview/pages/sph?id={id}` preview long
//!   link) into [`ParsedTarget`] targets, plus the only IO in parsing:
//!   short-link 302 expansion;
//! * [`meta`] — work-metadata collection over the shortUri face
//!   (`get_feed_info`): the request grammar, the normalization, the
//!   degraded-answer classifier, the scrubbed audit payload, and the
//!   ASSUMPTION ledger every unpinned endpoint behavior is flagged in;
//! * [`token`] — the **TokenSource seam** (design §3.3): the port both
//!   candidate lanes would plug into. This milestone implements neither
//!   lane, so the production adapter carries [`NoLaneTokenSource`] and
//!   answers an explicit `LoginExpired` **before any HTTP request**;
//! * [`config`] — the `[wechat]` table loader of `sign_config.toml` (the
//!   same search order and explicit-error caliber as the douyin loader).
//!
//! # The no-signing caliber (这个面没有签名)
//!
//! The finder-preview face has **no `a_bogus`/`X-Bogus` counterpart**
//! (design §3.4): `_rid` is a client-generated request id that takes part
//! in no digest, and admission rides `baseReq.generalToken`. So no
//! signature code exists here, none of `platform/douyin/sign/` is reused
//! (WeChat Channels is a **different origin** from douyin — the opposite
//! of T 5.1 TikTok's 与抖音同源), and the `[wechat]` section carries no
//! salt (无盐可装不是问题). **If the L5 smoke shows the face needs signing,
//! that is a stop-and-report-Lead trigger** — never a self-introduced one.
//!
//! # The A arm only (B 臂不落)
//!
//! The design's two arms (design §5.1) split by whether the authorized
//! `videoUrl` family is a direct link or an encrypted `stodownload`
//! address. This milestone lands **the A arm only** — the direct-link arm
//! the design's recommended split calls the first stage: no `decrypt.rs`,
//! no Isaac64, no `decodeKey` handling, no stream transform of any kind
//! (not even an identity default), no decrypt configuration key. The B arm
//! is an architecture-level change (a contract evolution plus two landing
//! points inside the frozen core four contexts) that needs the user's
//! explicit sign-off and its own task.
//!
//! # The capability declaration (能力声明不夸大 — the all-false gated face)
//!
//! **Every capability stays `false`** — `supports_single_work` included
//! (the user's 2026-12-16 ruling, on the Lead's report). The metadata face
//! cannot be delivered in this version, for two reasons that are each
//! independently blocking:
//!
//! 1. **no token lane** — the `generalToken` source is pinned by no
//!    reference (ASSUMPTION-01), so the production adapter carries
//!    [`NoLaneTokenSource`] and every collection answers an explicit
//!    [`AdapterError::LoginExpired`] **before any HTTP request**;
//! 2. **no WeChat Channels account login face** — the account context's
//!    login surfaces (WebView login, pasted login, `cookies.txt`) are
//!    douyin-only today, and `src-tauri/src/account/**` is a frozen core
//!    context; a `requires_login_for` promise would therefore offer a
//!    re-login CTA that logs the user into *douyin*, i.e. a dead end.
//!
//! Declaring `single_work` while both are true would promise a
//! "available after login" that cannot exist — so the declaration says
//! nothing is offered, and the UI trims its mode entries to zero against
//! exactly these flags (FR-PL-03-A2: the missing options vanish because
//! the declaration says so, never because UI code special-cases the
//! platform away). **The URL table stays** (the identity half is
//! unchanged and needs no data face): a pasted WeChat Channels link
//! still parses into a precise target, and fetching it honestly answers
//! `login_expired` (the J1 preview's answer — the same shape the
//! xiaohongshu wall-blocked face uses for its own honest failure).
//!
//! No kind requires a login: none is offered at all (an undeclared kind
//! is never offered, with or without a login). The capability bits light
//! up when **both** preconditions land: a token lane (A or B) **and** a
//! WeChat Channels account login face — the latter lives in the frozen
//! `account/**` context and needs the user's explicit exemption.
//!
//! # Registration (the missing-section caliber)
//!
//! [`register`] is the wiring's entry point (on-rail step 2): it registers
//! the adapter when `sign_config.toml` carries its `[wechat]` table; a
//! config without the section (an older shipped file) is a **loud skip,
//! never a brick** — the loader's explicit error is logged once at startup
//! and the registry simply holds no wechat adapter, so WeChat Channels
//! links answer `unsupported_link` while douyin, TikTok, Kuaishou,
//! Xiaohongshu, and everything else run unchanged. This is the deliberate
//! difference from the douyin adapter's per-call 启动即报错 caliber, and
//! the same ruling TikTok, Kuaishou, and Xiaohongshu already carry: an
//! *added* platform's missing section is a degraded optional capability,
//! not a broken first-party one — bricking the whole app over a section
//! the shipped file never carried would punish every platform for one.
//!
//! Parsing is stateless and IO-free except short-link expansion; metadata
//! collection rides the injected client, and every platform-rotatable
//! request parameter belongs to `sign_config.toml` (the [`config`]
//! loader), never here.

pub mod config;
pub mod meta;
pub mod token;
pub mod url;

pub use config::WechatConfig;
pub use token::{GeneralToken, NoLaneTokenSource, TokenError, TokenLane, TokenSource};
pub use url::{recognize, RecognizedLink, UrlParser};

use std::sync::Arc;

use crate::platform::contract::{
    AdapterError, AdapterSession, CapabilityFlags, ListRequest, PageBatch, PageCursor,
    ParsedTarget, PlatformId, TargetKindFlags, WorkId, WorkMeta,
};
use crate::platform::douyin::sign::error::SignError;
use crate::platform::PlatformAdapter;
use async_trait::async_trait;

/// The WeChat Channels platform id (UL #18) — the UI's pre-provisioned key
/// (`PLATFORM_KEYS` / `library.browse.platform.wechat`, `视频号` /
/// `Channels`).
pub const PLATFORM: PlatformId = PlatformId::new("wechat");

/// The WeChat Channels adapter (T 5.6). Stateless per the adapter contract
/// (`platform/mod.rs`: no adapter-owned storage, sessions per call); the
/// shared HTTP client rides short-link expansion and the collection chain.
pub struct WeChatAdapter {
    capabilities: CapabilityFlags,
    parser: UrlParser,
    client: reqwest::Client,
    tokens: Arc<dyn TokenSource>,
}

impl WeChatAdapter {
    /// The production adapter: the real client, the `[wechat]` config table
    /// validated up front — the registration decision's data (a missing
    /// section errors here, explicitly; see [`register`]) — and **no token
    /// lane** ([`NoLaneTokenSource`], module doc). Requests re-load the
    /// config per call, so a parameter swap is a config edit, no restart
    /// (换参数改配置即可).
    pub fn new() -> Result<Self, SignError> {
        WechatConfig::load_default()?;
        Ok(Self::with_client(url::expansion_client()))
    }

    /// The adapter with an injected HTTP client and **no token lane** — the
    /// offline suites' hook (`tests/wechat_url_parser.rs` and
    /// `tests/wechat_work_meta.rs` resolve the WeChat Channels hosts onto a
    /// local mock server through it). No config validation happens here:
    /// the per-call loads own the request-time caliber (a missing section
    /// fails each collection with `sign_failure`, the loud per-call cousin
    /// of the registration-time skip).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self::with_client_and_token_source(client, Arc::new(NoLaneTokenSource))
    }

    /// The adapter with an injected client **and** an injected
    /// [`TokenSource`] — the seam the offline suite drives the real request
    /// face through, with a **test double** as the token source.
    ///
    /// It is a test seam, never a lane: the production registration path
    /// ([`register`]) constructs [`Self::new`], whose source is
    /// [`NoLaneTokenSource`]. No implementation of either candidate lane
    /// ships in this milestone (module docs of [`token`]).
    pub fn with_client_and_token_source(
        client: reqwest::Client,
        tokens: Arc<dyn TokenSource>,
    ) -> Self {
        Self {
            capabilities: capabilities(),
            parser: UrlParser::with_client(client.clone()),
            client,
            tokens,
        }
    }
}

/// The capability declaration (module doc 诚实口径 — the all-false gated
/// face): the metadata face is not delivered in this version (no token
/// lane + no WeChat Channels account login face), so **every kind stays
/// undeclared**, `single_work` included. No kind requires a login: none is
/// offered at all. The UI trims its mode entries against exactly these
/// flags (FR-PL-03-A2) — zero entries for this platform, arriving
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
        // The offered set is empty, so no login requirement rides anywhere
        // (an undeclared kind is never offered, with or without a login).
        requires_login_for: TargetKindFlags::EMPTY,
    }
}

/// On-rail step 2 (the wiring calls this — the `registry.register` site in
/// `app/mod.rs`): registers the adapter when the `[wechat]` section is
/// present; a missing section is a loud skip (module doc 注册口径): the
/// explicit error is logged and the registry holds no wechat adapter, so
/// WeChat Channels links answer `unsupported_link` while the rest of the
/// app runs unchanged — never a brick, never a silent default.
pub fn register(registry: &mut crate::platform::AdapterRegistry) {
    register_with(registry, WeChatAdapter::new());
}

/// The registration decision over an already-resolved construction
/// outcome — the seam the offline suite pins (it feeds `Ok`/`Err`
/// constructions directly, no environment juggling in the parallel test
/// harness; the douyin loader's own env-override test already pins the
/// shared search behavior).
pub fn register_with(
    registry: &mut crate::platform::AdapterRegistry,
    adapter: Result<WeChatAdapter, SignError>,
) {
    match adapter {
        Ok(adapter) => registry.register(Box::new(adapter)),
        Err(error) => tracing::error!(
            %error,
            "the WeChat Channels adapter is not registered: sign_config.toml was unreachable, \n             unparseable, or carries no [wechat] section — the error above names which; \n             WeChat Channels links will report unsupported until the config is restored"
        ),
    }
}

#[async_trait]
impl PlatformAdapter for WeChatAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    /// Claims any mention of a WeChat Channels host — the cheap host check
    /// the registry routes pasted text by. Claiming implies `parse_url`
    /// accepts or explains; a mention that is no supported link degrades
    /// to `UnsupportedLink` there.
    fn can_parse(&self, input: &str) -> bool {
        url::is_wechat_input(input)
    }

    async fn parse_url(&self, input: &str) -> Result<ParsedTarget, AdapterError> {
        self.parser.parse(input).await
    }

    async fn fetch_work_meta(
        &self,
        work_id: &WorkId,
        session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        // The chain, the translation table, and the ASSUMPTION ledger live
        // in the [`meta`] module doc; the token seam's own in [`token`].
        meta::fetch_work_meta(&self.client, self.tokens.as_ref(), work_id, session).await
    }

    /// Every listing kind is undeclared (module doc 诚实口径 — the all-false
    /// gated face), so every one refuses up front — the refusal the UI's
    /// trimmed options already imply, and the execution half of the
    /// declaration: no request ever leaves the adapter for an undeclared
    /// kind.
    async fn list_page(
        &self,
        target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        Err(AdapterError::UnsupportedLink {
            url: target.kind.code().to_owned(),
        })
    }

    // probe_visibility: the trait's default asks for the listing's first
    // page, which this adapter refuses for every kind — the J2-E2 grey is
    // the declaration itself.
    // fetch_author_profile: the trait's default derives the profile from
    // the posts listing's first item, so it rides the same refusal.
    // list_following: the trait's default refuses (the kind is undeclared).
}
