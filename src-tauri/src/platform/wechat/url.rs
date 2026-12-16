//! WeChat Channels (视频号) URL parser (T 5.6, FR-DL-01 识别) — the
//! identity half of the download target (UL #5): pasted text →
//! [`ParsedTarget`].
//!
//! # The link table (识别范围, design §3.1)
//!
//! | 类别 | 形态 | 结果 |
//! |------|------|------|
//! | 短链 | `weixin.qq.com/sph/{id}`（分享文案中夹带亦识别） | 异步 302 展开后按落点归类 |
//! | 预览长链 | `channels.weixin.qq.com/finder-preview/pages/sph?id={id}` | `single_work`（纯同步零 IO） |
//! | 其他 weixin/channels 链接 | 未匹配上述两类 | [`AdapterError::UnsupportedLink`]（携带原文） |
//!
//! `WorkId` is the sph short code the URL carries (the short-link code or
//! the `id=` parameter) — the work's identity comes from the link itself,
//! never read back from the answer (douyin's video-id caliber). Whether
//! one work can carry several short codes is **ASSUMPTION-05** (L5
//! observes; the library dedups on `(platform, work_id)` either way).
//!
//! # The short link's landing (ASSUMPTION-02)
//!
//! The reference family documents the two shapes but no redirect record,
//! so the landing URL is *assumed* to be the finder-preview long link:
//! expansion follows the redirect chain and re-runs the recognition table
//! on the landing URL — a landing no shape covers answers
//! [`AdapterError::UnsupportedLink`] carrying the **expanded** URL, the
//! more actionable echo (the douyin/Kuaishou parsers' caliber). The
//! expansion's failure modes are the four named
//! [`ShortLinkFailure`] sub-causes with the 5-hop cap the sibling parsers
//! share.
//!
//! # Hosts
//!
//! The share short host is `weixin.qq.com`; the preview host is
//! `channels.weixin.qq.com`. The adapter's claim domain is the whole
//! `weixin.qq.com` family (so a mention that is no supported shape is
//! claimed and then explained, never silently unclaimed) — disjoint from
//! douyin (`douyin.com`), TikTok (`tiktok.com`), Kuaishou
//! (`kuaishou.com`), and Xiaohongshu (`xiaohongshu.com`), so the registry
//! routes each to its own adapter.
//!
//! # 性能（识别 ≤1s 硬指标）
//!
//! [`recognize`] is the pure, synchronous, zero-IO fast path: classification,
//! 文案夹链接 extraction, case, redundant parameters, and trailing
//! punctuation all resolve here in microseconds. The only IO is the short
//! link's 302 expansion ([`UrlParser::parse`]'s async branch).
//!
//! The share-text scanning helpers follow the douyin/TikTok/Kuaishou
//! parsers' shapes (`platform/kuaishou/url.rs`) — the same grammar problem
//! over another host family.

use std::time::Duration;

use url::Url;

use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, ParsedTarget, ShortLinkFailure, TargetKind, TargetRef, WorkId,
};

/// Redirect hops a short link may follow before the chain counts as a
/// loop (跳转循环阈值) — the douyin/TikTok/Kuaishou parsers' budget.
const MAX_SHORT_LINK_HOPS: usize = 5;

/// The desktop UA the adapter's requests present (the expansion client
/// here; the finder-preview request in [`super::meta`] sends the same
/// bytes).
pub(crate) const DESKTOP_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
 AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36";

/// The share short host (the 302 expander).
const SHORT_HOST: &str = "weixin.qq.com";

/// The finder-preview host (the long-link face).
const PREVIEW_HOST: &str = "channels.weixin.qq.com";

/// The share short link's path keyword (`weixin.qq.com/sph/{id}`).
const SHORT_PATH_KEYWORD: &str = "sph";

/// The preview long link's path (`channels.weixin.qq.com/finder-preview/pages/sph`).
const PREVIEW_PATH: [&str; 3] = ["finder-preview", "pages", "sph"];

// ---------------------------------------------------------------------------
// Recognition — the pure, synchronous, zero-IO fast path
// ---------------------------------------------------------------------------

/// What the recognizer found in pasted text — the identity half of
/// parsing with no IO anywhere (the ≤1s fast path). Short links are the
/// only shape that still needs a network round-trip; everything else is
/// decided here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecognizedLink {
    /// A complete download target — the link names one with no network
    /// round-trip.
    Target(ParsedTarget),
    /// A share short link — needs async 302 expansion before it names a
    /// target. `url` is the normalized (scheme-carrying) short URL.
    ShortLink {
        /// The normalized short URL.
        url: String,
    },
    /// A WeChat Channels link that matched no supported shape (other
    /// preview pages, bare hosts, …). `url` is the extracted link, for the
    /// inline echo.
    Unrecognized {
        /// The extracted link.
        url: String,
    },
    /// No WeChat Channels link found in the input at all.
    NoLink,
}

