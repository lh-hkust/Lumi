//! WeChat Channels (视频号) work-metadata collection (T 5.6, the **A arm**
//! — the direct-link arm): `fetch_work_meta`'s implementation behind the
//! adapter's [`PlatformAdapter`] entry point, over the finder-preview
//! **shortUri** face.
//!
//! # The chain (ASSUMPTION ledger)
//!
//! WeChat Channels is collected over the **finder-preview pure HTTP face**
//! (design §3.2):
//!
//! * `POST https://channels.weixin.qq.com/finder-preview/api/feed/get_feed_info`
//!   — a code constant, never a config value;
//! * query parameters `_rid` (a client-generated request id,
//!   `{unix 秒的 16 进制}-{8 个随机 hex}`, taking part in **no** digest) and
//!   `_pageUrl` (the `[wechat].feed_page_url` page context, URL-encoded);
//! * headers `Content-Type: application/json`, `Origin`, `Referer` (the
//!   `[wechat]` scene parameters plus the token/eid pair), the desktop UA —
//!   and **no `Cookie` header at all**: the admission credential is
//!   `baseReq.generalToken`, not a cookie (design §3.3);
//! * body `{"baseReq": {"generalToken": <token>}, "shortUri": <sph id>}`;
//! * answer `data.feedInfo.*` / `data.authorInfo.*`.
//!
//! **This face signs nothing** (design §3.4): there is no `a_bogus`/`X-Bogus`
//! counterpart, `_rid` is not a digest input, and no module of
//! `platform/douyin/sign/` is reused. **No signature code exists here and
//! none is ever self-introduced**; if the L5 smoke shows the face needs
//! signing, that is a stop-and-report-Lead trigger.
//!
//! **The exportId face is not implemented** (design §3.2, ASSUMPTION-01):
//! `{"baseReq": {…}, "exportId": …}` needs an `eid` whose in-session source
//! no reference pins — it stays a Lane-A/L5 decision. This milestone
//! collects by **shortUri** only, and `WorkId` is the sph code the URL
//! carried (identity from the link, never read back from the answer).
//!
//! | Observation | Expected | Note |
//! |---|---|---|
//! | no session supplied | [`AdapterError::LoginExpired`] | **up front**, zero HTTP — the adapter's own pre-flight gate: without a session no lane could produce a token, and the anonymous face degrades to an author card, so there is no anonymous shape worth trying |
//! | no token lane implemented | [`AdapterError::LoginExpired`] | **up front**, zero HTTP — the [`TokenSource`] seam's production answer; never a silent anonymous request (module docs of [`super::token`]) |
//! | 200 + `data.feedInfo` with media | [`WorkMeta`] | h264 → base `videoUrl` → h265; gallery `picInfo[].url` in array order; `bgmInfo.bgmUrl` as audio |
//! | 200 + `data.feedInfo` without media but author card/cover | [`AdapterError::LoginExpired`] | the **degraded-answer classifier** (design §3.5): author card + cover only is the platform's anonymous/token-less downgrade — a gate signal, never a work |
//! | 200 + no `data.feedInfo`, author card present | [`AdapterError::LoginExpired`] | the same degraded face without the feed block |
//! | 200 + no feed and no author card | [`AdapterError::TargetNotFound`] | the answered-but-empty row (the reference's `WECHAT_PARSE_EMPTY` stage) |
//! | non-zero error code in the answer | [`AdapterError::LoginExpired`] / [`AdapterError::TargetNotFound`] / [`AdapterError::SignFailure`] | ASSUMPTION-03: the refusal families are sampled, not pinned — [`TOKEN_REFUSAL_CODES`] / [`FEED_NOT_FOUND_CODES`]; an unknown code lands in the retryable bucket |
//! | HTTP 401 / 403 | [`AdapterError::LoginExpired`] | the token gate's own transport-level refusal (ASSUMPTION-03) |
//! | HTTP 429 (+`Retry-After`) | [`AdapterError::RateLimited`] | the server's wait hint rides along |
//! | paid marker (`payInfo.needPay` / `isPaid`) | [`AdapterError::PaidContent`] | **checked before everything else** — the compliance red line outranks any collection (FR-DL-11) |
//! | DRM marker (`drmProtected` / `isDrm`) | [`AdapterError::DrmContent`] | same |
//! | other non-200 / non-JSON / empty body / over-cap body | [`AdapterError::SignFailure`] | ERR-01, retryable — the answered-but-unusable bucket this unsigned chain shares with douyin's list chain (`douyin/list.rs`) |
//! | transport / broken body | [`AdapterError::Network`] | ERR-01, retryable |
//!
//! # Field names the reference family does not pin (ASSUMPTION-04)
//!
//! The authorized answer's `title` / description / cover / publication-time
//! spellings are not pinned by any reference, so each is read **defensively
//! over a documented candidate list** and falls back to `None` — never an
//! invented value:
//!
//! * description: [`DESCRIPTION_FIELDS`]; cover: [`COVER_FIELDS`];
//!   publication time (read as epoch **seconds**): [`PUBLISHED_AT_FIELDS`];
//! * author id / avatar / bio: [`AUTHOR_ID_FIELDS`], [`AVATAR_FIELDS`],
//!   [`BIO_FIELDS`].
//!
//! `title` is the reference implementation's `作者-描述` composite
//! (`sph_resolver`'s `profile_from_feed`): nickname + description, and the
//! surviving half alone when the other is absent.
//!
//! # Watermarks
//!
//! No reference pins a watermark signal for this face, and the A arm's
//! addresses are the reference's 原始直链: every entry is
//! `watermarked: false`. A watermark marker joining the chain at L5 is a
//! normalizer change, not a new arm.
//!
//! # Audit retention (原始 JSON 留存审计)
//!
//! The whole answer is retained as [`WorkMeta::raw_json`] after
//! [`scrub_audit`]: the shared [`redact`] filter **plus** the
//! `generalToken` key family the shared filter's key vocabulary does not
//! cover (its `tokens?` alternative needs a word boundary, which the
//! camel-cased `generalToken` has none before `Token`). The payload is
//! opaque to every consumer.
//!
//! # Logs never carry the credential
//!
//! The token lives in [`GeneralToken`], whose `Debug` renders a redacted
//! marker (module docs of [`super::token`]); it is written into the request
//! body and the `Referer` only, never into a log field, and
//! `tracing::debug!` lines here carry status codes and error codes only.

