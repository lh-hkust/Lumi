//! Douyin URL parser (T 1.3, FR-DL-01 识别) — the identity half of the
//! download target (UL #5): pasted text → [`ParsedTarget`].
//!
//! # Six link shapes (识别范围)
//!
//! | 类别 | 形态 | 结果 |
//! |------|------|------|
//! | 短链 | `v.douyin.com/{code}` / `v.iesdouyin.com` / 裸 `iesdouyin.com` | 异步 302 展开后按落点归类 |
//! | 视频 | `…/video/{id}`、任意页 `?modal_id={id}` | `single_work` |
//! | 图集 | `…/note/{id}`、`/gallery/{id}`、`/slides/{id}`（含 `/share/…` 前缀） | `single_work` |
//! | 用户主页 | `…/user/{sec_uid}`（标识用 sec_uid，UL #2） | `author_posts` |
//! | 合集 | `…/collection/{id}`、`/mix/{id}` | 已识别但本版本不支持（M1 口径，见下） |
//! | 音乐页 | `…/music/{id}` | 已识别但本版本不支持（M1 口径，见下） |
//!
//! 直播/放映厅（`live.douyin.com`、`/lvdetail/`、`/follow/live/…`）不在六类
//! 之内：识别为 douyin 链接但不归类，走 [`AdapterError::UnsupportedLink`]。
//!
//! # M1 口径（阶段评审裁决）
//!
//! 合集/音乐页的 TargetKind 落点与完整支持属 Phase 2（J2 变体）；M1 的
//! FR-DL-01 范围是短链/视频/图集。本解析器仍然**识别全部六类语法并提取
//! 标识**，但合集/音乐页返回
//! [`AdapterError::DeferredTarget`](crate::platform::AdapterError::DeferredTarget)
//! ——与“不识别”（[`UnsupportedLink`](crate::platform::AdapterError::UnsupportedLink)，
//! J1-E1 文案“不支持的链接”）区分开，携带已识别的类别与 ID，让 UI（T 1.9）
//! 能给出精确文案（如“合集收藏将在批量版本支持”）。
//!
//! # 性能（识别 ≤1s 硬指标）
//!
//! [`recognize`] 是纯同步零 IO 快路径：六类归集、文案夹链接提取、大小写、
//! 冗余参数、尾随标点全部在此解决，微秒级完成。唯一的 IO 是短链 302 展开
//! （[`UrlParser::parse`] 的异步分支），逐跳 GET、阈值封顶。
//!
//! # Link shapes and hosts
//!
//! Host/path grammar, share-text scanning and the modal_id rule follow the
//! MIT-licensed reference implementation jiji262/douyin-downloader
//! (`core/url_parser.py`, `utils/validators.py`): short hosts
//! `v.douyin.com` / `v.iesdouyin.com` / bare `iesdouyin.com`; web hosts
//! `douyin.com` / `iesdouyin.com` and their subdomains; `modal_id`
//! outranking the carrying page; `user/self` naming no author.

use std::time::Duration;

use url::{form_urlencoded, Url};

use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AuthorId, DeferredCategory, ParsedTarget, ShortLinkFailure, TargetKind,
    TargetRef, WorkId,
};

/// Redirect hops a short link may follow before the chain counts as a
/// loop (跳转循环阈值). Real douyin share chains are 1–2 hops; 5 is a
/// generous ceiling that still bounds every expansion, and crossing it
/// reports [`ShortLinkFailure::RedirectLoop`].
const MAX_SHORT_LINK_HOPS: usize = 5;

/// The desktop UA share flows present to the platform (the reference
/// implementation's pool, `core/api_client.py::_USER_AGENT_POOL`). The
/// metadata collector (T 1.4) signs and sends with the same bytes — signing
/// and sending must use one UA.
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
    /// A recognized shape whose full support lands in a later version
    /// (M1 口径): the category and extracted id ride along so the caller
    /// can answer precisely instead of generically.
    Deferred {
        /// The recognized link, for the inline echo.
        url: String,
        /// What was recognized.
        category: DeferredCategory,
        /// The extracted id (合集/音乐 id).
        id: String,
    },
    /// A douyin link that matched no supported shape (live rooms,
    /// `/user/self`, bare hosts, …). `url` is the extracted link, for the
    /// inline echo.
    Unrecognized {
        /// The extracted link.
        url: String,
    },
    /// No douyin link found in the input at all.
    NoLink,
}

