//! Kuaishou work-metadata collection (T 5.3): the fetch half of the download
//! pipeline — `fetch_work_meta`'s real implementation behind the adapter's
//! [`PlatformAdapter`] entry point — plus the GraphQL web-send seam the
//! listing walk ([`super::list`]) shares.
//!
//! # The chain (ASSUMPTION ledger)
//!
//! Kuaishou is collected over the **web GraphQL endpoint** (`POST /graphql`,
//! the `visionVideoDetail` operation, `photoId`-keyed). The chain sends
//! **no signature** — the on-rail directive's default expectation is no
//! a_bogus family for this platform, and no signing code exists here (the
//! `[kuaishou]` table of `sign_config.toml` carries only the `did` device
//! cookie; see [`super::sign`]). **If the L5 smoke shows the chain needs
//! signing, that is a stop-and-report-Lead trigger** (whether to reuse
//! `platform/douyin/sign/`'s modules or adopt a new algorithm is the Lead's
//! ruling) — never a self-introduced one.
//!
//! Endpoint facts the reference family does not pin are ASSUMPTION-flagged
//! below and acceptance is mock contract-driven (the douyin [`list`] /
//! TikTok [`meta`] modules' ledger discipline): the real chain verifies at
//! the L5 smoke.
//!
//! | GraphQL answer | Expected | Note |
//! |---|---|---|
//! | 200 + `data.visionVideoDetail.status 0` + `photo` | [`WorkMeta`] (tiers, watermark-first, audit retained) | the happy row |
//! | HTTP 429 (+`Retry-After`) | [`AdapterError::RateLimited`] | the server's wait hint rides along |
//! | `data.visionVideoDetail.status 401` | [`AdapterError::LoginExpired`] | ASSUMPTION: the login-required status family; ERR-04, terminal |
//! | `data.visionVideoDetail.status 1000001` | [`AdapterError::TargetNotFound`] | ASSUMPTION: the item-unavailable code family (作品已删除或链接错误) |
//! | `status 0` with no `photo` | [`AdapterError::TargetNotFound`] | the answered-but-empty row (douyin's Empty caliber) |
//! | other `status` / non-200 / non-JSON / empty body | [`AdapterError::SignFailure`] | ERR-01, retryable — the answered-but-unusable bucket. The chain signs nothing, so the bucket means risk-control or schema drift (the i18n copy's 风控限流 reading); a real signature need surfaces here first and is the stop-and-report-Lead trigger (module doc above) |
//! | transport / broken body | [`AdapterError::Network`] | ERR-01, retryable |
//! | `photo.timestamp` | `WorkMeta.published_at`, read as **seconds** | ASSUMPTION: the field's unit — public references describe Kuaishou's web GraphQL `timestamp` as **milliseconds**, and the reference family pins neither; the fixtures carry 10-digit second-epoch values, acceptance is mock contract-driven, and the L5 smoke explicitly verifies the unit (an ms answer is a 1000× off-by-unit — a one-line normalizer fix) |
//!
//! # Paid / DRM detection (FR-DL-11, 合规红线)
//!
//! Kuaishou's paid content (付费短剧 family) and DRM-restricted media have
//! no reference-pinned field spellings; the markers below are
//! **ASSUMPTION-flagged** and read defensively (the M5 query document does
//! not request them — a schema-verified spelling joins the query at L5), so
//! a paid/restricted work is refused the moment the response carries the
//! family:
//!
//! * Paid: `photo.payInfo.needPay == true` →
//!   [`AdapterError::PaidContent`] (ERR-02, never retried).
//! * DRM/restricted: `photo.drmProtected == true` →
//!   [`AdapterError::DrmContent`] (ERR-02, never retried).
//!
//! # Watermark-first media selection (FR-DL-10)
//!
//! Video: every `photo.manifest.adaptationSet[].representation[]` tier
//! enters [`WorkMeta::media`] in response order, quality-labeled by the
//! representation's `height` as `<N>p` (present in the fixtures, read
//! defensively — not requested by the M5 query document; absent on the real
//! chain until L5 adds the field). Within a representation the `url` plus
//! every `backupUrl` (string or array spelling) are the candidates in
//! response order, the non-watermarked URLs preferred (`watermarked:
//! false`), the watermarked flavor surviving only when a tier has nothing
//! else (`watermarked: true`, FR-DL-10-A2). With no manifest, `photo.photoUrl`
//! — the direct stream, ASSUMPTION: clean. Gallery images
//! (`photo.movieList[].imageUrl`) take each item's URL at positions 1..N in
//! item order, a URL-hint watermark marking the entry true. Covers and
//! avatars are never watermarked (contract). The URL hints: `watermark`
//! (covers `watermark=1`, `watermark_image`, `owner_watermark`, path
//! segments) and `playwm` — the douyin hint list's portable core.
//!
//! # Audit retention (原始 JSON 留存审计)
//!
//! The GraphQL response body is retained — after the [`redact`] filter
//! scrubbed credential-shaped values — as [`WorkMeta::raw_json`], opaque to
//! every consumer.
//!
//! # Sessions (UL #4)
//!
//! The GraphQL chain works without a session: the config table's `did`
//! cookie rides every request as the anonymous device face. A supplied
//! session rides its raw Cookie header verbatim; a session-supplied `did`
//! wins over the config's (the logged-in device identity the server
//! expects).
//!
//! # Music (下载配置: 音乐)
//!
//! The Kuaishou photo object carries no separate music-track field (the
//! audio is baked into the video stream) — the media list is the video
//! tiers or the gallery images, whatever the platform exposes.