use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::Rng;
use regex::{Captures, Regex};
use serde_json::{json, Value};

use super::config::WechatConfig;
use super::token::{into_adapter_error, GeneralToken, TokenSource};
use super::url::DESKTOP_USER_AGENT;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuditPayload, AuthorId, AuthorMeta, MediaKind, MediaResource,
    WorkId, WorkMeta, WorkType,
};
use crate::utils::redact::{redact, REDACTED};

// ---------------------------------------------------------------------------
// Endpoints and constants (the ASSUMPTION ledger's request half)
// ---------------------------------------------------------------------------

/// The finder-preview feed endpoint (design §3.2 — a code constant).
pub(super) const FEED_ENDPOINT: &str =
    "https://channels.weixin.qq.com/finder-preview/api/feed/get_feed_info";

/// The request `Origin` (the finder-preview origin).
pub(super) const ORIGIN: &str = "https://channels.weixin.qq.com";

/// Feed-response body read cap (the douyin/TikTok/Kuaishou chains' budget).
pub(super) const FEED_BODY_CAP: usize = 4 * 1024 * 1024;

/// ASSUMPTION-03 — the token-gate refusal family inside the JSON answer
/// (HTTP 401/403 is its transport-level twin). No reference pins a numeric
/// code; the fixtures sample this family and L5 replaces the constants with
/// the observed ones.
pub(super) const TOKEN_REFUSAL_CODES: [i64; 2] = [401, 1001];

/// ASSUMPTION-03 — the item-unavailable family (作品已删除或链接错误).
pub(super) const FEED_NOT_FOUND_CODES: [i64; 2] = [1002, 1003];

/// The answer's error-code fields, read defensively in order (ASSUMPTION-03).
const ERROR_CODE_FIELDS: [&str; 4] = ["errCode", "ret", "errno", "code"];

/// ASSUMPTION-04 — the description/title spellings, in preference order.
const DESCRIPTION_FIELDS: [&str; 4] = ["description", "desc", "title", "feedDescription"];

/// ASSUMPTION-04 — the cover spellings, in preference order.
const COVER_FIELDS: [&str; 3] = ["coverUrl", "cover", "coverImg"];

/// ASSUMPTION-04 — the publication-time spellings (epoch seconds), in
/// preference order.
const PUBLISHED_AT_FIELDS: [&str; 3] = ["publishedAt", "createTime", "publishTime"];

/// ASSUMPTION-04 — the author id spellings, in preference order.
const AUTHOR_ID_FIELDS: [&str; 3] = ["authorId", "id", "username"];

/// ASSUMPTION-04 — the avatar spellings, in preference order.
const AVATAR_FIELDS: [&str; 3] = ["headImgUrl", "avatarUrl", "avatar"];

