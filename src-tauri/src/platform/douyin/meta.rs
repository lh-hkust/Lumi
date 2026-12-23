//! Douyin work-metadata collection (T 1.4): the fetch half of the download
//! pipeline — `fetch_work_meta`'s real implementation behind the adapter's
//! [`PlatformAdapter`] entry point.
//!
//! # The Web-first dual chain (Web/App 双链路降级)
//!
//! Works are collected over the **web detail endpoint first**
//! (`/aweme/v1/web/aweme/detail/`, a_bogus-signed with an X-Bogus fallback,
//! plus the Argus gate signature `x-secsdk-web-signature` when the session
//! carries a uifid cookie — jiji262/douyin-downloader's exact chain). The
//! App chain (`api.amemv.com/aweme/v1/aweme/detail/`, X-Gorgon-signed over
//! an anonymously registered device) is the fallback, per the sign engine's
//! Web/App dual-link design (docs/explanation/sign-engine-design.md
//! 风险应对策略): one dead link must not break collection.
//!
//! # The routing seam (T U.18b, design §4.3)
//!
//! Every unsigned web request — detail and listing alike — is **routed
//! before it is signed** (the shared `web_send_soft_refresh` seam): the
//! caller builds the unsigned face exactly as before, the degrade switch
//! ([`WebRoute`] over the `bridge` module's matrix) decides, and only a
//! `Bridge` verdict (a whitelisted GATED path ridden by the profile-owner
//! session with a live bridge window) leaves the current chain — through
//! the `PageBridge` port, with the SDK-managed params stripped (P6), the
//! response walked down the P11 retry ladder and the P7/P10/P12 gates.
//! Every other verdict — and every degrading bridge outcome — walks the
//! current signed direct chain below, byte-identical; with the default
//! `NoBridge` port every verdict is direct, so production behavior is the
//! pre-seam behavior until a bridge is injected (`DouyinAdapter::
//! with_bridge`, the T U.19/T U.20 wave).
//!
//! Fallback is **deliberate and named** — these web outcomes hand over to
//! the App chain (the task ruling: SignFailure triggers fallback by design):
//!
//! | Web outcome | Why it falls back |
//! |---|---|
//! | HTTP 403 | Argus gate / WAF rejected the request shape |
//! | transport failure | the web host was unreachable (another host may not be) |
//! | sign computation failure | a_bogus **and** X-Bogus both failed |
//! | HTTP 200 with an empty or non-JSON body | anti-bot soft rejection |
//! | `filter_detail.filter_reason = story_25_filter` | the web endpoint filters 日常 (Story25) works for everyone — only the App endpoint serves them (reference `get_video_detail`) |
//!
//! These are **terminal** (no fallback): `LoginExpired` (ERR-04 — a session
//! problem another chain cannot fix), `RateLimited` (ERR-01 backoff, not a
//! chain failure), paid/DRM refusals (below), and a web 200 that answers
//! with no detail and no filter reason after the aid candidates — the
//! closest contract semantic is [`AdapterError::TargetNotFound`]
//! (作品已删除或链接错误), matching the reference's no-retry break.
//!
//! The App chain (reference `core/douyin_mobile.py`) registers an anonymous
//! device (`log.snssdk.com/service/2/device_register/`, X-Gorgon POST) and
//! fetches the detail cookieless. App outcomes map to: transport →
//! [`AdapterError::Network`], HTTP 429 → [`AdapterError::RateLimited`], and
//! every other answered-but-unusable outcome (non-200, empty/non-JSON body,
//! `status_code != 0`, mismatched `aweme_id`, a register answer without ids)
//! → [`AdapterError::SignFailure`] — the anonymous chain's request shape was
//! not accepted (平台接口异常（签名）, ERR-01 retryable). A 200 body that reads
//! as device-rejected retries **once** with a fresh device, exactly like the
//! reference.
//!
//! # Paid / DRM detection (FR-DL-11, 合规红线)
//!
//! * Paid: `aweme_detail.charge_info.is_charge_content == true` →
//!   [`AdapterError::PaidContent`] (ERR-02, never retried). The reference
//!   (`utils/paid_content.py`) keys on exactly this field — free works carry
//!   `charge_info` as null. Lumi refuses regardless of `has_paid`: the
//!   refusal keys on the compliance boundary itself (error-handling.md
//!   合规红线提示 — 检测到付费内容即拒绝, FR-DL-11), not on whether the
//!   current account happens to hold a purchase; `has_paid` is an
//!   account-purchase state, not a property of the work's visibility.
//! * DRM/restricted: the reference has **no explicit DRM field** in detail
//!   responses (CENC encryption is detected post-download on the mp4 bytes;
//!   DRM 放映厅 content is refused at the URL level and never reaches
//!   collection). The marker used here is
//!   `aweme_detail.video.is_need_set_cookie == true` — the reference's
//!   documented 受限作品 flag (restricted works: the official App marks them
//!   `ss_is_p_v_ss=1`, the play endpoint refuses without it) — which fits the
//!   error table's `DrmContent` = "DRM/受限" category. Both refusals carry
//!   stable codes (`paid_content` / `drm_content`) that map to the
//!   `errors.*` i18n keys the preview card (T 1.9, J1-E2) renders with the
//!   compliance boundary sentence.
//!
//! # Watermark-first media selection (FR-DL-10)
//!
//! The reference's watermark facts, applied unchanged: a URL is watermarked
//! when it carries one of the `tplv-dy-water` / `dy-water` /
//! `owner_watermark` / `watermark_image` / `watermark=1` / `playwm` hints;
//! `play_addr.url_list` mirrors serve both flavors. Every quality tier of
//! `video.bit_rate` enters [`WorkMeta::media`] (quality labeled by the
//! short-edge `<N>p` convention); within a tier the non-watermarked mirrors
//! are the candidates (`watermarked: false`, url_list order kept) and the
//! watermarked flavor survives **only** when a tier has nothing else
//! (`watermarked: true`, FR-DL-10-A2). Gallery images pick each item's best
//! URL walking the reference's source ranking
//! (`watermark_free_download_url_list` → `origin_image` → `display_image` →
//! … → `owner_watermark_image`); covers, avatars and music are never
//! watermarked (contract).
//!
//! # Audit retention (原始 JSON 留存审计)
//!
//! The detail response body is retained — after the [`redact`] filter
//! scrubbed credential-shaped values — as [`WorkMeta::raw_json`], opaque to
//! every consumer.
//!
//! # Sessions (UL #4)
//!
//! Per the reference's anonymous detail flow, the web chain works without a
//! session: the msToken parameter falls back to the T 1.2 composition and no
//! gate signature is appended. With a session the cookies used are exactly
//! `msToken` (parameter), `UIFID_TEMP`/`UIFID` (gate signature + `uifid`
//! parameter and header), and `s_v_web_id` (`verifyFp`/`fp` parameters);
//! login cookies ride along as the `Cookie` header only. The App chain is
//! always cookieless (reference: a separate cookie-free session so web
//! login cookies never reach the app domain).

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::Rng;
use serde_json::Value;

use super::bridge::{
    self, bridge_route, BridgeMethod, BridgeRequest, BridgeRoute, BridgeRouteFacts,
    BridgeRouteInput, BridgedSend, PageBridge,
};
use super::sign::abogus::{self, ABogusRequest};
use super::sign::config::SignConfig;
use super::sign::ms_token;
use super::sign::websign;
use super::sign::xbogus;
use super::sign::xgorgon;
use super::PLATFORM;
use crate::platform::contract::{
    AdapterError, AdapterSession, AuditPayload, AuthorId, AuthorMeta, MediaKind, MediaResource,
    WorkId, WorkMeta, WorkType,
};
use crate::utils::redact::redact;

// ---------------------------------------------------------------------------
// Endpoints and constants (reference: core/api_client.py, core/douyin_mobile.py)
// ---------------------------------------------------------------------------

/// The web detail endpoint (reference `get_video_detail`).
const WEB_DETAIL_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/aweme/detail/";

/// The App-API device registration endpoint (reference `_REGISTER_URL`).
const APP_REGISTER_ENDPOINT: &str = "https://log.snssdk.com/service/2/device_register/";

/// The App-API detail endpoint (reference `_DETAIL_URL`).
const APP_DETAIL_ENDPOINT: &str = "https://api.amemv.com/aweme/v1/aweme/detail/";

/// Web `aid` candidates, in the reference's order: 6383 serves notes and
/// galleries but may filter some videos, 1128 the reverse — the cycle covers
/// both content shapes (`_DETAIL_AID_CANDIDATES`).
const WEB_AID_CANDIDATES: [&str; 2] = ["6383", "1128"];

/// `filter_reason` marking a 日常 (Story25) work the web endpoint filters for
/// everyone (reference `STORY_FILTER_REASON`) — the explicit App-chain
/// trigger.
const STORY_FILTER_REASON: &str = "story_25_filter";

/// The reference's detail-response status code that marks a login-required
/// answer (`_LOGIN_REQUIRED_STATUS_CODES`); the message markers are matched
/// too (`_is_login_required`).
const LOGIN_REQUIRED_STATUS_CODE: i64 = 2483;

/// Response body read caps (reference: register 64 KiB, detail 4 MiB — a
/// body above the cap is unusable, never an unbounded read).
const REGISTER_BODY_CAP: usize = 64 * 1024;
const DETAIL_BODY_CAP: usize = 4 * 1024 * 1024;

/// Per-request budget of the App chain (reference
/// `_REQUEST_TIMEOUT_SECONDS` — the preview card's total budget is 10s and
/// the web chain has usually spent one of them).
const APP_REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

/// How many anonymous devices the App chain registers per collection when
/// the endpoint answers 200-with-nothing (reference `_MAX_DEVICE_ATTEMPTS`).
const MAX_APP_DEVICE_ATTEMPTS: usize = 2;

/// The web chain's request headers, mirroring the reference client's
/// defaults (`DouyinAPIClient.headers`). The user agent is the one the URL
/// parser's expansion client already carries (the reference pool's Windows
/// entry) — signing and sending must use the same bytes.
///
/// `pub(crate)`: the account context's session probe (`account::probe`)
/// sends the same header set so a probe request is byte-identical to a
/// signed request's header block (the platform sees one client).
pub(crate) const WEB_HEADERS: [(&str, &str); 4] = [
    ("Referer", "https://www.douyin.com/?recommend=1"),
    ("Accept", "*/*"),
    ("Accept-Language", "zh-CN,zh;q=0.9,en-US;q=0.8,en;q=0.7"),
    ("User-Agent", super::url::DESKTOP_USER_AGENT),
];

/// The App-API SDK headers every App request carries (reference
/// `_SDK_HEADERS`); `X-Gorgon`/`X-Khronos`/`X-SS-STUB` are added per request.
const APP_SDK_HEADERS: [(&str, &str); 2] =
    [("sdk-version", "2"), ("passport-sdk-version", "203226")];

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

/// The session-derived inputs of the web chain (module doc 会话): the
/// msToken parameter (cookie value or the T 1.2 fallback), the uifid for
/// the gate signature (`UIFID_TEMP`/`UIFID`), the verify-fp cookie value
/// (`s_v_web_id`), and the raw Cookie header riding the request.
pub(super) struct WebSession {
    ms_token: String,
    pub(super) uifid: String,
    verify_fp: String,
    pub(super) cookie_header: Option<String>,
}