use std::time::Duration;

use serde_json::{json, Value};

use super::sign::KuaishouSignConfig;
use super::url::DESKTOP_USER_AGENT;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuditPayload, AuthorId, AuthorMeta, MediaKind, MediaResource,
    WorkId, WorkMeta, WorkType,
};
use crate::utils::redact::redact;

// ---------------------------------------------------------------------------
// Endpoints and constants (the ASSUMPTION ledger's request half)
// ---------------------------------------------------------------------------

/// The web GraphQL endpoint (ASSUMPTION ledger: the single POST endpoint
/// every operation — detail and listing alike — rides).
pub(super) const GRAPHQL_ENDPOINT: &str = "https://www.kuaishou.com/graphql";

/// ASSUMPTION (module doc): the login-required status family inside the
/// `visionVideoDetail` answer.
const LOGIN_REQUIRED_STATUS: i64 = 401;

/// ASSUMPTION (module doc): the item-unavailable status code family.
pub(super) const ITEM_UNAVAILABLE_STATUS: i64 = 1000001;

/// GraphQL-response body read cap (the douyin/TikTok chains' budget).
pub(super) const GRAPHQL_BODY_CAP: usize = 4 * 1024 * 1024;

/// The GraphQL request headers (the douyin WEB_HEADERS shape over the
/// Kuaishou origin/referer; the JSON content type the POST body adds). The
/// user agent is the one the URL parser's expansion client already
/// carries.
pub(super) const WEB_HEADERS: [(&str, &str); 6] = [
    ("Origin", "https://www.kuaishou.com"),
    ("Referer", "https://www.kuaishou.com/"),
    ("Accept", "*/*"),
    ("Accept-Language", "zh-CN,zh;q=0.9"),
    ("Content-Type", "application/json"),
    ("User-Agent", DESKTOP_USER_AGENT),
];

