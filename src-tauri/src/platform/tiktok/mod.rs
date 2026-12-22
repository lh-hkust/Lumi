//! TikTok platform adapter (T 5.1, FR-PL-02) — the second real platform on
//! the new-platform on-rail (`platform/mod.rs`'s four steps).
//!
//! * [`url`] — the link table (video / photo 图集 / @handle profile /
//!   vm/vt short links) into [`ParsedTarget`] targets, plus the only IO
//!   in parsing: short-link 302 expansion;
//! * [`meta`] — work metadata collection over the X-Bogus-signed web
//!   detail endpoint (watermark-first media, paid/DRM refusal, the
//!   scrubbed audit payload), plus the signed web-send seam the listing
//!   walk shares; every endpoint behavior the reference family does not
//!   pin is ASSUMPTION-flagged in that module's ledger — acceptance is
//!   mock contract-driven, the real chain verifies at the L5 smoke;
//! * [`list`] — the author-posts listing over the same signed chain
//!   (the handle→secUid resolution, the cursor grammar, the J2-E2
//!   visibility signal);
//! * [`sign`] — the `[tiktok]` table loader of `sign_config.toml` (the
//!   same search order and explicit-error caliber as the douyin loader);
//!   the signing itself is the **same-engine read-only reuse** of
//!   `platform/douyin/sign/` (X-Bogus + the msToken composition) — no
//!   TikTok-specific signature code exists here.
//!
//! # The capability declaration (能力声明不夸大)
//!
//! Only what the M5 chain implements is declared: the single-work link
//! and the author-posts listing. TikTok's like lists are private by
//! default with no verified public endpoint family, and the own-listing
//! / following families have no verified web endpoints in M5 — each of
//! those stays `false` until a real sampling (L5 smoke) verifies its
//! lane. No target kind requires a login on the declared surface (the
//! two declared kinds both work anonymously); the account kinds are not
//! declared at all, so they carry no login requirement either. The UI
//! trims its mode entries against exactly these flags — platform
//! differences surface through the declaration, never through core or
//! UI branches (FR-PL-02-A2).
//!
//! # Registration (the missing-section caliber)
//!
//! [`register`] is the wiring's entry point (on-rail step 2): it
//! registers the adapter when `sign_config.toml` carries its `[tiktok]`
//! table; a config without the section (an older shipped file) is a
//! **loud skip, never a brick** — the loader's explicit error is logged
//! once at startup and the registry simply holds no TikTok adapter, so
//! TikTok links answer `unsupported_link` while douyin and everything
//! else run unchanged. This is the deliberate difference from the
//! douyin adapter's per-call 启动即报错 caliber (a missing `[douyin]`
//! section fails each douyin collection with `sign_failure`): the douyin
//! adapter predates the section and its absence is a broken first-party
//! platform, while TikTok is an *added* platform whose absence is a
//! degraded optional capability — bricking the whole app over a section
//! the file never carried would punish every platform for one. The
//! CHANGELOG entry carries the same reasoning.
//!
//! Parsing is stateless and IO-free except short-link expansion;
//! metadata collection and listings ride the injected client, and the
//! signing parameters belong to `sign_config.toml` (the [`sign`]
//! loader), never here.

pub mod list;
pub mod meta;
pub mod sign;
pub mod url;

pub use sign::TiktokSignConfig;
pub use url::{recognize, RecognizedLink, UrlParser};

use crate::platform::contract::{
    AdapterError, AdapterSession, CapabilityFlags, ListRequest, PageBatch, PageCursor,
    ParsedTarget, PlatformId, TargetKindFlags, WorkId, WorkMeta,
};
use crate::platform::douyin::sign::error::SignError;
use crate::platform::PlatformAdapter;
use async_trait::async_trait;

/// The TikTok platform id (UL #18) — the UI's pre-provisioned key
/// (`PLATFORM_KEYS` / `library.browse.platform.tiktok`).
pub const PLATFORM: PlatformId = PlatformId::new("tiktok");

/// The TikTok adapter (T 5.1). Stateless per the adapter contract
/// (`platform/mod.rs`: no adapter-owned storage, sessions per call);
/// the shared HTTP client rides short-link expansion and both
/// collection walks.
pub struct TikTokAdapter {
    capabilities: CapabilityFlags,
    parser: UrlParser,
    client: reqwest::Client,
}