/// ASSUMPTION-04 — the author bio spellings, in preference order.
const BIO_FIELDS: [&str; 2] = ["signature", "bio"];

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Collects one WeChat Channels work's metadata (module doc: the chain, the
/// translation table, the ASSUMPTION ledger).
///
/// The two up-front refusals (no session, no token lane) are the
/// capability declaration's and the seam's execution halves — neither
/// touches the network.
pub(crate) async fn fetch_work_meta(
    client: &reqwest::Client,
    tokens: &dyn TokenSource,
    work_id: &WorkId,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    // 1. The adapter's own pre-flight gate (the capability declaration is
    //    the all-false gated face — module doc of [`super`]): a
    //    session-less call can never reach a token lane, and the anonymous
    //    face degrades to an author card, so it refuses before any request.
    let Some(session) = session else {
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    };

    // 2. The TokenSource seam: with no lane implemented this is an explicit
    //    `LoginExpired` **before** any request is built — never a silent
    //    anonymous face (`generalToken: ""` would collect the platform's
    //    degraded author card and call it a work).
    let token = tokens
        .general_token(Some(session))
        .await
        .map_err(into_adapter_error)?;

    // 3. The externalized request-face parameters; a missing config is a
    //    hard stop surfaced as SignFailure (loud, never a silent default —
    //    the registration-time caliber in the module docs of
    //    [`super::config`]).
    let config = WechatConfig::load_default().map_err(sign_failure)?;

    let body = request_body(&token, work_id);
    let url = feed_url(&config);
    let response = match client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ORIGIN, ORIGIN)
        .header(reqwest::header::REFERER, referer(&config, &token, work_id))
        .header(reqwest::header::USER_AGENT, DESKTOP_USER_AGENT)
        .body(body)
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            // Log-side detail only — the token never reaches a log field.
            tracing::debug!(error = %error, "the finder-preview transport failed");
            return Err(network_error("the finder-preview transport failed"));
        }
    };

    let status = response.status().as_u16();
    if status == 429 {
        return Err(AdapterError::RateLimited {
            platform: PLATFORM,
            retry_after: retry_after_hint(&response),
        });
    }
    if status == 401 || status == 403 {
        // The token gate's own transport-level refusal (ASSUMPTION-03).
        return Err(AdapterError::LoginExpired { platform: PLATFORM });
    }
    if status != 200 {
        return Err(sign_failure_str(&format!(
            "the finder-preview endpoint answered {status}"
        )));
    }

    let answer = match read_body_capped(response, FEED_BODY_CAP).await {
        BodyRead::Complete(body) if !body.is_empty() => {
            match serde_json::from_slice::<Value>(&body) {
                Ok(data) if data.is_object() => FeedAnswer {
                    data,
                    raw_body: String::from_utf8_lossy(&body).into_owned(),
                },
                _ => return Err(sign_failure_str("the finder-preview answered non-JSON")),
            }
        }
        BodyRead::Complete(_) => {
            return Err(sign_failure_str(
                "the finder-preview answered an empty body",
            ));
        }
        BodyRead::TooLarge => {
            return Err(sign_failure_str("the finder-preview body was unreadable"));
        }
        BodyRead::Transport => {
            return Err(network_error("the finder-preview body read failed"));
        }
    };

    let meta = normalize_answer(&answer.data, work_id)?;
    Ok(with_audit(meta, &answer.raw_body))
}

/// One finder-preview answer, whole: the parsed JSON plus the exact raw
/// body text (lossy UTF-8) — the audit retention needs the body exactly as
/// received, never a re-serialization.
struct FeedAnswer {
    /// The response body parsed as a JSON object.
    data: Value,
    /// The raw response body text, exactly as received (pre-scrub).
    raw_body: String,
}

// ---------------------------------------------------------------------------
// The request face (design §3.2)
// ---------------------------------------------------------------------------

/// The request URL: the endpoint plus the two query parameters (design
/// §3.2) — `_rid` (a fresh client-generated request id) and `_pageUrl`
/// (the `[wechat].feed_page_url` page context, percent-encoded by the
/// `url` crate's form serializer, the douyin chain's `encode_query`
/// idiom).
pub(super) fn feed_url(config: &WechatConfig) -> String {
    let rid = request_id();
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("_rid", &rid);
    serializer.append_pair("_pageUrl", &config.feed_page_url);
    format!("{FEED_ENDPOINT}?{}", serializer.finish())
}

/// The POST body: `{"baseReq": {"generalToken": …}, "shortUri": <sph id>}`
/// — the shortUri face only (the exportId face is unimplemented,
/// ASSUMPTION-01).
pub(super) fn request_body(token: &GeneralToken, work_id: &WorkId) -> String {
    json!({
        "baseReq": { "generalToken": token.expose() },
        "shortUri": work_id.as_str(),
    })
    .to_string()
}

/// The `_rid` query parameter: `{unix 秒的 16 进制}-{8 个随机 hex}` — a
/// client-generated request id that takes part in **no** digest (design
/// §3.2/§3.4).
pub(super) fn request_id() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or_default();
    // Four random bytes render as the design's eight hex characters.
    format!("{seconds:x}-{}", random_hex(4))
}