/// Scans pasted text for the first WeChat Channels link and classifies it.
/// Pure and synchronous: no client, no IO, no clock — the whole
/// recognition table decides here, in either case or surrounded by share
/// text (文案夹链接), with redundant query parameters and trailing
/// punctuation.
///
/// The first WeChat Channels link wins; non-WeChat URLs are skipped by the
/// scan (the adapters' claim domains are disjoint).
pub fn recognize(input: &str) -> RecognizedLink {
    // 1. Scheme-carrying URLs: scan every `http(s)://` occurrence, keep the
    //    first token that parses and claims a WeChat Channels host.
    let mut scan_from = 0;
    while let Some(start) = find_scheme_start(input, scan_from) {
        let end = token_end(input, start);
        scan_from = end;
        let token = trim_trailing_glue(&input[start..end]);
        if let Ok(url) = Url::parse(token) {
            if let Some(hit) = classify(&url) {
                return hit;
            }
        }
    }

    // 2. Scheme-less pastes ("weixin.qq.com/sph/xxx" copied without a
    //    scheme — the app copies links with a scheme, the bare form stays
    //    supported). Normalized to https.
    for host in [SHORT_HOST, PREVIEW_HOST] {
        if let Some(start) = find_bare_host(input, host) {
            let end = token_end(input, start);
            let token = trim_trailing_glue(&input[start..end]);
            if let Ok(url) = Url::parse(&format!("https://{token}")) {
                if let Some(hit) = classify(&url) {
                    return hit;
                }
            }
        }
    }

    RecognizedLink::NoLink
}

/// The cheap registry claim (the trait's "scheme or host" check): does this
/// input mention a WeChat Channels host at all? Case-insensitive — hosts
/// are. Claiming implies [`UrlParser::parse`] accepts or explains; a
/// mention that is no supported link degrades to `UnsupportedLink`, so the
/// over-broad substring costs nothing but routing.
pub(crate) fn is_wechat_input(input: &str) -> bool {
    input.to_ascii_lowercase().contains("weixin.qq.com")
}

/// A WeChat Channels host: `weixin.qq.com` and any subdomain
/// (`channels.`, …).
fn is_wechat_host(host: &str) -> bool {
    host == SHORT_HOST || host.ends_with(".weixin.qq.com")
}

/// Classifies a parsed URL. `None` means "not a WeChat Channels link at
/// all" — the caller keeps scanning; every WeChat-family-host URL returns
/// `Some`, with `Unrecognized` as the in-family fallback for unsupported
/// shapes.
fn classify(url: &Url) -> Option<RecognizedLink> {
    // The url crate normalizes scheme and host to lowercase, so host
    // checks are exact.
    let host = url.host_str()?;
    if !is_wechat_host(host) {
        return None;
    }

    // 1. The share short link: `weixin.qq.com/sph/{id}`.
    if host == SHORT_HOST {
        let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
        return Some(match segments.as_slice() {
            [keyword, id] if keyword.eq_ignore_ascii_case(SHORT_PATH_KEYWORD) && is_sph_id(id) => {
                RecognizedLink::ShortLink {
                    url: url.to_string(),
                }
            }
            // A bare short host, a deeper path, a non-id segment — no
            // share link.
            _ => RecognizedLink::Unrecognized {
                url: url.to_string(),
            },
        });
    }

    // 2. The preview long link: `channels.weixin.qq.com/finder-preview/
    //    pages/sph?id={id}` — the `id` query parameter is the sph code
    //    (redundant share parameters never decide).
    if host == PREVIEW_HOST {
        let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
        let on_preview_path = segments.len() == PREVIEW_PATH.len()
            && segments
                .iter()
                .zip(PREVIEW_PATH)
                .all(|(segment, expected)| segment.eq_ignore_ascii_case(expected));
        if on_preview_path {
            if let Some(id) = url
                .query_pairs()
                .find(|(name, _)| name == "id")
                .map(|(_, value)| value.into_owned())
                .filter(|id| is_sph_id(id))
            {
                return Some(single_work(&id));
            }
        }
    }

    // 3. Everything else in the family — other preview pages, the feed
    //    page itself, bare hosts, garbage paths: recognized, never
    //    classified (the douyin M1 识别但不归类 caliber).
    Some(RecognizedLink::Unrecognized {
        url: url.to_string(),
    })
}

fn single_work(id: &str) -> RecognizedLink {
    RecognizedLink::Target(ParsedTarget {
        platform: PLATFORM,
        kind: TargetKind::SingleWork,
        reference: TargetRef::Work {
            work_id: WorkId::new(id),
        },
    })
}