/// The `visionVideoDetail` GraphQL document (ASSUMPTION ledger: the
/// operation's field set — the request grammar lives in code, not in
/// `sign_config.toml`; a schema change is a code change). The paid/DRM
/// markers and the representation `height` are deliberately NOT requested
/// (module docs): an unverified field name would fail the whole GraphQL
/// request, so they are read defensively from whatever the answer carries.
pub(super) const DETAIL_QUERY: &str = "query visionVideoDetail($photoId: String) { \
visionVideoDetail(photoId: $photoId, page: search) { status type photo { id caption timestamp \
coverUrl photoUrl author { id name qimg } movieList { imageUrl } manifest { adaptationSet { \
representation { id url backupUrl } } } } } }";

// ---------------------------------------------------------------------------
// The signed web-send seam (shared with the listing walk)
// ---------------------------------------------------------------------------

/// One GraphQL request's face — the operation plus its variables (the
/// cookie face is built per call, so a session swap is a call away).
#[derive(Debug, Clone)]
pub(super) struct WebSendSpec {
    /// The GraphQL operation name (e.g. `visionVideoDetail`).
    pub(super) operation: &'static str,
    /// The GraphQL document text.
    pub(super) query: &'static str,
    /// The variables, in order.
    pub(super) variables: Vec<(String, String)>,
}

impl WebSendSpec {
    /// One operation face.
    pub(super) fn new(
        operation: &'static str,
        query: &'static str,
        variables: Vec<(String, String)>,
    ) -> Self {
        Self {
            operation,
            query,
            variables,
        }
    }

    /// The POST body's JSON serialization.
    pub(super) fn body(&self) -> String {
        let variables: serde_json::Map<String, Value> = self
            .variables
            .iter()
            .map(|(name, value)| (name.clone(), Value::String(value.clone())))
            .collect();
        json!({
            "operationName": self.operation,
            "query": self.query,
            "variables": variables,
        })
        .to_string()
    }
}

/// The request cookie face: the config table's `did` device cookie rides
/// every request; a session-supplied `did` wins (the logged-in device
/// identity the server expects) and the session's cookies then ride
/// verbatim.
pub(super) fn cookie_face(config: &KuaishouSignConfig, session: Option<&AdapterSession>) -> String {
    match session {
        Some(session) if cookie_value(session.as_cookie_header(), "did").is_some() => {
            session.as_cookie_header().to_owned()
        }
        Some(session) => {
            format!("did={}; {}", config.web_did, session.as_cookie_header())
        }
        None => format!("did={}", config.web_did),
    }
}

/// One GraphQL answer, whole: the parsed JSON plus the exact raw body text
/// (lossy UTF-8) — the detail chain's audit retention needs the body
/// exactly as received, never a re-serialization.
pub(super) struct GraphqlAnswer {
    /// The response body parsed as a JSON object.
    pub(super) data: Value,
    /// The raw response body text, exactly as received (pre-redaction).
    pub(super) raw_body: String,
}

/// Sends one GraphQL POST and classifies the answer into parsed JSON plus
/// the raw body, following the module doc's table (the ladder both the
/// detail and the listing walk share). `context` names the operation in
/// log-side failure detail strings.
pub(super) async fn graphql_answer(
    client: &reqwest::Client,
    cookie_face: &str,
    spec: &WebSendSpec,
    context: &str,
) -> Result<GraphqlAnswer, AdapterError> {
    let response = match client
        .post(GRAPHQL_ENDPOINT)
        .headers(request_headers())
        .header("Cookie", cookie_face)
        .body(spec.body())
        .send()
        .await
    {
        Ok(response) => response,
        Err(error) => {
            // A send-level transport failure is the ERR-01 network family.
            tracing::debug!(error = %error, context, "the graphql transport failed");
            return Err(network_error(&format!("the {context} transport failed")));
        }
    };

    let status = response.status().as_u16();
    if status == 429 {
        return Err(AdapterError::RateLimited {
            platform: PLATFORM,
            retry_after: retry_after_hint(&response),
        });
    }
    if status != 200 {
        return Err(sign_failure_str(&format!(
            "the {context} endpoint answered {status}"
        )));
    }

    match read_body_capped(response, GRAPHQL_BODY_CAP).await {
        BodyRead::Complete(body) if !body.is_empty() => {
            match serde_json::from_slice::<Value>(&body) {
                Ok(data) if data.is_object() => Ok(GraphqlAnswer {
                    data,
                    raw_body: String::from_utf8_lossy(&body).into_owned(),
                }),
                _ => Err(sign_failure_str(&format!(
                    "the {context} answered non-JSON"
                ))),
            }
        }
        BodyRead::Complete(_) => Err(sign_failure_str(&format!(
            "the {context} answered an empty body"
        ))),
        BodyRead::TooLarge => Err(sign_failure_str(&format!(
            "the {context} body was unreadable"
        ))),
        BodyRead::Transport => Err(network_error(&format!("the {context} body read failed"))),
    }
}