/// The `Referer`: the `[wechat]` page context plus its four scene
/// parameters and the token/eid pair the reference family carries.
///
/// The `eid` slot carries the **shortUri** — the exportId face this
/// milestone does not implement has no session-side `eid` to put there
/// (ASSUMPTION-01), and the request's own identity is the sph code.
pub(super) fn referer(config: &WechatConfig, token: &GeneralToken, work_id: &WorkId) -> String {
    format!(
        "{}?entry_card_type={}&comment_scene={}&appid={}&entry_scene={}&token={}&eid={}",
        config.feed_page_url,
        config.entry_card_type,
        config.comment_scene,
        config.appid,
        config.entry_scene,
        token.expose(),
        work_id.as_str(),
    )
}

/// `count` bytes of random lowercase hex — so `random_hex(4)` is the eight
/// hex characters the `_rid` grammar calls for (the douyin chain's
/// `random_hex` shape, over the already-present `rand`).
fn random_hex(count: usize) -> String {
    let mut rng = rand::rng();
    (0..count)
        .map(|_| format!("{:02x}", rng.random::<u8>()))
        .collect()
}

// ---------------------------------------------------------------------------
// Answer classification + normalization
// ---------------------------------------------------------------------------

/// Classifies a parsed answer into a normalized [`WorkMeta`] or the
/// standard refusal the module doc's table pins.
pub(super) fn normalize_answer(answer: &Value, work_id: &WorkId) -> Result<WorkMeta, AdapterError> {
    let data = &answer["data"];

    // 1. Compliance first (FR-DL-11): a paid/DRM marker refuses before any
    //    other reading of the answer — the red line outranks collection.
    if let Some(refusal) = paid_or_drm(data, work_id) {
        return Err(refusal);
    }

    // 2. An explicit non-zero error code is a refusal, whatever else the
    //    body carries (ASSUMPTION-03 families).
    if let Some(code) = error_code(answer) {
        if code != 0 {
            return Err(refusal_from_code(code, work_id));
        }
    }

    let feed = &data["feedInfo"];
    let author = &data["authorInfo"];

    if !feed.is_object() {
        // No feed block: the degraded author-card-only face is the gate's
        // downgrade signal; nothing at all is the answered-but-empty row.
        return Err(if author.is_object() {
            AdapterError::LoginExpired { platform: PLATFORM }
        } else {
            AdapterError::TargetNotFound {
                platform: PLATFORM,
                work_id: work_id.clone(),
            }
        });
    }

    let media = media_of(feed);
    if media.is_empty() {
        // The degraded-answer classifier (design §3.5, ASSUMPTION-03):
        // author card and/or cover but **no media address at all** is the
        // platform's anonymous/token-less downgrade — never a work. A
        // gallery is never misread here: its `picInfo` entries are media.
        return Err(if is_degraded_answer(feed, author) {
            AdapterError::LoginExpired { platform: PLATFORM }
        } else {
            AdapterError::TargetNotFound {
                platform: PLATFORM,
                work_id: work_id.clone(),
            }
        });
    }

    Ok(WorkMeta {
        platform: PLATFORM,
        // The identity comes from the link (design §3.1), never from the
        // answer.
        work_id: work_id.clone(),
        work_type: detect_work_type(&media),
        author: author_meta(author),
        title: title_composite(author, feed),
        description: first_str(feed, &DESCRIPTION_FIELDS),
        cover_url: first_str(feed, &COVER_FIELDS),
        published_at: published_at(feed),
        media,
        // Audit retention is attached by the caller (`with_audit`), which
        // holds the exact response body its chain received.
        raw_json: None,
    })
}

/// The degraded-answer classifier (design §3.5): an answer whose feed
/// carries **no media address** but still shows the author card or a cover
/// is the platform's anonymous/token-less downgrade.
///
/// A gallery never trips it — `picInfo` entries are media, so
/// `media_of` is non-empty for every collectable gallery.
fn is_degraded_answer(feed: &Value, author: &Value) -> bool {
    author.is_object() || first_str(feed, &COVER_FIELDS).is_some()
}

/// The paid/DRM refusal (FR-DL-11 合规红线), read defensively over the
/// sampled marker family (ASSUMPTION-03): `payInfo.needPay` / `isPaid` and
/// `drmProtected` / `isDrm`, on the feed block and on `data` itself.
fn paid_or_drm(data: &Value, work_id: &WorkId) -> Option<AdapterError> {
    let roots = [&data["feedInfo"], data];
    let paid = roots
        .iter()
        .any(|root| flag_true(root, &["payInfo", "needPay"]) || flag_true(root, &["isPaid"]));
    if paid {
        return Some(AdapterError::PaidContent {
            platform: PLATFORM,
            work_id: work_id.clone(),
        });
    }
    let drm = roots
        .iter()
        .any(|root| flag_true(root, &["drmProtected"]) || flag_true(root, &["isDrm"]));
    if drm {
        return Some(AdapterError::DrmContent {
            platform: PLATFORM,
            work_id: work_id.clone(),
        });
    }
    None
}

