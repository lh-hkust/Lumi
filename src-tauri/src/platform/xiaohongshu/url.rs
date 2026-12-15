//! Xiaohongshu URL parser (T 5.4, FR-DL-01 识别) — the identity half of the
//! download target (UL #5): pasted text → [`ParsedTarget`].
//!
//! # The link table (识别范围)
//!
//! | 类别 | 形态 | 结果 |
//! |------|------|------|
//! | 短链 | `xhslink.com/{code}`（如 `xhslink.com/a/{code}`） | 异步 302/307 展开后按落点归类 |
//! | 笔记（视频/图集） | `…/explore/{noteId}` 与 `…/discovery/item/{noteId}`（同作品双路径——作品形态随元数据到达，不从 URL 判断） | `single_work` |
//! | 用户主页 | `…/user/profile/{userId}`（URL 的 userId 即平台侧用户标识，列表无需换算——与快手 profile 同形） | `author_posts` |
//!
//! 其余小红书页面（`/search_result` 搜索页、带尾巴的 profile 路径、移动
//! 分享形态、裸 host）不在表内：识别为小红书链接但不归类，走
//! [`AdapterError::UnsupportedLink`] 并携带提取出的链接原文——照 douyin
//! M1 先例（识别但不归类，留 L5 采样定夺）。
//!
//! 分享链接常见 `?xsec_token=…&xsec_source=…` 冗余参数：查询参数从不参与
//! 小红书目标判定（照快手先例）。
//!
//! # Hosts
//!
//! 短链 host：`xhslink.com`；web host：`xiaohongshu.com` 及其子域
//! （`www.`、`m.`、…）。与抖音（`douyin.com`）、TikTok（`tiktok.com`）、
//! 快手（`kuaishou.com`）的声明域不相交，注册表里各归其主。
//!
//! 采样观察（stop-the-line 报告的一部分，非本表行为）：国际出口视角下
//! `www.xiaohongshu.com` 页面 302 到 `www.rednote.com`（国际品牌域）；本表
//! 照任务卡只认 `xiaohongshu.com` 域——rednote 别名域是否并入属 Lead 裁
//! 决，不在此处自行扩大。
//!
//! # 性能（识别 ≤1s 硬指标）
//!
//! [`recognize`] 是纯同步零 IO 快路径：归类、文案夹链接提取、大小写、
//! 冗余参数、尾随标点全部在此解决，微秒级完成。唯一的 IO 是短链 302/307
//! 展开（[`UrlParser::parse`] 的异步分支），逐跳 GET、阈值封顶。
//!
//! The share-text scanning helpers follow the douyin/TikTok/Kuaishou
//! parsers' shapes (`platform/douyin/url.rs`) — the same grammar problem
//! over another host family.

use std::time::Duration;

use url::Url;

use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AuthorId, ParsedTarget, ShortLinkFailure, TargetKind, TargetRef, WorkId,
};

/// Redirect hops a short link may follow before the chain counts as a
/// loop (跳转循环阈值) — the douyin/TikTok/Kuaishou parsers' budget; the
/// real xhslink.com chain sampled one 307 hop to the landing page.
const MAX_SHORT_LINK_HOPS: usize = 5;

/// The desktop UA the adapter's requests present (the expansion client here;
/// the wall lane in [`super::meta`] sends with the same bytes).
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
    /// A share short link — needs async 302/307 expansion before it names
    /// a target. `url` is the normalized (scheme-carrying) short URL.
    ShortLink {
        /// The normalized short URL.
        url: String,
    },
    /// A Xiaohongshu link that matched no supported shape (search pages,
    /// deeper profile paths, mobile share forms, bare hosts, …). `url` is
    /// the extracted link, for the inline echo.
    Unrecognized {
        /// The extracted link.
        url: String,
    },
    /// No Xiaohongshu link found in the input at all.
    NoLink,
}

