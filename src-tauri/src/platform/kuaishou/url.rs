//! Kuaishou URL parser (T 5.3, FR-DL-01 识别) — the identity half of the
//! download target (UL #5): pasted text → [`ParsedTarget`].
//!
//! # The link table (识别范围)
//!
//! | 类别 | 形态 | 结果 |
//! |------|------|------|
//! | 短链 | `v.kuaishou.com/{code}` | 异步 302 展开后按落点归类 |
//! | 视频/图集 | `…/short-video/{photoId}`（图集作品同形——作品形态随元数据到达，不从 URL 判断；独立图集路径若存在，留 L5 采样接入） | `single_work` |
//! | 用户主页 | `…/profile/{userId}`（URL 的 userId 即平台侧 principalId，列表无需换算——与抖音/TikTok 的 handle→secUid 解析步不同） | `author_posts` |
//!
//! 其余快手页面（`live.kuaishou.com/u/{userId}` 直播间、`/featured`、
//! `/fw/*`、移动分享形态）不在表内：识别为快手链接但不归类，走
//! [`AdapterError::UnsupportedLink`] 并携带提取出的链接原文——直播间等
//! 形态照 douyin M1 先例（识别但不归类，留 L5 采样定夺）。音乐页等
//! Listing 变体同口径。
//!
//! # Hosts
//!
//! 短链 host：`v.kuaishou.com`；web host：`kuaishou.com` 及其子域
//! （`www.`、`live.`、`m.`、…——`live.` 子域的直播间路径由上面的「不在
//! 表内」行接住）。与抖音（`douyin.com`）、TikTok（`tiktok.com`）的声明
//! 域不相交，注册表里各归其主。
//!
//! # 性能（识别 ≤1s 硬指标）
//!
//! [`recognize`] 是纯同步零 IO 快路径：归类、文案夹链接提取、大小写、
//! 冗余参数、尾随标点全部在此解决，微秒级完成。唯一的 IO 是短链 302 展开
//! （[`UrlParser::parse`] 的异步分支），逐跳 GET、阈值封顶。
//!
//! The share-text scanning helpers follow the douyin/TikTok parsers' shapes
//! (`platform/douyin/url.rs`) — the same grammar problem over another host
//! family.

use std::time::Duration;

use url::Url;

use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AuthorId, ParsedTarget, ShortLinkFailure, TargetKind, TargetRef, WorkId,
};

/// Redirect hops a short link may follow before the chain counts as a
/// loop (跳转循环阈值) — the douyin/TikTok parsers' budget; real Kuaishou
/// share chains are the same 1–2-hop family.
const MAX_SHORT_LINK_HOPS: usize = 5;

/// The desktop UA the adapter's requests present (the expansion client here;
/// the GraphQL chain in [`super::meta`] sends with the same bytes).
pub(crate) const DESKTOP_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) \
AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36";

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
    /// A Kuaishou link that matched no supported shape (live rooms,
    /// featured pages, mobile share forms, bare hosts, …). `url` is the
    /// extracted link, for the inline echo.
    Unrecognized {
        /// The extracted link.
        url: String,
    },
    /// No Kuaishou link found in the input at all.
    NoLink,
}

/// Scans pasted text for the first Kuaishou link and classifies it. Pure
/// and synchronous: no client, no IO, no clock — the whole recognition
/// table decides here, in either case or surrounded by share text
/// (文案夹链接), with redundant query parameters and trailing punctuation.
///
/// The first Kuaishou link wins; non-Kuaishou URLs are skipped by the scan
/// (douyin/TikTok links included — the adapters' claim domains are
/// disjoint).
pub fn recognize(input: &str) -> RecognizedLink {
    // 1. Scheme-carrying URLs: scan every `http(s)://` occurrence, keep the
    //    first token that parses and claims a Kuaishou host.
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

    // 2. Scheme-less short links ("v.kuaishou.com/xxx/" pasted bare — the
    //    app copies links with a scheme, the bare form stays supported).
    //    Normalized to https.
    if let Some(start) = find_bare_short_host(input) {
        let end = token_end(input, start);
        let token = trim_trailing_glue(&input[start..end]);
        if let Ok(url) = Url::parse(&format!("https://{token}")) {
            if let Some(hit) = classify(&url) {
                return hit;
            }
        }
    }

    RecognizedLink::NoLink
}

/// The cheap registry claim (the trait's "scheme or host" check): does
/// this input mention a Kuaishou host at all? Case-insensitive — hosts
/// are. Claiming implies [`UrlParser::parse`] accepts or explains; a
/// mention that is no Kuaishou link degrades to `UnsupportedLink`, so
/// the over-broad substring costs nothing but routing.
pub(crate) fn is_kuaishou_input(input: &str) -> bool {
    input.to_ascii_lowercase().contains("kuaishou.com")
}