/// The answer's error code (ASSUMPTION-03 field family), first present
/// integer wins.
fn error_code(answer: &Value) -> Option<i64> {
    ERROR_CODE_FIELDS
        .iter()
        .find_map(|field| answer[field].as_i64())
}

/// The refusal a non-zero error code translates to (ASSUMPTION-03): the
/// token-gate family → `LoginExpired`, the item-unavailable family →
/// `TargetNotFound`, anything else → the retryable answered-but-unusable
/// bucket (never a guessed terminal variant).
fn refusal_from_code(code: i64, work_id: &WorkId) -> AdapterError {
    if TOKEN_REFUSAL_CODES.contains(&code) {
        return AdapterError::LoginExpired { platform: PLATFORM };
    }
    if FEED_NOT_FOUND_CODES.contains(&code) {
        return AdapterError::TargetNotFound {
            platform: PLATFORM,
            work_id: work_id.clone(),
        };
    }
    sign_failure_str(&format!("the finder-preview answered error code {code}"))
}

/// The content shape (contract: exactly one image is `Image`, two or more
/// an `ImageGallery`), decided by the media list.
fn detect_work_type(media: &[MediaResource]) -> WorkType {
    match media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Image)
        .count()
    {
        0 => WorkType::Video,
        1 => WorkType::Image,
        _ => WorkType::ImageGallery,
    }
}

/// The work's media, in work order: the video stream (h264 → base → h265),
/// the gallery images in `picInfo` array order (array index = `position`),
/// and the original-sound track.
pub(super) fn media_of(feed: &Value) -> Vec<MediaResource> {
    let mut media = Vec::new();
    if let Some(url) = video_url(feed) {
        media.push(MediaResource {
            kind: MediaKind::Video,
            url,
            quality: None,
            position: None,
            watermarked: false,
        });
    }
    for (index, url) in gallery_urls(feed).into_iter().enumerate() {
        media.push(MediaResource {
            kind: MediaKind::Image,
            url,
            quality: None,
            position: Some(index as u32 + 1),
            watermarked: false,
        });
    }
    if let Some(url) = bgm_url(feed) {
        media.push(MediaResource {
            kind: MediaKind::Audio,
            url,
            quality: None,
            position: None,
            watermarked: false,
        });
    }
    media
}

/// The video address, in the reference implementation's preference order:
/// `h264VideoInfo.videoUrl` → the base `videoUrl` → `h265VideoInfo.videoUrl`
/// (`sph_resolver`'s `h264 or base or h265`).
pub(super) fn video_url(feed: &Value) -> Option<String> {
    non_empty_str(&feed["h264VideoInfo"]["videoUrl"])
        .or_else(|| non_empty_str(&feed["videoUrl"]))
        .or_else(|| non_empty_str(&feed["h265VideoInfo"]["videoUrl"]))
}