impl WebSession {
    /// Derives the web-chain inputs from an optional session's cookies.
    ///
    /// ACC-03 (T 3.3): the cookie's msToken is short-lived, and its
    /// validity gate is the reference's own shape rule
    /// (`ms_token::is_valid_ms_token`) — an empty **or malformed**
    /// cookie value (the token expired away to nothing, or a truncated
    /// export) silently composes a fresh fallback token instead of
    /// riding the request. This is the composition-time half of the
    /// soft refresh; the request-side half (the anti-bot marker →
    /// refresh → retry) lives in [`web_send_soft_refresh`]. Neither
    /// half ever touches the Session's stored state — the account
    /// context's `active` row is a *login* fact, and an msToken expiry
    /// is a request-token fact (ACC-03: 不改 active，不需用户感知).
    pub(super) fn from_session(session: Option<&AdapterSession>) -> Self {
        let cookies = session
            .map(|session| parse_cookie_header(session.as_cookie_header()))
            .unwrap_or_default();
        let cookie_pairs: Vec<(&str, &str)> = cookies
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let ms_token = match cookie_value(&cookies, "msToken") {
            Some(token) if ms_token::is_valid_ms_token(token) => token.to_owned(),
            _ => ms_token::gen_false_ms_token(&mut rand::rng()),
        };
        let uifid = websign::uifid_from_cookies(&cookie_pairs);
        let verify_fp = cookie_value(&cookies, websign::VERIFY_FP_COOKIE_KEY)
            .unwrap_or_default()
            .to_owned();
        let cookie_header = session.map(|session| session.as_cookie_header().to_owned());
        Self {
            ms_token,
            uifid,
            verify_fp,
            cookie_header,
        }
    }

    /// The msToken riding the current requests (the adapter-internal
    /// read the composition test keys on; never logged).
    #[cfg(test)]
    pub(super) fn ms_token(&self) -> &str {
        &self.ms_token
    }

    /// ACC-03's refresh: compose a fresh fallback token in place — the
    /// silent replacement an expired short-lived token gets. The value
    /// never crosses a log line and the account store is never
    /// consulted (the session's `active` state is a login fact; this
    /// is a request-token fact).
    ///
    /// ASSUMPTION (L5): the reference fetches a *real* token from the
    /// mssdk endpoint when its manager refreshes; that network fetch
    /// is deliberately not implemented here (an offline-verifiable
    /// composition keeps the contract testable — the reference's own
    /// fallback path when the msskd fetch fails is exactly this
    /// composition). The real-endpoint lane is the L5 smoke's to
    /// verify.
    pub(super) fn refresh_ms_token(&mut self) {
        self.ms_token = ms_token::gen_false_ms_token(&mut rand::rng());
    }
}

/// Collects one douyin work's metadata: the web chain first, the App chain
/// as the named fallback (module doc). `session` supplies cookies per call;
/// `None` is the anonymous shape (module doc 会话). `route` is the call's
/// routing context (T U.18b's degrade switch — [`WebRoute`], built by the
/// adapter's entry point).
pub(crate) async fn fetch_work_meta(
    client: &reqwest::Client,
    route: &WebRoute,
    work_id: &WorkId,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    // Both chains read the externalized salts/parameters; a missing config
    // is a hard stop surfaced as SignFailure (the salts are load-bearing for
    // both signature flavors, so there is no fallback chain left to try).
    let config = SignConfig::load_default().map_err(sign_failure)?;
    let mut web = WebSession::from_session(session);

    match web_detail(client, route, work_id, &config, &mut web).await {
        WebOutcome::Detail(detail, body) | WebOutcome::AppDetail(detail, body) => {
            normalize_detail(&detail, work_id).map(|meta| with_audit(meta, &body))
        }
        WebOutcome::Error(error) => Err(error),
    }
}

// ---------------------------------------------------------------------------
// The web chain
// ---------------------------------------------------------------------------

/// The web chain's final outcome: a detail object with the response body it
/// arrived in (the audit channel retains the body), or a terminal error.
enum WebOutcome {
    /// A detail object answered by the web endpoint.
    Detail(Value, String),
    /// A detail object answered by the App fallback chain.
    AppDetail(Value, String),
    /// A terminal error (translated directly, or the App chain's error).
    Error(AdapterError),
}

/// One web attempt's classification (module doc 降级判定).
enum WebAttempt {
    /// 200 + JSON carrying an `aweme_detail` object.
    Detail(Value, String),
    /// Terminal — no App fallback (LoginExpired / RateLimited).
    Terminal(AdapterError),
    /// Fall back to the App chain (the trigger table in the module doc).
    AppFallback,
    /// This aid filtered the content — try the next aid candidate.
    FilteredNextAid,
    /// 200 + JSON, no filter, but no detail — the reference breaks out of
    /// the aid loop here (no retry); after the loop this is TargetNotFound.
    Empty,
}

/// Runs the web detail chain over the aid candidates and, on a fallback
/// trigger, the App chain.
async fn web_detail(
    client: &reqwest::Client,
    route: &WebRoute,
    work_id: &WorkId,
    config: &SignConfig,
    web: &mut WebSession,
) -> WebOutcome {
    for aid in WEB_AID_CANDIDATES {
        match web_attempt(client, route, work_id, config, web, aid).await {
            WebAttempt::Detail(detail, body) => return WebOutcome::Detail(detail, body),
            WebAttempt::Terminal(error) => return WebOutcome::Error(error),
            WebAttempt::AppFallback => {
                tracing::debug!(
                    work_id = %work_id,
                    "douyin web detail chain failed over to the app chain"
                );
                return match app_detail(client, work_id, config).await {
                    Ok((detail, body)) => WebOutcome::AppDetail(detail, body),
                    Err(error) => WebOutcome::Error(error),
                };
            }
            WebAttempt::FilteredNextAid => continue,
            WebAttempt::Empty => break,
        }
    }
    // Aid candidates exhausted: every aid either filtered the content or
    // answered with no detail and no filter reason — the work is not
    // collectible through the web endpoint. Closest contract semantic:
    // 作品已删除或链接错误 (the reference treats this as no-retry too).
    WebOutcome::Error(AdapterError::TargetNotFound {
        platform: PLATFORM,
        work_id: work_id.clone(),
    })
}

/// One web detail request and its classification.
async fn web_attempt(
    client: &reqwest::Client,
    route: &WebRoute,
    work_id: &WorkId,
    config: &SignConfig,
    web: &mut WebSession,
    aid: &str,
) -> WebAttempt {
    let answer = match web_send_soft_refresh(
        client,
        web,
        route,
        |web| detail_send_spec(work_id, web, aid),
        config,
        DETAIL_BODY_CAP,
    )
    .await
    {
        Ok(answer) => answer,
        // a_bogus AND X-Bogus both failed (the direct chain's own failure,
        // unchanged): SignFailure triggers the App fallback by design (the
        // task ruling) — X-Gorgon signs differently and may still work.
        Err(WebSendError::Sign(error)) => {
            tracing::warn!(work_id = %work_id, error = %error, "douyin web sign failed");
            return WebAttempt::AppFallback;
        }
        // The bridge lane's terminal answer (T U.18b, §3's D1): a login
        // loss, the strongest signature rejected (Argus), or an unusable
        // body — another chain cannot improve the answer, so the terminal
        // surfaces (no App fallback, no silent retry).
        Err(WebSendError::Bridge(error)) => {
            tracing::debug!(
                work_id = %work_id,
                error = %error,
                "the douyin page-bridge lane answered a terminal error"
            );
            return WebAttempt::Terminal(error);
        }
    };
    match answer {
        WebSendAnswer::Status {
            status: 429,
            retry_after,
        } => WebAttempt::Terminal(AdapterError::RateLimited {
            platform: PLATFORM,
            retry_after,
        }),
        WebSendAnswer::Status { status, .. } => {
            // 403 (the Argus gate / WAF's rejection of the request
            // shape) and every other non-200 are rejection-shaped (5xx
            // included — the module doc's trigger table); the App chain
            // is a different host.
            tracing::debug!(work_id = %work_id, status, "douyin web detail answered non-200");
            WebAttempt::AppFallback
        }
        // Either transport level (send) or body-read failure takes the
        // App chain (a different host may read fine): a broken stream is
        // transport, an oversized body is a rejection-shaped answer.
        WebSendAnswer::Transport | WebSendAnswer::Unreadable => {
            tracing::debug!(work_id = %work_id, "douyin web transport failure");
            WebAttempt::AppFallback
        }
        // The anti-bot marker persisted past the soft-refresh retry
        // (ACC-03's degrade: the original App-fallback semantics).
        WebSendAnswer::EmptyBody => {
            tracing::debug!(
                work_id = %work_id,
                "douyin web detail kept answering an empty 200 after the msToken refresh"
            );
            WebAttempt::AppFallback
        }
        WebSendAnswer::Body(body) => {
            let data: Value = match serde_json::from_slice::<Value>(&body) {
                Ok(data) if data.is_object() => data,
                _ => {
                    // Non-JSON 200 degrades to no-data in the reference; for
                    // Lumi it is rejection-shaped (documented divergence) —
                    // the App chain decides whether the work is collectible
                    // at all.
                    tracing::debug!(work_id = %work_id, "douyin web detail answered non-JSON");
                    return WebAttempt::AppFallback;
                }
            };

            if is_login_required(&data) {
                return WebAttempt::Terminal(AdapterError::LoginExpired { platform: PLATFORM });
            }

            let detail = &data["aweme_detail"];
            if detail.is_object() {
                return WebAttempt::Detail(
                    detail.clone(),
                    String::from_utf8_lossy(&body).into_owned(),
                );
            }

            match filter_reason(&data).as_deref() {
                Some(STORY_FILTER_REASON) => {
                    // 日常 (Story25) work: the web endpoint filters it for
                    // everyone; only the App endpoint serves the detail
                    // (reference ruling).
                    WebAttempt::AppFallback
                }
                Some(_) => WebAttempt::FilteredNextAid,
                None => WebAttempt::Empty,
            }
        }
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
        /// The server's wait hint when it sent one (429).
        retry_after: Option<Duration>,
    },
    /// A 200 whose body read complete and is non-empty.
    Body(Vec<u8>),
    /// A 200 whose body is empty **after** ACC-03's soft-refresh retry
    /// (the persistent anti-bot marker — the caller's degrade path).
    EmptyBody,
    /// The request itself failed at the transport level (connect,
    /// timeout, read) — the ERR-01 `network` family, never a
    /// token-expiry marker, never refreshed.
    Transport,
    /// The 200 body read failed (a broken stream or an oversized body).
    Unreadable,
}