/// Scans pasted text for the first Xiaohongshu link and classifies it. Pure
/// and synchronous: no client, no IO, no clock — the whole recognition
/// table decides here, in either case or surrounded by share text
/// (文案夹链接), with redundant query parameters and trailing punctuation.
///
/// The first Xiaohongshu link wins; non-Xiaohongshu URLs are skipped by the
/// scan (douyin/TikTok/Kuaishou links included — the adapters' claim domains
/// are disjoint).
pub fn recognize(input: &str) -> RecognizedLink {
    // 1. Scheme-carrying URLs: scan every `http(s)://` occurrence, keep the
    //    first token that parses and claims a Xiaohongshu host.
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

    // 2. Scheme-less short links ("xhslink.com/a/xxx" pasted bare — the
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
/// this input mention a Xiaohongshu host at all? Case-insensitive — hosts
/// are. Claiming implies [`UrlParser::parse`] accepts or explains; a
/// mention that is no Xiaohongshu link degrades to `UnsupportedLink`, so
/// the over-broad substring costs nothing but routing.
pub(crate) fn is_xiaohongshu_input(input: &str) -> bool {
    let lowered = input.to_ascii_lowercase();
    lowered.contains("xiaohongshu.com") || lowered.contains("xhslink.com")
}

/// A Xiaohongshu web host: `xiaohongshu.com` and any subdomain (`www.`,
/// `m.`, …).
fn is_xiaohongshu_web_host(host: &str) -> bool {
    host == "xiaohongshu.com" || host.ends_with(".xiaohongshu.com")
}

/// A share short-link host (the 302/307 expander): `xhslink.com`.
fn is_short_link_host(host: &str) -> bool {
    host == "xhslink.com"
}

/// Classifies a parsed URL. `None` means "not a Xiaohongshu link at all" —
/// the caller keeps scanning; every Xiaohongshu-host URL returns `Some`,
/// with `Unrecognized` as the in-family fallback for unsupported shapes.
fn classify(url: &Url) -> Option<RecognizedLink> {
    // The url crate normalizes scheme and host to lowercase, so host
    // checks are exact.
    let host = url.host_str()?;

    // Short links first.
    if is_short_link_host(host) {
        // The share code is the non-empty path under the short host
        // (real shares carry the `/a/{code}` family; a bare short host
        // has no code and is no share link).
        let code = url.path().trim_start_matches('/');
        return Some(match code.is_empty() {
            true => RecognizedLink::Unrecognized {
                url: url.to_string(),
            },
            false => RecognizedLink::ShortLink {
                url: url.to_string(),
            },
        });
    }

    if !is_xiaohongshu_web_host(host) {
        return None;
    }

    Some(classify_path(url))
}

/// Classifies a Xiaohongshu web-host URL by its path: an `explore/{noteId}`
/// or `discovery/item/{noteId}` pair is a single note (视频与图集同形——
/// 作品形态随元数据到达，不从 URL 判断; the same note's dual web paths
/// normalize onto one work id); a `user/profile/{userId}` pair is the
/// user's posts listing. The keyword matches are case-insensitive (the url
/// crate normalizes host case; the ids keep their exact spelling). Query
/// parameters never decide a Xiaohongshu target.
fn classify_path(url: &Url) -> RecognizedLink {
    let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    // 1. The note dual paths: `/explore/{noteId}` and
    //    `/discovery/item/{noteId}` (同作品双路径).
    for (index, segment) in segments.iter().copied().enumerate() {
        if segment.eq_ignore_ascii_case("explore") {
            if let Some(id) = segments.get(index + 1).copied() {
                if is_note_id(id) {
                    return single_work(id);
                }
            }
        }
        if segment.eq_ignore_ascii_case("discovery")
            && segments
                .get(index + 1)
                .copied()
                .is_some_and(|next| next.eq_ignore_ascii_case("item"))
        {
            if let Some(id) = segments.get(index + 2).copied() {
                if is_note_id(id) {
                    return single_work(id);
                }
            }
        }
    }
    // 2. The `user/profile/{userId}` pair — the user's posts listing (the
    //    URL's userId is the platform-side identity; the listing walk keys
    //    on it directly, no resolution round-trip).
    if segments.len() == 3
        && segments[0].eq_ignore_ascii_case("user")
        && segments[1].eq_ignore_ascii_case("profile")
        && is_note_id(segments[2])
    {
        return author_posts(segments[2]);
    }
    // 3. Everything else — search pages, deeper profile paths, mobile
    //    share forms, bare hosts, garbage paths.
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

/// A Xiaohongshu id charset (noteId / userId): ASCII alphanumeric — the
/// platform's 24-hex-style ids (e.g. the `6571…` note and `5ff0…` user
/// families), the id keeping its exact spelling. A bare, punctuated, or
/// dashed segment names no id.
fn is_note_id(id: &str) -> bool {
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
    const BARE_SHORT_HOST: &[u8] = b"xhslink.com/";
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
// Parsing — recognition plus, only for short links, the 302/307 round-trip
// ---------------------------------------------------------------------------

/// The Xiaohongshu URL parser (T 5.4): [`recognize`]'s synchronous table
/// plus the only IO in the pipeline — short-link 302/307 expansion over an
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
    /// resolve the Xiaohongshu hosts onto a local mock server (see
    /// `tests/xiaohongshu_url_parser.rs`).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    /// Parses pasted text into a download target (FR-DL-01 识别). The
    /// synchronous recognition fast path decides every shape but short
    /// links; only those pay the 302/307 round-trip. Unrecognized
    /// Xiaohongshu input returns [`AdapterError::UnsupportedLink`]
    /// carrying the extracted link (or the raw input when nothing
    /// extractable was found) for the inline hint (J1-E1).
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

/// The production short-link expansion client — the douyin/TikTok/Kuaishou
/// expansion clients' exact shape (redirects off so the hop walk doubles as
/// loop detection, a 10s per-request timeout, the desktop UA).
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