/// The gallery image addresses in `picInfo` array order (the array order
/// **is** the work order; `mediaType == 2` answers an empty `videoUrl`).
fn gallery_urls(feed: &Value) -> Vec<String> {
    feed["picInfo"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    non_empty_str(&item["url"]).or_else(|| non_empty_str(&item["imageUrl"]))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The original-sound track (`bgmInfo.bgmUrl`).
fn bgm_url(feed: &Value) -> Option<String> {
    non_empty_str(&feed["bgmInfo"]["bgmUrl"])
}

/// The author block (ASSUMPTION-04 candidate spellings; a missing id rides
/// the empty string, the kuaishou precedent).
fn author_meta(author: &Value) -> AuthorMeta {
    AuthorMeta {
        author_id: AuthorId::new(first_str(author, &AUTHOR_ID_FIELDS).unwrap_or_default()),
        nickname: first_str(author, &["nickname"]).unwrap_or_else(|| "unknown".to_owned()),
        avatar_url: first_str(author, &AVATAR_FIELDS),
        bio: first_str(author, &BIO_FIELDS),
    }
}

/// The `作者-描述` title composite (the reference implementation's
/// `profile_from_feed`): nickname and description joined by `-`, the
/// surviving half alone when the other is absent, `None` when neither is.
fn title_composite(author: &Value, feed: &Value) -> Option<String> {
    let nickname = first_str(author, &["nickname"]);
    let description = first_str(feed, &DESCRIPTION_FIELDS);
    match (nickname, description) {
        (Some(nickname), Some(description)) => Some(format!("{nickname}-{description}")),
        (Some(nickname), None) => Some(nickname),
        (None, Some(description)) => Some(description),
        (None, None) => None,
    }
}

/// The first candidate field carrying a non-empty trimmed string.
fn first_str(value: &Value, fields: &[&str]) -> Option<String> {
    fields
        .iter()
        .find_map(|field| non_empty_str(&value[*field]))
}

/// The publication time (ASSUMPTION-04 spellings), read as epoch seconds
/// — an integer, or a numeric string; `None` when no candidate carries
/// one (never an invented timestamp).
fn published_at(feed: &Value) -> Option<i64> {
    PUBLISHED_AT_FIELDS.iter().find_map(|field| {
        let value = &feed[*field];
        value.as_i64().or_else(|| {
            value
                .as_str()
                .and_then(|text| text.trim().parse::<i64>().ok())
        })
    })
}

/// A trimmed, non-empty string value.
fn non_empty_str(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// A defensive boolean-ish flag at a dotted path (`true`, or the integer
/// `1`).
fn flag_true(root: &Value, path: &[&str]) -> bool {
    let mut current = root;
    for segment in path {
        current = &current[*segment];
    }
    current.as_bool() == Some(true) || current.as_i64() == Some(1)
}

/// Attaches the audit payload to a normalized work — the collected
/// response text, scrubbed. The payload stays opaque from here on.
pub(super) fn with_audit(mut meta: WorkMeta, raw_body: &str) -> WorkMeta {
    meta.raw_json = Some(AuditPayload::new(scrub_audit(raw_body)));
    meta
}

// ---------------------------------------------------------------------------
// Audit scrubbing (原始 JSON 留存审计 — 凭据不落留存)
// ---------------------------------------------------------------------------

/// The `generalToken` key family the shared [`redact`] filter's vocabulary
/// does not cover: its `tokens?` alternative needs a word boundary before
/// the key, and the camel-cased `generalToken` (and `general_token`) have
/// none before `Token`. The replacement keeps the key spelling, its quotes,
/// and the original spacing — the shared filter's own shape.
const GENERAL_TOKEN_KEY_VALUE: &str = concat!(
    r#"(?i)(?P<q1>["']?)(?P<key>general[-_ ]?tokens?)(?P<q2>["']?)"#,
    r#"(?P<lead>[ \t]*)(?P<sep>[:=])(?P<ws>[ \t]*)(?P<val>"[^"\n]*"|'[^'\n]*'|\[REDACTED\]|[^,;&\s\]}'"]+)"#,
);

fn general_token_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(GENERAL_TOKEN_KEY_VALUE).expect("the generalToken scrub pattern must compile")
    })
}

/// Scrubs the audit payload: the shared [`redact`] filter first, then the
/// wechat-specific `generalToken` family (module doc). Idempotent — an
/// already-scrubbed value redacts to itself.
pub(super) fn scrub_audit(raw_body: &str) -> String {
    let redacted = redact(raw_body);
    general_token_regex()
        .replace_all(&redacted, scrub_replacement)
        .into_owned()
}

/// Rebuilds one match with the value replaced by [`REDACTED`], keeping the
/// key spelling, its quotes, and the original whitespace (the shared
/// filter's replacement shape).
fn scrub_replacement(caps: &Captures<'_>) -> String {
    format!(
        "{}{}{}{}{}{}{}",
        &caps["q1"],
        &caps["key"],
        &caps["q2"],
        &caps["lead"],
        &caps["sep"],
        &caps["ws"],
        scrubbed_value(&caps["val"]),
    )
}