/// One `web_send` failure (T U.18b): the sign engine's own failure (the
/// direct chain's, unchanged), or the bridge lane's already-classified
/// terminal answer (P10/P11/P12 — surfaced as-is, never degraded).
#[derive(Debug, thiserror::Error)]
pub(super) enum WebSendError {
    /// The signing tail failed — the direct chain's own error (both
    /// signers failed, or the sign config): the caller's existing
    /// fallback semantics apply, unchanged.
    #[error("{0}")]
    Sign(#[from] super::sign::SignError),
    /// The bridge lane's terminal answer, already classified through
    /// the shared translation (P10's LoginExpired, P11's Argus
    /// SignFailure, P12's BadResponse SignFailure).
    #[error("{0}")]
    Bridge(AdapterError),
}

/// One unsigned web request's face (T U.18b's routing seam): exactly
/// what the pre-seam sign closures built before the signing tail — the
/// endpoint, the method, and the raw parameter pairs — now visible to
/// the router. The builder closure (`web_send_soft_refresh`'s `build`)
/// constructs it **as before**, reading the session per attempt so
/// ACC-03's soft refresh re-signs with the fresh msToken; the direct
/// lane rebuilds the identical signed URL from it ([`sign_web_spec`] =
/// the callers' own tail), and the bridge lane strips the SDK-managed
/// names out of it ([`BridgeRequest::new`], P6).
#[derive(Debug, Clone)]
pub(super) struct WebSendSpec {
    /// The full endpoint URL (the module constants' form, e.g.
    /// `https://www.douyin.com/aweme/v1/web/aweme/detail/`).
    pub endpoint: &'static str,
    /// GET or POST (the bridge protocol's two methods; the direct family
    /// is GET today — the POST form endpoint `aweme/listcollection` has
    /// no caller yet).
    pub method: BridgeMethod,
    /// The query pairs, in order (the raw pairs — deduplication is the
    /// bridge wire's own semantics, never the direct chain's).
    pub query: Vec<(String, String)>,
    /// The form pairs (POST bodies; empty for the GET family).
    pub form: Vec<(String, String)>,
}

impl WebSendSpec {
    /// One GET face (the only shape today's callers build).
    pub(super) fn get(endpoint: &'static str, query: Vec<(String, String)>) -> Self {
        Self {
            endpoint,
            method: BridgeMethod::Get,
            query,
            form: Vec::new(),
        }
    }
}

/// One call's routing context (T U.18b, design §4.3): the bridge port
/// plus the route facts the port answered for this call's session —
/// gathered once per entry (where the `AdapterSession` is in hand, by
/// the adapter's entry point), read by every `web_send` the call makes.
/// With the default [`NoBridge`] port every fact is false and every
/// verdict is a direct verdict — the structural degrade.
pub(crate) struct WebRoute {
    bridge: Arc<dyn PageBridge>,
    has_session: bool,
    facts: BridgeRouteFacts,
}

impl WebRoute {
    /// Gathers the port's routing facts for one call's session (§4.3's
    /// ownership note: the port holds the profile accounting and the
    /// run's account context — the platform layer consumes verdicts,
    /// never the account concept).
    pub(crate) fn for_call(bridge: &Arc<dyn PageBridge>, session: Option<&AdapterSession>) -> Self {
        Self {
            bridge: Arc::clone(bridge),
            has_session: session.is_some(),
            facts: bridge.route_facts(session),
        }
    }

    /// The bridge port this route carries (T4's crate lane: the
    /// `douyin-api` client factory wraps it into the crate's
    /// `PageBridge` when the verdict says Bridge — the port instance
    /// itself stays the app's own).
    pub(super) fn port(&self) -> &Arc<dyn PageBridge> {
        &self.bridge
    }

