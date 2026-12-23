//! TikTok work-metadata collection (T 5.1): the fetch half of the download
//! pipeline — `fetch_work_meta`'s real implementation behind the adapter's
//! [`PlatformAdapter`] entry point — plus the signed web-send seam the
//! listing walk ([`super::list`]) shares.
//!
//! # The chain (ASSUMPTION ledger)
//!
//! TikTok is collected over the **web item-detail endpoint**
//! (`/api/item/detail/`, `itemId`-keyed). Unlike douyin there is **no App-API
//! fallback chain in M5**: no verified X-Gorgon-signed TikTok App endpoint
//! family exists for this port, so every answered-but-unusable outcome maps
//! to the retryable sign family ([`AdapterError::SignFailure`], ERR-01 — the
//! engine's wait-retry loop's fuel) or its named terminal sibling, and the
//! real-chain verification (L5 smoke) decides whether a fallback is needed
//! at all. Endpoint facts the reference family does not pin are
//! ASSUMPTION-flagged below and acceptance is mock contract-driven (the
//! delivery workflow's rule — the douyin [`list`] module's ledger
//! discipline):
//!
//! | Web answer | Expected | Note |
//! |---|---|---|
//! | 200 + `statusCode 0` + `itemInfo.itemStruct` | [`WorkMeta`] (tiers, watermark-first, audit retained) | the happy row |
//! | HTTP 429 (+`Retry-After`) | [`AdapterError::RateLimited`] | the server's wait hint rides along |
//! | `statusCode 401` or a `statusMsg` login marker | [`AdapterError::LoginExpired`] | ASSUMPTION: the shape of the login-required answer; ERR-04, terminal |
//! | `statusCode 10221` | [`AdapterError::TargetNotFound`] | ASSUMPTION: the item-unavailable code family (作品已删除或链接错误) |
//! | `statusCode 0` with no `itemStruct` | [`AdapterError::TargetNotFound`] | the answered-but-empty row (douyin's Empty caliber) |
//! | other `statusCode` / non-200 / non-JSON | [`AdapterError::SignFailure`] | ERR-01, retryable |
//! | transport / broken body | [`AdapterError::Network`] | ERR-01, retryable |
//!
//! Every request rides the **same-engine signature chain**: the X-Bogus
//! token over the full query (the `douyin/sign/xbogus.rs` port, read-only
//! reuse) appended last, an `msToken` parameter (the session cookie's value
//! when well-formed — the shared engine's 164/184 gate, ASSUMPTION: TikTok's
//! own token length is unverified and an unverified shape composes the
//! fallback exactly like an expired one — else the composed fallback from
//! `ms_token.rs`), the shared web headers, and the session's raw Cookie
//! header when one is supplied. A 200 with an empty body — the bytedance
//! anti-bot marker — silently refreshes the msToken and retries the same
//! request once (the douyin ACC-03 caliber), then degrades to the table's
//! `SignFailure` row.
//!
//! # Paid / DRM detection (FR-DL-11, 合规红线)
//!
//! TikTok has no observed paid tier today; the markers are the bytedance
//! field family the douyin adapter refuses on (`douyin/meta.rs` 的口径),
//! camelCased to TikTok's spelling — ASSUMPTION-flagged, so a paid/restricted
//! work is refused the moment the family spells it:
//!
//! * Paid: `itemStruct.chargeInfo.isChargeContent == true` →
//!   [`AdapterError::PaidContent`] (ERR-02, never retried).
//! * DRM/restricted: `itemStruct.video.isNeedSetCookie == true` →
//!   [`AdapterError::DrmContent`] (ERR-02, never retried).
//!
//! # Watermark-first media selection (FR-DL-10)
//!
//! Video: every `bitrateInfo` tier enters [`WorkMeta::media`] in response
//! order (quality labeled by the short-edge `<N>p` convention); within a
//! tier the non-watermarked URLs are the candidates (urlList order kept)
//! and the watermarked flavor survives only when a tier has nothing else
//! (`watermarked: true`, FR-DL-10-A2). With no tier list, `video.playAddr`
//! (the web player's stream — ASSUMPTION: clean) and, only when even that
//! is absent, `video.downloadAddr` — the bytedance download field family,
//! watermarked by field rank whatever the URL says. Gallery images
//! (`imagePost.images`) pick each item's `imageURL.urlList` URL, positions
//! 1..N in item order, a URL-hint watermark marking the entry true. Covers,
//! avatars, and music are never watermarked (contract). The URL hints:
//! `watermark` (covers `watermark=1`, `watermark_image`, `owner_watermark`,
//! path segments) and `playwm` — the douyin hint list's portable core.
//!
//! # Audit retention (原始 JSON 留存审计)
//!
//! The detail response body is retained — after the [`redact`] filter
//! scrubbed credential-shaped values — as [`WorkMeta::raw_json`], opaque to
//! every consumer.
//!
//! # Sessions (UL #4)
//!
//! The web chain works without a session (the composed fallback msToken);
//! a supplied session rides its raw Cookie header verbatim and its
//! well-formed cookie msToken as the parameter.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::sign::TiktokSignConfig;
use super::url::DESKTOP_USER_AGENT;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuditPayload, AuthorId, AuthorMeta, MediaKind, MediaResource,
    WorkId, WorkMeta, WorkType,
};
use crate::platform::douyin::sign::error::SignError;
use crate::platform::douyin::sign::{ms_token, xbogus};
use crate::utils::redact::redact;