/// `[REDACTED]` wrapped in the original value's quotes, if it had any.
fn scrubbed_value(original: &str) -> String {
    match original.as_bytes().first() {
        Some(b'"') => format!("\"{REDACTED}\""),
        Some(b'\'') => format!("'{REDACTED}'"),
        _ => REDACTED.to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Response reading helpers
// ---------------------------------------------------------------------------

/// The server's `Retry-After` hint, in seconds, when it reports one.
fn retry_after_hint(response: &reqwest::Response) -> Option<Duration> {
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

/// A capped body read's outcome (the douyin/Kuaishou chains' distinction: a
/// stream that breaks mid-body is transport, a body above the cap is a
/// request-shape refusal).
enum BodyRead {
    /// The body, read whole.
    Complete(Vec<u8>),
    /// The body exceeded the read cap.
    TooLarge,
    /// The stream broke mid-read.
    Transport,
}

/// Reads a response body up to `cap` bytes — a runaway body never enters
/// memory whole.
async fn read_body_capped(mut response: reqwest::Response, cap: usize) -> BodyRead {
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
// Error helpers
// ---------------------------------------------------------------------------

fn network_error(detail: &str) -> AdapterError {
    AdapterError::Network {
        platform: PLATFORM,
        detail: detail.to_owned(),
    }
}

fn sign_failure_str(detail: &str) -> AdapterError {
    AdapterError::SignFailure {
        platform: PLATFORM,
        detail: detail.to_owned(),
    }
}

fn sign_failure(error: crate::platform::douyin::sign::error::SignError) -> AdapterError {
    AdapterError::SignFailure {
        platform: PLATFORM,
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_answer(feed: Value, author: Value) -> Value {
        json!({ "data": { "feedInfo": feed, "authorInfo": author } })
    }

    #[test]
    fn the_request_id_is_hex_seconds_plus_eight_random_hex() {
        let rid = request_id();
        let (seconds, random) = rid.split_once('-').expect("the _rid carries one dash");
        assert!(
            !seconds.is_empty() && seconds.chars().all(|c| c.is_ascii_hexdigit()),
            "the unix-seconds half is hex: {rid}"
        );
        assert_eq!(random.len(), 8, "eight random hex chars: {rid}");
        assert!(random.chars().all(|c| c.is_ascii_hexdigit()), "{rid}");
    }

    #[test]
    fn the_request_body_carries_the_token_and_the_short_uri() {
        let token = GeneralToken::new("synthetic-general-token-0001");
        let body: Value =
            serde_json::from_str(&request_body(&token, &WorkId::new("synthetic0001")))
                .expect("the request body parses");
        assert_eq!(
            body["baseReq"]["generalToken"],
            "synthetic-general-token-0001"
        );
        assert_eq!(body["shortUri"], "synthetic0001");
        assert!(
            body["baseReq"].as_object().expect("baseReq").len() == 1,
            "the baseReq carries the generalToken only"
        );
    }

    #[test]
    fn the_referer_carries_the_configured_scene_parameters() {
        let config = WechatConfig {
            feed_page_url: "https://channels.weixin.qq.com/finder-preview/pages/feed".to_owned(),
            entry_card_type: 48,
            comment_scene: 39,
            appid: 0,
            entry_scene: 0,
        };
        let referer = referer(
            &config,
            &GeneralToken::new("synthetic-general-token-0001"),
            &WorkId::new("synthetic0001"),
        );
        assert!(referer.starts_with(&config.feed_page_url));
        assert!(referer.contains("entry_card_type=48"));
        assert!(referer.contains("comment_scene=39"));
        assert!(referer.contains("appid=0"));
        assert!(referer.contains("entry_scene=0"));
        assert!(referer.contains("token=synthetic-general-token-0001"));
        assert!(referer.contains("eid=synthetic0001"));
    }

    #[test]
    fn the_video_preference_is_h264_then_base_then_h265() {
        let all = json!({
            "h264VideoInfo": {"videoUrl": "https://v.example/h264.mp4"},
            "videoUrl": "https://v.example/base.mp4",
            "h265VideoInfo": {"videoUrl": "https://v.example/h265.mp4"},
        });
        assert_eq!(
            video_url(&all).as_deref(),
            Some("https://v.example/h264.mp4")
        );
        let base_and_h265 = json!({
            "videoUrl": "https://v.example/base.mp4",
            "h265VideoInfo": {"videoUrl": "https://v.example/h265.mp4"},
        });
        assert_eq!(
            video_url(&base_and_h265).as_deref(),
            Some("https://v.example/base.mp4")
        );
        let h265_only = json!({"h265VideoInfo": {"videoUrl": "https://v.example/h265.mp4"}});
        assert_eq!(
            video_url(&h265_only).as_deref(),
            Some("https://v.example/h265.mp4")
        );
        assert_eq!(video_url(&json!({"videoUrl": "  "})), None);
    }

    #[test]
    fn the_gallery_positions_follow_the_picinfo_array_order() {
        let feed = json!({
            "picInfo": [
                {"url": "https://p.example/1.jpeg"},
                {"url": "https://p.example/2.jpeg"},
                {"url": ""},
                {"url": "https://p.example/3.jpeg"}
            ],
            "bgmInfo": {"bgmUrl": "https://a.example/bgm.mp3"}
        });
        let media = media_of(&feed);
        let images: Vec<&MediaResource> = media
            .iter()
            .filter(|entry| entry.kind == MediaKind::Image)
            .collect();
        assert_eq!(images.len(), 3, "the empty entry drops");
        for (index, image) in images.iter().enumerate() {
            assert_eq!(image.position, Some(index as u32 + 1));
        }
        assert_eq!(media.last().expect("bgm").kind, MediaKind::Audio);
    }

    #[test]
    fn paid_and_drm_markers_refuse_before_any_other_reading() {
        let paid = json!({"data": {"feedInfo": {
            "payInfo": {"needPay": true},
            "videoUrl": "https://v.example/paid.mp4"
        }}});
        let error = normalize_answer(&paid, &WorkId::new("synthetic0003"))
            .expect_err("paid content must be refused");
        assert!(matches!(error, AdapterError::PaidContent { .. }));
        assert!(!error.is_retryable());

        let drm = json!({"data": {"feedInfo": {
            "drmProtected": true,
            "videoUrl": "https://v.example/drm.mp4"
        }}});
        let error = normalize_answer(&drm, &WorkId::new("synthetic0004"))
            .expect_err("restricted content must be refused");
        assert!(matches!(error, AdapterError::DrmContent { .. }));
        assert_eq!(error.code(), "drm_content");
    }

    #[test]
    fn a_degraded_answer_is_the_gate_signal_not_a_work() {
        // Author card + cover, no media at all.
        let degraded = feed_answer(
            json!({"coverUrl": "https://p.example/cover.jpeg"}),
            json!({"nickname": "拾光示例作者"}),
        );
        let error = normalize_answer(&degraded, &WorkId::new("synthetic0007"))
            .expect_err("a degraded answer is no work");
        assert!(matches!(error, AdapterError::LoginExpired { .. }));

        // Author card only, no feed block at all.
        let author_only = json!({"data": {"authorInfo": {"nickname": "拾光示例作者"}}});
        let error = normalize_answer(&author_only, &WorkId::new("synthetic0007"))
            .expect_err("an author-card-only answer is no work");
        assert!(matches!(error, AdapterError::LoginExpired { .. }));

        // Nothing at all: the answered-but-empty row.
        let empty = json!({"data": {}});
        let error = normalize_answer(&empty, &WorkId::new("synthetic0008"))
            .expect_err("an empty answer names nothing");
        assert!(matches!(error, AdapterError::TargetNotFound { .. }));
    }

    #[test]
    fn a_gallery_is_never_misread_as_degraded() {
        let gallery = feed_answer(
            json!({"picInfo": [{"url": "https://p.example/1.jpeg"}]}),
            json!({"nickname": "拾光示例作者"}),
        );
        let meta = normalize_answer(&gallery, &WorkId::new("synthetic0005")).expect("a gallery");
        assert_eq!(meta.work_type, WorkType::Image);
    }

    #[test]
    fn error_codes_translate_to_their_families() {
        let token_refusal = json!({"errCode": TOKEN_REFUSAL_CODES[1], "data": {}});
        let error = normalize_answer(&token_refusal, &WorkId::new("synthetic0001"))
            .expect_err("a token refusal is terminal");
        assert!(matches!(error, AdapterError::LoginExpired { .. }));

        let not_found = json!({"errCode": FEED_NOT_FOUND_CODES[0], "data": {}});
        let error = normalize_answer(&not_found, &WorkId::new("synthetic9999"))
            .expect_err("an item-unavailable code names nothing");
        assert!(matches!(error, AdapterError::TargetNotFound { .. }));

        let unknown = json!({"errCode": 999999, "data": {}});
        let error = normalize_answer(&unknown, &WorkId::new("synthetic0001"))
            .expect_err("an unknown code is the retryable bucket");
        assert!(matches!(error, AdapterError::SignFailure { .. }));
        assert!(error.is_retryable());
    }

    #[test]
    fn the_title_is_the_author_dash_description_composite() {
        let both = feed_answer(
            json!({"description": "示例描述", "videoUrl": "https://v.example/1.mp4"}),
            json!({"nickname": "拾光示例作者"}),
        );
        let meta = normalize_answer(&both, &WorkId::new("synthetic0001")).expect("a work");
        assert_eq!(meta.title.as_deref(), Some("拾光示例作者-示例描述"));
        assert_eq!(meta.description.as_deref(), Some("示例描述"));

        let nickname_only = feed_answer(
            json!({"videoUrl": "https://v.example/1.mp4"}),
            json!({"nickname": "拾光示例作者"}),
        );
        let meta = normalize_answer(&nickname_only, &WorkId::new("synthetic0001")).expect("a work");
        assert_eq!(meta.title.as_deref(), Some("拾光示例作者"));
        assert!(meta.description.is_none(), "never an invented description");
    }

    #[test]
    fn the_audit_payload_scrubs_the_general_token() {
        let body = r#"{"data":{"feedInfo":{"videoUrl":"https://v.example/1.mp4"}},"baseReq":{"generalToken":"synthetic-general-token-0001"}}"#;
        let scrubbed = scrub_audit(body);
        assert!(
            !scrubbed.contains("synthetic-general-token-0001"),
            "the token must not survive: {scrubbed}"
        );
        assert!(scrubbed.contains(REDACTED));
        assert!(scrubbed.contains(r#""videoUrl":"https://v.example/1.mp4""#));
        // Idempotent: a second pass does not grow the placeholder.
        assert_eq!(scrub_audit(&scrubbed), scrubbed);
    }
}