/// Scans pasted text for the first douyin link and classifies it. Pure
/// and synchronous: no client, no IO, no clock — the whole recognition
/// table decides here, in either case or surrounded by share text
/// (文案夹链接), with redundant query parameters and trailing punctuation.
///
/// The first douyin link wins; non-douyin URLs are skipped by the scan.
pub fn recognize(input: &str) -> RecognizedLink {
    // 1. Scheme-carrying URLs: scan every `http(s)://` occurrence, keep the
    //    first token that parses and claims a douyin host.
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

    // 2. Scheme-less short links ("v.douyin.com/xxx/" pasted bare — the app
    //    copies links with a scheme, but the reference implementation accepts
    //    the bare form, so it stays supported). Normalized to https.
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
/// this input mention a douyin host at all? Case-insensitive — hosts
/// are. Claiming implies [`UrlParser::parse`] accepts or explains; a
/// mention that is no douyin link degrades to `UnsupportedLink`, so the
/// over-broad substring costs nothing but routing.
pub(crate) fn is_douyin_input(input: &str) -> bool {
    input.to_ascii_lowercase().contains("douyin.com")
}

/// A douyin web host (the link hosts after the short-link hosts are split
/// off): `douyin.com` / `iesdouyin.com` and any subdomain (`www.`,
/// `live.`, …). Mirrors the reference's `_is_douyin_web_host`.
fn is_douyin_web_host(host: &str) -> bool {
    host == "douyin.com"
        || host == "iesdouyin.com"
        || host.ends_with(".douyin.com")
        || host.ends_with(".iesdouyin.com")
}

/// A share short-link host (302 expanders): `v.douyin.com`,
/// `v.iesdouyin.com`, and bare `iesdouyin.com` — the reference's
/// `SHORT_URL_HOSTS`. `www.iesdouyin.com` is a web host, not a short one.
fn is_short_link_host(host: &str) -> bool {
    host == "v.douyin.com" || host == "v.iesdouyin.com" || host == "iesdouyin.com"
}

/// Classifies a parsed URL. `None` means "not a douyin link at all" — the
/// caller keeps scanning; every douyin-host URL returns `Some`, with
/// `Unrecognized` as the in-family fallback for unsupported shapes.
fn classify(url: &Url) -> Option<RecognizedLink> {
    // The url crate normalizes scheme and host to lowercase (HTTPS://DOUYIN…
    // arrives as douyin.com), so host checks are exact.
    let host = url.host_str()?;

    // Short links first: bare iesdouyin.com is short even though it is also
    // a web-host base.
    if is_short_link_host(host) {
        // The share code is the first path segment; a bare short host has no
        // code and is no share link.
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

    if !is_douyin_web_host(host) {
        return None;
    }

    // A work opened as a modal (`modal_id`) outranks the page carrying it —
    // a work popup on a user/discover/search page is a single-work target,
    // never the page's own kind (the reference checks modal_id first for the
    // same reason). Only digits form a usable id.
    if let Some(work_id) = modal_work_id(url) {
        return Some(single_work(&work_id));
    }

    Some(classify_path(url))
}

/// Classifies a douyin web-host URL by its path: scans segments for a
/// category keyword and takes the NEXT segment as the id. The keyword
/// match is case-insensitive (hosts are case-insensitive and douyin
/// serves both case spellings of its paths); the id keeps its exact
/// spelling. A keyword with a non-conforming id keeps scanning — the
/// first keyword+id pair that conforms wins, so `/share/video/{id}`
/// parses the same as `/video/{id}`.
fn classify_path(url: &Url) -> RecognizedLink {
    let segments: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    let echo = || url.to_string();
    for (index, segment) in segments.iter().copied().enumerate() {
        let Some(id) = segments.get(index + 1).copied() else {
            continue;
        };
        match segment.to_ascii_lowercase().as_str() {
            // 视频 — and 图集: note/gallery/slides ids share the video id
            // space, and the work-type distinction arrives with metadata
            // (T 1.4), never from the URL.
            "video" | "note" | "gallery" | "slides" => {
                if is_digits(id) {
                    return single_work(id);
                }
            }
            // 用户主页 — the author's sec_uid (UL #2). `self` is douyin's
            // logged-in placeholder: it names no author without a session,
            // and "my profile" journeys belong to the account work (Phase 3).
            "user" => {
                if is_sec_uid(id) {
                    return author_posts(id);
                }
            }
            // 合集/音乐页 — recognized and extracted, but deferred (M1 口径,
            // module doc): full support lands in Phase 2 with the J2 variants.
            "collection" | "mix" => {
                if is_digits(id) {
                    return RecognizedLink::Deferred {
                        url: echo(),
                        category: DeferredCategory::Collection,
                        id: id.to_owned(),
                    };
                }
            }
            "music" => {
                if is_digits(id) {
                    return RecognizedLink::Deferred {
                        url: echo(),
                        category: DeferredCategory::MusicPage,
                        id: id.to_owned(),
                    };
                }
            }
            _ => {}
        }
    }
    // A douyin link with no conforming keyword+id pair: live rooms, long
    // video (`/lvdetail/` — DRM refusal is T 1.4's collection-side call,
    // not the parser's), bare hosts, garbage paths.
    RecognizedLink::Unrecognized { url: echo() }
}

/// The `modal_id` query parameter as a work id, when it holds digits.
fn modal_work_id(url: &Url) -> Option<String> {
    let query = url.query()?;
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        if key == "modal_id" {
            let value = value.trim();
            if is_digits(value) {
                return Some(value.to_owned());
            }
        }
    }
    None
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

fn author_posts(sec_uid: &str) -> RecognizedLink {
    RecognizedLink::Target(ParsedTarget {
        platform: PLATFORM,
        kind: TargetKind::AuthorPosts,
        reference: TargetRef::Author {
            author_id: AuthorId::new(sec_uid),
        },
    })
}

fn is_digits(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())
}

/// A sec_uid charset: the reference's `[A-Za-z0-9_-]+`, minus douyin's
/// `self` placeholder.
fn is_sec_uid(id: &str) -> bool {
    !id.is_empty()
        && !id.eq_ignore_ascii_case("self")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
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

/// Finds a short-link host pasted without a scheme, at a host boundary —
/// `www.iesdouyin.com/…` must NOT match here (it is a web host wanting a
/// scheme), which the boundary check excludes.
fn find_bare_short_host(input: &str) -> Option<usize> {
    const BARE_SHORT_HOSTS: [&str; 3] = ["v.douyin.com/", "v.iesdouyin.com/", "iesdouyin.com/"];
    let bytes = input.as_bytes();
    let mut best = None;
    for host in BARE_SHORT_HOSTS {
        let host = host.as_bytes();
        let mut at = 0;
        while at + host.len() <= bytes.len() {
            if bytes[at..at + host.len()].eq_ignore_ascii_case(host) {
                let at_boundary = at == 0 || !is_host_byte(bytes[at - 1]);
                if at_boundary {
                    best = Some(best.map_or(at, |best: usize| best.min(at)));
                    break;
                }
            }
            at += 1;
        }
    }
    best
}

fn is_host_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_')
}

/// The end of the URL-ish token starting at `start`: the run of ASCII URL
/// grammar characters. CJK text and punctuation (分享文案、全角标点) never
/// enter a token, which is what keeps "看看 https://…/ 好看" and trailing
/// 。 clean without encoding games.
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

/// The douyin URL parser (T 1.3): [`recognize`]'s synchronous table plus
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
    /// resolve the douyin hosts onto a local mock server (see
    /// `tests/douyin_url_parser.rs`).
    pub fn with_client(client: reqwest::Client) -> Self {
        Self { client }
    }

    /// Parses pasted text into a download target (FR-DL-01 识别). The
    /// synchronous recognition fast path decides every shape but short
    /// links; only those pay the 302 round-trip. Unrecognized douyin input
    /// returns [`AdapterError::UnsupportedLink`] carrying the extracted
    /// link (or the raw input when nothing extractable was found) for the
    /// inline hint (J1-E1); deferred shapes return
    /// [`AdapterError::DeferredTarget`] with the category and id (M1
    /// 口径, module doc).
    pub async fn parse(&self, input: &str) -> Result<ParsedTarget, AdapterError> {
        match recognize(input) {
            RecognizedLink::Target(target) => Ok(target),
            RecognizedLink::ShortLink { url } => self.expand_and_recheck(&url).await,
            RecognizedLink::Deferred { url, category, id } => Err(AdapterError::DeferredTarget {
                platform: PLATFORM,
                url,
                category,
                target_id: id,
            }),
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
            RecognizedLink::Deferred { url, category, id } => Err(AdapterError::DeferredTarget {
                platform: PLATFORM,
                url,
                category,
                target_id: id,
            }),
            // A short link that lands on another short page (the expansion
            // chain already ran to a non-redirect response) or on a page the
            // shapes above do not cover produces no target — refuse with the
            // expanded URL, which is more actionable than the short one.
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

/// The production short-link expansion client.
///
/// - Redirects are **not** followed by the client — [`UrlParser`]
///   walks the chain itself so the hop budget doubles as loop detection.
/// - A 10s per-request timeout bounds one hop (the reference uses the same
///   budget); the recognition table stays on its zero-IO fast path.
/// - The desktop UA mirrors the reference implementation's pool.
pub(crate) fn expansion_client() -> reqwest::Client {
    // reqwest resolves with `rustls-no-provider` here (shared with
    // tauri-plugin-updater — see Cargo.toml), so a process-default crypto
    // provider must exist before the TLS connector builds. Mirror the
    // updater plugin: install the ring provider (already in the tree) when
    // none is set. Idempotent; the check-then-install race is benign —
    // every installer in this process installs the same ring provider.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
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