/// The web headers as a reqwest header map.
fn request_headers() -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    for (name, value) in WEB_HEADERS {
        headers.insert(
            reqwest::header::HeaderName::from_bytes(name.as_bytes())
                .expect("the web header names parse"),
            reqwest::header::HeaderValue::from_str(value).expect("the web header values parse"),
        );
    }
    headers
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Collects one Kuaishou work's metadata (module doc: the chain, the
/// translation table, the ASSUMPTION ledger). `session` supplies cookies
/// per call; `None` is the anonymous shape (the config `did`).
pub(crate) async fn fetch_work_meta(
    client: &reqwest::Client,
    work_id: &WorkId,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    // The externalized platform parameters; a missing config is a hard stop
    // surfaced as SignFailure (loud, never a silent default — the
    // registration-time caliber in the module docs of [`super::sign`]).
    let config = super::sign::KuaishouSignConfig::load_default().map_err(sign_failure)?;
    let cookies = cookie_face(&config, session);

    let spec = WebSendSpec::new(
        "visionVideoDetail",
        DETAIL_QUERY,
        vec![("photoId".to_owned(), work_id.as_str().to_owned())],
    );
    let answer = graphql_answer(client, &cookies, &spec, "detail").await?;

    let detail = &answer.data["data"]["visionVideoDetail"];
    if !detail.is_object() {
        // An answer without the operation's object is schema drift — the
        // answered-but-unusable bucket (module doc).
        return Err(sign_failure_str(
            "the detail answer carried no visionVideoDetail object",
        ));
    }
    match detail["status"].as_i64().unwrap_or(0) {
        0 => {}
        LOGIN_REQUIRED_STATUS => {
            return Err(AdapterError::LoginExpired { platform: PLATFORM });
        }
        ITEM_UNAVAILABLE_STATUS => {
            return Err(AdapterError::TargetNotFound {
                platform: PLATFORM,
                work_id: work_id.clone(),
            });
        }
        other => {
            return Err(sign_failure_str(&format!(
                "the detail answered status {other}"
            )));
        }
    }

    let photo = &detail["photo"];
    if !photo.is_object() {
        // The answered-but-empty row: the closest contract semantic is
        // 作品已删除或链接错误 (douyin's Empty caliber).
        return Err(AdapterError::TargetNotFound {
            platform: PLATFORM,
            work_id: work_id.clone(),
        });
    }

    normalize_photo(photo, work_id).map(|meta| with_audit(meta, &answer.raw_body))
}

// ---------------------------------------------------------------------------
// Normalization: photo → WorkMeta
// ---------------------------------------------------------------------------

