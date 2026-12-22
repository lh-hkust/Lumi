//! Kuaishou platform adapter (T 5.3, FR-PL-02) — the third real platform
//! on the new-platform on-rail (`platform/mod.rs`'s four steps).
//!
//! * [`url`] — the link table (`short-video` 视频/图集 / `profile` 主页 /
//!   `v.kuaishou.com` short links) into [`ParsedTarget`] targets, plus the
//!   only IO in parsing: short-link 302 expansion;
//! * [`meta`] — work metadata collection over the web GraphQL detail
//!   chain (`visionVideoDetail`; watermark-first media tiers, paid/DRM
//!   refusal, the scrubbed audit payload) plus the GraphQL web-send seam
//!   the listing walk shares; every endpoint behavior the reference
//!   family does not pin is ASSUMPTION-flagged in that module's ledger —
//!   acceptance is mock contract-driven, the real chain verifies at the
//!   L5 smoke;
//! * [`list`] — the author-posts listing over the same GraphQL chain
//!   (`visionProfilePhotoList`, the pcursor grammar, the J2-E2 visibility
//!   signal);
//! * [`sign`] — the `[kuaishou]` table loader of `sign_config.toml` (the
//!   same search order and explicit-error caliber as the douyin loader).
//!
//! # The no-signing caliber (默认预期无 a_bogus 家族签名)
//!
//! The M5 Kuaishou web GraphQL chain sends **no signature** — the
//! on-rail directive's default expectation for this platform — so no
//! Kuaishou-specific signature code exists here and no salt joins the
//! config table (the `[kuaishou]` section carries only the `did` device
//! cookie; 无盐可装不是问题). **If the L5 smoke shows the chain needs a
//! signature, that is a stop-and-report-Lead trigger** (whether to reuse
//! `platform/douyin/sign/`'s modules or adopt a new algorithm is the
//! Lead's ruling) — never a self-introduced one.
//!
//! # The capability declaration (能力声明不夸大)
//!
//! Only what the M5 chain implements is declared: the single-work link and
//! the author-posts listing. Kuaishou's like/collection/own/following
//! listing families have no verified web endpoint in M5 — each of those
//! stays `false` until a real sampling (L5 smoke) verifies its lane. No
//! target kind requires a login on the declared surface (the two declared
//! kinds work anonymously over the config `did` device face); the account
//! kinds are not declared at all, so they carry no login requirement
//! either. The UI trims its mode entries against exactly these flags —
//! platform differences surface through the declaration, never through
//! core or UI branches (FR-PL-02-A2).
//!
//! # Registration (the missing-section caliber)
//!
//! [`register`] is the wiring's entry point (on-rail step 2): it
//! registers the adapter when `sign_config.toml` carries its `[kuaishou]`
//! table; a config without the section (an older shipped file) is a
//! **loud skip, never a brick** — the loader's explicit error is logged
//! once at startup and the registry simply holds no kuaishou adapter, so
//! kuaishou links answer `unsupported_link` while douyin, TikTok, and
//! everything else run unchanged. This is the deliberate difference from
//! the douyin adapter's per-call 启动即报错 caliber (a missing `[douyin]`
//! section fails each douyin collection with `sign_failure`): the douyin
//! adapter predates the section and its absence is a broken first-party
//! platform, while kuaishou is an *added* platform whose absence is a
//! degraded optional capability — bricking the whole app over a section
//! the file never carried would punish every platform for one. The
//! CHANGELOG entry carries the same reasoning.
//!
//! Parsing is stateless and IO-free except short-link expansion;
//! metadata collection and listings ride the injected client, and the
//! `did` device parameter belongs to `sign_config.toml` (the [`sign`]
//! loader), never here.

pub mod list;
pub mod meta;
pub mod sign;
pub mod url;

pub use sign::KuaishouSignConfig;
pub use url::{recognize, RecognizedLink, UrlParser};

use crate::platform::contract::{
    AdapterError, AdapterSession, CapabilityFlags, ListRequest, PageBatch, PageCursor,
    ParsedTarget, PlatformId, TargetKindFlags, WorkId, WorkMeta,
};
use crate::platform::douyin::sign::error::SignError;
use crate::platform::PlatformAdapter;
use async_trait::async_trait;

/// The Kuaishou platform id (UL #18) — the UI's pre-provisioned key
/// (`PLATFORM_KEYS` / `library.browse.platform.kuaishou`).
pub const PLATFORM: PlatformId = PlatformId::new("kuaishou");

