//! Douyin (抖音) platform adapter, including the native Rust sign engine.
//!
//! T 1.3 landed the URL parser ([`url`] module, FR-DL-01 识别): six link
//! shapes — share short links (302 expansion), videos, galleries (note),
//! user homepages, collections, music pages — recognized into
//! [`ParsedTarget`] targets or the standard adapter errors (the
//! collection/music-page M1 口径 lives in the [`url`] module doc).
//!
//! T 1.4 lands work metadata collection ([`meta`] module, FR-DL-01 采集 +
//! FR-DL-10/11): the web detail endpoint first with the a_bogus/X-Bogus
//! chain (plus the Argus gate signature when a session carries a uifid
//! cookie), the X-Gorgon-signed App endpoint as the named fallback, paid
//! and DRM/restricted content refused on sight, watermark-first media
//! candidates, and the scrubbed detail response retained for audit.
//!
//! The paged listings (Phase 2, J2) follow; until then the capability
//! declaration stays trimmed to the single-work link (FR-DL-01's M1
//! scope), and no app wiring registers this adapter anywhere.

pub mod meta;
pub mod sign;
pub mod url;

pub use url::{recognize, RecognizedLink, UrlParser};

use crate::platform::contract::{
    AdapterError, AdapterSession, CapabilityFlags, ListRequest, PageBatch, PageCursor,
    ParsedTarget, PlatformId, WorkId, WorkMeta,
};
use crate::platform::PlatformAdapter;
use async_trait::async_trait;

/// The douyin platform id (UL #18).
pub const PLATFORM: PlatformId = PlatformId::new("douyin");

/// The douyin adapter (T 1.3 — URL parsing; T 1.4 — work metadata). Parsing
/// is stateless and IO-free except short-link expansion; metadata
/// collection (T 1.4) rides the same injected client, and signing
/// parameters belong to the sign engine's `sign_config.toml`, never here.
pub struct DouyinAdapter {
    capabilities: CapabilityFlags,
    parser: UrlParser,
    /// The shared HTTP client — short-link expansion and both metadata
    /// chains ride the same one (redirects stay off; the App chain relies
    /// on that for its no-redirect rule, the parser for its hop budget).
    client: reqwest::Client,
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
            capabilities: m1_capabilities(),
            parser: UrlParser::with_client(client.clone()),
            client,
        }
    }
}

impl Default for DouyinAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// The M1 capability declaration: the single-work link only. The parser
/// already yields `author_posts` targets from user-homepage links
/// (FR-PL-01-A1), but batch listing is Phase 2 (FR-DL-02 / J2) and
/// `list_page` is not implemented yet — the flags widen together with
/// that work, so a pipeline gating on them never reaches a stub. Work
/// metadata for `single_work` is implemented (T 1.4, the [`meta`]
/// module); no wiring registers this adapter yet, so the declaration is
/// still only exercised by the test suites.
fn m1_capabilities() -> CapabilityFlags {
    CapabilityFlags {
        supports_single_work: true,
        ..CapabilityFlags::default()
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
        // the [`meta`] module doc holds the full decision table.
        meta::fetch_work_meta(&self.client, work_id, session).await
    }

    async fn list_page(
        &self,
        _target: &ListRequest,
        _cursor: Option<PageCursor>,
        _session: Option<&AdapterSession>,
    ) -> Result<PageBatch, AdapterError> {
        // Unreachable in M1: the capability declaration above trims every
        // list kind away, and Phase 2 (J2) lands the real implementation.
        panic!("douyin: paged listings land in Phase 2 (J2)")
    }
}