/// Normalizes a raw `photo` object into [`WorkMeta`], refusing paid/DRM
/// content first (合规红线 — module doc's markers).
pub(super) fn normalize_photo(photo: &Value, work_id: &WorkId) -> Result<WorkMeta, AdapterError> {
    // Paid content (module doc): refused regardless of any purchase state.
    if photo["payInfo"]["needPay"].as_bool() == Some(true) {
        return Err(AdapterError::PaidContent {
            platform: PLATFORM,
            work_id: work_id.clone(),
        });
    }

    // DRM/restricted (module doc).
    if photo["drmProtected"].as_bool() == Some(true) {
        return Err(AdapterError::DrmContent {
            platform: PLATFORM,
            work_id: work_id.clone(),
        });
    }

    let work_type = detect_work_type(photo);
    let author = &photo["author"];

    let mut media = Vec::new();
    match work_type {
        WorkType::Video => media.extend(video_media(photo)),
        WorkType::ImageGallery | WorkType::Image => media.extend(gallery_media(photo)),
    }

    // Kuaishou names a work only through its `caption` — like douyin's
    // `desc`, there is no separate title field to read.
    let text = photo["caption"]
        .as_str()
        .map(str::trim)
        .filter(|caption| !caption.is_empty())
        .map(str::to_owned);

    Ok(WorkMeta {
        platform: PLATFORM,
        work_id: work_id.clone(),
        work_type,
        author: AuthorMeta {
            // The platform-side stable id (UL #2): the photo author's `id`
            // (the principalId the profile URL and the listing key on).
            author_id: AuthorId::new(author["id"].as_str().map(str::trim).unwrap_or_default()),
            nickname: author["name"].as_str().unwrap_or("unknown").to_owned(),
            avatar_url: author["qimg"]
                .as_str()
                .map(str::trim)
                .filter(|url| !url.is_empty())
                .map(str::to_owned),
            // The Kuaishou photo author block carries no bio field (module
            // doc: 音乐 note's sibling honesty — the profile-level bio
            // arrives when a profile query joins the chain at L5).
            bio: None,
        },
        title: text.clone(),
        description: text,
        cover_url: photo["coverUrl"]
            .as_str()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_owned),
        published_at: photo["timestamp"].as_i64(),
        media,
        // Audit retention is attached by the caller (`with_audit`), which
        // holds the exact response body its chain received.
        raw_json: None,
    })
}

/// Attaches the audit payload to a normalized work — the collected response
/// text, scrubbed. The payload stays opaque from here on.
pub(super) fn with_audit(mut meta: WorkMeta, raw_body: &str) -> WorkMeta {
    meta.raw_json = Some(AuditPayload::new(redact(raw_body)));
    meta
}

/// The content shape (contract: exactly one image is `Image`, two or more
/// an `ImageGallery`), decided by the movieList items.
fn detect_work_type(photo: &Value) -> WorkType {
    match gallery_items(photo).len() {
        0 => WorkType::Video,
        1 => WorkType::Image,
        _ => WorkType::ImageGallery,
    }
}

/// The gallery item list: `photo.movieList` (empty or absent on video
/// works).
fn gallery_items(photo: &Value) -> Vec<&Value> {
    photo["movieList"]
        .as_array()
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

/// The video media of a photo: every manifest representation tier in
/// response order, falling back to the direct `photoUrl` stream
/// (ASSUMPTION: clean).
fn video_media(photo: &Value) -> Vec<MediaResource> {
    let mut media = Vec::new();
    for representation in manifest_representations(photo) {
        let urls = representation_urls(representation);
        if urls.is_empty() {
            continue;
        }
        push_tier(&mut media, &urls, quality_label(representation), false);
    }
    if !media.is_empty() {
        return media;
    }
    if let Some(url) = photo["photoUrl"]
        .as_str()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        let url = url.to_owned();
        push_tier(&mut media, std::slice::from_ref(&url), None, false);
    }
    media
}

/// The manifest's representation list: every
/// `manifest.adaptationSet[].representation[]` entry, in response order
/// (the two-level walk the Kuaishou manifest nests).
fn manifest_representations(photo: &Value) -> Vec<&Value> {
    photo["manifest"]["adaptationSet"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|adaptation| adaptation["representation"].as_array())
        .flatten()
        .collect()
}