/// The sph short-code charset: ASCII alphanumeric plus `-`/`_` (the
/// platform's share codes; a bare or punctuated segment names no id). The
/// code keeps its exact spelling — it is the `WorkId`.
fn is_sph_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

// ---------------------------------------------------------------------------
// Share-text scanning
// ---------------------------------------------------------------------------

/// Finds the next `http://` / `https://` occurrence at or after `from`
/// (case-insensitive — schemes are).
fn find_scheme_start(input: &str, from: usize) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut at = from;
    while at + 7 <= bytes.len() {
        if bytes[at..at + 7].eq_ignore_ascii_case(b"http://") {
            return Some(at);
        }
        if at + 8 <= bytes.len() && bytes[at..at + 8].eq_ignore_ascii_case(b"https://") {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// Finds `host/` pasted without a scheme, at a host boundary.
fn find_bare_host(input: &str, host: &str) -> Option<usize> {
    let needle = format!("{host}/");
    let needle = needle.as_bytes();
    let bytes = input.as_bytes();
    let mut at = 0;
    while at + needle.len() <= bytes.len() {
        if bytes[at..at + needle.len()].eq_ignore_ascii_case(needle) {
            let at_boundary = at == 0 || !is_host_byte(bytes[at - 1]);
            if at_boundary {
                return Some(at);
            }
        }
        at += 1;
    }
    None
}

fn is_host_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
}

/// The end of the URL-ish token starting at `start`: the run of ASCII URL
/// grammar characters. CJK text and punctuation never enter a token, which
/// is what keeps "看看 https://…/ 真棒" and trailing 。 clean without
/// encoding games.
fn token_end(input: &str, start: usize) -> usize {
    input
        .as_bytes()
        .iter()
        .skip(start)
        .position(|byte| !is_url_byte(*byte))
        .map_or(input.len(), |len| start + len)
}

fn is_url_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'-' | b'.'
                | b'_'
                | b'~'
                | b':'
                | b'/'
                | b'%'
                | b'?'
                | b'#'
                | b'['
                | b']'
                | b'@'
                | b'!'
                | b'$'
                | b'&'
                | b'\''
                | b'('
                | b')'
                | b'*'
                | b'+'
                | b','
                | b';'
                | b'='
        )
}

/// Trims the punctuation text glue leaves on a link's tail (尾随标点):
/// ASCII sentence punctuation, and an unbalanced closing paren from
/// "…(https://…)" — a paren pair inside the URL is kept.
fn trim_trailing_glue(token: &str) -> &str {
    let mut token = token;
    while token.ends_with(')') && !token.contains('(') {
        token = &token[..token.len() - 1];
    }
    token.trim_end_matches(['.', ',', ';', ':', '!', '?', '"', '\''])
}

// ---------------------------------------------------------------------------
// Parsing — recognition plus, only for short links, the 302 round-trip
// ---------------------------------------------------------------------------

/// The WeChat Channels URL parser (T 5.6): [`recognize`]'s synchronous
/// table plus the only IO in the pipeline — short-link 302 expansion over
/// an injectable [`reqwest::Client`].
pub struct UrlParser {
    /// The expansion client: redirects disabled (the hop walk doubles as
    /// loop detection), a per-hop timeout, a desktop UA.
    client: reqwest::Client,
}

impl UrlParser {
    /// The production parser: the real expansion client.
    pub fn new() -> Self {
        Self::with_client(expansion_client())
    }

    /// The parser with an injected client — the offline suite's hook: tests
    /// resolve the WeChat Channels hosts onto a local mock server (see
    /// `tests/wechat_url_parser.rs`).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    /// Parses pasted text into a download target (FR-DL-01 识别). The
    /// synchronous recognition fast path decides every shape but short
    /// links; only those pay the 302 round-trip. Unrecognized WeChat
    /// Channels input returns [`AdapterError::UnsupportedLink`] carrying
    /// the extracted link (or the raw input when nothing extractable was
    /// found) for the inline hint (J1-E1).
    pub async fn parse(&self, input: &str) -> Result<ParsedTarget, AdapterError> {
        match recognize(input) {
            RecognizedLink::Target(target) => Ok(target),
            RecognizedLink::ShortLink { url } => self.expand_and_recheck(&url).await,
            RecognizedLink::Unrecognized { url } => Err(AdapterError::UnsupportedLink { url }),
            RecognizedLink::NoLink => Err(AdapterError::UnsupportedLink {
                url: input.to_owned(),
            }),
        }
    }