// ---------------------------------------------------------------------------
// Endpoints and constants (the ASSUMPTION ledger's request half)
// ---------------------------------------------------------------------------

/// The web item-detail endpoint (ASSUMPTION ledger: `itemId`-keyed web
/// detail; the request family the bytedance web API serves).
pub(super) const WEB_DETAIL_ENDPOINT: &str = "https://www.tiktok.com/api/item/detail/";

/// ASSUMPTION (module doc): the login-required answer's shape — the
/// status-code half of the rule (`statusMsg` markers are the other half).
const LOGIN_REQUIRED_STATUS_CODE: i64 = 401;

/// ASSUMPTION (module doc): the item-unavailable status code family.
pub(super) const ITEM_UNAVAILABLE_CODE: i64 = 10221;

/// Detail-response body read cap (the douyin chain's budget).
pub(super) const DETAIL_BODY_CAP: usize = 4 * 1024 * 1024;

/// The web chain's request headers (the douyin WEB_HEADERS shape over the
/// TikTok referer/language). The user agent is the one the URL parser's
/// expansion client already carries — signing and sending must use the
/// same bytes.
pub(super) const WEB_HEADERS: [(&str, &str); 4] = [
    ("Referer", "https://www.tiktok.com/"),
    ("Accept", "*/*"),
    ("Accept-Language", "en-US,en;q=0.9"),
    ("User-Agent", DESKTOP_USER_AGENT),
];

// ---------------------------------------------------------------------------
// The session-derived request inputs
// ---------------------------------------------------------------------------

/// The session-derived inputs of the web chain (module doc 会话): the
/// msToken parameter (cookie value when well-formed, else the composed
/// fallback) and the raw Cookie header riding the request.
pub(super) struct WebSession {
    ms_token: String,
    pub(super) cookie_header: Option<String>,
}

impl WebSession {
    /// Derives the web-chain inputs from an optional session.
    ///
    /// The cookie msToken's validity gate is the shared engine's shape rule
    /// (`ms_token::is_valid_ms_token`) — an empty **or malformed** cookie
    /// value (ASSUMPTION: TikTok's own token length is unverified; an
    /// unverified shape composes the fallback exactly like an expired one)
    /// silently composes a fresh fallback instead of riding the request,
    /// like the douyin ACC-03 composition-time half.
    pub(super) fn from_session(session: Option<&AdapterSession>) -> Self {
        let ms_token = session
            .and_then(|session| cookie_value(session.as_cookie_header(), "msToken"))
            .filter(|token| ms_token::is_valid_ms_token(token))
            .map(str::to_owned)
            .unwrap_or_else(|| ms_token::gen_false_ms_token(&mut rand::rng()));
        Self {
            ms_token,
            cookie_header: session.map(|session| session.as_cookie_header().to_owned()),
        }
    }

    /// The msToken riding the current requests (the listing walk's face
    /// builder reads it per attempt; never logged).
    pub(super) fn ms_token_param(&self) -> &str {
        &self.ms_token
    }

    /// The anti-bot refresh: compose a fresh fallback token in place — the
    /// silent replacement an expired short-lived token gets (the douyin
    /// ACC-03 caliber; the account store is never consulted).
    pub(super) fn refresh_ms_token(&mut self) {
        self.ms_token = ms_token::gen_false_ms_token(&mut rand::rng());
    }
}

// ---------------------------------------------------------------------------
// The signed web-send seam (shared with the listing walk)
// ---------------------------------------------------------------------------

/// One unsigned web request's face — the endpoint plus the raw query pairs
/// (the builder reads the session per attempt so the soft refresh re-signs
/// with the fresh msToken).
#[derive(Debug, Clone)]
pub(super) struct WebSendSpec {
    /// The full endpoint URL.
    pub(super) endpoint: &'static str,
    /// The query pairs, in order.
    pub(super) query: Vec<(String, String)>,
}

impl WebSendSpec {
    /// One GET face.
    pub(super) fn get(endpoint: &'static str, query: Vec<(String, String)>) -> Self {
        Self { endpoint, query }
    }
}

/// One web request's transport-level answer — the classification of
/// everything below the JSON body (the caller classifies the body).
#[derive(Debug)]
pub(super) enum WebSendAnswer {
    /// A non-200 status, with the 429 hint read off the headers.
    Status {
        /// The HTTP status the endpoint answered.
        status: u16,
        /// The server's suggested wait, when it reports one (429).
        retry_after: Option<Duration>,
    },
    /// A 200 whose body read complete and is non-empty.
    Body(Vec<u8>),
    /// A 200 whose body is empty **after** the soft-refresh retry (the
    /// persistent anti-bot marker — the caller's degrade row).
    EmptyBody,
    /// The request itself failed at the transport level — the ERR-01
    /// `network` family.
    Transport,
    /// The 200 body read failed (a broken stream or an oversized body).
    Unreadable,
}