/// A Kuaishou web host: `kuaishou.com` and any subdomain (`www.`, `live.`,
/// `m.`, …).
fn is_kuaishou_web_host(host: &str) -> bool {
    host == "kuaishou.com" || host.ends_with(".kuaishou.com")
}

/// A share short-link host (the 302 expander): `v.kuaishou.com`.
fn is_short_link_host(host: &str) -> bool {
    host == "v.kuaishou.com"
}

/// Classifies a parsed URL. `None` means "not a Kuaishou link at all" —
/// the caller keeps scanning; every Kuaishou-host URL returns `Some`, with
/// `Unrecognized` as the in-family fallback for unsupported shapes.
fn classify(url: &Url) -> Option<RecognizedLink> {
    // The url crate normalizes scheme and host to lowercase, so host
    // checks are exact.
    let host = url.host_str()?;

    // Short links first.
    if is_short_link_host(host) {
        // The share code is the first path segment; a bare short host has
        // no code and is no share link.
        let code = url.path().trim_start_matches('/').split('/').next();
        return Some(match code {
            Some(code) if !code.is_empty() => RecognizedLink::ShortLink {
                url: url.to_string(),
            },
            _ => RecognizedLink::Unrecognized {
                url: url.to_string(),
            },
        });
    }

    if !is_kuaishou_web_host(host) {
        return None;
    }

    Some(classify_path(url))
}

/// Classifies a Kuaishou web-host URL by its path: a `short-video`
/// keyword plus an alphanumeric id anywhere in the path is a single work
/// (视频与图集同形——作品形态随元数据到达，不从 URL 判断); a
/// `profile/{userId}` pair is the user's posts listing. The keyword match
/// is case-insensitive (the url crate normalizes host case; the id keeps
/// its exact spelling). Query parameters never decide a Kuaishou target.
fn classify_path(url: &Url) -> RecognizedLink {
    let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    // 1. A `short-video` keyword + id pair (`/short-video/{photoId}`, and
    //    the lenient same-family shapes with more path around them).
    for (index, segment) in segments.iter().copied().enumerate() {
        let Some(id) = segments.get(index + 1).copied() else {
            continue;
        };
        if segment.eq_ignore_ascii_case("short-video") && is_photo_id(id) {
            return single_work(id);
        }
    }
    // 2. The `profile/{userId}` pair — the user's posts listing (the
    //    URL's identity is the platform-side principalId; the listing
    //    walk keys on it directly, no resolution round-trip).
    if segments
        .first()
        .copied()
        .is_some_and(|first| first.eq_ignore_ascii_case("profile"))
    {
        if let Some(user_id) = segments.get(1).copied() {
            if is_photo_id(user_id) && segments.len() == 2 {
                return author_posts(user_id);
            }
        }
    }
    // 3. Everything else — live rooms (`/u/{userId}` and the `live.`
    //    subdomain's shapes), featured pages, the mobile share forms,
    //    bare hosts, garbage paths.
    RecognizedLink::Unrecognized {
        url: url.to_string(),
    }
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

fn author_posts(user_id: &str) -> RecognizedLink {
    RecognizedLink::Target(ParsedTarget {
        platform: PLATFORM,
        kind: TargetKind::AuthorPosts,
        reference: TargetRef::Author {
            author_id: AuthorId::new(user_id),
        },
    })
}

/// A Kuaishou id charset (photoId / principalId): ASCII alphanumeric
/// (the platform's base36-style ids, e.g. the `3x…` family) — the id keeps
/// its exact spelling. A bare or punctuated segment names no id.
fn is_photo_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())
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

/// Finds a short-link host pasted without a scheme, at a host boundary.
fn find_bare_short_host(input: &str) -> Option<usize> {
    const BARE_SHORT_HOST: &[u8] = b"v.kuaishou.com/";
    let bytes = input.as_bytes();
    let mut at = 0;
    while at + BARE_SHORT_HOST.len() <= bytes.len() {
        if bytes[at..at + BARE_SHORT_HOST.len()].eq_ignore_ascii_case(BARE_SHORT_HOST) {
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

/// The Kuaishou URL parser (T 5.3): [`recognize`]'s synchronous table plus
/// the only IO in the pipeline — short-link 302 expansion over an
/// injectable [`reqwest::Client`].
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
    /// resolve the Kuaishou hosts onto a local mock server (see
    /// `tests/kuaishou_url_parser.rs`).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    /// Parses pasted text into a download target (FR-DL-01 识别). The
    /// synchronous recognition fast path decides every shape but short
    /// links; only those pay the 302 round-trip. Unrecognized Kuaishou
    /// input returns [`AdapterError::UnsupportedLink`] carrying the
    /// extracted link (or the raw input when nothing extractable was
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

    /// Expands a short link and recognizes the landing URL.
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

/// The production short-link expansion client — the douyin/TikTok expansion
/// clients' exact shape (redirects off so the hop walk doubles as loop
/// detection, a 10s per-request timeout, the desktop UA).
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