    /// Expands a short link and recognizes the landing URL (ASSUMPTION-02:
    /// the landing is the finder-preview long link).
    async fn expand_and_recheck(&self, short: &str) -> Result<ParsedTarget, AdapterError> {
        let expanded = self.expand_short_link(short).await?;
        match recognize(&expanded) {
            RecognizedLink::Target(target) => Ok(target),
            // A short link that lands on another short page (the expansion
            // chain already ran to a non-redirect response) or on a page
            // the table above does not cover produces no target — refuse
            // with the expanded URL, which is more actionable than the
            // short one.
            _ => Err(AdapterError::UnsupportedLink { url: expanded }),
        }
    }

    /// Follows a share short link's redirect chain hop by hop and returns
    /// the landing URL. Redirects are followed manually so the hop budget
    /// doubles as loop detection; each hop is a bodyless GET (only the
    /// `Location` header is read). Every failure mode is a named
    /// [`ShortLinkFailure`]: transport (network), a first answer without a
    /// redirect (dead or non-share link), a redirect without a usable
    /// `Location`, and a chain longer than [`MAX_SHORT_LINK_HOPS`].
    async fn expand_short_link(&self, short: &str) -> Result<String, AdapterError> {
        let mut current = Url::parse(short).map_err(|_| AdapterError::UnsupportedLink {
            url: short.to_owned(),
        })?;
        let mut hops = 0;
        loop {
            let response = match self.client.get(current.as_str()).send().await {
                Ok(response) => response,
                Err(error) => {
                    // Log-side detail only; the contract error stays clean.
                    tracing::debug!(
                        short_link = short,
                        error = %error,
                        "short link expansion transport failure"
                    );
                    return Err(AdapterError::ShortLinkUnresolved {
                        platform: PLATFORM,
                        url: short.to_owned(),
                        reason: ShortLinkFailure::Network,
                    });
                }
            };

            if !response.status().is_redirection() {
                if hops == 0 {
                    // A share short link must redirect first; a direct
                    // 200/404/… answer marks a dead or non-share link.
                    return Err(AdapterError::ShortLinkUnresolved {
                        platform: PLATFORM,
                        url: short.to_owned(),
                        reason: ShortLinkFailure::NotARedirect,
                    });
                }
                return Ok(current.to_string());
            }

            if hops >= MAX_SHORT_LINK_HOPS {
                return Err(AdapterError::ShortLinkUnresolved {
                    platform: PLATFORM,
                    url: short.to_owned(),
                    reason: ShortLinkFailure::RedirectLoop,
                });
            }

            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|value| value.to_str().ok())
                .map(str::trim);
            let next = location
                .and_then(|location| current.join(location).ok())
                .ok_or(AdapterError::ShortLinkUnresolved {
                    platform: PLATFORM,
                    url: short.to_owned(),
                    reason: ShortLinkFailure::MissingLocation,
                })?;
            current = next;
            hops += 1;
        }
    }
}

impl Default for UrlParser {
    fn default() -> Self {
        Self::new()
    }
}

/// The production short-link expansion client — the
/// douyin/TikTok/Kuaishou expansion clients' exact shape (redirects off so
/// the hop walk doubles as loop detection, a 10s per-request timeout, the
/// desktop UA).
pub(crate) fn expansion_client() -> reqwest::Client {
    // reqwest resolves with `rustls-no-provider` here (shared with
    // tauri-plugin-updater — see Cargo.toml), so a process-default crypto
    // provider must exist before the TLS connector builds. Install the
    // ring provider (already in the tree) when none is set — the same
    // idempotent install every other client in this process performs.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    reqwest::Client::builder()
        .user_agent(DESKTOP_USER_AGENT)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .build()
        .expect("the short-link expansion client builds")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sph_ids_accept_the_share_charset_only() {
        assert!(is_sph_id("Ab3dEf9"));
        assert!(is_sph_id("a-b_c"));
        assert!(!is_sph_id(""));
        assert!(!is_sph_id("has space"));
        assert!(!is_sph_id("sph/nested"));
    }

    #[test]
    fn the_preview_path_and_id_decide_the_target() {
        let hit =
            recognize("https://channels.weixin.qq.com/finder-preview/pages/sph?id=synthetic0001");
        let RecognizedLink::Target(target) = hit else {
            panic!("the preview long link is a target");
        };
        assert_eq!(target.platform, PLATFORM);
        assert_eq!(target.kind, TargetKind::SingleWork);
        assert_eq!(
            target.reference,
            TargetRef::Work {
                work_id: WorkId::new("synthetic0001")
            }
        );
    }

    #[test]
    fn the_claim_domain_is_the_weixin_family() {
        assert!(is_wechat_input("https://weixin.qq.com/sph/synthetic0001"));
        assert!(is_wechat_input(
            "https://channels.weixin.qq.com/finder-preview/pages/sph?id=x"
        ));
        assert!(!is_wechat_input("https://www.douyin.com/video/1"));
        assert!(!is_wechat_input("看看这个视频真不错"));
    }
}