/// Sends one signed web request with the anti-bot soft refresh in the
/// middle: a 200 whose body is empty silently composes a fresh msToken and
/// retries the same request exactly once (re-signed: the builder re-reads
/// the session); a second empty answer degrades to the caller's
/// [`WebSendAnswer::EmptyBody`] row. Non-200 statuses and body-read
/// failures never trigger the refresh (they are not token-expiry
/// markers). The signing tail itself ([`sign_spec`]) is the only failure
/// this seam reports — the caller maps it to the ERR-01 sign family.
///
/// `pub(super)`: the listing walk ([`super::list`]) shares this seam — one
/// request shape across every signed TikTok web call.
pub(super) async fn web_send_soft_refresh<B>(
    client: &reqwest::Client,
    web: &mut WebSession,
    build: B,
    cap: usize,
) -> Result<WebSendAnswer, SignError>
where
    B: Fn(&WebSession) -> WebSendSpec,
{
    let mut spec = build(web);
    let mut refresh_budget: u8 = 1;
    loop {
        let signed = sign_spec(&spec)?;
        let mut request = client.get(&signed);
        for (name, value) in WEB_HEADERS {
            request = request.header(name, value);
        }
        // The session's raw Cookie header rides the request verbatim.
        if let Some(cookie_header) = web.cookie_header.as_deref() {
            request = request.header("Cookie", cookie_header);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                // A send-level transport failure is the ERR-01 network
                // family — never a token-expiry marker, never refreshed.
                tracing::debug!(error = %error, "the web transport failed");
                return Ok(WebSendAnswer::Transport);
            }
        };
        let status = response.status().as_u16();
        if status != 200 {
            return Ok(WebSendAnswer::Status {
                status,
                retry_after: if status == 429 {
                    retry_after_hint(&response)
                } else {
                    None
                },
            });
        }
        match read_body_capped(response, cap).await {
            BodyRead::Complete(body) if !body.is_empty() => {
                return Ok(WebSendAnswer::Body(body));
            }
            // The bytedance anti-bot marker: a 200 with an empty body.
            BodyRead::Complete(_) => {
                if refresh_budget > 0 {
                    refresh_budget -= 1;
                    // Silently refresh the short-lived token and retry the
                    // same request once (no state change, no user
                    // perception, no token in the log).
                    web.refresh_ms_token();
                    tracing::debug!(
                        "the web answer was an empty 200 (the anti-bot marker); the msToken was soft-refreshed, retrying once"
                    );
                    spec = build(web);
                    continue;
                }
                return Ok(WebSendAnswer::EmptyBody);
            }
            BodyRead::TooLarge | BodyRead::Transport => return Ok(WebSendAnswer::Unreadable),
        }
    }
}

/// The signing tail: X-Bogus over the full query (the same-engine signer,
/// read-only reuse), appended last. The douyin facade's `From` bridge
/// folds the crate's algorithm error into the app's `SignError`.
fn sign_spec(spec: &WebSendSpec) -> Result<String, SignError> {
    let pairs: Vec<(&str, &str)> = spec
        .query
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let query = encode_query(&pairs);
    let unsigned = format!("{}?{}", spec.endpoint, query);
    xbogus::sign_url_x_bogus(&unsigned, DESKTOP_USER_AGENT, khronos_u32(now_secs()))
        .map_err(SignError::from)
}