/// A representation's candidate URLs: `url` plus every `backupUrl` (both the
/// string and the array spellings the family serves), response order kept,
/// empty entries dropped.
fn representation_urls(representation: &Value) -> Vec<String> {
    let mut urls = Vec::new();
    if let Some(url) = representation["url"]
        .as_str()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        urls.push(url.to_owned());
    }
    match &representation["backupUrl"] {
        Value::Array(items) => {
            for item in items {
                if let Some(url) = item.as_str().map(str::trim).filter(|url| !url.is_empty()) {
                    urls.push(url.to_owned());
                }
            }
        }
        Value::String(url) => {
            let url = url.trim();
            if !url.is_empty() {
                urls.push(url.to_owned());
            }
        }
        _ => {}
    }
    urls
}

/// Emits one tier's candidates: every non-watermarked URL (response order
/// kept, `watermarked: false`), or — only when the tier has nothing else —
/// the first watermarked address (`watermarked: true`, FR-DL-10-A2).
pub(super) fn push_tier(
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

/// The gallery media, in item order: each item's `imageUrl` at the item's
/// position (1-based), watermarked when the URL says so.
fn gallery_media(photo: &Value) -> Vec<MediaResource> {
    gallery_items(photo)
        .into_iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let url = item["imageUrl"]
                .as_str()
                .map(str::trim)
                .filter(|url| !url.is_empty())?;
            Some(MediaResource {
                kind: MediaKind::Image,
                url: url.to_owned(),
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

/// The quality label of a representation: its `height` as `<N>p` (read
/// defensively — module doc; `None` when the answer carries none).
fn quality_label(representation: &Value) -> Option<String> {
    let height = representation["height"].as_i64()?;
    if height <= 0 {
        return None;
    }
    Some(format!("{height}p"))
}

/// Whether a media URL carries a watermark hint — the douyin hint list's
/// portable core (`watermark` covers `watermark=1`, `watermark_image`,
/// `owner_watermark`, and path segments; `playwm` the legacy stream
/// marker).
pub(super) fn is_watermarked_url(url: &str) -> bool {
    let normalized = url.to_ascii_lowercase();
    normalized.contains("watermark") || normalized.contains("playwm")
}

// ---------------------------------------------------------------------------
// Response classification helpers
// ---------------------------------------------------------------------------

/// The value of a cookie name in a raw `Cookie` header value (last pair
/// wins, dict semantics; malformed entries dropped).
pub(super) fn cookie_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    header
        .split(';')
        .filter_map(|item| item.split_once('='))
        .filter(|(key, _)| key.trim() == name)
        .next_back()
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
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
// Error helpers
// ---------------------------------------------------------------------------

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

fn sign_failure(error: crate::platform::douyin::sign::error::SignError) -> AdapterError {
    AdapterError::SignFailure {
        platform: PLATFORM,
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_face_layers_the_config_did_under_the_session() {
        let config = KuaishouSignConfig {
            web_did: "web_configdid000000000000000000000000".to_owned(),
        };
        // Anonymous: the config did alone.
        assert_eq!(
            cookie_face(&config, None),
            "did=web_configdid000000000000000000000000"
        );
        // A session without a did: the config did fronts the session verbatim.
        let session = AdapterSession::new("kuaishou.server.st=synthetic; other=1".to_owned());
        assert_eq!(
            cookie_face(&config, Some(&session)),
            "did=web_configdid000000000000000000000000; kuaishou.server.st=synthetic; other=1"
        );
        // A session-supplied did wins (the logged-in device identity).
        let session = AdapterSession::new(
            "did=web_sessiondid0000000000000000000000; kuaishou.server.st=synthetic".to_owned(),
        );
        assert_eq!(
            cookie_face(&config, Some(&session)),
            "did=web_sessiondid0000000000000000000000; kuaishou.server.st=synthetic"
        );
    }

    #[test]
    fn cookie_values_parse_the_last_pair() {
        let header = "did=abc; broken; did=second; kuaishou.server.st=t";
        assert_eq!(cookie_value(header, "did"), Some("second"));
        assert_eq!(cookie_value(header, "kuaishou.server.st"), Some("t"));
        assert_eq!(cookie_value(header, "absent"), None);
    }

    #[test]
    fn watermark_hints_match_the_portable_core() {
        for url in [
            "https://v16-webapp.example/video/tos/watermark-synthetic.mp4",
            "https://www.kuaishou.com/api/play/?photo_id=1&watermark=1",
            "https://x/owner_watermark_image.jpeg",
            "https://v26.example/video/tos/playwm-abc.mp4",
            "https://X/WATERMARK/upper.mp4",
        ] {
            assert!(is_watermarked_url(url), "must read as watermarked: {url}");
        }
        assert!(!is_watermarked_url(
            "https://v16-webapp.example/video/tos/clean.mp4"
        ));
    }

    /// The request face: the POST body carries the operation name, the
    /// document, and the variables.
    #[test]
    fn the_spec_body_carries_operation_query_and_variables() {
        let spec = WebSendSpec::new(
            "visionVideoDetail",
            DETAIL_QUERY,
            vec![("photoId".to_owned(), "3xsynthetic0001".to_owned())],
        );
        let body: Value = serde_json::from_str(&spec.body()).expect("the body parses");
        assert_eq!(body["operationName"], "visionVideoDetail");
        assert_eq!(body["query"], DETAIL_QUERY);
        assert_eq!(body["variables"]["photoId"], "3xsynthetic0001");
    }

    #[test]
    fn video_media_walks_the_manifest_tiers() {
        let photo = serde_json::json!({
            "manifest": {"adaptationSet": [
                {"representation": [
                    {"id": "1", "url": "https://v16.example/clean-1080.mp4",
                     "backupUrl": "https://v19.example/clean-1080-mirror.mp4", "height": 1080},
                    {"id": "2", "url": "https://v16.example/playwm-720.mp4",
                     "backupUrl": ["https://v19.example/clean-720.mp4", ""], "height": 720}
                ]},
                {"representation": [
                    {"id": "3", "url": "https://v16.example/clean-540.mp4", "backupUrl": "https://v19.example/clean-540.mp4"}
                ]}
            ]}
        });
        let media = video_media(&photo);
        assert_eq!(media.len(), 5);
        assert_eq!(media[0].url, "https://v16.example/clean-1080.mp4");
        assert_eq!(media[1].url, "https://v19.example/clean-1080-mirror.mp4");
        assert_eq!(media[0].quality.as_deref(), Some("1080p"));
        assert_eq!(media[2].url, "https://v19.example/clean-720.mp4");
        assert_eq!(media[2].quality.as_deref(), Some("720p"));
        assert_eq!(media[3].url, "https://v16.example/clean-540.mp4");
        assert_eq!(
            media[4].url, "https://v19.example/clean-540.mp4",
            "the backupUrl candidate enters too (both clean)"
        );
        assert!(media[3].quality.is_none(), "no height, no label");
        assert!(media.iter().all(|entry| !entry.watermarked));
    }

    #[test]
    fn video_media_falls_back_to_the_direct_stream() {
        let photo = serde_json::json!({"photoUrl": "https://v16.example/direct.mp4"});
        let media = video_media(&photo);
        assert_eq!(media.len(), 1);
        assert_eq!(media[0].url, "https://v16.example/direct.mp4");
        assert!(!media[0].watermarked);
        assert!(media[0].quality.is_none());
    }

    #[test]
    fn gallery_media_positions_items_and_marks_hinted_urls() {
        let photo = serde_json::json!({
            "movieList": [
                {"imageUrl": "https://p16.example/1.jpeg"},
                {"imageUrl": "https://p16.example/watermark-2.jpeg"},
                {"imageUrl": "https://p19.example/3.webp"}
            ]
        });
        let media = gallery_media(&photo);
        assert_eq!(media.len(), 3);
        assert_eq!(media[0].position, Some(1));
        assert_eq!(media[1].position, Some(2));
        assert_eq!(media[2].position, Some(3));
        assert!(!media[0].watermarked);
        assert!(media[1].watermarked, "the hinted URL is marked");
        assert!(!media[2].watermarked);
    }

    #[test]
    fn paid_and_drm_works_are_refused_before_normalization() {
        let paid = serde_json::json!({
            "id": "3xsynthetic0003",
            "caption": "付费短剧",
            "payInfo": {"needPay": true}
        });
        let error = normalize_photo(&paid, &WorkId::new("3xsynthetic0003"))
            .expect_err("paid work must be refused");
        assert!(matches!(error, AdapterError::PaidContent { .. }));
        assert!(!error.is_retryable());
        assert_eq!(error.code(), "paid_content");

        let drm = serde_json::json!({
            "id": "3xsynthetic0004",
            "drmProtected": true
        });
        let error = normalize_photo(&drm, &WorkId::new("3xsynthetic0004"))
            .expect_err("restricted work must be refused");
        assert!(matches!(error, AdapterError::DrmContent { .. }));
        assert!(!error.is_retryable());
        assert_eq!(error.code(), "drm_content");
    }

    #[test]
    fn normalize_fills_a_video_work() {
        let photo = serde_json::json!({
            "id": "3xsynthetic0001",
            "caption": "示例视频：城市夜景延时摄影",
            "timestamp": 1730200000,
            "coverUrl": "https://p16.example/cover.jpeg",
            "photoUrl": "https://v16.example/direct.mp4",
            "author": {
                "id": "3xsyntheticuser0001",
                "name": "拾光示例作者",
                "qimg": "https://p16.example/avatar.jpeg"
            },
            "manifest": {"adaptationSet": [
                {"representation": [
                    {"id": "1", "url": "https://v16.example/1080.mp4", "height": 1080}
                ]}
            ]}
        });
        let meta = normalize_photo(&photo, &WorkId::new("3xsynthetic0001")).expect("work");
        assert_eq!(meta.platform.as_str(), "kuaishou");
        assert_eq!(meta.work_id.as_str(), "3xsynthetic0001");
        assert_eq!(meta.work_type, WorkType::Video);
        assert_eq!(meta.title.as_deref(), Some("示例视频：城市夜景延时摄影"));
        assert_eq!(meta.author.author_id.as_str(), "3xsyntheticuser0001");
        assert_eq!(meta.author.nickname, "拾光示例作者");
        assert_eq!(
            meta.author.avatar_url.as_deref(),
            Some("https://p16.example/avatar.jpeg")
        );
        assert!(
            meta.author.bio.is_none(),
            "the photo author block carries no bio"
        );
        assert_eq!(
            meta.cover_url.as_deref(),
            Some("https://p16.example/cover.jpeg")
        );
        assert_eq!(meta.published_at, Some(1730200000));
        assert_eq!(meta.media.len(), 1);
        assert_eq!(meta.media[0].kind, MediaKind::Video);
        assert_eq!(meta.media[0].quality.as_deref(), Some("1080p"));
    }

    #[test]
    fn a_single_image_counts_as_image_work() {
        let photo = serde_json::json!({
            "movieList": [{"imageUrl": "https://p16.example/1.jpeg"}]
        });
        let meta = normalize_photo(&photo, &WorkId::new("3xsynthetic0009")).expect("work");
        assert_eq!(meta.work_type, WorkType::Image);
        assert_eq!(meta.media.len(), 1);
        assert_eq!(meta.media[0].position, Some(1));
    }

    #[test]
    fn audit_payload_is_scrubbed_and_kept() {
        let body = r#"{"data":{"visionVideoDetail":{"status":0,"photo":{"id":"1","caption":"x"}}},"token":"synthetic-secret"}"#;
        let meta = with_audit(
            normalize_photo(
                &serde_json::json!({"id": "1", "caption": "x"}),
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
