//! Douyin (抖音) platform adapter, including the native Rust sign engine.
//!
//! T 1.3 lands the URL parser ([`url`] module, FR-DL-01 识别): six link
//! shapes — share short links (302 expansion), videos, galleries (note),
//! user homepages, collections, music pages — recognized into
//! [`ParsedTarget`] targets or the standard adapter errors (the
//! collection/music-page M1 口径 lives in the [`url`] module doc). Work
//! metadata collection (T 1.4) and the paged listings (Phase 2, J2)
//! follow; until then the adapter claims URLs and parses them, its
//! capability declaration stays trimmed to the single-work link
//! (FR-DL-01's M1 scope), and no app wiring registers it anywhere.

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

/// The douyin adapter (T 1.3 — URL parsing). Parsing is stateless and
/// IO-free except short-link expansion, which rides the injected client;
/// signing parameters belong to the sign engine's `sign_config.toml`,
/// never here.
pub struct DouyinAdapter {
    capabilities: CapabilityFlags,
    parser: UrlParser,
}

impl DouyinAdapter {
    /// The production adapter: a real short-link expansion client.
    pub fn new() -> Self {
        Self::with_client(url::expansion_client())
    }

    /// The adapter with an injected HTTP client — the offline suite's hook
    /// (`tests/douyin_url_parser.rs` resolves the douyin hosts onto a
    /// local mock server through it).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self {
            capabilities: m1_capabilities(),
            parser: UrlParser::with_client(client),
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
/// metadata for `single_work` follows in T 1.4, before any wiring
/// consumes this declaration.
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
        _work_id: &WorkId,
        _session: Option<&AdapterSession>,
    ) -> Result<WorkMeta, AdapterError> {
        // Unreachable in M1: no wiring registers this adapter anywhere
        // before T 1.4 lands the real implementation (FR-DL-01-A2) — the
        // same "not exercised yet" stub style the contract suite's mock
        // uses.
        panic!("douyin: work metadata collection lands in T 1.4")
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