/// The shared web parameter table every TikTok request carries (the
/// config-read parameters plus the fixed request shape), around the
/// endpoint's own key params.
pub(super) fn web_param_table(config: &TiktokSignConfig) -> Vec<(String, String)> {
    vec![
        ("aid".to_owned(), config.web_aid.to_string()),
        ("app_name".to_owned(), config.app_name.clone()),
        ("channel".to_owned(), "tiktok_web".to_owned()),
        ("device_platform".to_owned(), "web_pc".to_owned()),
    ]
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Collects one TikTok work's metadata (module doc: the chain, the
/// translation table, the ASSUMPTION ledger). `session` supplies cookies
/// per call; `None` is the anonymous shape.
pub(crate) async fn fetch_work_meta(
    client: &reqwest::Client,
    work_id: &WorkId,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    // The externalized platform parameters; a missing config is a hard stop
    // surfaced as SignFailure (loud, never a silent default — the
    // registration-time caliber in the module docs of [`super::sign`]).
    let config = TiktokSignConfig::load_default().map_err(sign_failure)?;
    let mut web = WebSession::from_session(session);

    let answer = web_send_soft_refresh(
        client,
        &mut web,
        |web| detail_spec(work_id, web, &config),
        DETAIL_BODY_CAP,
    )
    .await
    .map_err(sign_failure)?;

    let body = match answer {
        WebSendAnswer::Status {
            status: 429,
            retry_after,
        } => {
            return Err(AdapterError::RateLimited {
                platform: PLATFORM,
                retry_after,
            });
        }
        WebSendAnswer::Status { status, .. } => {
            return Err(sign_failure_str(&format!(
                "the detail endpoint answered {status}"
            )));
        }
        WebSendAnswer::Transport => {
            return Err(network_error("the detail transport failed"));
        }
        WebSendAnswer::Unreadable => {
            return Err(sign_failure_str("the detail body was unreadable"));
        }
        WebSendAnswer::EmptyBody => {
            return Err(sign_failure_str(
                "the detail kept answering an empty body after the msToken refresh",
            ));
        }
        WebSendAnswer::Body(body) => body,
    };
    let data: Value = match serde_json::from_slice::<Value>(&body) {
        Ok(data) if data.is_object() => data,
        _ => return Err(sign_failure_str("the detail answered non-JSON")),
    };

    if is_login_required(&data) {
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    }

    let detail = &data["itemInfo"]["itemStruct"];
    if !detail.is_object() {
        return match data["statusCode"].as_i64().unwrap_or(0) {
            // The answered-but-empty row: the closest contract semantic is
            // 作品已删除或链接错误 (douyin's Empty caliber).
            ITEM_UNAVAILABLE_CODE | 0 => Err(AdapterError::TargetNotFound {
                platform: PLATFORM,
                work_id: work_id.clone(),
            }),
            other => {
                return Err(sign_failure_str(&format!(
                    "the detail answered statusCode {other}"
                )))
            }
        };
    }

    normalize_item_struct(detail, work_id)
        .map(|meta| with_audit(meta, &String::from_utf8_lossy(&body)))
}

/// The detail request's face: the shared web table plus the `itemId`, the
/// session-read msToken riding last so the soft refresh re-signs.
fn detail_spec(work_id: &WorkId, web: &WebSession, config: &TiktokSignConfig) -> WebSendSpec {
    let mut query = web_param_table(config);
    query.push(("itemId".to_owned(), work_id.as_str().to_owned()));
    query.push(("msToken".to_owned(), web.ms_token.clone()));
    WebSendSpec::get(WEB_DETAIL_ENDPOINT, query)
}

// ---------------------------------------------------------------------------
// Normalization: itemStruct → WorkMeta
// ---------------------------------------------------------------------------

/// Normalizes a raw `itemStruct` object into [`WorkMeta`], refusing
/// paid/DRM content first (合规红线 — module doc's markers).
pub(super) fn normalize_item_struct(
    item: &Value,
    work_id: &WorkId,
) -> Result<WorkMeta, AdapterError> {
    // Paid content (module doc): refused regardless of any purchase state.
    if item["chargeInfo"]["isChargeContent"].as_bool() == Some(true) {
        return Err(AdapterError::PaidContent {
            platform: PLATFORM,
            work_id: work_id.clone(),
        });
    }

    // DRM/restricted (module doc).
    if item["video"]["isNeedSetCookie"].as_bool() == Some(true) {
        return Err(AdapterError::DrmContent {
            platform: PLATFORM,
            work_id: work_id.clone(),
        });
    }

    let work_type = detect_work_type(item);
    let video = &item["video"];
    let author = &item["author"];

    let mut media = Vec::new();
    match work_type {
        WorkType::Video => media.extend(video_media(video)),
        WorkType::ImageGallery | WorkType::Image => media.extend(gallery_media(item)),
    }
    // The music track, whatever the content shape (contract: music is never
    // watermarked).
    if let Some(music_url) = first_url(&item["music"]["playUrl"]) {
        media.push(MediaResource {
            kind: MediaKind::Audio,
            url: music_url,
            quality: None,
            position: None,
            watermarked: false,
        });
    }

    // TikTok names a work only through its caption (`desc`) — like douyin,
    // there is no separate title field to read.
    let text = item["desc"]
        .as_str()
        .map(str::trim)
        .filter(|desc| !desc.is_empty())
        .map(str::to_owned);

    Ok(WorkMeta {
        platform: PLATFORM,
        work_id: work_id.clone(),
        work_type,
        author: AuthorMeta {
            // The platform-side stable id (UL #2): secUid, like douyin's
            // sec_uid.
            author_id: AuthorId::new(author["secUid"].as_str().map(str::trim).unwrap_or_default()),
            nickname: author["nickname"].as_str().unwrap_or("unknown").to_owned(),
            avatar_url: first_url(&author["avatarLarger"]).or(first_url(&author["avatarMedium"])),
            bio: author["signature"]
                .as_str()
                .map(str::trim)
                .filter(|bio| !bio.is_empty())
                .map(str::to_owned),
        },
        title: text.clone(),
        description: text,
        cover_url: cover_url(video),
        published_at: item["createTime"].as_i64(),
        media,
        // Audit retention is attached by the caller (`with_audit`), which
        // holds the exact response body its chain received.
        raw_json: None,
    })
}

/// Attaches the audit payload to a normalized work — the collected response
/// body, scrubbed. The payload stays opaque from here on.
pub(super) fn with_audit(mut meta: WorkMeta, raw_body: &str) -> WorkMeta {
    meta.raw_json = Some(AuditPayload::new(redact(raw_body)));
    meta
}

/// The content shape (contract: exactly one image is `Image`, two or more
/// an `ImageGallery`), decided by the imagePost items.
fn detect_work_type(item: &Value) -> WorkType {
    let items = gallery_items(item);
    match items.len() {
        0 => WorkType::Video,
        1 => WorkType::Image,
        _ => WorkType::ImageGallery,
    }
}

/// The gallery item list: `imagePost.images` first (the newer shape), then
/// `imagePost` as the array itself (the older shape — the bytedance field
/// family's both spellings, douyin's `image_post_info` fallback caliber).
fn gallery_items(item: &Value) -> Vec<&Value> {
    if let Some(items) = item["imagePost"]["images"].as_array() {
        return items.iter().collect();
    }
    if let Value::Array(items) = &item["imagePost"] {
        return items.iter().collect();
    }
    Vec::new()
}

/// The video media of a `video` object: every `bitrateInfo` tier in response
/// order (quality-labeled), falling back to the single `playAddr` tier
/// (the web player's stream — ASSUMPTION: clean) and only then to
/// `downloadAddr` (the bytedance download field — watermarked by field
/// rank, FR-DL-10-A2).
fn video_media(video: &Value) -> Vec<MediaResource> {
    let mut media = Vec::new();
    if let Some(tiers) = video["bitrateInfo"].as_array() {
        for tier in tiers {
            // The bytedance family spells the tier's address both ways;
            // read whichever shape the response carries.
            let play_addr = tier
                .get("PlayAddr")
                .or_else(|| tier.get("playAddr"))
                .unwrap_or(&Value::Null);
            let urls = url_list(play_addr);
            if urls.is_empty() {
                continue;
            }
            push_tier(&mut media, &urls, quality_label(tier, play_addr), false);
        }
        if !media.is_empty() {
            return media;
        }
    }
    let play_addr = &video["playAddr"];
    let urls = url_list(play_addr);
    if !urls.is_empty() {
        push_tier(&mut media, &urls, quality_label(video, play_addr), false);
        return media;
    }
    let download_addr = &video["downloadAddr"];
    let urls = url_list(download_addr);
    if urls.is_empty() {
        return media;
    }
    // The download field is the watermarked flavor (module doc): first
    // entry, marked.
    push_tier(&mut media, &urls, quality_label(video, download_addr), true);
    media
}

/// Emits one tier's candidates: every non-watermarked URL (urlList order
/// kept, `watermarked: false`), or — only when the tier has nothing else —
/// the first watermarked address (`watermarked: true`, FR-DL-10-A2). A
/// watermarked *field* (`field_watermarked`, the downloadAddr fallback)
/// marks its entry outright, URL hints aside.
fn push_tier(
    media: &mut Vec<MediaResource>,
    urls: &[String],
    quality: Option<String>,
    field_watermarked: bool,
) {
    if field_watermarked {
        media.push(MediaResource {
            kind: MediaKind::Video,
            url: urls[0].clone(),
            quality,
            position: None,
            watermarked: true,
        });
        return;
    }
    let clean: Vec<&String> = urls.iter().filter(|url| !is_watermarked_url(url)).collect();
    if !clean.is_empty() {
        for url in clean {
            media.push(MediaResource {
                kind: MediaKind::Video,
                url: url.clone(),
                quality: quality.clone(),
                position: None,
                watermarked: false,
            });
        }
    } else {
        media.push(MediaResource {
            kind: MediaKind::Video,
            url: urls[0].clone(),
            quality,
            position: None,
            watermarked: true,
        });
    }
}

/// The gallery media, in item order: each item's `imageURL` URL at the
/// item's position (1-based), watermarked when the URL says so.
fn gallery_media(item: &Value) -> Vec<MediaResource> {
    gallery_items(item)
        .into_iter()
        .enumerate()
        .filter_map(|(index, image)| {
            let url = first_url(&image["imageURL"])?;
            Some(MediaResource {
                kind: MediaKind::Image,
                url,
                quality: None,
                position: Some(index as u32 + 1),
                watermarked: false,
            })
        })
        .map(|mut entry| {
            entry.watermarked = is_watermarked_url(&entry.url);
            entry
        })
        .collect()
}

/// The cover URL: `originCover` → `cover` — the bytedance preference.
fn cover_url(video: &Value) -> Option<String> {
    for key in ["originCover", "cover"] {
        if let Some(url) = first_url(&video[key]) {
            return Some(url);
        }
    }
    None
}

/// The quality label of a tier: the short edge of the address's dimensions
/// as `<N>p` (the bytedance `<N>p` convention; the address's sides win
/// over the tier entry's, both spellings read).
fn quality_label(tier: &Value, play_addr: &Value) -> Option<String> {
    let dim = |entry: &Value, keys: [&str; 2]| -> Option<i64> {
        keys.iter().find_map(|key| entry[key].as_i64())
    };
    let width = dim(play_addr, ["width", "Width"]).or(dim(tier, ["width", "Width"]))?;
    let height = dim(play_addr, ["height", "Height"]).or(dim(tier, ["height", "Height"]))?;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(format!("{}p", width.min(height)))
}

/// Whether a media URL carries a watermark hint — the douyin hint list's
/// portable core (`watermark` covers `watermark=1`, `watermark_image`,
/// `owner_watermark`, and path segments; `playwm` the legacy stream
/// marker).
fn is_watermarked_url(url: &str) -> bool {
    let normalized = url.to_ascii_lowercase();
    normalized.contains("watermark") || normalized.contains("playwm")
}

/// The `urlList` of an address-shaped object (or a bare list/string),
/// non-empty entries only — the bytedance address family spells the key
/// both `urlList` and `UrlList`.
pub(super) fn url_list(source: &Value) -> Vec<String> {
    let urls: Vec<String> = match source {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        Value::String(url) => vec![url.clone()],
        _ => source["urlList"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(source["UrlList"].as_array().into_iter().flatten())
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
    };
    urls.into_iter().filter(|url| !url.is_empty()).collect()
}

/// The first URL of an address-shaped object, when present.
pub(super) fn first_url(source: &Value) -> Option<String> {
    url_list(source).into_iter().next()
}

// ---------------------------------------------------------------------------
// Response classification helpers
// ---------------------------------------------------------------------------

/// ASSUMPTION (module doc): the login-required rule — `statusCode 401`, or
/// a `statusMsg` login marker (the douyin `status_msg` rule's family).
pub(super) fn is_login_required(data: &Value) -> bool {
    if data["statusCode"].as_i64() == Some(LOGIN_REQUIRED_STATUS_CODE) {
        return true;
    }
    match data["statusMsg"].as_str() {
        Some(message) => {
            let lowered = message.to_lowercase();
            lowered.contains("log in") || message.contains("登录")
        }
        None => false,
    }
}

/// The server's `Retry-After` hint, in seconds, when it reports one.
pub(super) fn retry_after_hint(response: &reqwest::Response) -> Option<Duration> {
    let seconds = response
        .headers()
        .get("Retry-After")?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()?;
    Some(Duration::from_secs(seconds))
}

/// A capped body read's outcome (the douyin chain's distinction: a stream
/// that breaks mid-body is transport, a body above the cap is a
/// request-shape refusal).
pub(super) enum BodyRead {
    /// The body, read whole.
    Complete(Vec<u8>),
    /// The body exceeded the read cap.
    TooLarge,
    /// The stream broke mid-read.
    Transport,
}

/// Reads a response body up to `cap` bytes — a runaway body never enters
/// memory whole.
pub(super) async fn read_body_capped(response: reqwest::Response, cap: usize) -> BodyRead {
    let mut response = response;
    let mut received = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                received.extend_from_slice(&chunk);
                if received.len() > cap {
                    return BodyRead::TooLarge;
                }
            }
            Ok(None) => return BodyRead::Complete(received),
            Err(_) => return BodyRead::Transport,
        }
    }
}

