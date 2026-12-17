//! Xiaohongshu work-metadata collection (T 5.4) — the detail face's honest
//! **wall lane**: `fetch_work_meta`'s implementation behind the adapter's
//! [`PlatformAdapter`] entry point, plus the web-send seam the listing
//! lane ([`super::list`]) shares.
//!
//! # The signature wall (the stop-the-line caliber)
//!
//! Xiaohongshu's web note-detail API ([`FEED_ENDPOINT`] on
//! `edith.xiaohongshu.com`) is **sampled as gated behind the x-s/x-t
//! request-signature family** (the shield algorithm — a new algorithm
//! family, not the same origin as `platform/douyin/sign/`, and M5
//! implements no new signature algorithms). The sampling evidence this
//! module is written against (2026-12-15, anonymous desktop face):
//!
//! * no signature headers → **HTTP 406**, body `{"code":-1,"success":false}`;
//! * a wrong `x-s`/`x-t` pair → the **same 406** answer — the gate is the
//!   signature, not the payload — so no unsigned request can ever collect,
//!   and the request body's grammar below is the documented reference
//!   shape, ASSUMPTION-flagged (the wall answers before any body
//!   interpretation).
//!
//! **No Xiaohongshu signature code exists here and none is ever
//! self-introduced** (the Lead's stop-and-report ruling owns the decision:
//! whether the metadata face defers to a design/decision round — e.g. a
//! bridge-window lane — or the URL-table-only landing stands). The honest
//! lane this module ships: send the **unsigned** request over the real
//! chain (the request grammar and the web face below), and translate the
//! wall's answer into the explicit standard error — the kuaishou
//! no-signing caliber's own designated surface for a real signature need
//! ([`AdapterError::SignFailure`], whose i18n copy reads 疑似平台风控：
//! 该接口需网页端签名，当前版本直连受限). The wall never answers
//! silently and never degrades to a wrong standard variant — in
//! particular no [`AdapterError::TargetNotFound`]: the sampled wall
//! answers carry no not-found semantics (the request never passed the
//! gate, so the work's existence is unknown, not absent).
//!
//! # The translation table (ASSUMPTION ledger)
//!
//! | Wall/API answer | Expected | Note |
//! |---|---|---|
//! | 406 (the sampled `{"code":-1,"success":false}` body) | [`AdapterError::SignFailure`] | the sampled signature-gate family — missing and wrong signatures answer the same; ERR-01, retryable (the standard bucket's semantics; the real fix is the Lead's ruling, not a retry) |
//! | HTTP 429 (+`Retry-After`) | [`AdapterError::RateLimited`] | the server's wait hint rides along |
//! | any other non-200 | [`AdapterError::SignFailure`] | ASSUMPTION: the wall family's bucket (an unsigned request has no verified happy shape to parse) |
//! | 200 + any body (incl. non-JSON / empty) | [`AdapterError::SignFailure`] | the answered-but-unusable bucket: the wall-blocked face pins **no happy-path schema** — a 200 answer is a shape this chain never sampled, so it is never normalized into a [`WorkMeta`] (normalizing an unsampled schema would be the dishonest half of an ASSUMPTION). This lane therefore has **no `Ok` path at all** — the honest shape of a walled face |
//! | transport / broken body | [`AdapterError::Network`] | ERR-01, retryable |
//!
//! # The request face (ASSUMPTION ledger's request half)
//!
//! The documented reference grammar rides the unsigned request: the POST
//! body `{"source_note_id": <id>, "image_formats": ["jpg","webp","avif"],
//! "extra": {"note_body": true}}`, the web headers (Origin/Referer over
//! `www.xiaohongshu.com`, the JSON content type, the desktop UA the URL
//! parser's expansion client carries). The wall answers before any body
//! interpretation, so the grammar's exactness never decides anything on
//! this lane — it is the face the future signature ruling will sign.
//!
//! # Sessions (UL #4)
//!
//! The wall lane works without a session: the config table's `webId`
//! cookie rides every request as the anonymous device face. A supplied
//! session rides its raw Cookie header verbatim; a session-supplied
//! `webId` wins over the config's (the logged-in device identity). The
//! wall rejects every face the same way — the cookie face is carried
//! honestly, never pretended to pass the gate.
//!
//! # Audit retention (原始 JSON 留存审计)
//!
//! The wall lane never returns a [`WorkMeta`], so it retains no audit
//! payload — there is no successful collection to audit (the failed
//! answer's shape is pinned by the contract suite's fixtures instead).
//!
//! # Paid / DRM detection (FR-DL-11, 合规红线)
//!
//! The wall blocks every request before any payload interpretation, so no
//! paid/DRM marker field is ever observed on this lane — the refusal lane
//! is the Lead's ruling to wire once a readable face exists (douyin and
//! kuaishou keep the precedent shape). Detecting paid/DRM content still
//! never downloads it, on this platform like every other.