    /// The pure routing verdict for one unsigned request: §4.3's data
    /// half ([`bridge_route`] over the merged skeleton's matrix), the
    /// path read off the endpoint.
    pub(super) fn verdict(&self, spec: &WebSendSpec) -> BridgeRoute {
        bridge_route(&BridgeRouteInput {
            path: web_path_of(spec.endpoint),
            has_session: self.has_session,
            account_is_profile_owner: self.facts.account_is_profile_owner,
            profile_logged_in: self.facts.profile_logged_in,
            bridge_available: self.facts.bridge_available,
        })
    }
}

/// The relative `/aweme/v1/web/*` path of an endpoint constant — the
/// form the bridge whitelist matches (P4). An endpoint on any other
/// host stays whole and therefore never matches: the whitelist is the
/// router's hard boundary for the non-web domains too.
fn web_path_of(endpoint: &str) -> &str {
    endpoint
        .strip_prefix("https://www.douyin.com")
        .unwrap_or(endpoint)
}

/// The bridge lane's request construction (§4.3): the unsigned face —
/// built as today — becomes the bridge request (P6's strip at
/// [`BridgeRequest::new`], then P4/P8's [`BridgeRequest::validate`]),
/// and the port carries it ([`bridge::send_bridged`]). Both protocol
/// refusals mean "do not bridge": the whole request walks the direct
/// chain.
async fn send_via_bridge(route: &WebRoute, spec: &WebSendSpec) -> BridgedSend {
    let query: Vec<(&str, &str)> = spec
        .query
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let form: Vec<(&str, &str)> = spec
        .form
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let request = BridgeRequest::new(web_path_of(spec.endpoint), spec.method, &query, &form);
    if let Err(refusal) = request.validate() {
        tracing::debug!(
            refusal = %refusal,
            "the page-bridge refused the request; the direct chain answers"
        );
        return BridgedSend::Degrade;
    }
    bridge::send_bridged(route.bridge.as_ref(), &request).await
}

/// Sends one unsigned web request — **routed first** (T U.18b, design
/// §4.3): the `build` closure constructs the unsigned face exactly as
/// the pre-seam sign closures did; the degrade switch ([`bridge_route`])
/// decides before the signing tail, and only a `Bridge` verdict leaves
/// the current chain — the port's page-signed fetch
/// ([`send_via_bridge`]: P6's strip, P4/P8's validation, P11's ladder,
/// the P10/P12 gates). Every other verdict — and every degrading bridge
/// outcome (D5/D6/D7) — walks the current signed direct chain,
/// **byte-identical** to the pre-seam behavior.
///
/// The direct lane keeps **ACC-03's soft refresh** (T 3.3) in the
/// middle: a 200 whose body is empty — the reference's anti-bot marker,
/// the typical answer for an expired short-lived token — silently
/// composes a fresh msToken and retries the same request exactly once
/// (re-signed: the builder re-reads the session, so the fresh token
/// rides the query). A second empty answer degrades to the caller's
/// original semantics ([`WebSendAnswer::EmptyBody`] — 失败降级);
/// non-200 statuses and body-read failures never trigger the refresh
/// (they are not token-expiry markers). The bridge lane never
/// soft-refreshes: the page's own SDK manages its tokens (P6), and its
/// retries are the ladder's own tiers (P11).
///
/// The whole lane is silent by contract: no user surface, no state
/// change, no log line carrying the token (the debug log names the
/// refresh event only). The face is the caller's builder closure so the
/// detail and listing chains share this seam without sharing their
/// parameter tables, exactly as before.
pub(super) async fn web_send_soft_refresh<B>(
    client: &reqwest::Client,
    web: &mut WebSession,
    route: &WebRoute,
    build: B,
    config: &SignConfig,
    cap: usize,
) -> Result<WebSendAnswer, WebSendError>
where
    B: Fn(&WebSession) -> WebSendSpec,
{
    // — T U.18b (design §4.3): the routing seam. The unsigned face is
    //   built exactly as today's sign closures built it; the degrade
    //   switch decides here, before any signing —
    let mut spec = build(web);
    if route.verdict(&spec) == BridgeRoute::Bridge {
        match send_via_bridge(route, &spec).await {
            // P17: the body is the answer — the caller's existing
            // classification runs on it, unchanged.
            BridgedSend::Delivered(body) => return Ok(WebSendAnswer::Body(body)),
            // The bridge's terminal answers are the request's answers —
            // surfaced through the shared classification, never retried
            // on another chain here (P10/P11/P12).
            BridgedSend::Terminal(error) => return Err(WebSendError::Bridge(error)),
            // D5/D6/D7: the structural fallback — the whole request
            // walks the direct chain below, byte-identical.
            BridgedSend::Degrade => {
                tracing::debug!(
                    "the page-bridge lane degraded; the request walks the direct chain"
                );
            }
        }
    }
    // — the current signed direct chain, byte-identical —
    let mut refresh_budget: u8 = 1;
    loop {
        let signed = sign_web_spec(&spec, config, web)?;
        let mut request = client.get(&signed);
        for (name, value) in WEB_HEADERS {
            request = request.header(name, value);
        }
        // The session's raw Cookie header rides the request verbatim (the
        // reference client sends its cookie jar on every call); the uifid
        // must also ride the request headers when the gate signature is
        // in play (reference field notes, `utils/websign.py`).
        if let Some(cookie_header) = web.cookie_header.as_deref() {
            request = request.header("Cookie", cookie_header);
        }
        if !web.uifid.is_empty() {
            request = request.header("uifid", web.uifid.as_str());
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
            // The reference's anti-bot marker: a 200 with an empty body.
            BodyRead::Complete(_) => {
                if refresh_budget > 0 {
                    refresh_budget -= 1;
                    // ACC-03: silently refresh the short-lived token and
                    // retry the same request once (no state change, no
                    // user perception, no token in the log).
                    web.refresh_ms_token();
                    tracing::debug!(
                        "the web answer was an empty 200 (the anti-bot marker); the msToken was soft-refreshed, retrying once (ACC-03)"
                    );
                    // The rebuilt face carries the fresh token (the
                    // builder reads the session per attempt).
                    spec = build(web);
                    continue;
                }
                return Ok(WebSendAnswer::EmptyBody);
            }
            BodyRead::TooLarge | BodyRead::Transport => return Ok(WebSendAnswer::Unreadable),
        }
    }
}

/// The signing tail the pre-seam callers' own closures ran (T U.18b's
/// seam absorbs it, byte-identically): the same `encode_query`, the
/// same `{endpoint}?{query}` format, the same [`sign_web_query`] call —
/// the detail and listing chains share it without sharing their
/// parameter tables, exactly as before.
fn sign_web_spec(
    spec: &WebSendSpec,
    config: &SignConfig,
    web: &WebSession,
) -> Result<String, super::sign::SignError> {
    let pairs: Vec<(&str, &str)> = spec
        .query
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    let query = encode_query(&pairs);
    let unsigned = format!("{}?{}", spec.endpoint, query);
    sign_web_query(unsigned, &query, config, web)
}

/// The detail chain's unsigned face (the routing seam's builder): the
/// reference's query parameter table, exactly as the pre-seam sign
/// closure built it — the msToken and uifid read **per build**, so
/// ACC-03's soft refresh re-signs with the fresh token. The signing
/// tail itself is the seam's own now ([`sign_web_spec`]).
fn detail_send_spec(work_id: &WorkId, web: &WebSession, aid: &str) -> WebSendSpec {
    let query: Vec<(String, String)> = [
        ("device_platform", "webapp"),
        ("aid", aid),
        ("channel", "channel_pc_web"),
        ("update_version_code", "170400"),
        ("pc_client_type", "1"),
        ("pc_libra_divert", "Windows"),
        ("version_code", "290100"),
        ("version_name", "29.1.0"),
        ("cookie_enabled", "true"),
        ("screen_width", "1536"),
        ("screen_height", "864"),
        ("browser_language", "zh-CN"),
        ("browser_platform", "Win32"),
        ("browser_name", "Chrome"),
        ("browser_version", "139.0.0.0"),
        ("browser_online", "true"),
        ("engine_name", "Blink"),
        ("engine_version", "139.0.0.0"),
        ("os_name", "Windows"),
        ("os_version", "10"),
        ("cpu_core_num", "16"),
        ("device_memory", "8"),
        ("platform", "PC"),
        ("downlink", "10"),
        ("effective_type", "4g"),
        ("round_trip_time", "200"),
        ("support_h265", "1"),
        ("support_dash", "1"),
        ("uifid", web.uifid.as_str()),
        ("msToken", web.ms_token.as_str()),
        ("aweme_id", work_id.as_str()),
    ]
    .into_iter()
    .map(|(name, value)| (name.to_owned(), value.to_owned()))
    .collect();
    WebSendSpec::get(WEB_DETAIL_ENDPOINT, query)
}

/// The web signing tail shared by the detail and listing chains (T 2.2
/// `list.rs` reuses it): a_bogus first, X-Bogus as the fallback signer
/// (reference `build_signed_path`), then the Argus gate signature last
/// when a uifid cookie exists.
pub(super) fn sign_web_query(
    unsigned: String,
    query: &str,
    config: &SignConfig,
    web: &WebSession,
) -> Result<String, super::sign::SignError> {
    // a_bogus first, X-Bogus as the fallback signer (reference
    // `build_signed_path`). Both fail only on config/UA anomalies; the
    // caller turns that into the App fallback.
    let mut rng = rand::rng();
    let now = now_millis();
    let fingerprint = browser_fingerprint(&mut rng);
    let abogus_request = ABogusRequest {
        params: query,
        body: "",
        user_agent: super::url::DESKTOP_USER_AGENT,
        fingerprint: &fingerprint,
        start_ms: now,
        end_ms: now,
        random_values: abogus::draw_random_values(&mut rng),
    };
    let signed = match abogus::a_bogus(&abogus_request, &config.douyin.abogus_salt) {
        Ok(value) => format!("{unsigned}&a_bogus={value}"),
        Err(_) => xbogus::sign_url_x_bogus(
            &unsigned,
            super::url::DESKTOP_USER_AGENT,
            khronos_u32(now_secs()),
        )?,
    };

    if web.uifid.is_empty() {
        // No uifid cookie: the gate signature cannot be computed and the
        // request ships without it, exactly like the reference's anonymous
        // shape (Argus may still reject it — that is the 403 fallback).
        Ok(signed)
    } else {
        // The crate's websign returns the crate's algorithm error; the
        // facade's `From` bridge folds it into the app's `SignError`.
        websign::sign_web_url(
            &signed,
            web.uifid.as_str(),
            Some(web.verify_fp.as_str()),
            now_secs(),
            &config.douyin.secsdk_salt,
        )
        .map_err(super::sign::SignError::from)
    }
}

// ---------------------------------------------------------------------------
// The App chain (X-Gorgon)
// ---------------------------------------------------------------------------

/// An anonymously registered App-API device (reference `MobileDevice`).
#[derive(Debug, Clone)]
struct AppDevice {
    device_id: String,
    install_id: String,
    cdid: String,
    openudid: String,
}

/// Registers a fresh anonymous device and fetches the detail over the App
/// chain. Transport failures map to `Network`, 429 to `RateLimited`, and
/// every answered-but-unusable outcome to `SignFailure` (module doc).
async fn app_detail(
    client: &reqwest::Client,
    work_id: &WorkId,
    config: &SignConfig,
) -> Result<(Value, String), AdapterError> {
    for _attempt in 0..MAX_APP_DEVICE_ATTEMPTS {
        let device = register_device(client, config).await?;
        match request_app_detail(client, &device, work_id, config).await {
            AppAnswer::Detail(detail, body) => return Ok((detail, body)),
            AppAnswer::DeviceRejected => {
                // 200 with an empty/non-JSON body: the request shape was
                // refused — evict this device and register a fresh one
                // (reference behavior), one retry only.
                tracing::debug!(work_id = %work_id, "douyin app detail rejected the device");
                continue;
            }
            AppAnswer::Error(error) => return Err(error),
        }
    }
    Err(sign_failure_str(
        "the app endpoint kept answering 200 with no body",
    ))
}

/// One App detail request's outcome.
enum AppAnswer {
    /// 200 + JSON carrying the matching `aweme_detail`, with its body.
    Detail(Value, String),
    /// 200 with an empty or non-JSON body — retry once with a fresh device.
    DeviceRejected,
    /// A mapped terminal error (Network / RateLimited / SignFailure).
    Error(AdapterError),
}

/// Registers an anonymous App device (reference `_register_device`): an
/// X-Gorgon-signed POST carrying generated device identifiers.
async fn register_device(
    client: &reqwest::Client,
    config: &SignConfig,
) -> Result<AppDevice, AdapterError> {
    let khronos = now_secs();
    let ts = khronos.to_string();
    let rticket = now_millis().to_string();
    let cdid = uuid_v4();
    let openudid = random_hex(8);
    let aid = config.douyin.app_id.to_string();
    let version_code = app_version_code(&config.douyin.app_version).to_string();

    let mut pairs = app_query_pairs(config, &aid, &version_code);
    pairs.extend_from_slice(&[
        ("cpu_support64", "true"),
        ("cdid", cdid.as_str()),
        ("openudid", openudid.as_str()),
        ("ts", ts.as_str()),
        ("_rticket", rticket.as_str()),
    ]);
    let query = encode_query(&pairs);

    let body = register_body(config, &cdid, &openudid, khronos, &version_code);
    let gorgon = xgorgon::x_gorgon(&query, khronos_u32(khronos), &body, "");
    let url = format!("{APP_REGISTER_ENDPOINT}?{query}");

    let mut request = client
        .post(&url)
        .timeout(APP_REQUEST_TIMEOUT)
        .header("User-Agent", app_user_agent(config, &version_code))
        .header("X-Gorgon", gorgon)
        .header("X-Khronos", ts.as_str())
        // The reference hashes the exact body bytes it sends (`X-SS-STUB`
        // is the upper-hex MD5 of the JSON).
        .header("X-SS-STUB", format!("{:X}", md5::compute(body.as_bytes())))
        .header("Content-Type", "application/json; charset=utf-8");
    for (name, value) in APP_SDK_HEADERS {
        request = request.header(name, value);
    }
    let response = request
        .body(body)
        .send()
        .await
        .map_err(|error| network_error(&error.to_string()))?;

    if response.status().as_u16() == 429 {
        return Err(AdapterError::RateLimited {
            platform: PLATFORM,
            retry_after: retry_after_hint(&response),
        });
    }
    if response.status().as_u16() != 200 {
        return Err(sign_failure_str("the app device register answered non-200"));
    }
    let body_bytes = match read_body_capped(response, REGISTER_BODY_CAP).await {
        BodyRead::Complete(bytes) => bytes,
        BodyRead::Transport => {
            return Err(network_error(
                "the app device register stream broke mid-body",
            ))
        }
        BodyRead::TooLarge => {
            return Err(sign_failure_str(
                "the app device register body exceeded the cap",
            ))
        }
    };
    let data: Value = serde_json::from_slice(&body_bytes)
        .map_err(|_| sign_failure_str("the app device register answered non-JSON"))?;
    // The reference requires non-zero ids (`.strip("0")`): an all-zero or
    // missing id means the registration was refused.
    let id = |key: &str| -> Option<String> {
        let value = data[key].as_str()?.trim().to_owned();
        (!value.is_empty() && value.bytes().any(|byte| byte != b'0')).then_some(value)
    };
    match (id("device_id_str"), id("install_id_str")) {
        (Some(device_id), Some(install_id)) => Ok(AppDevice {
            device_id,
            install_id,
            cdid,
            openudid,
        }),
        _ => Err(sign_failure_str("the app device register returned no ids")),
    }
}

/// The register POST body (reference `_register_body`): the app/device
/// declaration from `sign_config.toml` plus generated identifiers.
fn register_body(
    config: &SignConfig,
    cdid: &str,
    openudid: &str,
    khronos: u64,
    version_code: &str,
) -> String {
    let app = &config.douyin;
    let body = serde_json::json!({
        "magic_tag": "ss_app_log",
        "header": {
            "display_name": "抖音",
            "aid": app.app_id,
            "channel": "wandoujia_aweme",
            "package": "com.ss.android.ugc.aweme",
            "app_version": app.app_version,
            "version_code": version_code,
            "manifest_version_code": version_code,
            "update_version_code": version_code,
            "os": "Android",
            "os_version": "13",
            "os_api": 33,
            "device_model": app.device_model,
            "device_brand": "google",
            "cpu_abi": "arm64-v8a",
            "density_dpi": 420,
            "resolution": "1080x2400",
            "language": "zh",
            "region": "CN",
            "tz_name": "Asia/Shanghai",
            "cdid": cdid,
            "openudid": openudid,
            "clientudid": uuid_v4(),
            "req_id": uuid_v4(),
        },
        "_gen_time": khronos,
    });
    body.to_string()
}

/// Fetches the App detail (reference `_request_detail`): X-Gorgon-signed,
/// cookieless, redirects refused by the client's no-redirect policy.
async fn request_app_detail(
    client: &reqwest::Client,
    device: &AppDevice,
    work_id: &WorkId,
    config: &SignConfig,
) -> AppAnswer {
    let khronos = now_secs();
    let ts = khronos.to_string();
    let rticket = now_millis().to_string();
    let aid = config.douyin.app_id.to_string();
    let version_code = app_version_code(&config.douyin.app_version).to_string();

    let mut pairs = app_query_pairs(config, &aid, &version_code);
    pairs.extend_from_slice(&[
        ("aweme_id", work_id.as_str()),
        ("is_guest_mode", "0"),
        ("minor_status", "0"),
        ("device_id", device.device_id.as_str()),
        ("iid", device.install_id.as_str()),
        ("cdid", device.cdid.as_str()),
        ("openudid", device.openudid.as_str()),
        ("ts", ts.as_str()),
        ("_rticket", rticket.as_str()),
    ]);
    let query = encode_query(&pairs);
    let gorgon = xgorgon::x_gorgon(&query, khronos_u32(khronos), "", "");
    let url = format!("{APP_DETAIL_ENDPOINT}?{query}");

    let mut request = client
        .get(&url)
        .timeout(APP_REQUEST_TIMEOUT)
        .header("User-Agent", app_user_agent(config, &version_code))
        .header("X-Gorgon", gorgon)
        .header("X-Khronos", ts.as_str());
    for (name, value) in APP_SDK_HEADERS {
        request = request.header(name, value);
    }
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => return AppAnswer::Error(network_error(&error.to_string())),
    };