// ---------------------------------------------------------------------------
// Small helpers: cookies, encoding, time
// ---------------------------------------------------------------------------

/// The value of a cookie name in a raw `Cookie` header value (last pair
/// wins, dict semantics; malformed entries dropped).
pub(super) fn cookie_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header
        .split(';')
        .filter_map(|item| item.split_once('='))
        .rfind(|(key, _)| key.trim() == name)
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
}

/// Percent-encodes query pairs (the `urlencode` serializer the sign
/// engine's family signs over).
pub(super) fn encode_query(pairs: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in pairs {
        serializer.append_pair(name, value);
    }
    serializer.finish()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn khronos_u32(khronos: u64) -> u32 {
    u32::try_from(khronos).unwrap_or_default()
}

pub(super) fn network_error(detail: &str) -> AdapterError {
    AdapterError::Network {
        platform: PLATFORM,
        detail: detail.to_owned(),
    }
}

pub(super) fn sign_failure_str(detail: &str) -> AdapterError {
    AdapterError::SignFailure {
        platform: PLATFORM,
        detail: detail.to_owned(),
    }
}

fn sign_failure(error: SignError) -> AdapterError {
    AdapterError::SignFailure {
        platform: PLATFORM,
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 164-char token of one letter — the shared engine's valid shape.
    fn stale_token_164() -> String {
        "m".repeat(164)
    }

    /// The composition-time validity gate: a well-formed cookie msToken
    /// rides verbatim; a malformed one composes the fallback silently; the
    /// refresh swaps a fresh fallback in place.
    #[test]
    fn the_ms_token_validity_gate_composes_the_fallback_only_for_expired_shapes() {
        let session = AdapterSession::new(format!(
            "msToken={}; sessionid=a; ttwid=t",
            stale_token_164()
        ));
        let web = WebSession::from_session(Some(&session));
        assert_eq!(web.ms_token_param(), stale_token_164());

        // A malformed cookie value composes the fallback (ASSUMPTION: an
        // unverified TikTok token shape is an expired shape).
        let session = AdapterSession::new("msToken=short-token; sessionid=a".to_owned());
        let composed = WebSession::from_session(Some(&session))
            .ms_token_param()
            .to_owned();
        assert_eq!(composed.len(), 184, "the composed fallback shape");
        assert!(composed.ends_with("=="));

        // The anonymous shape composes too.
        assert_eq!(WebSession::from_session(None).ms_token_param().len(), 184);

        // The refresh swaps a fresh fallback in place.
        let mut web = WebSession::from_session(Some(&AdapterSession::new(format!(
            "msToken={}; sessionid=a",
            stale_token_164()
        ))));
        let before = web.ms_token_param().to_owned();
        web.refresh_ms_token();
        assert_ne!(web.ms_token_param(), before);
        assert_eq!(web.ms_token_param().len(), 184);
        assert!(
            web.cookie_header.is_some(),
            "the refresh touches the token only"
        );
    }

    #[test]
    fn cookie_values_parse_the_last_pair() {
        let header = "msToken=abc123==; ttwid=t; broken; msToken=second";
        assert_eq!(cookie_value(header, "msToken"), Some("second"));
        assert_eq!(cookie_value(header, "ttwid"), Some("t"));
        assert_eq!(cookie_value(header, "absent"), None);
    }

    #[test]
    fn watermark_hints_match_the_portable_core() {
        for url in [
            "https://v16-webapp.example/video/tos/watermark-synthetic.mp4",
            "https://www.tiktok.com/api/play/?video_id=1&watermark=1",
            "https://x/owner_watermark_image.jpeg",
            "https://v26.example/video/tos/playwm-abc.mp4",
            "https://X/WATERMARK/upper.mp4",
        ] {
            assert!(is_watermarked_url(url), "must read as watermarked: {url}");
        }
        // `watermark=0` is not the hint — `watermark=1` is, and a value of
        // 0 still contains the key name, so the field-rank rule (not the
        // hint) is what a clean downloadAddr relies on.
        assert!(!is_watermarked_url(
            "https://v16-webapp.example/video/tos/clean.mp4"
        ));
    }

    /// The request face carries the shared web table plus `itemId` and the
    /// session-read msToken last.
    #[test]
    fn detail_spec_carries_the_request_table() {
        let config = TiktokSignConfig {
            web_aid: 1988,
            app_name: "tiktok_web".to_owned(),
        };
        let web = WebSession::from_session(None);
        let spec = detail_spec(&WorkId::new("7350000000000000001"), &web, &config);
        assert_eq!(spec.endpoint, WEB_DETAIL_ENDPOINT);
        let pairs = &spec.query;
        assert_eq!(pairs.first().map(|(k, _)| k.as_str()), Some("aid"));
        assert_eq!(pairs.last().map(|(k, _)| k.as_str()), Some("msToken"));
        let value_of = |key: &str| {
            pairs
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(value_of("aid"), Some("1988"), "the config-read web_aid");
        assert_eq!(value_of("app_name"), Some("tiktok_web"));
        assert_eq!(value_of("itemId"), Some("7350000000000000001"));
        assert_eq!(value_of("channel"), Some("tiktok_web"));
        assert_eq!(value_of("device_platform"), Some("web_pc"));
    }

    #[test]
    fn login_required_matches_the_assumption_rule() {
        assert!(is_login_required(&serde_json::json!({"statusCode": 401})));
        assert!(is_login_required(
            &serde_json::json!({"statusMsg": "Please log in to view this video"})
        ));
        assert!(is_login_required(
            &serde_json::json!({"statusMsg": "请先登录"})
        ));
        assert!(!is_login_required(&serde_json::json!({"statusCode": 0})));
        assert!(!is_login_required(
            &serde_json::json!({"statusCode": 10221})
        ));
    }

    #[test]
    fn quality_label_reads_both_dimension_spellings() {
        let tier = serde_json::json!({});
        assert_eq!(
            quality_label(&tier, &serde_json::json!({"width": 1080, "height": 1920})),
            Some("1080p".to_owned())
        );
        // The tier's PascalCase sides cover a missing address side.
        let tier = serde_json::json!({"Width": 720, "Height": 1280});
        assert_eq!(
            quality_label(&tier, &serde_json::json!({})),
            Some("720p".to_owned())
        );
        // No sides anywhere: no label.
        let empty = serde_json::json!({});
        assert_eq!(quality_label(&empty, &serde_json::json!({})), None);
    }

    #[test]
    fn video_media_walks_the_tier_ladder() {
        let video = serde_json::json!({
            "bitrateInfo": [
                {"Bitrate": 2500000, "PlayAddr": {"UrlList": [
                    "https://v16.example/clean-1080.mp4",
                    "https://v19.example/clean-1080-mirror.mp4"
                ], "Width": 1080, "Height": 1920}},
                {"Bitrate": 1200000, "PlayAddr": {"UrlList": [
                    "https://v16.example/playwm-720.mp4",
                    "https://v19.example/clean-720.mp4"
                ], "Width": 720, "Height": 1280}}
            ]
        });
        let media = video_media(&video);
        assert_eq!(media.len(), 3);
        assert_eq!(media[0].url, "https://v16.example/clean-1080.mp4");
        assert_eq!(media[1].url, "https://v19.example/clean-1080-mirror.mp4");
        assert_eq!(media[0].quality.as_deref(), Some("1080p"));
        assert_eq!(media[2].url, "https://v19.example/clean-720.mp4");
        assert!(!media.iter().any(|entry| entry.url.contains("playwm")));
        assert!(media.iter().all(|entry| !entry.watermarked));
    }

    #[test]
    fn video_media_falls_back_to_play_then_download() {
        let play_only = serde_json::json!({
            "playAddr": {"urlList": ["https://v16.example/play.mp4"], "width": 1080, "height": 1920}
        });
        let media = video_media(&play_only);
        assert_eq!(media.len(), 1);
        assert_eq!(media[0].url, "https://v16.example/play.mp4");
        assert!(!media[0].watermarked);
        assert_eq!(media[0].quality.as_deref(), Some("1080p"));

        // Only downloadAddr: the watermarked download field (A2), marked by
        // field rank even when the URL carries no hint.
        let download_only = serde_json::json!({
            "downloadAddr": {"urlList": ["https://v16.example/download.mp4"], "width": 540, "height": 960}
        });
        let media = video_media(&download_only);
        assert_eq!(media.len(), 1);
        assert!(media[0].watermarked);
        assert_eq!(media[0].quality.as_deref(), Some("540p"));
    }

    #[test]
    fn gallery_media_positions_items_and_marks_hinted_urls() {
        let item = serde_json::json!({
            "imagePost": {"images": [
                {"imageURL": {"urlList": ["https://p16.example/1.jpeg"]}},
                {"imageURL": {"urlList": ["https://p16.example/watermark-2.jpeg"]}},
                {"imageURL": {"urlList": ["https://p19.example/3.heic"]}}
            ]}
        });
        let media = gallery_media(&item);
        assert_eq!(media.len(), 3);
        assert_eq!(media[0].position, Some(1));
        assert_eq!(media[1].position, Some(2));
        assert_eq!(media[2].position, Some(3));
        assert!(!media[0].watermarked);
        assert!(media[1].watermarked, "the hinted URL is marked");
        assert!(!media[2].watermarked);
    }

    #[test]
    fn url_list_reads_both_key_spellings() {
        let camel = serde_json::json!({"urlList": ["https://x/1.mp4"]});
        let pascal = serde_json::json!({"UrlList": ["https://x/2.mp4", ""]});
        assert_eq!(url_list(&camel), vec!["https://x/1.mp4".to_owned()]);
        assert_eq!(url_list(&pascal), vec!["https://x/2.mp4".to_owned()]);
        assert_eq!(
            url_list(&serde_json::json!(["https://x/3.mp4"])),
            vec!["https://x/3.mp4".to_owned()]
        );
        assert!(url_list(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn paid_and_drm_works_are_refused_before_normalization() {
        let paid = serde_json::json!({
            "id": "7350000000000000003",
            "chargeInfo": {"isChargeContent": true},
            "desc": "付费作品"
        });
        let error = normalize_item_struct(&paid, &WorkId::new("7350000000000000003"))
            .expect_err("paid work must be refused");
        assert!(matches!(error, AdapterError::PaidContent { .. }));
        assert!(!error.is_retryable());
        assert_eq!(error.code(), "paid_content");

        let drm = serde_json::json!({
            "id": "7350000000000000004",
            "video": {"isNeedSetCookie": true}
        });
        let error = normalize_item_struct(&drm, &WorkId::new("7350000000000000004"))
            .expect_err("restricted work must be refused");
        assert!(matches!(error, AdapterError::DrmContent { .. }));
        assert!(!error.is_retryable());
        assert_eq!(error.code(), "drm_content");
    }

    #[test]
    fn normalize_fills_a_video_work() {
        let item = serde_json::json!({
            "id": "7350000000000000001",
            "desc": "示例视频：城市夜景延时摄影",
            "createTime": 1730200000,
            "author": {
                "secUid": "MS4wLjABAAAA_synthetic-sec-uid-0001",
                "uniqueId": "synthetic.user.01",
                "nickname": "拾光示例作者",
                "signature": "示例简介",
                "avatarLarger": {"urlList": ["https://p16.example/avatar.jpeg"]}
            },
            "video": {
                "cover": {"urlList": ["https://p16.example/cover.jpeg"]},
                "originCover": {"urlList": ["https://p19.example/origin-cover.jpeg"]},
                "playAddr": {"urlList": ["https://v16.example/play.mp4"]}
            },
            "music": {"playUrl": {"urlList": ["https://v16.example/music.mp3"]}}
        });
        let meta = normalize_item_struct(&item, &WorkId::new("7350000000000000001")).expect("work");
        assert_eq!(meta.platform.as_str(), "tiktok");
        assert_eq!(meta.work_id.as_str(), "7350000000000000001");
        assert_eq!(meta.work_type, WorkType::Video);
        assert_eq!(
            meta.author.author_id.as_str(),
            "MS4wLjABAAAA_synthetic-sec-uid-0001"
        );
        assert_eq!(meta.author.nickname, "拾光示例作者");
        assert_eq!(meta.author.bio.as_deref(), Some("示例简介"));
        assert_eq!(
            meta.cover_url.as_deref(),
            Some("https://p19.example/origin-cover.jpeg")
        );
        assert_eq!(meta.published_at, Some(1730200000));
        assert_eq!(meta.media.len(), 2);
        assert_eq!(meta.media[0].kind, MediaKind::Video);
        assert_eq!(meta.media[1].kind, MediaKind::Audio);
        assert!(!meta.media[1].watermarked, "music is never watermarked");
    }

    #[test]
    fn a_single_image_counts_as_image_work() {
        let item = serde_json::json!({
            "imagePost": {"images": [{"imageURL": {"urlList": ["https://p16.example/1.jpeg"]}}]}
        });
        let meta = normalize_item_struct(&item, &WorkId::new("7350000000000000009")).expect("work");
        assert_eq!(meta.work_type, WorkType::Image);
        assert_eq!(meta.media.len(), 1);
        assert_eq!(meta.media[0].position, Some(1));
    }

    #[test]
    fn audit_payload_is_scrubbed_and_kept() {
        let body = r#"{"statusCode":0,"itemInfo":{"itemStruct":{"id":"1","desc":"x"}},"msToken":"synthetic-secret"}"#;
        let meta = with_audit(
            normalize_item_struct(
                &serde_json::json!({"id": "1", "desc": "x"}),
                &WorkId::new("1"),
            )
            .expect("work"),
            body,
        );
        let retained = meta
            .raw_json
            .expect("audit payload retained")
            .as_str()
            .to_owned();
        assert!(
            retained.contains("[REDACTED]"),
            "the token must be scrubbed: {retained}"
        );
        assert!(!retained.contains("synthetic-secret"));
        assert!(retained.contains(r#""id":"1""#));
    }
}