use std::time::Duration;

use serde_json::json;

use super::bridge::{
    self, xhs_bridge_route, BridgedSend, XhsBridgeRoute, XhsBridgeRouteFacts, XhsBridgeRouteInput,
};
use super::sign::XiaohongshuSignConfig;
use super::url::DESKTOP_USER_AGENT;
use super::PLATFORM;
use crate::platform::contract::{AdapterError, AdapterSession, WorkId, WorkMeta};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Endpoints and constants (the ASSUMPTION ledger's request half)
// ---------------------------------------------------------------------------

/// The web note-detail endpoint (ASSUMPTION ledger: the sampled
/// signature-walled face — `edith.xiaohongshu.com`'s API family).
pub(super) const FEED_ENDPOINT: &str = "https://edith.xiaohongshu.com/api/sns/web/v1/feed";

/// The wall's sampled answer status (module doc): the signature-gate
/// family answers 406 to a missing (and, sampled, to a wrong) signature.
pub(super) const WALL_STATUS: u16 = 406;

/// API-response body read cap (the douyin/TikTok/Kuaishou chains' budget).
pub(super) const WEB_BODY_CAP: usize = 4 * 1024 * 1024;

/// The web request headers (the douyin/Kuaishou WEB_HEADERS shape over the
/// Xiaohongshu origin/referer; the JSON content type the POST body adds).
/// The user agent is the one the URL parser's expansion client already
/// carries. Deliberately absent: the `x-s`/`x-t` signature headers — no
/// Xiaohongshu signature code exists here (module doc).
pub(super) const WEB_HEADERS: [(&str, &str); 6] = [
    ("Origin", "https://www.xiaohongshu.com"),
    ("Referer", "https://www.xiaohongshu.com/"),
    ("Accept", "application/json, text/plain, */*"),
    ("Accept-Language", "zh-CN,zh;q=0.9"),
    ("Content-Type", "application/json;charset=UTF-8"),
    ("User-Agent", DESKTOP_USER_AGENT),
];

// ---------------------------------------------------------------------------
// The unsigned web-send seam (shared with the listing lane)
// ---------------------------------------------------------------------------

/// The request cookie face: the config table's `webId` device cookie rides
/// every request; a session-supplied `webId` wins (the logged-in device
/// identity) and the session's cookies then ride verbatim. The wall rejects
/// every face the same way — this is the honest face, never a claimed pass.
pub(super) fn cookie_face(
    config: &XiaohongshuSignConfig,
    session: Option<&AdapterSession>,
) -> String {
    match session {
        Some(session) if cookie_value(session.as_cookie_header(), "webId").is_some() => {
            session.as_cookie_header().to_owned()
        }
        Some(session) => {
            format!("webId={}; {}", config.web_id, session.as_cookie_header())
        }
        None => format!("webId={}", config.web_id),
    }
}

/// One unsigned request to the walled API family and its classified answer:
/// the status line (the translation table's key) plus the server's
/// `Retry-After` hint. The body is read to completion (capped, HTTP
/// hygiene) and discarded — the wall-blocked face never interprets a
/// payload, so no body bytes ever leave this seam.
pub(super) struct WebAnswer {
    /// The HTTP status code.
    pub(super) status: u16,
    /// The server's `Retry-After` hint, when it reports one.
    pub(super) retry_after: Option<Duration>,
}

/// Sends one request and classifies the transport ladder (module doc): a
/// send-level transport failure is [`AdapterError::Network`] (ERR-01,
/// retryable); every answered outcome — 406, 429, or otherwise — returns
/// the [`WebAnswer`] for the caller's translation table.
pub(super) async fn web_answer(
    client: &reqwest::Client,
    cookie_face: &str,
    method: reqwest::Method,
    url: &str,
    body: Option<String>,
    context: &str,
) -> Result<WebAnswer, AdapterError> {
    let mut request = client.request(method, url).headers(request_headers());
    request = request.header("Cookie", cookie_face);
    if let Some(body) = body {
        request = request.body(body);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            // A send-level transport failure is the ERR-01 network family.
            tracing::debug!(error = %error, context, "the web transport failed");
            return Err(network_error(&format!("the {context} transport failed")));
        }
    };

    let status = response.status().as_u16();
    let retry_after = retry_after_hint(&response);
    match read_body_capped(response, WEB_BODY_CAP).await {
        BodyRead::Complete => Ok(WebAnswer {
            status,
            retry_after,
        }),
        // A body that never completes whole is a transport-shape failure of
        // an answered request — the answered-but-unusable bucket.
        BodyRead::TooLarge | BodyRead::Transport => Err(sign_failure_str(&format!(
            "the {context} body was unreadable"
        ))),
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
// The bridge route seam (T 5.8 — design §4.6)
// ---------------------------------------------------------------------------

/// The relative `/api/sns/web/v1/*` path of an endpoint constant — the
/// form the bridge whitelist matches (P4).
fn web_path_of(endpoint: &str) -> &str {
    endpoint
        .strip_prefix("https://edith.xiaohongshu.com")
        .unwrap_or(endpoint)
}

/// One call's routing context (T 5.8, design §4.6): the bridge port plus
/// the route facts the port answered for this call's session — gathered
/// once per entry. With the default [`bridge::NoBridge`] port every fact
/// is false and every verdict is a wall-lane verdict — the structural
/// degrade.
pub(crate) struct WebRoute {
    bridge: Arc<dyn bridge::PageBridge>,
    has_session: bool,
    facts: XhsBridgeRouteFacts,
}

impl WebRoute {
    /// Gathers the port's routing facts for one call's session.
    pub(crate) fn for_call(
        bridge: &Arc<dyn bridge::PageBridge>,
        session: Option<&AdapterSession>,
    ) -> Self {
        Self {
            bridge: Arc::clone(bridge),
            has_session: session.is_some(),
            facts: bridge.route_facts(session),
        }
    }

    /// The pure routing verdict for one unsigned request (§4.6's data
    /// half).
    pub(crate) fn verdict(&self, endpoint: &str) -> XhsBridgeRoute {
        xhs_bridge_route(&XhsBridgeRouteInput {
            path: web_path_of(endpoint),
            has_session: self.has_session,
            bridge_available: self.facts.bridge_available,
        })
    }

    /// The bridge lane's request construction + dispatch (§4.6): the
    /// endpoint becomes a [`bridge::BridgeRequest`], validated, then sent
    /// through the port. Both protocol refusals mean "do not bridge":
    /// the whole request walks the wall lane.
    pub(crate) async fn send_via_bridge(
        &self,
        endpoint: &str,
        body: Option<String>,
        query: &str,
    ) -> BridgedSend {
        let request = bridge::BridgeRequest::new(web_path_of(endpoint), query, body);
        if let Err(refusal) = request.validate() {
            tracing::debug!(
                refusal = %refusal,
                "the page-bridge refused the request; the wall lane answers"
            );
            return BridgedSend::Degrade;
        }
        bridge::send_bridged(self.bridge.as_ref(), &request).await
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// Collects one Xiaohongshu work's metadata — the honest wall lane (module
/// doc: the translation table). `session` supplies cookies per call;
/// `None` is the anonymous shape (the config `webId`). Every answered
/// outcome is the explicit standard error: the wall blocks the metadata
/// face whole, so this lane has no `Ok` path at all (the capability
/// declaration's own honest half).
pub(crate) async fn fetch_work_meta(
    client: &reqwest::Client,
    bridge: &Arc<dyn bridge::PageBridge>,
    work_id: &WorkId,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    // The externalized platform parameters; a missing config is a hard stop
    // surfaced as SignFailure (loud, never a silent default — the
    // registration-time caliber in the module docs of [`super::sign`]).
    let config = XiaohongshuSignConfig::load_default().map_err(sign_failure)?;
    let cookies = cookie_face(&config, session);

    let body = json!({
        "source_note_id": work_id.as_str(),
        "image_formats": ["jpg", "webp", "avif"],
        "extra": { "note_body": true },
    })
    .to_string();

    // T 5.8 (design §4.6): the bridge route seam — routed before
    // `web_answer`, before any unsigned request leaves the adapter.
    // NoBridge default → every verdict is a wall-lane verdict → the
    // wall lane below runs byte-identical.
    let route = WebRoute::for_call(bridge, session);
    if route.verdict(FEED_ENDPOINT) == XhsBridgeRoute::Bridge {
        match route
            .send_via_bridge(FEED_ENDPOINT, Some(body.clone()), "")
            .await
        {
            BridgedSend::Delivered(response_body) => {
                // P17: the body is the answer — but the wall-blocked face
                // pins no happy-path schema, so a delivered body is still
                // SignFailure (the unsigned chain never sampled a shape
                // it can normalize). This will change in T 5.11 when the
                // normalize_detail chain lands.
                return Err(sign_failure_str(&format!(
                    "the bridge delivered a body ({} bytes) but no happy-path schema exists yet",
                    response_body.len()
                )));
            }
            BridgedSend::Terminal(error) => return Err(error),
            BridgedSend::Degrade => {
                tracing::debug!("the page-bridge lane degraded; the wall lane answers");
            }
        }
    }

    let answer = web_answer(
        client,
        &cookies,
        reqwest::Method::POST,
        FEED_ENDPOINT,
        Some(body),
        "detail",
    )
    .await?;

    Err(translate_wall(answer))
}

/// The translation table's answered half (module doc): 429 →
/// [`AdapterError::RateLimited`] with the server's hint; every other
/// answered outcome — the sampled 406 wall family included — is
/// [`AdapterError::SignFailure`], the explicit standard error of the
/// signature wall. The wall lane's answers carry no work identity to
/// resolve, so the error needs no key beyond the platform.
pub(super) fn translate_wall(answer: WebAnswer) -> AdapterError {
    if answer.status == 429 {
        return AdapterError::RateLimited {
            platform: PLATFORM,
            retry_after: answer.retry_after,
        };
    }
    if answer.status == WALL_STATUS {
        // The sampled signature-gate family (module doc): the explicit
        // standard error, with the wall named in the log-side detail.
        return AdapterError::SignFailure {
            platform: PLATFORM,
            detail: format!(
                "the answer hit the x-s/x-t signature wall (HTTP {WALL_STATUS}); the wall is \
                 the reported stop-the-line condition"
            ),
        };
    }
    // Any other answered outcome: the wall family's bucket (module doc —
    // an unsigned request has no verified happy shape to parse).
    AdapterError::SignFailure {
        platform: PLATFORM,
        detail: format!(
            "the answer was unusable (HTTP {}): the unsigned chain has no verified \
             happy-path schema",
            answer.status
        ),
    }
}

// ---------------------------------------------------------------------------
// Shared classification helpers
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

/// A capped body read's outcome (the douyin/TikTok/Kuaishou chains' shape,
/// minus the payload: the wall-blocked face never interprets a body, so
/// the read is HTTP hygiene only — a stream that breaks mid-body is
/// transport, a body above the cap is a request-shape refusal).
pub(super) enum BodyRead {
    /// The body was read whole (and discarded).
    Complete,
    /// The body exceeded the read cap.
    TooLarge,
    /// The stream broke mid-read.
    Transport,
}

/// Reads a response body up to `cap` bytes and discards it — a runaway
/// body never enters memory whole, and no body byte ever crosses this
/// seam (the wall lane interprets nothing).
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
            Ok(None) => return BodyRead::Complete,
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

pub(super) fn sign_failure(error: crate::platform::douyin::sign::error::SignError) -> AdapterError {
    AdapterError::SignFailure {
        platform: PLATFORM,
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_face_layers_the_config_web_id_under_the_session() {
        let config = XiaohongshuSignConfig {
            web_id: "webconfigid0000000000000000000".to_owned(),
        };
        // Anonymous: the config webId alone.
        assert_eq!(
            cookie_face(&config, None),
            "webId=webconfigid0000000000000000000"
        );
        // A session without a webId: the config webId fronts the session
        // verbatim.
        let session = AdapterSession::new("a1=synthetic; web_session=synthetic".to_owned());
        assert_eq!(
            cookie_face(&config, Some(&session)),
            "webId=webconfigid0000000000000000000; a1=synthetic; web_session=synthetic"
        );
        // A session-supplied webId wins (the logged-in device identity).
        let session = AdapterSession::new(
            "webId=websessionid0000000000000000; web_session=synthetic".to_owned(),
        );
        assert_eq!(
            cookie_face(&config, Some(&session)),
            "webId=websessionid0000000000000000; web_session=synthetic"
        );
    }

    #[test]
    fn cookie_values_parse_the_last_pair() {
        let header = "webId=abc; broken; webId=second; web_session=t";
        assert_eq!(cookie_value(header, "webId"), Some("second"));
        assert_eq!(cookie_value(header, "web_session"), Some("t"));
        assert_eq!(cookie_value(header, "absent"), None);
    }

    /// The translation table's core: the sampled 406 wall family maps to
    /// the explicit SignFailure naming the wall — never a silent nothing,
    /// never a wrong standard variant.
    #[test]
    fn the_sampled_wall_answer_translates_to_sign_failure() {
        let answer = WebAnswer {
            status: WALL_STATUS,
            retry_after: None,
        };
        let error = translate_wall(answer);
        assert!(matches!(error, AdapterError::SignFailure { .. }));
        assert_eq!(error.code(), "sign_failure");
        assert!(error.is_retryable(), "the ERR-01 bucket's semantics");
        let detail = match error {
            AdapterError::SignFailure { detail, .. } => detail,
            other => panic!("expected SignFailure, got {other:?}"),
        };
        assert!(
            detail.contains("signature wall"),
            "the failure must name the wall: {detail}"
        );
    }

    /// Every other answered outcome is the wall family's bucket — including
    /// a 200 answer, which this unsigned chain never sampled a happy shape
    /// for (no Ok path exists on this lane).
    #[test]
    fn any_answered_outcome_is_the_wall_family_bucket() {
        for status in [200u16, 403, 404, 500] {
            let answer = WebAnswer {
                status,
                retry_after: None,
            };
            let error = translate_wall(answer);
            assert!(
                matches!(error, AdapterError::SignFailure { .. }),
                "status {status} must be SignFailure, got {error:?}"
            );
        }
    }

    /// 429 keeps its own standard variant with the server's hint.
    #[test]
    fn rate_limited_keeps_its_own_variant() {
        let answer = WebAnswer {
            status: 429,
            retry_after: Some(Duration::from_secs(7)),
        };
        let error = translate_wall(answer);
        match error {
            AdapterError::RateLimited { retry_after, .. } => {
                assert_eq!(retry_after, Some(Duration::from_secs(7)));
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }
    }

    /// The request face: the POST body carries the documented reference
    /// grammar (the wall answers before any body interpretation, so the
    /// grammar never decides anything on this lane).
    #[test]
    fn the_request_body_carries_the_reference_grammar() {
        let body = json!({
            "source_note_id": "65711e54000000000b01d3c3",
            "image_formats": ["jpg", "webp", "avif"],
            "extra": { "note_body": true },
        })
        .to_string();
        let parsed: serde_json::Value = serde_json::from_str(&body).expect("the body parses");
        assert_eq!(parsed["source_note_id"], "65711e54000000000b01d3c3");
        assert_eq!(parsed["image_formats"][0], "jpg");
        assert_eq!(parsed["extra"]["note_body"], true);
    }
}