/// The Kuaishou adapter (T 5.3). Stateless per the adapter contract
/// (`platform/mod.rs`: no adapter-owned storage, sessions per call); the
/// shared HTTP client rides short-link expansion and both collection
/// walks.
pub struct KuaishouAdapter {
    capabilities: CapabilityFlags,
    parser: UrlParser,
    client: reqwest::Client,
}

impl KuaishouAdapter {
    /// The production adapter: the real client, and the `[kuaishou]`
    /// config table validated up front — the registration decision's
    /// data (a missing section errors here, explicitly; see
    /// [`register`]). Requests re-load the config per call, so a
    /// parameter swap is a config edit, no restart (换参数改配置即可).
    pub fn new() -> Result<Self, SignError> {
        KuaishouSignConfig::load_default()?;
        Ok(Self::with_client(url::expansion_client()))
    }

    /// The adapter with an injected HTTP client — the offline suites'
    /// hook (`tests/kuaishou_url_parser.rs` and
    /// `tests/kuaishou_work_meta.rs` resolve the Kuaishou hosts onto a
    /// local mock server through it). No config validation happens here:
    /// the per-call loads own the request-time caliber (a missing section
    /// fails each collection with `sign_failure`, the loud per-call
    /// cousin of the registration-time skip).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self {
            capabilities: capabilities(),
            parser: UrlParser::with_client(client.clone()),
            client,
        }
    }
}

/// The capability declaration (module doc 诚实口径): the single-work link
/// and the author-posts listing — the honest M5 surface. Every other
/// kind stays undeclared until a verified lane exists (L5).
fn capabilities() -> CapabilityFlags {
    CapabilityFlags {
        supports_single_work: true,
        supports_author_posts: true,
        supports_likes: false,
        supports_collections: false,
        supports_my_likes: false,
        supports_my_collections: false,
        supports_following_selection: false,
        // The two declared kinds work anonymously (the GraphQL chain's
        // own shape, the config `did` device face); the undeclared
        // account kinds carry no requirement — they are not offered at
        // all.
        requires_login_for: TargetKindFlags::EMPTY,
    }
}

/// On-rail step 2 (the wiring calls this — the `registry.register` site in
/// `app/mod.rs`): registers the adapter when the `[kuaishou]` section is
/// present; a missing section is a loud skip (module doc 注册口径): the
/// explicit error is logged and the registry holds no kuaishou adapter,
/// so kuaishou links answer `unsupported_link` while the rest of the app
/// runs unchanged — never a brick, never a silent default.
pub fn register(registry: &mut crate::platform::AdapterRegistry) {
    register_with(registry, KuaishouAdapter::new());
}

/// The registration decision over an already-resolved construction
/// outcome — the seam the offline suite pins (it feeds `Ok`/`Err`
/// constructions directly, no environment juggling in the parallel test
/// harness; the douyin loader's own env-override test already pins the
/// shared search behavior).
pub fn register_with(
    registry: &mut crate::platform::AdapterRegistry,
    adapter: Result<KuaishouAdapter, SignError>,
) {
    match adapter {
        Ok(adapter) => registry.register(Box::new(adapter)),
        Err(error) => tracing::error!(
            %error,
            "the Kuaishou adapter is not registered: sign_config.toml was unreachable, \n             unparseable, or carries no [kuaishou] section — the error above names which; \n             Kuaishou links will report unsupported until the config is restored"
        ),
    }
}

#[async_trait]
impl PlatformAdapter for KuaishouAdapter {
    fn platform(&self) -> PlatformId {
        PLATFORM
    }

    fn capabilities(&self) -> &CapabilityFlags {
        &self.capabilities
    }

    /// Claims any mention of a Kuaishou host — the cheap host check the
    /// registry routes pasted text by. Claiming implies `parse_url`
    /// accepts or explains; a mention that is no Kuaishou link degrades
    /// to `UnsupportedLink` there.
    fn can_parse(&self, input: &str) -> bool {
        url::is_kuaishou_input(input)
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
        // The route, the translation, and the cursor grammar live in the
        // [`list`] module doc.
        list::list_page(&self.client, target, cursor, session).await
    }

    // probe_visibility: the trait's default (first page) is this
    // adapter's probe — the private-profile refusal (the [`list`] module
    // doc) is the J2-E2 grey.
    // fetch_author_profile: the trait's default derives the profile
    // from the posts listing's first item (the photo's author block
    // carries the avatar/nickname; the Kuaishou photo author block
    // carries no bio — module doc of [`meta`]); an author with no posts
    // answers TargetNotFound, the probe path's "no profile" shape.
}