    if response.status().as_u16() == 429 {
        return AppAnswer::Error(AdapterError::RateLimited {
            platform: PLATFORM,
            retry_after: retry_after_hint(&response),
        });
    }
    if response.status().as_u16() != 200 {
        return AppAnswer::Error(sign_failure_str("the app detail answered non-200"));
    }
    let body = match read_body_capped(response, DETAIL_BODY_CAP).await {
        BodyRead::Complete(body) => body,
        BodyRead::Transport => {
            return AppAnswer::Error(network_error("the app detail stream broke mid-body"))
        }
        BodyRead::TooLarge => {
            return AppAnswer::Error(sign_failure_str("the app detail body exceeded the cap"))
        }
    };
    if body.is_empty() {
        return AppAnswer::DeviceRejected;
    }
    let data: Value = match serde_json::from_slice::<Value>(&body) {
        Ok(data) if data.is_object() => data,
        _ => return AppAnswer::DeviceRejected,
    };
    // A non-zero status code, no detail object, or a detail for a different
    // aweme: refused — the reference does not retry these with a new device.
    if data["status_code"].as_i64().unwrap_or_default() != 0 {
        return AppAnswer::Error(sign_failure_str("the app detail answered an error status"));
    }
    let detail = &data["aweme_detail"];
    if !detail.is_object() {
        return AppAnswer::Error(sign_failure_str("the app detail carried no aweme_detail"));
    }
    if detail["aweme_id"].as_str() != Some(work_id.as_str()) {
        return AppAnswer::Error(sign_failure_str(
            "the app detail answered a different aweme",
        ));
    }
    AppAnswer::Detail(detail.clone(), String::from_utf8_lossy(&body).into_owned())
}

/// The App-API query parameter table (reference `_APP_QUERY`), with the
/// device-facing values drawn from `sign_config.toml` and the two derived
/// strings (`aid`, `version_code`) passed in by the caller.
fn app_query_pairs<'a>(
    config: &'a SignConfig,
    aid: &'a str,
    version_code: &'a str,
) -> Vec<(&'a str, &'a str)> {
    let app = &config.douyin;
    vec![
        ("aid", aid),
        ("app_name", "aweme"),
        ("version_code", version_code),
        ("version_name", app.app_version.as_str()),
        ("device_platform", "android"),
        ("os", "android"),
        ("os_version", "13"),
        ("ssmix", "a"),
        ("language", "zh"),
        ("channel", "wandoujia_aweme"),
        ("device_type", app.device_model.as_str()),
        ("device_brand", "google"),
        ("resolution", "1080*2400"),
        ("dpi", "420"),
        ("host_abi", "arm64-v8a"),
        ("manifest_version_code", version_code),
        ("update_version_code", version_code),
        ("ac", "wifi"),
        ("app_type", "normal"),
    ]
}

/// The App-API user agent (reference `_USER_AGENT`), assembled from the
/// config's version and device model.
fn app_user_agent(config: &SignConfig, version_code: &str) -> String {
    format!(
        "com.ss.android.ugc.aweme/{} (Linux; U; Android 13; zh_CN; {}; \
         Build/TQ3A.230805.001; Cronet/TTNetVersion:6b6f6e6e 2024-04-10 \
         QuicVersion:47946d2a 2024-03-28)",
        version_code, config.douyin.device_model,
    )
}

/// Derives the numeric `version_code` from an `a.b.c` version name
/// (`39.5.0` → `390500`, the reference's `_APP_VERSION_CODE`). A malformed
/// version degrades to a partial code — the endpoint then refuses, mapping
/// to `SignFailure`, the honest signal for a broken config value.
fn app_version_code(version_name: &str) -> i64 {
    let mut parts = version_name.split('.');
    let mut code = 0i64;
    for (index, part) in (0..3).map(|index| (index, parts.next())) {
        let Some(part) = part else { break };
        let value: i64 = part.trim().parse().unwrap_or(0);
        code += value.clamp(0, 99) * 10i64.pow(4 - 2 * index as u32);
    }
    code
}

// ---------------------------------------------------------------------------
// Normalization: detail JSON → WorkMeta
// ---------------------------------------------------------------------------

/// Normalizes a raw `aweme_detail` object (web or App chain — both share the
/// field shapes, the reference reuses the same downloader code path) into
/// [`WorkMeta`], refusing paid/DRM content first (合规红线).
pub(super) fn normalize_detail(detail: &Value, work_id: &WorkId) -> Result<WorkMeta, AdapterError> {
    // Paid content: `charge_info.is_charge_content` — free works carry the
    // field as null entirely (reference `utils/paid_content.py`). Refused
    // regardless of `has_paid` (module doc).
    if detail["charge_info"]["is_charge_content"].as_bool() == Some(true) {
        return Err(AdapterError::PaidContent {
            platform: PLATFORM,
            work_id: work_id.clone(),
        });
    }

    // DRM/restricted: `video.is_need_set_cookie`, the reference's documented
    // 受限作品 marker — the error category's "DRM/受限" half (module doc).
    if detail["video"]["is_need_set_cookie"].as_bool() == Some(true) {
        return Err(AdapterError::DrmContent {
            platform: PLATFORM,
            work_id: work_id.clone(),
        });
    }

    let work_type = detect_work_type(detail);
    let video = &detail["video"];
    let author = &detail["author"];

    let mut media = Vec::new();
    match work_type {
        WorkType::Video => media.extend(video_media(video)),
        WorkType::ImageGallery | WorkType::Image => media.extend(gallery_media(detail)),
    }
    // The music track, whatever the content shape (contract: music is never
    // watermarked).
    if let Some(music_url) = first_url(&detail["music"]["play_url"]) {
        media.push(MediaResource {
            kind: MediaKind::Audio,
            url: music_url,
            quality: None,
            position: None,
            watermarked: false,
        });
    }

    // Douyin names a work only through its caption (`desc`) — the reference
    // uses it as both the title and the description; there is no separate
    // title field to read.
    let text = detail["desc"]
        .as_str()
        .map(str::trim)
        .filter(|desc| !desc.is_empty())
        .map(str::to_owned);

    Ok(WorkMeta {
        platform: PLATFORM,
        work_id: work_id.clone(),
        work_type,
        author: AuthorMeta {
            author_id: AuthorId::new(
                author["sec_uid"]
                    .as_str()
                    .map(str::trim)
                    .unwrap_or_default(),
            ),
            // The reference's fallback display name for a missing nickname.
            nickname: author["nickname"].as_str().unwrap_or("unknown").to_owned(),
            avatar_url: first_url(&author["avatar_larger"]),
            // T 2.7 (挂账 4): the aweme author object carries the bio as
            // `signature` — surfaced here so the J2 probe's profile
            // derivation (the listing entries it reads) renders the
            // author card's 简介 line through the real path. A work's
            // own storage never persists it (bio is profile data, not
            // work metadata).
            bio: author["signature"]
                .as_str()
                .map(str::trim)
                .filter(|bio| !bio.is_empty())
                .map(str::to_owned),
        },
        title: text.clone(),
        description: text,
        cover_url: cover_url(video),
        published_at: detail["create_time"].as_i64(),
        media,
        // Audit retention is attached by the caller (`with_audit`), which
        // holds the exact response body its chain received.
        raw_json: None,
    })
}

/// Attaches the audit payload to a normalized work — the collected detail
/// response body, scrubbed. The payload stays opaque from here on.
pub(super) fn with_audit(mut meta: WorkMeta, raw_body: &str) -> WorkMeta {
    meta.raw_json = Some(AuditPayload::new(redact(raw_body)));
    meta
}

/// `aweme_type` codes that mark image/note content (reference
/// `_GALLERY_AWEME_TYPES`).
const GALLERY_AWEME_TYPES: [i64; 3] = [2, 68, 150];

/// The content shape (contract: exactly one image is `Image`, two or more
/// an `ImageGallery`), decided by the reference's media-detection order:
/// gallery items first, then the `aweme_type` note-with-video exception
/// (a gallery-typed work that still carries a video source is a live-photo
/// note — the reference collects it as a video).
fn detect_work_type(detail: &Value) -> WorkType {
    let items = gallery_items(detail);
    if items.is_empty() {
        if GALLERY_AWEME_TYPES.contains(&detail["aweme_type"].as_i64().unwrap_or_default())
            && !has_video_source(&detail["video"])
        {
            return WorkType::ImageGallery;
        }
        return WorkType::Video;
    }
    if items.len() == 1 {
        WorkType::Image
    } else {
        WorkType::ImageGallery
    }
}

/// The gallery item list (reference `_iter_gallery_items`):
/// `image_post_info.images` / `image_post_info.image_list`, falling back to
/// the legacy `images` / `image_list`.
fn gallery_items(detail: &Value) -> Vec<&Value> {
    let post_info = &detail["image_post_info"];
    for key in ["images", "image_list"] {
        if let Some(items) = post_info[key].as_array() {
            if !items.is_empty() {
                return items.iter().collect();
            }
        }
    }
    for key in ["images", "image_list"] {
        if let Some(items) = detail[key].as_array() {
            if !items.is_empty() {
                return items.iter().collect();
            }
        }
    }
    Vec::new()
}

/// Whether a `video` object carries any playable source (reference
/// `_has_video_source`): a play address, a `vid`, or a `download_addr` uri.
fn has_video_source(video: &Value) -> bool {
    if !video_media(video).is_empty() {
        return true;
    }
    let non_empty = |value: Option<&str>| value.is_some_and(|value| !value.trim().is_empty());
    non_empty(video["vid"].as_str()) || non_empty(video["download_addr"]["uri"].as_str())
}

/// The video quality tiers of a `video` object (FR-DL-10 + 多档位): every
/// `bit_rate` entry in response order, each labeled with its quality; when
/// there is no tier list, the single tier from `play_addr` (then the
/// h264/265/256 variants), like the reference's
/// `_pick_preferred_play_addr`.
fn video_media(video: &Value) -> Vec<MediaResource> {
    let mut media = Vec::new();
    if let Some(tiers) = video["bit_rate"].as_array() {
        for tier in tiers {
            let play_addr = &tier["play_addr"];
            let urls = url_list(play_addr);
            if urls.is_empty() {
                continue;
            }
            push_video_tier(&mut media, &urls, quality_label(tier, play_addr));
        }
        if !media.is_empty() {
            return media;
        }
    }
    for key in [
        "play_addr",
        "play_addr_h264",
        "play_addr_265",
        "play_addr_256",
    ] {
        let play_addr = &video[key];
        let urls = url_list(play_addr);
        if urls.is_empty() {
            continue;
        }
        push_video_tier(&mut media, &urls, quality_label(video, play_addr));
        if !media.is_empty() {
            return media;
        }
    }
    media
}