impl TikTokAdapter {
    /// The production adapter: the real client, and the `[tiktok]`
    /// config table validated up front — the registration decision's
    /// data (a missing section errors here, explicitly; see
    /// [`register`]). Requests re-load the config per call, so a
    /// parameter swap is a config edit, no restart (换参数改配置即可).
    pub fn new() -> Result<Self, SignError> {
        TiktokSignConfig::load_default()?;
        Ok(Self::with_client(url::expansion_client()))
    }

    /// The adapter with an injected HTTP client — the offline suites'
    /// hook (`tests/tiktok_url_parser.rs` and `tests/tiktok_work_meta.rs`
    /// resolve the TikTok hosts onto a local mock server through it).
    /// No config validation happens here: the per-call loads own the
    /// request-time caliber (a missing section fails each collection
    /// with `sign_failure`, the loud per-call cousin of the
    /// registration-time skip).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self {
            capabilities: capabilities(),
            parser: UrlParser::with_client(client.clone()),
            client,
        }
    }
}

/// The capability declaration (module doc 诚实口径): the single-work
/// link and the author-posts listing — the honest M5 surface. Every
/// other kind stays undeclared until a verified lane exists (L5).
fn capabilities() -> CapabilityFlags {
    CapabilityFlags {
        supports_single_work: true,
        supports_author_posts: true,
        supports_likes: false,
        supports_collections: false,
        supports_my_likes: false,
        supports_my_collections: false,
        supports_following_selection: false,
        // The two declared kinds work anonymously (the web chain's own
        // shape); the undeclared account kinds carry no requirement —
        // they are not offered at all.
        requires_login_for: TargetKindFlags::EMPTY,
    }
}

/// On-rail step 2 (the wiring calls this — the `registry.register` site
/// in `app/mod.rs`): registers the adapter when the `[tiktok]` section
/// is present; a missing section is a loud skip (module doc 注册口径):
/// the explicit error is logged and the registry holds no TikTok
/// adapter, so TikTok links answer `unsupported_link` while the rest of
/// the app runs unchanged — never a brick, never a silent default.
pub fn register(registry: &mut crate::platform::AdapterRegistry) {
    register_with(registry, TikTokAdapter::new());
}

/// The registration decision over an already-resolved construction
/// outcome — the seam the offline suite pins (it feeds `Ok`/`Err`
/// constructions directly, no environment juggling in the parallel test
/// harness; the douyin loader's own env-override test already pins the
/// shared search behavior).
pub fn register_with(
    registry: &mut crate::platform::AdapterRegistry,
    adapter: Result<TikTokAdapter, SignError>,
) {
    match adapter {
        Ok(adapter) => registry.register(Box::new(adapter)),
        Err(error) => tracing::error!(
            %error,
            "the TikTok adapter is not registered: sign_config.toml was unreachable, \n             unparseable, or carries no [tiktok] section — the error above names which; \n             TikTok links will report unsupported until the config is restored"
        ),
    }
}

#[async_trait]
impl PlatformAdapter for TikTokAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    /// Claims any mention of a TikTok host — the cheap host check the
    /// registry routes pasted text by. Claiming implies `parse_url`
    /// accepts or explains; a mention that is no TikTok link degrades to
    /// `UnsupportedLink` there.
    fn can_parse(&self, input: &str) -> bool {
        url::is_tiktok_input(input)
    }

    async fn parse_url(&self, input: &str) -> Result<ParsedTarget, AdapterError> {
        self.parser.parse(input).await
    }

    async fn fetch_work_meta(
        &self,
        work_id: &WorkId,
        session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        // The chain, the translation table, and the ASSUMPTION ledger
        // live in the [`meta`] module doc.
        meta::fetch_work_meta(&self.client, work_id, session).await
    }

    async fn list_page(
        &self,
        target: &ListRequest,
        cursor: Option<PageCursor>,
        session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // The route, the resolution, and the cursor grammar live in the
        // [`list`] module doc.
        list::list_page(&self.client, target, cursor, session).await
    }

    // probe_visibility: the trait's default (first page) is this
    // adapter's probe — the resolution's TargetNotPublic answer (the
    // [`list`] module doc) is the J2-E2 grey.
    // fetch_author_profile: the trait's default derives the profile
    // from the posts listing's first item (the itemStruct's author
    // block carries the avatar/nickname/bio); an author with no posts
    // answers TargetNotFound, the probe path's "no profile" shape.
}