/// Emits one tier's candidates: every non-watermarked mirror (url_list
/// order kept, `watermarked: false`), or — only when the tier has nothing
/// else — the first watermarked address (`watermarked: true`,
/// FR-DL-10-A2).
fn push_video_tier(media: &mut Vec<MediaResource>, urls: &[String], quality: Option<String>) {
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

/// The gallery media, in item order. Each item's best image takes the
/// running image number (which only advances when an item actually has an
/// image); the item's live-photo video (实况) pairs with that number when
/// the item carries an image, or queues **after all images** otherwise —
/// the reference's numbering (`_collect_image_live_urls`, #239): orphan
/// lives numbered past the final image counter so "实况、静态、实况" never
/// misnames the second live as an image it is not.
fn gallery_media(detail: &Value) -> Vec<MediaResource> {
    let mut media = Vec::new();
    let mut orphan_live: Vec<MediaResource> = Vec::new();
    let mut image_index: u32 = 0;
    for item in gallery_items(detail) {
        let image = best_image_url(item);
        // The pairing flag of this item, taken before the image moves.
        let has_image = image.is_some();
        if has_image {
            image_index += 1;
        }
        if let Some((url, watermarked)) = image {
            media.push(MediaResource {
                kind: MediaKind::Image,
                url,
                quality: None,
                position: Some(image_index),
                watermarked,
            });
        }
        // The item's live-photo video, when it has one.
        for entry in video_media(&item["video"]) {
            let MediaResource {
                kind,
                url,
                quality,
                watermarked,
                ..
            } = entry;
            let resource = MediaResource {
                kind,
                url,
                quality,
                position: Some(image_index),
                watermarked,
            };
            // Paired with this item's image number when it carries one;
            // otherwise queued as an orphan below.
            if has_image {
                media.push(resource);
            } else {
                orphan_live.push(resource);
            }
        }
    }
    // Orphan lives follow all images: final image counter + 1, +2, …
    let orphan_offset = image_index;
    media.extend(
        orphan_live
            .into_iter()
            .enumerate()
            .map(|(offset, mut resource)| {
                resource.position = Some(orphan_offset + offset as u32 + 1);
                resource
            }),
    );
    media
}

/// The gallery-item URL sources in the reference's preference order
/// (`_image_item_url_candidates`): ranks ≥ 4 are douyin's watermarked
/// download fields — always treated as watermarked, URL hints aside.
const IMAGE_ITEM_SOURCES: [(&str, u8); 8] = [
    ("watermark_free_download_url_list", 0),
    ("origin_image", 1),
    ("display_image", 2),
    ("url_list", 3),
    ("download_url", 4),
    ("download_addr", 5),
    ("download_url_list", 6),
    ("owner_watermark_image", 7),
];

/// Picks one gallery item's best URL: the first non-watermarked candidate
/// walking the sources in preference order, or the first watermarked one
/// when the item has nothing else (`watermarked: true`). The reference's
/// full ranking also weighs pixel area and format; for the named sources
/// the preference order already tracks quality (watermark-free > origin >
/// display), which this keeps (documented simplification).
fn best_image_url(item: &Value) -> Option<(String, bool)> {
    let mut first_watermarked: Option<String> = None;
    for (key, rank) in IMAGE_ITEM_SOURCES {
        // Rank 3 is the item's own `url_list` field (`_extract_urls(item)`).
        let source = if key == "url_list" { item } else { &item[key] };
        for url in url_list(source) {
            let watermarked = rank >= 4 || is_watermarked_url(&url);
            if watermarked {
                first_watermarked.get_or_insert(url);
            } else {
                return Some((url, false));
            }
        }
    }
    first_watermarked.map(|url| (url, true))
}

/// The cover URL: `origin_cover` → `cover_original_scale` → `cover` — the
/// reference's `extract_video_cover_urls` order.
fn cover_url(video: &Value) -> Option<String> {
    for key in ["origin_cover", "cover_original_scale", "cover"] {
        if let Some(url) = first_url(&video[key]) {
            return Some(url);
        }
    }
    None
}

/// The quality label of a tier: the short edge of the play address's
/// dimensions as `<N>p` (the reference's `_resolution_metrics` short-edge
/// convention; the play address's sides win over the tier entry's —
/// `int(play_addr.get("width") or entry.get("width") or 0)` — and a
/// missing side leaves the label absent).
fn quality_label(tier: &Value, play_addr: &Value) -> Option<String> {
    let width = play_addr["width"].as_i64().or(tier["width"].as_i64())?;
    let height = play_addr["height"].as_i64().or(tier["height"].as_i64())?;
    if width <= 0 || height <= 0 {
        return None;
    }
    Some(format!("{}p", width.min(height)))
}

/// Whether a media URL carries a watermark hint (reference
/// `_is_watermarked_media_url`, the same hint list).
fn is_watermarked_url(url: &str) -> bool {
    let normalized = url.to_ascii_lowercase();
    const WATERMARK_HINTS: [&str; 6] = [
        "tplv-dy-water",
        "dy-water",
        "owner_watermark",
        "watermark_image",
        "watermark=1",
        "playwm",
    ];
    WATERMARK_HINTS.iter().any(|hint| normalized.contains(hint))
}

/// The `url_list` of a play-address-shaped object (or a bare list/string),
/// non-empty entries only (reference `_extract_urls`).
fn url_list(source: &Value) -> Vec<String> {
    let urls: Vec<String> = match source {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
        Value::String(url) => vec![url.clone()],
        _ => source["url_list"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(source["urlList"].as_array().into_iter().flatten())
            .filter_map(|item| item.as_str().map(str::to_owned))
            .collect(),
    };
    urls.into_iter().filter(|url| !url.is_empty()).collect()
}

/// The first URL of a play-address-shaped object, when present.
fn first_url(source: &Value) -> Option<String> {
    url_list(source).into_iter().next()
}

// ---------------------------------------------------------------------------
// Response classification helpers
// ---------------------------------------------------------------------------

/// The reference's login-required rule (`_is_login_required`): status code
/// 2483, or the unambiguous message markers.
///
/// `pub(crate)`: the account context's session probe (`account::probe`)
/// classifies its answers with the same rule — the login-required
/// classification stays single-sourced.
pub(crate) fn is_login_required(data: &Value) -> bool {
    if data["status_code"].as_i64() == Some(LOGIN_REQUIRED_STATUS_CODE) {
        return true;
    }
    match data["status_msg"].as_str() {
        Some(message) => message.contains("请先登录") || message.contains("用户未登录"),
        None => false,
    }
}

/// The detail-filter reason of an answered-but-empty detail response
/// (reference `_detail_filter_reason`).
fn filter_reason(data: &Value) -> Option<String> {
    let reason = data["filter_detail"]["filter_reason"].as_str()?.trim();
    (!reason.is_empty()).then(|| reason.to_owned())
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

/// A capped body read's outcome. The failure modes stay distinct because
/// they map to different contract errors: a stream that breaks mid-body
/// is transport ([`AdapterError::Network`]), while a body above the cap
/// is a request-shape refusal ([`AdapterError::SignFailure`]).
pub(super) enum BodyRead {
    /// The body, read whole.
    Complete(Vec<u8>),
    /// The body exceeded the read cap.
    TooLarge,
    /// The stream broke mid-read.
    Transport,
}

/// Reads a response body up to `cap` bytes (reference `_read_capped` — a
/// runaway body never enters memory whole).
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
// Small helpers: cookies, encoding, time, ids
// ---------------------------------------------------------------------------

/// Splits a raw `Cookie` header value into pairs (reference
/// `parse_cookie_header`): `k=v; k2=v2` → trimmed pairs, malformed entries
/// dropped.
fn parse_cookie_header(header: &str) -> Vec<(String, String)> {
    header
        .split(';')
        .filter_map(|item| {
            let (name, value) = item.split_once('=')?;
            let name = name.trim();
            if name.is_empty() {
                return None;
            }
            Some((name.to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// The last value of a cookie name (pair-list dict semantics).
fn cookie_value<'a>(cookies: &'a [(String, String)], name: &str) -> Option<&'a str> {
    cookies
        .iter()
        .rev()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// Percent-encodes query pairs the way Python's `urlencode` does (the
/// reference's serializer): `k=v` joined with `&`, spaces as `+`.
pub(super) fn encode_query(pairs: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (name, value) in pairs {
        serializer.append_pair(name, value);
    }
    serializer.finish()
}

/// A random browser fingerprint for a_bogus (reference
/// `BrowserFingerprintGenerator._generate_fingerprint`, Win32 flavor).
fn browser_fingerprint(rng: &mut impl rand::Rng) -> String {
    let mut draw = |range: std::ops::RangeInclusive<u32>| rng.random_range(range);
    let inner_width = draw(1024..=1920);
    let inner_height = draw(768..=1080);
    let outer_width = inner_width + draw(24..=32);
    let outer_height = inner_height + draw(75..=90);
    let screen_y = if rng.random_bool(0.5) { 0 } else { 30 };
    format!(
        "{inner_width}|{inner_height}|{outer_width}|{outer_height}|0|{screen_y}|0|0|\
         {inner_width}|{inner_height}|{inner_width}|{inner_height}|{inner_width}|\
         {inner_height}|24|24|Win32"
    )
}

/// A random lowercase-hex UUID v4 (reference `uuid.uuid4()`).
fn uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// `count` bytes of random lowercase hex (reference `_OPENUDID_BYTES`).
fn random_hex(count: usize) -> String {
    (0..count)
        .map(|_| format!("{:02x}", rand::rng().random::<u8>()))
        .collect()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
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

fn sign_failure(error: super::sign::SignError) -> AdapterError {
    AdapterError::SignFailure {
        platform: PLATFORM,
        detail: error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::bridge::NoBridge;
    use super::*;

    /// A 164-char token of one letter — the reference's valid fallback
    /// length (`_is_valid_ms_token` accepts 164/184), distinct from the
    /// 184-char composed fallback.
    fn stale_token_164() -> String {
        "s".repeat(164)
    }

    /// ACC-03, the composition-time half: a **valid-shaped** cookie
    /// msToken rides the requests verbatim; an empty or malformed
    /// (expired) value silently composes the fallback instead — and
    /// `refresh_ms_token` swaps a fresh fallback in place, never the
    /// stale value.
    #[test]
    fn the_ms_token_validity_gate_composes_the_fallback_only_for_expired_shapes() {
        // A valid-shaped cookie token rides as-is.
        let session = AdapterSession::new(format!(
            "msToken={}; sessionid=a; ttwid=t",
            stale_token_164()
        ));
        let web = WebSession::from_session(Some(&session));
        assert_eq!(web.ms_token(), stale_token_164());

        // A malformed cookie token (the 22-char export the guardrail
        // fixture used to pin verbatim riding — now the expiry shape):
        // the fallback composes, silently.
        let session = AdapterSession::new("msToken=short-token; sessionid=a; ttwid=t");
        let web = WebSession::from_session(Some(&session));
        let composed = web.ms_token().to_owned();
        assert_eq!(composed.len(), 184, "the T 1.2 fallback shape");
        assert!(composed.ends_with("=="));
        assert!(super::ms_token::is_valid_ms_token(&composed));

        // An empty value composes too (the cookie expired away).
        let session = AdapterSession::new("msToken=; sessionid=a; ttwid=t");
        assert_eq!(
            WebSession::from_session(Some(&session)).ms_token().len(),
            184
        );

        // The anonymous shape (no session): the fallback, as ever.
        assert_eq!(WebSession::from_session(None).ms_token().len(), 184);

        // The refresh swaps a fresh fallback in place (a different
        // draw), keeping the rest of the session untouched.
        let session = AdapterSession::new(format!(
            "msToken={}; UIFID_TEMP=u1; sessionid=a",
            stale_token_164()
        ));
        let mut web = WebSession::from_session(Some(&session));
        let before = web.ms_token().to_owned();
        web.refresh_ms_token();
        assert_ne!(web.ms_token(), before, "the refresh composes a fresh draw");
        assert_eq!(web.ms_token().len(), 184);
        assert_eq!(web.uifid, "u1", "the refresh touches the token only");
        assert!(web.cookie_header.is_some(), "the cookie header survives");
    }

    #[test]
    fn cookie_header_parses_pairs_and_drops_malformed() {
        let cookies = parse_cookie_header("msToken=abc123==; UIFID_TEMP=u1; ; broken; empty=");
        assert_eq!(cookie_value(&cookies, "msToken"), Some("abc123=="));
        assert_eq!(cookie_value(&cookies, "UIFID_TEMP"), Some("u1"));
        assert_eq!(cookie_value(&cookies, "absent"), None);
        // Last pair wins (dict semantics, like the websign lookup).
        let dup = parse_cookie_header("k=first; k=second");
        assert_eq!(cookie_value(&dup, "k"), Some("second"));
    }

    /// U18B-A3: `web_path_of` reads the whitelist's URL form — the web
    /// host's relative path — and any other host's endpoint stays whole,
    /// which the whitelist then never matches (P4: the non-web domains
    /// are outside the router's boundary by construction).
    #[test]
    fn web_path_reads_the_whitelist_form() {
        assert_eq!(
            web_path_of(WEB_DETAIL_ENDPOINT),
            "/aweme/v1/web/aweme/detail/"
        );
        assert!(bridge::is_whitelisted(web_path_of(WEB_DETAIL_ENDPOINT)));
        for endpoint in [APP_REGISTER_ENDPOINT, APP_DETAIL_ENDPOINT] {
            assert_eq!(
                web_path_of(endpoint),
                endpoint,
                "the non-web form stays whole"
            );
            assert!(!bridge::is_whitelisted(web_path_of(endpoint)));
        }
    }

    /// U18B-A3: the NoBridge default routes every request direct — every
    /// gathered fact false (the structural degrade), whatever the
    /// endpoint family.
    #[test]
    fn no_bridge_routes_every_request_direct() {
        let no_bridge: Arc<dyn PageBridge> = Arc::new(NoBridge);
        let session = AdapterSession::new("msToken=short; sessionid=a; ttwid=t".to_owned());
        let route = WebRoute::for_call(&no_bridge, Some(&session));

        // A whitelisted GATED face: the earliest failing clause after the
        // whitelist and the session is the ownership arm — direct.
        let whitelisted = detail_send_spec(
            &WorkId::new("7350549646003625473"),
            &WebSession::from_session(Some(&session)),
            "6383",
        );
        assert_eq!(route.verdict(&whitelisted), BridgeRoute::OwnerMismatch);
        assert!(route.verdict(&whitelisted).is_direct());

        // A PLAIN family face (§4.1's table): the whitelist arm — direct.
        let plain = WebSendSpec::get(
            "https://www.douyin.com/aweme/v1/web/user/following/list/",
            Vec::new(),
        );
        assert_eq!(route.verdict(&plain), BridgeRoute::NotWhitelisted);

        // The anonymous shape: the session arm — direct.
        let anonymous = WebRoute::for_call(&no_bridge, None);
        assert_eq!(anonymous.verdict(&whitelisted), BridgeRoute::Anonymous);
    }

    /// U18B-A2: the gathered verdicts mirror the degrade matrix — each
    /// port fact flipped alone names its own row (the skeleton's matrix,
    /// read through the seam's gathering), and the all-true row is the
    /// only `Bridge` verdict.
    #[test]
    fn route_verdicts_mirror_the_degrade_matrix() {
        let session = AdapterSession::new("msToken=short; sessionid=a; ttwid=t".to_owned());
        let whitelisted = detail_send_spec(
            &WorkId::new("7350549646003625473"),
            &WebSession::from_session(Some(&session)),
            "6383",
        );

        let all_true = BridgeRouteFacts {
            account_is_profile_owner: true,
            profile_logged_in: true,
            bridge_available: true,
        };
        let route = |facts: BridgeRouteFacts| WebRoute {
            bridge: Arc::new(NoBridge),
            has_session: true,
            facts,
        };

        assert_eq!(route(all_true).verdict(&whitelisted), BridgeRoute::Bridge);
        let matrix: &[(BridgeRouteFacts, BridgeRoute)] = &[
            (
                BridgeRouteFacts {
                    account_is_profile_owner: false,
                    ..all_true
                },
                BridgeRoute::OwnerMismatch,
            ),
            (
                BridgeRouteFacts {
                    profile_logged_in: false,
                    ..all_true
                },
                BridgeRoute::ProfileLoggedOut,
            ),
            (
                BridgeRouteFacts {
                    bridge_available: false,
                    ..all_true
                },
                BridgeRoute::BridgeUnavailable,
            ),
        ];
        for (facts, expected) in matrix {
            let verdict = route(*facts).verdict(&whitelisted);
            assert_eq!(&verdict, expected);
            assert!(verdict.is_direct());
        }
    }

    /// U18B-A2: the detail face carries exactly the pre-seam table —
    /// the fixed web table plus the session-derived `uifid`/`msToken`
    /// and the `aweme_id`, in the pre-seam order (the SDK-managed names
    /// ride the **unsigned** face; the strip is the bridge wire's own,
    /// at `BridgeRequest::new`).
    #[test]
    fn detail_send_spec_carries_the_pre_seam_table() {
        let session = AdapterSession::new(format!(
            "msToken={}; UIFID_TEMP=u1; sessionid=a; ttwid=t",
            stale_token_164()
        ));
        let spec = detail_send_spec(
            &WorkId::new("7350549646003625473"),
            &WebSession::from_session(Some(&session)),
            "6383",
        );
        assert_eq!(spec.endpoint, WEB_DETAIL_ENDPOINT);
        assert_eq!(spec.method, BridgeMethod::Get);
        assert!(spec.form.is_empty());
        let pairs = &spec.query;
        assert_eq!(
            pairs.first().map(|(k, _)| k.as_str()),
            Some("device_platform")
        );
        assert_eq!(pairs.last().map(|(k, _)| k.as_str()), Some("aweme_id"));
        let value_of = |key: &str| {
            pairs
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(value_of("aid"), Some("6383"));
        assert_eq!(value_of("aweme_id"), Some("7350549646003625473"));
        // The session-derived names ride the unsigned face verbatim —
        // the strip happens only on the bridge wire (P6).
        assert_eq!(value_of("uifid"), Some("u1"));
        assert_eq!(value_of("msToken"), Some(stale_token_164().as_str()));
    }

    #[test]
    fn watermark_hints_match_the_reference_list() {
        for url in [
            "https://v.douyinvod.com/playwm/abc.mp4",
            "https://p3.douyinpic.com/img/tplv-dy-water.img",
            "https://x/dy-water/a.jpeg",
            "https://x/owner_watermark_image.heic",
            "https://x/watermark_image.webp",
            "https://www.douyin.com/aweme/v1/play/?video_id=1&watermark=1",
            "https://X/PLAYWM/upper.mp4",
        ] {
            assert!(is_watermarked_url(url), "must read as watermarked: {url}");
        }
        // `watermark=0` is the clean flavor — the hint is watermark=1.
        assert!(!is_watermarked_url(
            "https://www.douyin.com/aweme/v1/play/?video_id=1&watermark=0"
        ));
        assert!(!is_watermarked_url(
            "https://v3-web.douyinvod.com/clean.mp4"
        ));
    }

    #[test]
    fn version_code_derives_like_the_reference_constant() {
        assert_eq!(app_version_code("39.5.0"), 390500);
        assert_eq!(app_version_code("40.0.0"), 400000);
        // Malformed values degrade to a partial code (0 → the endpoint
        // refuses → SignFailure at classification).
        assert_eq!(app_version_code("garbage"), 0);
    }

    #[test]
    fn uuid_and_hex_have_the_documented_shapes() {
        let uuid = uuid_v4();
        assert_eq!(uuid.len(), 36);
        let groups: Vec<usize> = uuid.split('-').map(str::len).collect();
        assert_eq!(groups, vec![8, 4, 4, 4, 12]);
        assert_eq!(uuid.as_bytes()[14], b'4', "UUIDv4 version nibble");

        let hex = random_hex(8);
        assert_eq!(hex.len(), 16);
        assert!(hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn fingerprint_has_the_reference_shape() {
        use rand::rngs::StdRng;
        use rand::SeedableRng;
        let fingerprint = browser_fingerprint(&mut StdRng::seed_from_u64(7));
        let fields: Vec<&str> = fingerprint.split('|').collect();
        assert_eq!(fields.len(), 17, "the reference template's 17 fields");
        assert_eq!(fields[4], "0", "screen_x is fixed at 0");
        assert_eq!(fields[14], "24");
        assert_eq!(fields[15], "24");
        assert_eq!(fields[16], "Win32");
    }

    #[test]
    fn login_required_matches_the_reference_rule() {
        assert!(is_login_required(
            &serde_json::json!({"status_code": LOGIN_REQUIRED_STATUS_CODE})
        ));
        assert!(is_login_required(
            &serde_json::json!({"status_msg": "用户未登录"})
        ));
        assert!(is_login_required(
            &serde_json::json!({"status_msg": "请先登录后再试"})
        ));
        assert!(!is_login_required(&serde_json::json!({"status_code": 0})));
        assert!(!is_login_required(&serde_json::json!({"status_code": 8})));
    }

    #[test]
    fn filter_reason_reads_filter_detail() {
        assert_eq!(
            filter_reason(&serde_json::json!({
                "filter_detail": {"filter_reason": STORY_FILTER_REASON}
            })),
            Some(STORY_FILTER_REASON.to_owned())
        );
        assert_eq!(
            filter_reason(&serde_json::json!({"aweme_detail": null})),
            None
        );
        assert_eq!(
            filter_reason(&serde_json::json!({
                "filter_detail": {"filter_reason": "  "}
            })),
            None
        );
    }

    #[test]
    fn quality_label_uses_the_short_edge() {
        let tier = serde_json::json!({});
        assert_eq!(
            quality_label(&tier, &serde_json::json!({"width": 1080, "height": 1920})),
            Some("1080p".to_owned())
        );
        assert_eq!(
            quality_label(
                &serde_json::json!({"width": 1920}),
                &serde_json::json!({"height": 1080})
            ),
            Some("1080p".to_owned())
        );
        assert_eq!(quality_label(&tier, &serde_json::json!({})), None);
    }

    /// The reference reads the play address's sides first and falls back
    /// to the tier entry's (`play_addr.get(...) or entry.get(...)`) — a
    /// tier whose own sides differ from the play address's must lose.
    #[test]
    fn quality_label_prefers_the_play_addr_sides_over_the_tier() {
        let tier = serde_json::json!({"width": 720, "height": 1280});
        let play_addr = serde_json::json!({"width": 1080, "height": 1920});
        assert_eq!(quality_label(&tier, &play_addr), Some("1080p".to_owned()));
        // The entry's sides only cover what the play address lacks.
        let partial = serde_json::json!({"height": 1280});
        assert_eq!(
            quality_label(&tier, &partial),
            Some("720p".to_owned()),
            "the tier's width covers the play address's missing side"
        );
    }

    #[test]
    fn image_sources_walk_the_reference_preference() {
        let free = serde_json::json!({
            "watermark_free_download_url_list": ["https://cdn/free.jpeg"],
            "display_image": {"url_list": ["https://cdn/display.jpeg"]},
        });
        assert_eq!(
            best_image_url(&free),
            Some(("https://cdn/free.jpeg".to_owned(), false))
        );

        // No watermark-free field: origin beats display, both beat the
        // watermarked download fields.
        let no_free = serde_json::json!({
            "origin_image": {"url_list": ["https://cdn/origin.jpeg"]},
            "download_url": {"url_list": ["https://cdn/download.jpeg"]},
        });
        assert_eq!(
            best_image_url(&no_free),
            Some(("https://cdn/origin.jpeg".to_owned(), false))
        );

        // The item's own url_list (rank 3) sits between display and the
        // download fields.
        let own_list = serde_json::json!({
            "url_list": ["https://cdn/own.jpeg"],
            "download_url": {"url_list": ["https://cdn/download.jpeg"]},
        });
        assert_eq!(
            best_image_url(&own_list),
            Some(("https://cdn/own.jpeg".to_owned(), false))
        );

        // Only download fields: watermarked, first one retained (A2).
        let downloads = serde_json::json!({
            "download_url": {"url_list": ["https://cdn/download.jpeg"]},
            "owner_watermark_image": {"url_list": ["https://cdn/owner.jpeg"]},
        });
        assert_eq!(
            best_image_url(&downloads),
            Some(("https://cdn/download.jpeg".to_owned(), true))
        );

        // A URL hint beats the field rank: a hint inside the watermark-free
        // list still reads as watermarked.
        let hinted = serde_json::json!({
            "watermark_free_download_url_list": ["https://cdn/playwm/free.jpeg"],
        });
        assert_eq!(
            best_image_url(&hinted),
            Some(("https://cdn/playwm/free.jpeg".to_owned(), true))
        );
    }

    #[test]
    fn video_media_keeps_every_tier_clean_first() {
        let video = serde_json::json!({
            "bit_rate": [
                {
                    "bit_rate": 2500000,
                    "play_addr": {
                        "width": 1080, "height": 1920,
                        "url_list": [
                            "https://v3-web.douyinvod.com/clean-1080.mp4",
                            "https://v9-web.douyinvod.com/clean-1080-mirror.mp4"
                        ]
                    }
                },
                {
                    "bit_rate": 1200000,
                    "play_addr": {
                        "width": 720, "height": 1280,
                        "url_list": [
                            "https://v3-web.douyinvod.com/playwm-720.mp4",
                            "https://v9-web.douyinvod.com/clean-720.mp4"
                        ]
                    }
                },
                {
                    "bit_rate": 400000,
                    "play_addr": {"url_list": ["https://v3-web.douyinvod.com/playwm-only.mp4"]}
                }
            ]
        });
        let media = video_media(&video);
        // Tier 1: both clean mirrors, url_list order.
        assert_eq!(media[0].url, "https://v3-web.douyinvod.com/clean-1080.mp4");
        assert_eq!(
            media[1].url,
            "https://v9-web.douyinvod.com/clean-1080-mirror.mp4"
        );
        assert_eq!(media[0].quality.as_deref(), Some("1080p"));
        assert!(!media[0].watermarked && !media[1].watermarked);
        // Tier 2: the watermarked mirror is dropped, the clean one kept.
        assert_eq!(media[2].url, "https://v9-web.douyinvod.com/clean-720.mp4");
        assert_eq!(media[2].quality.as_deref(), Some("720p"));
        assert!(!media.iter().any(|entry| entry.url.contains("playwm-720")));
        // Tier 3: nothing but watermarked — retained, marked (FR-DL-10-A2).
        assert_eq!(media[3].url, "https://v3-web.douyinvod.com/playwm-only.mp4");
        assert!(media[3].watermarked);
        assert!(media[3].quality.is_none());
        assert_eq!(media.len(), 4);
    }

    #[test]
    fn video_media_falls_back_to_the_single_play_addr() {
        let video = serde_json::json!({"play_addr": {"url_list": ["https://v3-web.douyinvod.com/direct.mp4"]}});
        let media = video_media(&video);
        assert_eq!(media.len(), 1);
        assert_eq!(media[0].url, "https://v3-web.douyinvod.com/direct.mp4");
        assert!(!media[0].watermarked);
    }

    #[test]
    fn paid_work_is_refused_before_anything_else() {
        let detail = serde_json::json!({
            "aweme_id": "7000000000000000001",
            "charge_info": {"is_charge_content": true},
            "desc": "付费作品",
            "video": {"play_addr": {"url_list": ["https://cdn/paid.mp4"]}},
        });
        let error = normalize_detail(&detail, &WorkId::new("7000000000000000001"))
            .expect_err("paid work must be refused");
        assert!(matches!(error, AdapterError::PaidContent { .. }));
        assert!(!error.is_retryable());
        assert_eq!(error.code(), "paid_content");
    }

    #[test]
    fn drm_work_is_refused() {
        let detail = serde_json::json!({
            "aweme_id": "7000000000000000002",
            "video": {
                "is_need_set_cookie": true,
                "play_addr": {"url_list": ["https://cdn/restricted.mp4"]},
            },
        });
        let error = normalize_detail(&detail, &WorkId::new("7000000000000000002"))
            .expect_err("restricted work must be refused");
        assert!(matches!(error, AdapterError::DrmContent { .. }));
        assert!(!error.is_retryable());
        assert_eq!(error.code(), "drm_content");
    }

    #[test]
    fn normalize_detail_fills_a_video_work() {
        let detail = serde_json::json!({
            "aweme_id": "7301929012345678901",
            "desc": "示例视频的描述",
            "create_time": 1730000000,
            "author": {
                "sec_uid": "MS4wLjABAAAA_sec-uid-1",
                "nickname": "示例作者",
                "avatar_larger": {"url_list": ["https://cdn/avatar.jpeg"]},
            },
            "video": {
                "cover": {"url_list": ["https://cdn/cover.jpeg"]},
                "play_addr": {"url_list": ["https://cdn/video.mp4"]},
            },
            "music": {"play_url": {"url_list": ["https://cdn/music.mp3"]}},
        });
        let meta = normalize_detail(&detail, &WorkId::new("7301929012345678901")).expect("work");
        assert_eq!(meta.platform.as_str(), "douyin");
        assert_eq!(meta.work_id.as_str(), "7301929012345678901");
        assert_eq!(meta.work_type, WorkType::Video);
        assert_eq!(meta.author.nickname, "示例作者");
        assert_eq!(meta.author.author_id.as_str(), "MS4wLjABAAAA_sec-uid-1");
        assert_eq!(
            meta.author.avatar_url.as_deref(),
            Some("https://cdn/avatar.jpeg")
        );
        assert_eq!(meta.title.as_deref(), Some("示例视频的描述"));
        assert_eq!(meta.description.as_deref(), Some("示例视频的描述"));
        assert_eq!(meta.cover_url.as_deref(), Some("https://cdn/cover.jpeg"));
        assert_eq!(meta.published_at, Some(1730000000));
        assert_eq!(meta.media.len(), 2);
        assert_eq!(meta.media[0].kind, MediaKind::Video);
        assert_eq!(meta.media[1].kind, MediaKind::Audio);
        assert_eq!(meta.media[1].url, "https://cdn/music.mp3");
        assert!(!meta.media[1].watermarked, "music is never watermarked");
    }

    #[test]
    fn normalize_detail_counts_a_single_image_as_image_work() {
        let detail = serde_json::json!({
            "aweme_id": "7301929012345678902",
            "image_post_info": {
                "images": [
                    {"watermark_free_download_url_list": ["https://cdn/img-1.jpeg"]}
                ]
            },
        });
        let meta = normalize_detail(&detail, &WorkId::new("7301929012345678902")).expect("work");
        assert_eq!(meta.work_type, WorkType::Image);
        assert_eq!(meta.media.len(), 1);
        assert_eq!(meta.media[0].position, Some(1));
    }

    /// The reference's live-photo numbering (`_collect_image_live_urls`,
    /// #239): the image counter only advances on image-carrying items, a
    /// live video pairs with its item's image number, and an orphan live
    /// (no image in its item) is numbered after all images.
    #[test]
    fn gallery_live_positions_pair_images_and_push_orphans_back() {
        let live = |url: &str| {
            serde_json::json!({
                "bit_rate": [{
                    "bit_rate": 700000,
                    "play_addr": {
                        "url_list": [url],
                        "width": 720,
                        "height": 1280,
                    }
                }]
            })
        };
        let detail = serde_json::json!({
            "aweme_id": "7301929012345678909",
            "image_post_info": {
                "images": [
                    // Item 1: an image AND a live — the live pairs with image no. 1.
                    {
                        "watermark_free_download_url_list": ["https://cdn/img-1.jpeg"],
                        "video": live("https://cdn/live-1.mp4"),
                    },
                    // Item 2: an image only — the counter advances past it.
                    {"origin_image": {"url_list": ["https://cdn/img-2.jpeg"]}},
                    // Item 3: a live WITHOUT an image — an orphan, numbered
                    // after all images (2 images → position 3), never paired
                    // with item 2's number.
                    {"video": live("https://cdn/live-3.mp4")},
                ]
            },
        });
        let media = gallery_media(&detail);
        let position_of = |url: &str| {
            media
                .iter()
                .find(|entry| entry.url == url)
                .unwrap_or_else(|| panic!("missing {url}"))
                .position
        };
        assert_eq!(position_of("https://cdn/img-1.jpeg"), Some(1));
        assert_eq!(
            position_of("https://cdn/live-1.mp4"),
            Some(1),
            "the live pairs with its item's image number"
        );
        assert_eq!(position_of("https://cdn/img-2.jpeg"), Some(2));
        assert_eq!(
            position_of("https://cdn/live-3.mp4"),
            Some(3),
            "the orphan live is numbered after all images (2 + 1)"
        );
        assert_eq!(
            media
                .iter()
                .filter(|entry| entry.kind == MediaKind::Image)
                .count(),
            2
        );
    }

    #[test]
    fn gallery_detection_follows_the_reference_aweme_type_rule() {
        // Gallery items exist → gallery, video source or not.
        let with_items = serde_json::json!({
            "aweme_type": 150,
            "image_post_info": {
                "images": [
                    {"url_list": ["https://cdn/1.jpeg"]},
                    {"url_list": ["https://cdn/2.jpeg"]},
                ]
            },
            "video": {"play_addr": {"url_list": ["https://cdn/live.mp4"]}},
        });
        assert_eq!(detect_work_type(&with_items), WorkType::ImageGallery);

        // Gallery-typed with a video source and no items → a live-photo
        // note, collected as a video (reference `_detect_media_type`).
        let live_note = serde_json::json!({
            "aweme_type": 150,
            "video": {"play_addr": {"url_list": ["https://cdn/live.mp4"]}},
        });
        assert_eq!(detect_work_type(&live_note), WorkType::Video);

        // Gallery-typed with nothing at all → gallery (the anomaly path;
        // media ends up empty).
        let bare = serde_json::json!({"aweme_type": 2});
        assert_eq!(detect_work_type(&bare), WorkType::ImageGallery);

        assert_eq!(
            detect_work_type(&serde_json::json!({"aweme_type": 0})),
            WorkType::Video
        );
    }

    #[test]
    fn audit_payload_is_scrubbed_and_kept() {
        let body = r#"{"status_code":0,"aweme_detail":{"aweme_id":"1","desc":"x"},"msToken":"synthetic-secret"}"#;
        let meta = with_audit(
            normalize_detail(
                &serde_json::json!({"aweme_id": "1", "desc": "x"}),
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
        assert!(retained.contains(r#""aweme_id":"1""#));
        // The redact pass is Cow-cheap on clean bodies.
        assert!(matches!(redact(r#"{"aweme_id":"1"}"#), Cow::Borrowed(_)));
    }
}
