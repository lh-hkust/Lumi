//! `DouyinApiClient` — the douyin web API client.
//!
//! Reference: jiji262/douyin-downloader (MIT License),
//! `core/api_client.py` (`DouyinAPIClient`), ported method by method,
//! 1:1 in parameters, paths, pagination, response-key handling, retry
//! semantics and Argus gate behavior. Endpoint methods answer
//! `serde_json::Value` / the lightweight [`PagedResponse`] — no
//! application-domain types (the anti-corruption layer stays on the
//! application side, exactly like the reference's plain-dict payloads).
//!
//! # Channels
//!
//! * **Direct** ([`request_json`](Self::request_json)): reqwest +
//!   `a_bogus` (falling back to `X-Bogus`) with the reference's retry
//!   schedule — 3 attempts at (1, 2, 5) s; an empty 200 is an anti-bot
//!   signal (retry); a non-JSON 200 degrades to `{}`; 403/429 are
//!   risk-control (retryable) **unless** the body carries the Argus marker
//!   (deterministic rejection → [`FailedPayload`]); other <500 statuses
//!   are terminal (`{}`); 5xx and transport failures retry;
//!   `status_code == 2483` (or a login-asking `status_msg`) raises
//!   [`LoginRequiredError`].
//! * **Gated** ([`request_json_gated`](Self::request_json_gated)):
//!   endpoints behind the Argus gate. With a [`PageBridge`] the request
//!   goes through the logged-in page (the page SDK signs); without one the
//!   direct channel carries the pure-Rust websign
//!   (`x-secsdk-web-signature` — requires a uifid cookie; without it the
//!   request shape is unchanged and still rejected, like the reference).
//!
//! # Configuration injection
//!
//! Salts and platform parameters are **constructor-injected**
//! ([`ClientConfig`]): the ABogus digest salt (`cus`/`dhzx`), the Argus
//! secsdk salt, and the mobile App parameters. The application loads its
//! `sign_config.toml` and passes the values in — this crate reads no
//! config file. The salts carry no compiled-in fallback: an empty one
//! fails construction loudly (a silent default would keep signing after
//! a salt rotation the operator missed). Base URLs and the retry delays
//! are injectable too so the offline tests can point the client at
//! loopback mocks.
//!
//! # Log discipline
//!
//! URLs ride through [`safe_log_url`] (query values dropped, key names
//! kept); transport errors log through
//! [`safe_error_text`](crate::error::safe_error_text) (one line, URL
//! queries redacted); cookies and tokens never reach a log line.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::Mutex;
use url::Url;

use crate::error::{safe_error_text, ApiClientError, FailedPayload, LoginRequiredError};
use crate::mobile::{self, MobileAppParams, STORY_FILTER_REASON};
use crate::sign::abogus::{a_bogus, draw_random_values, ABogusRequest};
use crate::sign::fingerprint::{generate_fingerprint, BrowserKind};
use crate::sign::ms_token::MsTokenManager;
use crate::sign::websign::{sign_web_url, uifid_from_cookies, VERIFY_FP_COOKIE_KEY};
use crate::sign::xbogus::x_bogus;

/// The web API base (the reference's `BASE_URL`).
pub const BASE_URL: &str = "https://www.douyin.com";

/// The live web base (the reference's `LIVE_WEB_BASE_URL`).
pub const LIVE_WEB_BASE_URL: &str = "https://live.douyin.com";

/// The live reflow base (the reference's `LIVE_REFLOW_BASE_URL`).
pub const LIVE_REFLOW_BASE_URL: &str = "https://webcast.amemv.com";

/// The other-user profile path (the reference's `_OTHER_PROFILE_PATH`).
pub const OTHER_PROFILE_PATH: &str = "/aweme/v1/web/user/profile/other/";

/// The own-profile path (`get_self_info`'s endpoint).
pub const SELF_PROFILE_PATH: &str = "/aweme/v1/web/user/profile/self/";

/// Login-required `status_code` values (the reference's
/// `_LOGIN_REQUIRED_STATUS_CODES`).
const LOGIN_REQUIRED_STATUS_CODES: [i64; 1] = [2483];

/// Login-asking `status_msg` markers (the reference's `_is_login_required`
/// message match — the bare code `8` is a generic douyin error, the
/// messages are unambiguous).
const LOGIN_REQUIRED_MSG_MARKERS: [&str; 2] = ["请先登录", "用户未登录"];

/// Risk-control HTTP statuses — transient WAF answers (the reference's
/// `_RISK_CONTROL_HTTP_STATUSES`).
const RISK_CONTROL_HTTP_STATUSES: [u16; 2] = [403, 429];

/// Retry delays between attempts (the reference's `_RETRY_DELAYS_SECONDS`).
const RETRY_DELAYS_SECONDS: (u64, u64, u64) = (1, 2, 5);

/// Attempts per request (the reference's `_MAX_ATTEMPTS`).
const MAX_ATTEMPTS: u32 = 3;

/// Server-error floor (the reference's `_SERVER_ERROR_MIN_STATUS`).
const SERVER_ERROR_MIN_STATUS: u16 = 500;

/// 403 body marker of a deterministic Argus rejection (the reference's
/// `ARGUS_REJECTION_MARKER`).
pub const ARGUS_REJECTION_MARKER: &str = "ArgusSecurityPlugin";

/// The 403 body marker of a missing uifid (the reference's
/// `ARGUS_UIFID_MISSING`).
pub const ARGUS_UIFID_MISSING: &str = "Uifid Not Found";

/// The Argus rejection status (the reference's `_ARGUS_REJECTION_STATUS`).
const ARGUS_REJECTION_STATUS: u16 = 403;

/// Error-body prefix kept for logs (the reference's `_ERROR_BODY_LOG_CHARS`).
const ERROR_BODY_LOG_CHARS: usize = 80;

/// Error-body read cap (the reference's `_ERROR_BODY_READ_BYTES`).
const ERROR_BODY_READ_BYTES: usize = 1024;

/// Error-body read budget (the reference's
/// `_ERROR_BODY_READ_TIMEOUT_SECONDS`).
const ERROR_BODY_READ_TIMEOUT: Duration = Duration::from_secs(2);

/// The series/list pagination cap (the reference's
/// `_SERIES_LIST_MAX_PAGES`).
const SERIES_LIST_MAX_PAGES: usize = 10;

/// aid candidates for the detail endpoint: 6383 answers notes/gallery but
/// can miss videos; 1128 answers videos but filters notes (the reference's
/// `_DETAIL_AID_CANDIDATES`).
const DETAIL_AID_CANDIDATES: [&str; 2] = ["6383", "1128"];

/// Short-link redirect hop cap (aiohttp's default `max_redirects`; the
/// hop budget doubles as loop detection).
const SHORT_URL_MAX_HOPS: usize = 10;

/// Short-link resolution budget (the reference's default
/// `timeout_seconds`).
const SHORT_URL_TIMEOUT: Duration = Duration::from_secs(10);

/// The `status_msg` cap kept in response logs (the reference's summarize
/// slice).
const STATUS_MSG_LOG_CHARS: usize = 200;

/// The reference's UA pool (`_USER_AGENT_POOL`).
const USER_AGENT_POOL: [&str; 2] = [
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36",
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36",
];

/// Item-failure reason strings (the reference's `core/item_reasons.py`) —
/// the message texts `detail_failure_reason` hands the caller.
pub mod item_reasons {
    /// `get_video_detail` answered nothing and nothing more specific
    /// explains it (`FAIL_DETAIL_UNAVAILABLE`).
    pub const FAIL_DETAIL_UNAVAILABLE: &str = "抖音未返回作品详情（可能触发了风控验证，或作品已删除 / 不可见），请确认作品能在抖音打开后重试，或重新登录";
    /// A daily (Story25) work the App interface also failed to serve
    /// (`FAIL_STORY_DETAIL_UNAVAILABLE`).
    pub const FAIL_STORY_DETAIL_UNAVAILABLE: &str =
        "抖音日常作品没有取到详情（可能已过期 / 仅好友可见 / 已删除），请确认能在抖音打开后重试";
    /// The signature itself is no longer accepted
    /// (`FAIL_SIGNATURE_REJECTED`).
    pub const FAIL_SIGNATURE_REJECTED: &str =
        "抖音拒绝了本程序的请求签名，重试或重新登录都无效，需要更新程序";
}

// ---------------------------------------------------------------------------
// Log-hygiene helpers
// ---------------------------------------------------------------------------

/// Keeps URL routing context while removing credentials and query values —
/// the reference `utils/logger.py::safe_log_url`: scheme + host + path,
/// then the sorted unique query **key names** only.
pub fn safe_log_url(value: &str) -> String {
    let text = value.trim();
    match Url::parse(text) {
        Ok(parsed) => {
            let mut authority = parsed.host_str().unwrap_or_default().to_owned();
            if let Some(port) = parsed.port() {
                authority.push_str(&format!(":{port}"));
            }
            // `path` already carries the leading slash (the reference's
            // `urlunsplit((scheme, netloc, path, "", ""))` — one slash).
            let clean = format!("{}://{}{}", parsed.scheme(), authority, parsed.path());
            let mut keys: Vec<String> = parsed
                .query()
                .map(|query| {
                    query
                        .split('&')
                        .filter(|pair| !pair.is_empty())
                        .map(|pair| pair.split('=').next().unwrap_or_default().to_owned())
                        .collect()
                })
                .unwrap_or_default();
            keys.sort();
            keys.dedup();
            if keys.is_empty() {
                clean
            } else {
                format!("{clean}?[query_keys={}]", keys.join(","))
            }
        }
        Err(_) => text.split(['?', '#']).next().unwrap_or_default().to_owned(),
    }
}

// ---------------------------------------------------------------------------
// Query-string encoding — Python `urlencode` parity
// ---------------------------------------------------------------------------

/// Percent-encodes like Python's `quote_plus(safe="")`: alphanumerics and
/// `_.-~` pass through, space becomes `+`, everything else is uppercase
/// `%XX` over the UTF-8 bytes.
fn quote_plus(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'~' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// The reference's `urlencode(pairs)` — keys and values both
/// `quote_plus`-encoded, joined with `&`.
pub(crate) fn urlencode(pairs: &[(String, String)]) -> String {
    pairs
        .iter()
        .map(|(key, value)| format!("{}={}", quote_plus(key), quote_plus(value)))
        .collect::<Vec<_>>()
        .join("&")
}

/// Python `dict.update` semantics for an ordered pair list: an existing
/// key keeps its position and takes the new value; a new key is appended.
fn upsert(pairs: &mut Vec<(String, String)>, entries: Vec<(String, String)>) {
    for (key, value) in entries {
        if let Some(slot) = pairs.iter_mut().find(|(name, _)| *name == key) {
            slot.1 = value;
        } else {
            pairs.push((key, value));
        }
    }
}

/// Header merge with dict-update semantics (`{**a, **b, "k": v}` — an
/// existing key keeps its position).
fn upsert_header(pairs: &mut Vec<(String, String)>, name: &str, value: &str) {
    upsert(pairs, vec![(name.to_owned(), value.to_owned())]);
}

/// The `param_keys` log field (the reference's sorted join).
fn sorted_keys(params: &[(String, String)]) -> String {
    let mut keys: Vec<&str> = params.iter().map(|(key, _)| key.as_str()).collect();
    keys.sort_unstable();
    keys.join(",")
}

/// Python truthiness over a JSON value (`bool(x)`): `null` and `{}`/`[]`
/// and `""` and `0` are falsy, everything else truthy.
fn json_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => !matches!(number.as_f64(), Some(0.0)),
        Value::String(text) => !text.is_empty(),
        Value::Array(list) => !list.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Python `int(value or 0)` with the reference's exception fallback: a
/// number coerces, anything else is 0.
fn int_or_zero(value: Option<&Value>) -> i64 {
    match value {
        Some(Value::Number(number)) => number
            .as_i64()
            .or_else(|| number.as_f64().map(|float| float as i64))
            .unwrap_or(0),
        Some(Value::String(text)) => text.trim().parse().unwrap_or(0),
        Some(Value::Bool(flag)) => i64::from(*flag),
        _ => 0,
    }
}

/// Unix seconds (the reference's `int(time.time())`).
fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Cookies
// ---------------------------------------------------------------------------

/// An ordered cookie jar with set-semantics — the sanitize rules of the
/// reference `utils/cookie_utils.py` (`sanitize_cookies`,
/// `parse_cookie_header`) applied on insertion; the last write for a name
/// wins, like a Python dict.
#[derive(Debug, Default)]
pub struct CookieJar {
    entries: std::sync::Mutex<Vec<(String, String)>>,
}

/// RFC6265 token separators + whitespace (the reference's
/// `INVALID_COOKIE_NAME_CHARS`).
fn is_valid_cookie_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    name.bytes().all(|byte| {
        (33..=126).contains(&byte)
            && !matches!(
                byte,
                b'(' | b')'
                    | b'<'
                    | b'>'
                    | b'@'
                    | b','
                    | b';'
                    | b':'
                    | b'\\'
                    | b'"'
                    | b'/'
                    | b'['
                    | b']'
                    | b'?'
                    | b'='
                    | b'{'
                    | b'}'
                    | b' '
                    | b'\t'
                    | b'\r'
                    | b'\n'
            )
    })
}

impl CookieJar {
    /// Builds the jar from a map (the reference's `sanitize_cookies`).
    pub fn from_map(cookies: HashMap<String, String>) -> Self {
        let jar = Self::default();
        for (name, value) in cookies {
            jar.set(&name, &value);
        }
        jar
    }

    /// Builds the jar from a raw `Cookie:` header (the reference's
    /// `parse_cookie_header` — the application-side shape: the app holds
    /// whole cookie headers).
    pub fn from_header(header: &str) -> Self {
        let jar = Self::default();
        for item in header.split(';') {
            let item = item.trim();
            if item.is_empty() {
                continue;
            }
            if let Some((name, value)) = item.split_once('=') {
                jar.set(name, value);
            }
        }
        jar
    }

    /// Sanitizes and inserts one pair (an invalid name drops the pair;
    /// values are trimmed).
    pub fn set(&self, name: &str, value: &str) {
        let name = name.trim();
        if !is_valid_cookie_name(name) {
            return;
        }
        let value = value.trim();
        let mut entries = self.entries.lock().expect("cookie jar lock");
        if let Some(slot) = entries.iter_mut().find(|(existing, _)| existing == name) {
            slot.1 = value.to_owned();
        } else {
            entries.push((name.to_owned(), value.to_owned()));
        }
    }

    /// The last value for a name (trimmed on insert).
    pub fn get(&self, name: &str) -> Option<String> {
        let entries = self.entries.lock().expect("cookie jar lock");
        entries
            .iter()
            .rev()
            .find(|(existing, _)| existing == name)
            .map(|(_, value)| value.clone())
    }

    /// A snapshot of the pairs (order preserved).
    fn snapshot(&self) -> Vec<(String, String)> {
        self.entries.lock().expect("cookie jar lock").clone()
    }

    /// The uifid the Argus gate needs (`UIFID_TEMP`, then `UIFID`) —
    /// computed over a snapshot so no lock guard escapes.
    fn uifid(&self) -> String {
        let entries = self.snapshot();
        let refs: Vec<(&str, &str)> = entries
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        uifid_from_cookies(&refs)
    }

    /// A `HashMap` view (for the msToken manager).
    fn as_map(&self) -> HashMap<String, String> {
        self.snapshot().into_iter().collect()
    }

    /// Renders the `Cookie:` request header (aiohttp's session jar sends
    /// every session cookie to every host — the reference relies on that).
    fn header_value(&self) -> String {
        self.snapshot()
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect::<Vec<_>>()
            .join("; ")
    }
}

// ---------------------------------------------------------------------------
// Normalized paged responses
// ---------------------------------------------------------------------------

/// The login-tip / verify-page risk flags carried on a normalized page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct RiskFlags {
    /// `not_login_module.guide_login_tip_exist` was set.
    pub login_tip: bool,
    /// The response carried a `verify_ticket` (a verification page).
    pub verify_page: bool,
}

/// One normalized paged response — the reference's
/// `_normalize_paged_response` dict as a struct.
///
/// Porting notes vs. the reference dict:
/// * the `aweme_list` alias key is dropped (Rust callers read `items`);
/// * the reference's raw-key passthrough merge is replaced by the `raw`
///   field itself — callers navigate the original response there;
/// * `pagination_missing` (post pages), `incomplete_reason` (mix pages)
///   and the following-page time cursors live here as defaulted fields
///   instead of ad-hoc dict keys — `min_time`/`max_time_resp` are only
///   meaningful on [`DouyinApiClient::get_following_page`];
/// * `failure` carries the [`FailedPayload`] classification the reference
///   attaches to its dict subclass.
#[derive(Debug, Clone, Serialize)]
pub struct PagedResponse {
    /// The page's items (first list-shaped candidate key).
    pub items: Vec<Value>,
    /// A candidate key was present but `null` — an empty-looking page the
    /// caller must treat as failed, not as the end.
    pub items_missing: bool,
    /// The platform's `has_more`.
    pub has_more: bool,
    /// The cursor (`max_cursor`, falling back to `cursor`).
    pub max_cursor: i64,
    /// The platform's `status_code`.
    pub status_code: i64,
    /// Where the page came from (`"api"`).
    pub source: String,
    /// Risk flags observed on the raw response.
    pub risk_flags: RiskFlags,
    /// The raw response object (`{}` on every failure path).
    pub raw: Value,
    /// The deterministic-rejection classification, when any.
    pub failure: Option<FailedPayload>,
    /// Guest sessions get a bare `{"status_code": 0}` from the post
    /// endpoint on any cursor past page one — the walk must not read that
    /// as the end (post pages only).
    pub pagination_missing: bool,
    /// A partial-failure explanation (mix pages).
    pub incomplete_reason: Option<String>,
    /// The following page's `min_time` time cursor (following pages only;
    /// 0 elsewhere).
    pub min_time: i64,
    /// The following page's response-side `max_time` (following pages
    /// only; 0 elsewhere).
    pub max_time_resp: i64,
}

impl PagedResponse {
    /// Normalizes a raw response — the reference's
    /// `_normalize_paged_response`.
    pub fn normalize(raw: &Value, item_keys: &[&str]) -> Self {
        Self::normalize_with_failure(raw, None, item_keys)
    }

    /// [`Self::normalize`] with the failure classification attached.
    pub fn normalize_with_failure(
        raw: &Value,
        failure: Option<FailedPayload>,
        item_keys: &[&str],
    ) -> Self {
        let empty = serde_json::Map::new();
        let object = raw.as_object().unwrap_or(&empty);

        // Candidate keys: "items" first, caller keys, then the reference's
        // trailing defaults.
        let mut keys: Vec<&str> = vec!["items"];
        keys.extend(item_keys.iter().copied());
        keys.extend(["aweme_list", "mix_list", "music_list"]);

        let mut items: Vec<Value> = Vec::new();
        let mut items_missing = false;
        for key in keys {
            let Some(value) = object.get(key) else {
                continue;
            };
            if let Some(list) = value.as_array() {
                items = list.clone();
                items_missing = false;
                break;
            }
            // Present but not a list (a `null`) — keep scanning the other
            // candidates, exactly like the reference.
            items_missing = true;
        }

        let has_more = int_or_zero(object.get("has_more")) != 0;
        let max_cursor = object
            .get("max_cursor")
            .filter(|value| !value.is_null())
            .or_else(|| object.get("cursor"))
            .map_or(0, |value| int_or_zero(Some(value)));
        let status_code = int_or_zero(object.get("status_code"));
        let login_tip = object
            .get("not_login_module")
            .and_then(Value::as_object)
            .and_then(|module| module.get("guide_login_tip_exist"))
            .map(json_truthy)
            .unwrap_or(false);
        let risk_flags = RiskFlags {
            login_tip,
            // Python `bool(raw.get("verify_ticket"))` — truthiness, not
            // non-null-ness (an empty-string ticket is absent).
            verify_page: object
                .get("verify_ticket")
                .map(json_truthy)
                .unwrap_or(false),
        };

        PagedResponse {
            items,
            items_missing,
            has_more,
            max_cursor,
            status_code,
            source: "api".to_owned(),
            risk_flags,
            raw: raw.clone(),
            failure,
            pagination_missing: false,
            incomplete_reason: None,
            min_time: 0,
            max_time_resp: 0,
        }
    }

    /// “This endpoint does not apply to these parameters” — **not** a
    /// failure: a non-empty `raw` (the reference's
    /// `_unavailable_paged_response`) so the empty-`raw` failure probe
    /// stays quiet.
    pub fn unavailable(item_keys: &[&str]) -> Self {
        let raw = serde_json::json!({"status_code": 0, "has_more": 0});
        Self::normalize(&raw, item_keys)
    }

    /// The hand-built shape of `get_hot_search_board` / `search_aweme`
    /// (the reference's literal five-key dicts).
    fn custom(
        items: Vec<Value>,
        has_more: bool,
        max_cursor: i64,
        status_code: i64,
        raw: Value,
    ) -> Self {
        PagedResponse {
            items,
            items_missing: false,
            has_more,
            max_cursor,
            status_code,
            source: "api".to_owned(),
            risk_flags: RiskFlags::default(),
            raw,
            failure: None,
            pagination_missing: false,
            incomplete_reason: None,
            min_time: 0,
            max_time_resp: 0,
        }
    }

    /// The raw object is empty (the request failed — the reference's
    /// `page_request_failed` empty-`raw` probe).
    pub fn raw_is_empty(&self) -> bool {
        self.raw.as_object().is_none_or(serde_json::Map::is_empty)
    }
}

/// “This page's request failed” — the reference's `page_request_failed`
/// (an empty raw or a non-zero `status_code`).
pub fn page_request_failed(page: &PagedResponse) -> bool {
    page.raw_is_empty() || page.status_code != 0
}

/// The login-required probe — the reference's `_is_login_required`
/// (`status_code == 2483`, or a login-asking `status_msg`; the bare code
/// `8` is a generic douyin error, so the message markers matter).
fn is_login_required(data: &Value) -> bool {
    let Some(object) = data.as_object() else {
        return false;
    };
    let code = object
        .get("status_code")
        .map_or(0, |value| int_or_zero(Some(value)));
    let msg = object
        .get("status_msg")
        .and_then(Value::as_str)
        .unwrap_or_default();
    LOGIN_REQUIRED_STATUS_CODES.contains(&code)
        || LOGIN_REQUIRED_MSG_MARKERS
            .iter()
            .any(|marker| msg.contains(marker))
}

/// The deterministic-rejection probe (the reference's
/// `_is_argus_rejection`).
fn is_argus_rejection(status: u16, body_prefix: &str) -> bool {
    status == ARGUS_REJECTION_STATUS && body_prefix.contains(ARGUS_REJECTION_MARKER)
}

// ---------------------------------------------------------------------------
// The page-bridge channel
// ---------------------------------------------------------------------------

/// One page-bridge response (the duck-typed object the reference's bridge
/// returns: `http_status` / `body` / `text`).
#[derive(Debug, Clone)]
pub struct BridgeResult {
    /// The HTTP status the page fetch observed.
    pub http_status: u16,
    /// The already-parsed JSON body when the page could parse one.
    pub body: Option<Value>,
    /// The raw response text (empty when the body was parsed).
    pub text: String,
}

/// A page-bridge transport failure (the reference's exceptions carrying
/// `page_bridge_code`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("page bridge {code}: {message}")]
pub struct BridgeError {
    /// The bridge's error code (`page_bridge_code`), e.g. `TIMEOUT`,
    /// `PAGE_LOAD_FAILED` — or [`BridgeError::NOT_LOGGED_IN`].
    pub code: String,
    /// A human-readable message (no secrets).
    pub message: String,
}

impl BridgeError {
    /// The not-logged-in code — the login window has no session.
    pub const NOT_LOGGED_IN: &'static str = "NOT_LOGGED_IN";
}

/// The logged-in page fetch channel (the reference's `page_bridge`
/// duck-typed hook — desktop-only): the hidden login window sends gated
/// requests and the page SDK supplies uifid / timestamp /
/// `x-secsdk-web-signature`.
#[async_trait]
pub trait PageBridge: Send + Sync {
    /// Fetches `path?params` through the logged-in page.
    async fn fetch(
        &self,
        path: &str,
        params: &[(String, String)],
        method: &str,
        data: Option<&Value>,
    ) -> Result<BridgeResult, BridgeError>;
}

// ---------------------------------------------------------------------------
// Request plumbing
// ---------------------------------------------------------------------------

/// The request methods the direct channel supports (the reference raises
/// `ValueError` on anything else).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Method {
    Get,
    Post,
}

impl Method {
    fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
        }
    }
}

/// The per-request options of the direct channel (the reference's
/// `_request_json` keyword arguments).
#[derive(Default)]
struct RequestOptions {
    /// Downgrade the exhausted/terminal log lines from error to info.
    suppress_error: bool,
    /// Attempt budget (the reference's `max_retries`; `0` — the default 3).
    max_retries: u32,
    /// Base URL override (live endpoints).
    base_url: Option<String>,
    /// Extra/overriding request headers.
    request_headers: Vec<(String, String)>,
    /// The HTTP method (`None` — GET).
    method: Option<Method>,
    /// The POST form data (signed + sent urlencoded).
    data: Option<Vec<(String, String)>>,
    /// The gated-direct websign switch.
    websign: bool,
}

impl RequestOptions {
    fn method(&self) -> Method {
        self.method.unwrap_or(Method::Get)
    }

    fn max_retries(&self) -> u32 {
        if self.max_retries == 0 {
            MAX_ATTEMPTS
        } else {
            self.max_retries
        }
    }
}

/// The per-request options of the gated channel (the reference's
/// `_request_json_gated` keyword arguments).
struct GatedOptions {
    /// The HTTP method (`None` — GET).
    method: Option<Method>,
    /// The POST form data.
    data: Option<Vec<(String, String)>>,
    /// Extra/overriding request headers.
    request_headers: Vec<(String, String)>,
    /// Downgrade the exhausted/terminal log lines.
    suppress_error: bool,
    /// Whether a websign rejection lands in the client's
    /// `websign_rejected` flag (`False` when the caller retries with
    /// different parameters and records its own verdict).
    record_websign_rejection: bool,
}

impl Default for GatedOptions {
    /// The reference's `record_websign_rejection=True` default: every
    /// gated endpoint records a pure-Rust websign rejection; only
    /// `get_video_detail` opts out (it retries across the aid candidates
    /// and records its own per-work verdict).
    fn default() -> Self {
        GatedOptions {
            method: None,
            data: None,
            request_headers: Vec::new(),
            suppress_error: false,
            record_websign_rejection: true,
        }
    }
}

impl GatedOptions {
    fn method(&self) -> Method {
        self.method.unwrap_or(Method::Get)
    }
}

/// The outcome of one direct/bridge request: the payload object (`{}` on
/// every failure path — the reference's contract) plus the
/// deterministic-rejection classification when there was one.
#[derive(Debug, Clone)]
pub(crate) struct RequestOutcome {
    /// The response object (`{}` on failure).
    pub payload: Value,
    /// The Argus-rejection classification, when the request was
    /// deterministically rejected.
    pub failure: Option<FailedPayload>,
}

impl RequestOutcome {
    fn empty() -> Self {
        RequestOutcome {
            payload: Value::Object(serde_json::Map::new()),
            failure: None,
        }
    }

    fn failed(failure: FailedPayload) -> Self {
        RequestOutcome {
            payload: Value::Object(serde_json::Map::new()),
            failure: Some(failure),
        }
    }

    fn from_payload(payload: Value) -> Self {
        RequestOutcome {
            payload,
            failure: None,
        }
    }

    /// The empty-payload contract — `not payload` in the reference.
    fn is_empty(&self) -> bool {
        self.payload
            .as_object()
            .is_none_or(serde_json::Map::is_empty)
    }
}

/// The retry delay for one attempt (`delays[min(attempt, len-1)]`).
fn delay_for(delays: [Duration; 3], attempt: usize) -> Duration {
    delays[attempt.min(delays.len() - 1)]
}

// ---------------------------------------------------------------------------
// Client configuration
// ---------------------------------------------------------------------------

/// How the cookies arrive — a map, or the whole `Cookie:` header the
/// application holds.
#[derive(Debug, Clone)]
pub enum CookieSupply {
    /// Name/value pairs (sanitized on insertion).
    Map(HashMap<String, String>),
    /// A raw `Cookie:` header value (`name=value; name2=value2`).
    Header(String),
}

impl Default for CookieSupply {
    fn default() -> Self {
        CookieSupply::Map(HashMap::new())
    }
}

/// Everything the caller injects into [`DouyinApiClient`] — salts, the
/// mobile App parameters, the page-bridge hook, the msToken manager and
/// the transport shape. The salts are **required** — construction fails
/// loudly on an empty one; there is no compiled-in fallback. Base URLs
/// and the retry delays are injectable so the offline tests can point
/// the client at loopback mocks.
#[derive(Clone, Default)]
pub struct ClientConfig {
    /// The cookies (map or raw header form).
    pub cookies: CookieSupply,
    /// The ABogus digest salt (`cus`/`dhzx`) — the application's
    /// `sign_config.toml` `douyin.abogus_salt` (required — construction
    /// fails on an empty value).
    pub abogus_salt: String,
    /// The Argus `x-secsdk-web-signature` salt — the application's
    /// `douyin.secsdk_salt` (required — construction fails on an empty
    /// value).
    pub secsdk_salt: String,
    /// The mobile App parameters (story fallback) — the application's
    /// `douyin.app_id/app_version/device_model` mapping.
    pub mobile_params: MobileAppParams,
    /// The page-bridge hook (`None` — every endpoint goes direct).
    pub page_bridge: Option<Arc<dyn PageBridge>>,
    /// The shared msToken manager (`None` — the client builds a private
    /// one; sharing preserves the reference's class-level caching).
    pub ms_token_manager: Option<Arc<MsTokenManager>>,
    /// The user agent (`None` — a random pick from the reference's pool).
    pub user_agent: Option<String>,
    /// The proxy URL (`http://…`; empty/`None` — direct).
    pub proxy: Option<String>,
    /// The web API base URL override (tests).
    pub base_url: Option<String>,
    /// The live web base URL override (tests).
    pub live_web_base_url: Option<String>,
    /// The live reflow base URL override (tests).
    pub live_reflow_base_url: Option<String>,
    /// The retry delays (tests shrink them; the reference hardcodes
    /// 1/2/5 s).
    pub retry_delays: Option<(Duration, Duration, Duration)>,
}

// ---------------------------------------------------------------------------
// The client
// ---------------------------------------------------------------------------

/// The douyin web API client — the reference's `DouyinAPIClient`.
pub struct DouyinApiClient {
    base_url: String,
    live_web_base_url: String,
    live_reflow_base_url: String,
    cookies: CookieJar,
    proxy: Option<String>,
    page_bridge: Option<Arc<dyn PageBridge>>,
    http: reqwest::Client,
    http_no_redirect: reqwest::Client,
    headers: Vec<(String, String)>,
    user_agent: String,
    abogus_salt: String,
    secsdk_salt: String,
    mobile_params: MobileAppParams,
    ms_token_manager: Arc<MsTokenManager>,
    ms_token: Mutex<String>,
    retry_delays: [Duration; 3],
    websign_rejected: AtomicBool,
    /// The HTTP status of the last risk-control exhaustion (403/429
    /// without the Argus marker), 0 when none — see
    /// [`Self::last_risk_control_status`].
    risk_control_exhaustion: AtomicU16,
    story_detail_failures: Mutex<HashSet<String>>,
    signature_rejected_details: Mutex<HashSet<String>>,
}

impl DouyinApiClient {
    /// Builds the client from injected configuration. Construction can
    /// fail loudly on a missing salt (`abogus_salt`/`secsdk_salt` — the
    /// values live in the application's `sign_config.toml`, never
    /// compiled in here) or on an unusable proxy URL (the reference would
    /// fail per request instead; failing loudly at construction is the
    /// Rust equivalent callers branch on).
    pub fn new(config: ClientConfig) -> Result<Self, ApiClientError> {
        let abogus_salt = require_injected_salt("abogus_salt", &config.abogus_salt)?;
        let secsdk_salt = require_injected_salt("secsdk_salt", &config.secsdk_salt)?;
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            #[allow(deprecated)]
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let proxy = config.proxy.filter(|proxy| !proxy.trim().is_empty());
        let build =
            |redirects: reqwest::redirect::Policy| -> Result<reqwest::Client, reqwest::Error> {
                let builder = reqwest::Client::builder()
                    .timeout(Duration::from_secs(30))
                    .redirect(redirects);
                let builder = match &proxy {
                    Some(proxy) => builder.proxy(reqwest::Proxy::all(proxy)?),
                    None => builder,
                };
                builder.build()
            };
        let http = build(reqwest::redirect::Policy::default()).map_err(|err| {
            ApiClientError::ClientBuild {
                reason: err.to_string(),
            }
        })?;
        // The websign route must not follow redirects (the uifid header
        // would ride a redirect to a new host — the reference's
        // `allow_redirects=False`).
        let http_no_redirect = build(reqwest::redirect::Policy::none()).map_err(|err| {
            ApiClientError::ClientBuild {
                reason: err.to_string(),
            }
        })?;

        let user_agent = config.user_agent.clone().unwrap_or_else(|| {
            USER_AGENT_POOL[rand::random_range(0..USER_AGENT_POOL.len())].to_owned()
        });
        let cookies = match &config.cookies {
            CookieSupply::Map(map) => CookieJar::from_map(map.clone()),
            CookieSupply::Header(header) => CookieJar::from_header(header),
        };
        let ms_token_manager = config
            .ms_token_manager
            .unwrap_or_else(|| Arc::new(MsTokenManager::new(&user_agent)));
        Ok(Self {
            base_url: config.base_url.unwrap_or_else(|| BASE_URL.to_owned()),
            live_web_base_url: config
                .live_web_base_url
                .unwrap_or_else(|| LIVE_WEB_BASE_URL.to_owned()),
            live_reflow_base_url: config
                .live_reflow_base_url
                .unwrap_or_else(|| LIVE_REFLOW_BASE_URL.to_owned()),
            cookies,
            proxy,
            page_bridge: config.page_bridge,
            http,
            http_no_redirect,
            headers: vec![
                (
                    "Referer".to_owned(),
                    "https://www.douyin.com/?recommend=1".to_owned(),
                ),
                ("Accept".to_owned(), "*/*".to_owned()),
                ("Accept-Encoding".to_owned(), "gzip, deflate".to_owned()),
                (
                    "Accept-Language".to_owned(),
                    "zh-CN,zh;q=0.9,en-US;q=0.8,en;q=0.7".to_owned(),
                ),
            ],
            user_agent,
            abogus_salt,
            secsdk_salt,
            mobile_params: config.mobile_params,
            ms_token_manager,
            ms_token: Mutex::new(String::new()),
            retry_delays: config.retry_delays.map_or(
                [
                    Duration::from_secs(RETRY_DELAYS_SECONDS.0),
                    Duration::from_secs(RETRY_DELAYS_SECONDS.1),
                    Duration::from_secs(RETRY_DELAYS_SECONDS.2),
                ],
                |(a, b, c)| [a, b, c],
            ),
            websign_rejected: AtomicBool::new(false),
            risk_control_exhaustion: AtomicU16::new(0),
            story_detail_failures: Mutex::new(HashSet::new()),
            signature_rejected_details: Mutex::new(HashSet::new()),
        })
    }

    // -- Session state -----------------------------------------------------

    /// The current user agent.
    pub fn user_agent(&self) -> &str {
        &self.user_agent
    }

    /// Whether a direct websign was deterministically rejected and no
    /// parameter change recovered it — the reference's `websign_rejected`
    /// flag (facts only; how to present it is the caller's decision).
    pub fn websign_rejected(&self) -> bool {
        self.websign_rejected.load(Ordering::SeqCst)
    }

    /// The HTTP status the direct channel's retry schedule last
    /// exhausted on, when that exhaustion followed a risk-control answer
    /// (403/429 without the Argus marker — the retryable family the
    /// Python contract folds into the empty payload). The payload itself
    /// stays `{}` per the failed⇒`{}` contract; this observer exists for
    /// callers whose anti-corruption layer distinguishes rate limiting
    /// (429) from signature failures, which the reference never needed
    /// (its callers never classify HTTP statuses). Read per request when
    /// the client instance answers one request (the application
    /// constructs a client per request); a long-lived client reports the
    /// most recent exhaustion only.
    pub fn last_risk_control_status(&self) -> Option<u16> {
        let status = self.risk_control_exhaustion.load(Ordering::SeqCst);
        (status != 0).then_some(status)
    }

    /// A raw cookie lookup (trimmed values, as inserted).
    pub fn cookie(&self, name: &str) -> Option<String> {
        self.cookies.get(name)
    }

    /// The reference's `_ensure_ms_token`: the jar's own token first,
    /// else a generated one (cached 60 s per scope in the manager, and
    /// written back into the jar like the reference's cookie-jar update).
    async fn ensure_ms_token(&self) -> String {
        let cached = self.ms_token.lock().await.clone();
        if !cached.is_empty() {
            return cached;
        }
        let token = self
            .ms_token_manager
            .ensure_ms_token(&self.cookies.as_map())
            .await
            .trim()
            .to_owned();
        if !token.is_empty() {
            self.cookies.set("msToken", &token);
        }
        *self.ms_token.lock().await = token.clone();
        token
    }

    /// The reference's `_default_query` — 30 parameters ending in
    /// `support_h265=1`, `support_dash=1`, `uifid=""` and the ensured
    /// `msToken`.
    pub async fn default_query(&self) -> Vec<(String, String)> {
        let ms_token = self.ensure_ms_token().await;
        vec![
            ("device_platform".to_owned(), "webapp".to_owned()),
            ("aid".to_owned(), "6383".to_owned()),
            ("channel".to_owned(), "channel_pc_web".to_owned()),
            ("update_version_code".to_owned(), "170400".to_owned()),
            ("pc_client_type".to_owned(), "1".to_owned()),
            ("pc_libra_divert".to_owned(), "Windows".to_owned()),
            ("version_code".to_owned(), "290100".to_owned()),
            ("version_name".to_owned(), "29.1.0".to_owned()),
            ("cookie_enabled".to_owned(), "true".to_owned()),
            ("screen_width".to_owned(), "1536".to_owned()),
            ("screen_height".to_owned(), "864".to_owned()),
            ("browser_language".to_owned(), "zh-CN".to_owned()),
            ("browser_platform".to_owned(), "Win32".to_owned()),
            ("browser_name".to_owned(), "Chrome".to_owned()),
            ("browser_version".to_owned(), "139.0.0.0".to_owned()),
            ("browser_online".to_owned(), "true".to_owned()),
            ("engine_name".to_owned(), "Blink".to_owned()),
            ("engine_version".to_owned(), "139.0.0.0".to_owned()),
            ("os_name".to_owned(), "Windows".to_owned()),
            ("os_version".to_owned(), "10".to_owned()),
            ("cpu_core_num".to_owned(), "16".to_owned()),
            ("device_memory".to_owned(), "8".to_owned()),
            ("platform".to_owned(), "PC".to_owned()),
            ("downlink".to_owned(), "10".to_owned()),
            ("effective_type".to_owned(), "4g".to_owned()),
            ("round_trip_time".to_owned(), "200".to_owned()),
            ("support_h265".to_owned(), "1".to_owned()),
            ("support_dash".to_owned(), "1".to_owned()),
            ("uifid".to_owned(), String::new()),
            ("msToken".to_owned(), ms_token),
        ]
    }

    // -- Signing -----------------------------------------------------------

    /// Signs one URL with X-Bogus (the reference's `sign_url`).
    fn sign_url_x_bogus(&self, url: &str) -> Result<(String, String), ApiClientError> {
        let timestamp = unix_seconds() as u32;
        let token = x_bogus(url, &self.user_agent, timestamp)?;
        Ok((format!("{url}&X-Bogus={token}"), self.user_agent.clone()))
    }

    /// Builds the signed request URL — the reference's `build_signed_path`:
    /// `a_bogus` preferred (a random Chrome fingerprint + the request body
    /// when POSTing), X-Bogus as the fallback when the ABogus computation
    /// fails. Returns `(url, user_agent)`.
    pub fn build_signed_path(
        &self,
        path: &str,
        params: &[(String, String)],
        base_url: Option<&str>,
        request_data: Option<&[(String, String)]>,
    ) -> Result<(String, String), ApiClientError> {
        let query = urlencode(params);
        let base = base_url.unwrap_or(&self.base_url);
        let endpoint = format!("{}{path}", base.trim_end_matches('/'));
        if let Some(signed) = self.build_abogus_url(&endpoint, &query, request_data) {
            return Ok(signed);
        }
        self.sign_url_x_bogus(&format!("{endpoint}?{query}"))
    }

    /// The reference's `_build_abogus_url` — `None` (fallback to X-Bogus)
    /// on any computation failure.
    fn build_abogus_url(
        &self,
        endpoint: &str,
        query: &str,
        request_data: Option<&[(String, String)]>,
    ) -> Option<(String, String)> {
        let body = urlencode(request_data.unwrap_or(&[]));
        let fingerprint = generate_fingerprint(BrowserKind::Chrome, &mut rand::rng());
        let start_ms = crate::sign::ms_token::unix_millis();
        let request = ABogusRequest {
            params: query,
            body: &body,
            user_agent: &self.user_agent,
            fingerprint: &fingerprint,
            start_ms,
            end_ms: start_ms,
            random_values: draw_random_values(&mut rand::rng()),
        };
        let token = a_bogus(&request, &self.abogus_salt).ok()?;
        Some((
            format!("{endpoint}?{query}&a_bogus={token}"),
            self.user_agent.clone(),
        ))
    }

    /// The reference's `_websigned_url` — appends the websign to an
    /// already a_bogus-signed URL (`verifyFp`/`fp` when the cookie exists,
    /// then `timestamp`, signature last).
    fn websigned_url(&self, signed_url: &str, uifid: &str) -> Result<String, ApiClientError> {
        let verify_fp = self.cookies.get(VERIFY_FP_COOKIE_KEY).unwrap_or_default();
        Ok(sign_web_url(
            signed_url,
            uifid,
            Some(&verify_fp),
            unix_seconds(),
            &self.secsdk_salt,
        )?)
    }

    // -- The direct channel -------------------------------------------------

    /// The direct channel — the reference's `_request_json`, semantics 1:1
    /// (retry schedule, empty-200 anti-bot retry, non-JSON degradation,
    /// risk-control vs terminal vs Argus classification, login detection).
    async fn request_json(
        &self,
        path: &str,
        params: Vec<(String, String)>,
        options: RequestOptions,
    ) -> Result<RequestOutcome, ApiClientError> {
        let method = options.method();
        // The gated direct path needs the uifid cookie to sign; without it
        // the request shape is unchanged (and still rejected — like the
        // reference).
        let websign_uifid = if options.websign {
            self.cookies.uifid()
        } else {
            String::new()
        };
        let mut params = params;
        if !websign_uifid.is_empty() {
            upsert(
                &mut params,
                vec![("uifid".to_owned(), websign_uifid.clone())],
            );
        }

        let max_retries = options.max_retries();
        let delays = self.retry_delays;
        let mut last_error: Option<String> = None;
        // The risk-control status the schedule last saw (403/429 without
        // the Argus marker — retryable answers the exhausted loop folds
        // into the empty payload); kept for the observer below.
        let mut last_risk_status: Option<u16> = None;

        for attempt in 0..max_retries {
            let started = std::time::Instant::now();
            let (signed_url, ua) = self.build_signed_path(
                path,
                &params,
                options.base_url.as_deref(),
                if method == Method::Post {
                    options.data.as_deref()
                } else {
                    None
                },
            )?;
            let signer = if signed_url.contains("a_bogus=") {
                "a_bogus"
            } else {
                "x_bogus"
            };
            let signer = if !websign_uifid.is_empty() {
                format!("{signer}+websign")
            } else {
                signer.to_owned()
            };
            tracing::info!(
                path,
                method = method.as_str(),
                attempt = attempt + 1,
                max_retries,
                signer = %signer,
                proxy_enabled = self.proxy.is_some(),
                base = if options.base_url.is_some() { "custom" } else { "default" },
                param_keys = %sorted_keys(&params),
                "Douyin API request"
            );

            let mut headers = self.headers.clone();
            for (name, value) in &options.request_headers {
                upsert_header(&mut headers, name, value);
            }
            upsert_header(&mut headers, "User-Agent", &ua);

            // The websign route must not follow redirects (the uifid
            // header would ride a redirect to a new host); the plain route
            // follows like aiohttp.
            let client = if !websign_uifid.is_empty() {
                &self.http_no_redirect
            } else {
                &self.http
            };
            // The websign is appended before the request builds, so the
            // bytes on the wire are exactly the signed ones.
            let request_url = if websign_uifid.is_empty() {
                signed_url
            } else {
                self.websigned_url(&signed_url, &websign_uifid)?
            };
            let request_url =
                Url::parse(&request_url).map_err(|err| ApiClientError::ClientBuild {
                    reason: err.to_string(),
                })?;
            let mut request = if method == Method::Post {
                client.post(request_url)
            } else {
                client.get(request_url)
            };
            for (name, value) in &headers {
                request = request.header(name, value);
            }
            let cookie_header = self.cookies.header_value();
            if !cookie_header.is_empty() {
                request = request.header("Cookie", cookie_header);
            }
            if !websign_uifid.is_empty() {
                request = request.header("uifid", &websign_uifid);
            }
            let send = async {
                if method == Method::Post {
                    // aiohttp URL-encodes a dict body with the form content
                    // type; an explicit request header wins.
                    let body = urlencode(options.data.as_deref().unwrap_or(&[]));
                    let has_content_type = headers
                        .iter()
                        .any(|(name, _)| name.eq_ignore_ascii_case("Content-Type"));
                    if !has_content_type {
                        request =
                            request.header("Content-Type", "application/x-www-form-urlencoded");
                    }
                    request.body(body).send().await
                } else {
                    request.send().await
                }
            };

            match send.await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    if status == 200 {
                        let body = match response.bytes().await {
                            Ok(bytes) => bytes,
                            Err(err) => {
                                last_error = Some("body read failure".to_owned());
                                tracing::warn!(
                                    path,
                                    attempt = attempt + 1,
                                    error = %safe_error_text(&err.to_string()),
                                    "Douyin API attempt failed"
                                );
                                if attempt + 1 < max_retries {
                                    tokio::time::sleep(delay_for(delays, attempt as usize)).await;
                                }
                                continue;
                            }
                        };
                        if body.is_empty() {
                            // Empty 200 is a common anti-bot signal — retry
                            // with a fresh signature (except the profile
                            // path over the bridge, whose page data still
                            // has other sources).
                            if path == OTHER_PROFILE_PATH && self.page_bridge.is_some() {
                                tracing::warn!(path, "Empty 200 response; skipping retries");
                                return Ok(RequestOutcome::empty());
                            }
                            tracing::warn!(
                                path,
                                attempt = attempt + 1,
                                max_retries,
                                duration_ms = started.elapsed().as_millis() as u64,
                                "Empty 200 response, likely anti-bot; retrying"
                            );
                            last_error = Some("empty 200 (anti-bot)".to_owned());
                            if attempt + 1 < max_retries {
                                tokio::time::sleep(delay_for(delays, attempt as usize)).await;
                            }
                            continue;
                        }
                        let parsed: Value = match serde_json::from_slice(&body) {
                            Ok(value) => value,
                            Err(_) => {
                                tracing::warn!(
                                    path,
                                    length = body.len(),
                                    duration_ms = started.elapsed().as_millis() as u64,
                                    "Non-JSON 200 response"
                                );
                                return Ok(RequestOutcome::empty());
                            }
                        };
                        // A non-object JSON body folds to the empty payload
                        // (`data if isinstance(data, dict) else {}`).
                        let payload = if parsed.is_object() {
                            parsed
                        } else {
                            Value::Object(serde_json::Map::new())
                        };
                        log_api_response(
                            path,
                            attempt,
                            max_retries,
                            Some(&body),
                            &payload,
                            started,
                        );
                        if is_login_required(&payload) {
                            return Err(ApiClientError::LoginRequired(LoginRequiredError {
                                status_code: payload
                                    .get("status_code")
                                    .and_then(Value::as_i64)
                                    .unwrap_or(0),
                                status_msg: payload
                                    .get("status_msg")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_owned(),
                                path: path.to_owned(),
                            }));
                        }
                        return Ok(RequestOutcome::from_payload(payload));
                    }
                    // Non-200: read a bounded error-body prefix, classify.
                    let error_body = read_error_body_prefix(response).await;
                    let body_prefix: String =
                        error_body.chars().take(ERROR_BODY_LOG_CHARS).collect();
                    let risk_control_hit = RISK_CONTROL_HTTP_STATUSES.contains(&status);
                    let argus = is_argus_rejection(status, &body_prefix);
                    let terminal = argus || (status < SERVER_ERROR_MIN_STATUS && !risk_control_hit);
                    if terminal {
                        if !argus {
                            if options.suppress_error {
                                tracing::info!(
                                    path,
                                    attempt = attempt + 1,
                                    max_retries,
                                    status,
                                    suppress_error = options.suppress_error,
                                    body = %body_prefix,
                                    "Douyin API HTTP failure"
                                );
                            } else {
                                tracing::error!(
                                    path,
                                    attempt = attempt + 1,
                                    max_retries,
                                    status,
                                    suppress_error = options.suppress_error,
                                    body = %body_prefix,
                                    "Douyin API HTTP failure"
                                );
                            }
                            return Ok(RequestOutcome::empty());
                        }
                        // The full read body decides the uifid verdict
                        // (the logged 80 chars may cut the marker off).
                        let websign_rejected =
                            !websign_uifid.is_empty() && !error_body.contains(ARGUS_UIFID_MISSING);
                        if options.suppress_error {
                            tracing::info!(
                                path,
                                attempt = attempt + 1,
                                max_retries,
                                status,
                                body = %body_prefix,
                                "Douyin API HTTP failure (Argus rejection)"
                            );
                        } else {
                            tracing::error!(
                                path,
                                attempt = attempt + 1,
                                max_retries,
                                status,
                                body = %body_prefix,
                                "Douyin API HTTP failure (Argus rejection)"
                            );
                        }
                        return Ok(RequestOutcome::failed(FailedPayload {
                            status,
                            detail: body_prefix,
                            websign_rejected,
                            uifid_missing: options.websign && !websign_rejected,
                            via_bridge: false,
                        }));
                    }
                    if risk_control_hit {
                        last_risk_status = Some(status);
                    }
                    last_error = Some(format!("HTTP {status}"));
                    tracing::warn!(
                        path,
                        attempt = attempt + 1,
                        max_retries,
                        status,
                        risk_control = risk_control_hit,
                        body = %body_prefix,
                        "Douyin API retryable HTTP failure"
                    );
                }
                Err(err) => {
                    // The raw error text can carry the full request URL
                    // (its query holds the tokens) — log the redacted line.
                    last_error = Some("request failed".to_owned());
                    tracing::warn!(
                        path,
                        attempt = attempt + 1,
                        max_retries,
                        error = %safe_error_text(&err.to_string()),
                        "Douyin API attempt failed"
                    );
                }
            }
            if attempt + 1 < max_retries {
                tokio::time::sleep(delay_for(delays, attempt as usize)).await;
            }
        }
        if options.suppress_error {
            tracing::info!(
                path,
                max_retries,
                suppress_error = options.suppress_error,
                last_error = last_error.as_deref().unwrap_or("-"),
                "Douyin API request exhausted"
            );
        } else {
            tracing::error!(
                path,
                max_retries,
                suppress_error = options.suppress_error,
                last_error = last_error.as_deref().unwrap_or("-"),
                "Douyin API request exhausted"
            );
        }
        // The empty payload keeps the “failed ⇒ `{}`” contract, but a
        // caller whose error layer distinguishes rate limiting (429) from
        // signature failures still needs the status — surface it through
        // the per-client observer ([`Self::last_risk_control_status`]).
        if let Some(status) = last_risk_status {
            self.risk_control_exhaustion.store(status, Ordering::SeqCst);
        }
        Ok(RequestOutcome::empty())
    }

    // -- The gated channel ---------------------------------------------------

    /// The gated-channel entry — the reference's `_request_json_gated`:
    /// with a `page_bridge` the request goes through the logged-in page
    /// (the page SDK signs); without one the direct channel carries the
    /// pure-Rust websign.
    async fn request_json_gated(
        &self,
        path: &str,
        params: Vec<(String, String)>,
        options: GatedOptions,
    ) -> Result<RequestOutcome, ApiClientError> {
        if self.page_bridge.is_none() {
            let direct = RequestOptions {
                suppress_error: options.suppress_error,
                request_headers: options.request_headers,
                method: options.method,
                data: options.data,
                websign: true,
                ..RequestOptions::default()
            };
            let result = self.request_json(path, params, direct).await?;
            if options.record_websign_rejection
                && result
                    .failure
                    .as_ref()
                    .is_some_and(|failure| failure.websign_rejected)
            {
                self.websign_rejected.store(true, Ordering::SeqCst);
            }
            return Ok(result);
        }
        self.request_json_via_page(
            path,
            params,
            options.method(),
            options.data,
            options.suppress_error,
        )
        .await
    }

    /// The bridge path — the reference's `_request_json_via_page`: 403/429
    /// never retry (deterministic rejections); 5xx and empty-200 retry;
    /// a non-dict body (a challenge page) degrades like a non-JSON 200.
    async fn request_json_via_page(
        &self,
        path: &str,
        params: Vec<(String, String)>,
        method: Method,
        data: Option<Vec<(String, String)>>,
        suppress_error: bool,
    ) -> Result<RequestOutcome, ApiClientError> {
        let started = std::time::Instant::now();
        tracing::info!(
            path,
            method = method.as_str(),
            param_keys = %sorted_keys(&params),
            "Douyin API request via page bridge"
        );
        let mut last: Option<BridgeResult> = None;
        for attempt in 0..MAX_ATTEMPTS {
            let fetched = self
                .fetch_via_page_bridge(path, &params, method, &data)
                .await?;
            let status = fetched.http_status;
            last = Some(fetched);
            if !self.bridge_answer_is_transient(last.as_ref().expect("just set"), status) {
                break;
            }
            if status == 200 && path == OTHER_PROFILE_PATH {
                // The page data is still available from the works list —
                // an empty profile page needs no retries.
                tracing::warn!(path, "Empty 200 response via page bridge; skipping retries");
                return Ok(RequestOutcome::empty());
            }
            tracing::warn!(
                path,
                attempt = attempt + 1,
                MAX_ATTEMPTS,
                status,
                "Douyin API transient failure via page bridge"
            );
            if attempt + 1 == MAX_ATTEMPTS {
                break;
            }
            tokio::time::sleep(delay_for(self.retry_delays, attempt as usize)).await;
        }
        let result = last.expect("the loop ran at least once");
        let status = result.http_status;
        if status == 200 {
            return self.payload_from_bridge_result(&result, path, started);
        }
        let body_prefix: String = result.text.chars().take(ERROR_BODY_LOG_CHARS).collect();
        if suppress_error {
            tracing::info!(
                path,
                status,
                duration_ms = started.elapsed().as_millis() as u64,
                body = %body_prefix,
                "Douyin API HTTP failure via page bridge"
            );
        } else {
            tracing::error!(
                path,
                status,
                duration_ms = started.elapsed().as_millis() as u64,
                body = %body_prefix,
                "Douyin API HTTP failure via page bridge"
            );
        }
        // The same verdict as the direct channel: only the Argus marker is
        // a deterministic rejection; a plain 403/429 may just be rate
        // limiting, and the pagination walks keep their page-retry chance.
        if !is_argus_rejection(status, &body_prefix) {
            return Ok(RequestOutcome::empty());
        }
        Ok(RequestOutcome::failed(FailedPayload {
            status,
            detail: body_prefix,
            websign_rejected: false,
            uifid_missing: false,
            via_bridge: true,
        }))
    }

    /// One bridge fetch with the login-required translation (the
    /// reference's `_fetch_via_page_bridge`).
    async fn fetch_via_page_bridge(
        &self,
        path: &str,
        params: &[(String, String)],
        method: Method,
        data: &Option<Vec<(String, String)>>,
    ) -> Result<BridgeResult, ApiClientError> {
        let bridge = self
            .page_bridge
            .as_ref()
            .expect("caller checked the bridge");
        // The bridge's duck-typed `data` is a dict or None — the form pairs
        // travel as a JSON object.
        let data_value = data.as_ref().map(|pairs| {
            let map: serde_json::Map<String, Value> = pairs
                .iter()
                .map(|(key, value)| (key.clone(), Value::String(value.clone())))
                .collect();
            Value::Object(map)
        });
        match bridge
            .fetch(path, params, method.as_str(), data_value.as_ref())
            .await
        {
            Ok(result) => Ok(result),
            Err(err) if err.code == BridgeError::NOT_LOGGED_IN => {
                Err(ApiClientError::LoginRequired(LoginRequiredError {
                    status_code: 0,
                    status_msg: "page bridge: not logged in".to_owned(),
                    path: path.to_owned(),
                }))
            }
            Err(err) => Err(ApiClientError::Bridge { code: err.code }),
        }
    }

    /// The reference's `_bridge_answer_is_transient`: only 5xx and an
    /// empty-text 200 are worth retrying (403/429 are deterministic; a
    /// non-JSON 200 is a challenge page).
    fn bridge_answer_is_transient(&self, result: &BridgeResult, status: u16) -> bool {
        if status >= SERVER_ERROR_MIN_STATUS {
            return true;
        }
        if status != 200 || result.body.as_ref().is_some_and(Value::is_object) {
            return false;
        }
        result.text.trim().is_empty()
    }

    /// Folds a bridge 200 into the direct-channel payload shape (the
    /// reference's `_payload_from_bridge_result`): a non-dict body (a
    /// challenge page) logs and degrades to `{}`.
    fn payload_from_bridge_result(
        &self,
        result: &BridgeResult,
        path: &str,
        started: std::time::Instant,
    ) -> Result<RequestOutcome, ApiClientError> {
        let body_is_object = result.body.as_ref().is_some_and(Value::is_object);
        if !body_is_object {
            tracing::warn!(
                path,
                text_len = result.text.len(),
                "Non-JSON 200 response via page bridge"
            );
        }
        let payload = if body_is_object {
            result.body.clone().unwrap_or(Value::Null)
        } else {
            Value::Object(serde_json::Map::new())
        };
        // The page already parsed the JSON, so the original bytes are
        // absent — log the text length instead of a byte count.
        log_api_response(
            path,
            0,
            1,
            if body_is_object {
                None
            } else {
                Some(result.text.as_bytes())
            },
            &payload,
            started,
        );
        if is_login_required(&payload) {
            return Err(ApiClientError::LoginRequired(LoginRequiredError {
                status_code: payload
                    .get("status_code")
                    .and_then(Value::as_i64)
                    .unwrap_or(0),
                status_msg: payload
                    .get("status_msg")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                path: path.to_owned(),
            }));
        }
        Ok(RequestOutcome::from_payload(payload))
    }

    // -- Detail -------------------------------------------------------------

    /// Fetches one work's detail — the reference's `get_video_detail`: the
    /// aid candidates in order; `filter_reason == story_25_filter` routes
    /// to the App interface; a websign rejection is accounted per work.
    pub async fn get_video_detail(
        &self,
        aweme_id: &str,
        suppress_error: bool,
    ) -> Result<Option<Value>, ApiClientError> {
        // Failure classification is per-query — a re-query starts clean.
        self.story_detail_failures.lock().await.remove(aweme_id);
        self.signature_rejected_details
            .lock()
            .await
            .remove(aweme_id);
        let mut signature_rejected = false;
        let mut answered = false;
        let mut detail: Option<Value> = None;
        let last = DETAIL_AID_CANDIDATES.len() - 1;
        for (index, aid) in DETAIL_AID_CANDIDATES.iter().enumerate() {
            let mut params = self.default_query().await;
            upsert(
                &mut params,
                vec![
                    ("aweme_id".to_owned(), aweme_id.to_owned()),
                    ("aid".to_owned(), (*aid).to_owned()),
                ],
            );
            let outcome = self
                .request_json_gated(
                    "/aweme/v1/web/aweme/detail/",
                    params,
                    GatedOptions {
                        suppress_error: suppress_error || index != last,
                        record_websign_rejection: false,
                        ..GatedOptions::default()
                    },
                )
                .await?;
            if outcome.is_empty() {
                signature_rejected = signature_rejected
                    || outcome
                        .failure
                        .as_ref()
                        .is_some_and(|failure| failure.websign_rejected);
                continue;
            }
            answered = true;

            let found = outcome.payload.get("aweme_detail");
            if json_truthy(found.unwrap_or(&Value::Null)) {
                detail = Some(found.cloned().unwrap_or(Value::Null));
                break;
            }

            // Data came back but `aweme_detail` is null — the content may
            // be filtered.
            let filter_reason = detail_filter_reason(&outcome.payload);
            if filter_reason == STORY_FILTER_REASON {
                // A daily work: no aid answers it on the web — straight
                // to the App interface.
                detail = self.fetch_story_detail(aweme_id).await;
                break;
            }
            if !filter_reason.is_empty() {
                tracing::info!(
                    aweme_id,
                    aid,
                    filter_reason = %filter_reason,
                    "Aweme filtered, retrying"
                );
                continue;
            }

            // `aweme_detail` null without a filter reason — no retry.
            break;
        }
        if signature_rejected && !answered {
            // Another aid answered normally (even with an empty detail),
            // so the signature still works — the failure is elsewhere.
            self.signature_rejected_details
                .lock()
                .await
                .insert(aweme_id.to_owned());
            self.websign_rejected.store(true, Ordering::SeqCst);
        }
        Ok(detail)
    }

    /// The App-interface fallback for daily works (the reference's
    /// `_fetch_story_detail`) — never fails the caller, records the miss.
    async fn fetch_story_detail(&self, aweme_id: &str) -> Option<Value> {
        tracing::info!(
            aweme_id,
            "Aweme is a story (story_25_filter); trying the app detail"
        );
        let detail =
            mobile::fetch_story_detail(aweme_id, self.proxy.as_deref(), &self.mobile_params).await;
        if detail.is_none() {
            self.story_detail_failures
                .lock()
                .await
                .insert(aweme_id.to_owned());
        }
        detail
    }

    /// The work is a daily (Story25) the App interface also failed to
    /// serve (the reference's `story_detail_failed`).
    pub async fn story_detail_failed(&self, aweme_id: &str) -> bool {
        self.story_detail_failures.lock().await.contains(aweme_id)
    }

    /// The work's detail request carried a websign and was still rejected
    /// (the reference's `detail_signature_rejected`).
    pub async fn detail_signature_rejected(&self, aweme_id: &str) -> bool {
        self.signature_rejected_details
            .lock()
            .await
            .contains(aweme_id)
    }

    /// The item reason for a work whose `get_video_detail` came back empty
    /// (the reference's `detail_failure_reason`).
    pub async fn detail_failure_reason(&self, aweme_id: &str) -> &'static str {
        if self.story_detail_failed(aweme_id).await {
            return item_reasons::FAIL_STORY_DETAIL_UNAVAILABLE;
        }
        if self.detail_signature_rejected(aweme_id).await {
            return item_reasons::FAIL_SIGNATURE_REJECTED;
        }
        item_reasons::FAIL_DETAIL_UNAVAILABLE
    }

    // -- Works pages ---------------------------------------------------------

    /// The reference's `_build_user_page_params`.
    async fn build_user_page_params(
        &self,
        sec_uid: &str,
        max_cursor: i64,
        count: u32,
    ) -> Vec<(String, String)> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("sec_user_id".to_owned(), sec_uid.to_owned()),
                ("max_cursor".to_owned(), max_cursor.to_string()),
                ("count".to_owned(), count.to_string()),
                ("locate_query".to_owned(), "false".to_owned()),
            ],
        );
        params
    }

    /// One page of a creator's posted works — the reference's
    /// `get_user_post`.
    pub async fn get_user_post(
        &self,
        sec_uid: &str,
        max_cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let mut params = self
            .build_user_page_params(sec_uid, max_cursor, count)
            .await;
        upsert(
            &mut params,
            vec![
                ("show_live_replay_strategy".to_owned(), "1".to_owned()),
                ("need_time_list".to_owned(), "1".to_owned()),
                ("time_list_query".to_owned(), "0".to_owned()),
                ("whale_cut_token".to_owned(), String::new()),
                ("cut_version".to_owned(), "1".to_owned()),
                ("publish_video_strategy_type".to_owned(), "2".to_owned()),
            ],
        );
        let outcome = self
            .request_json_gated("/aweme/v1/web/aweme/post/", params, GatedOptions::default())
            .await?;
        Ok(self.normalize_post_page(outcome, max_cursor))
    }

    /// The reference's `_normalize_post_page`: the post page's
    /// guest-session pagination-missing marker.
    fn normalize_post_page(&self, outcome: RequestOutcome, max_cursor: i64) -> PagedResponse {
        let mut page = PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["aweme_list"],
        );
        // A guest session gets a bare `{"status_code": 0}` for any cursor
        // past page one — mark it so the walk fails loudly instead of
        // reporting an early end (non-zero cursors on this endpoint only).
        page.pagination_missing = max_cursor != 0
            && !outcome
                .payload
                .as_object()
                .is_none_or(serde_json::Map::is_empty)
            && page.status_code == 0
            && !outcome.payload.get("aweme_list").is_some()
            && !outcome.payload.get("has_more").is_some();
        page
    }

    /// One page of a creator's liked works — the reference's
    /// `get_user_like`.
    pub async fn get_user_like(
        &self,
        sec_uid: &str,
        max_cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let params = self
            .build_user_page_params(sec_uid, max_cursor, count)
            .await;
        let outcome = self
            .request_json_gated(
                "/aweme/v1/web/aweme/favorite/",
                params,
                GatedOptions::default(),
            )
            .await?;
        Ok(PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["aweme_list"],
        ))
    }

    /// One page of a creator's collections — the reference's
    /// `get_user_mix`: `mix/list` ∪ `series/list`, merged and deduped (the
    /// two endpoints' results are disjoint; neither is a superset).
    pub async fn get_user_mix(
        &self,
        sec_uid: &str,
        max_cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let params = self
            .build_user_page_params(sec_uid, max_cursor, count)
            .await;
        let outcome = self
            .request_json_gated("/aweme/v1/web/mix/list/", params, GatedOptions::default())
            .await?;
        let mut page = PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["mix_infos", "mix_list"],
        );
        // A present-but-null candidate is “no public collections”, not a
        // failure (2026-09-16 measured) — don't let post+mix skip every
        // work as unknown-collection.
        let empty_list = Value::Array(Vec::new());
        let candidate = outcome
            .payload
            .get("mix_infos")
            .or_else(|| outcome.payload.get("mix_list"))
            .unwrap_or(&empty_list);
        if !page_request_failed(&page) && !page.has_more && candidate.is_null() {
            page.items_missing = false;
        }
        if page_request_failed(&page) {
            page.incomplete_reason = Some("部分合集请求失败，合集列表不完整".to_owned());
        }
        if max_cursor != 0 {
            // The pagination cursor belongs to mix/list — series only
            // walks on the first page.
            return Ok(page);
        }
        let (series_items, series_failure) =
            match self.collect_user_series_as_mixes(sec_uid, count).await {
                Ok(result) => result,
                Err(_) if !page.items.is_empty() => {
                    tracing::warn!("series/list failed, keeping mix/list page only");
                    page.incomplete_reason = Some("部分合集请求失败，合集列表不完整".to_owned());
                    return Ok(page);
                }
                Err(err) => return Err(err),
            };
        if let Some(failure) = &series_failure {
            page.incomplete_reason = Some(
                failure
                    .incomplete_reason
                    .clone()
                    .unwrap_or_else(|| "部分合集请求失败，合集列表不完整".to_owned()),
            );
        }
        if let Some(failure) = series_failure {
            if series_items.is_empty() && page.items.is_empty() {
                return Ok(failure);
            }
        }
        Ok(merge_series_into_page(page, &series_items))
    }

    /// One page of the creator's new-mix (series) list — the reference's
    /// `get_user_series` (`read_new_mix=true` is required; the cursor is a
    /// timestamp-shaped next-page anchor that must be passed back
    /// verbatim).
    pub async fn get_user_series(
        &self,
        sec_uid: &str,
        cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("sec_user_id".to_owned(), sec_uid.to_owned()),
                ("req_from".to_owned(), "channel_pc_web".to_owned()),
                ("read_new_mix".to_owned(), "true".to_owned()),
                ("cursor".to_owned(), cursor.to_string()),
                ("count".to_owned(), count.to_string()),
            ],
        );
        let outcome = self
            .request_json_gated(
                "/aweme/v1/web/series/list/",
                params,
                GatedOptions::default(),
            )
            .await?;
        Ok(PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["series_infos"],
        ))
    }

    /// Walks the whole series list, reshaping entries as mix entries —
    /// the reference's `_collect_user_series_as_mixes`. The second element
    /// is the failure page when the walk failed (`None` on success).
    async fn collect_user_series_as_mixes(
        &self,
        sec_uid: &str,
        count: u32,
    ) -> Result<(Vec<Value>, Option<PagedResponse>), ApiClientError> {
        let mut items: Vec<Value> = Vec::new();
        let mut cursor: i64 = 0;
        let mut last_page: Option<PagedResponse> = None;
        for _ in 0..SERIES_LIST_MAX_PAGES {
            let page = self.get_user_series(sec_uid, cursor, count).await?;
            let page_items = page.items.clone();
            for entry in &page_items {
                if json_truthy(entry.get("series_id").unwrap_or(&Value::Null)) {
                    items.push(series_entry_as_mix(entry));
                }
            }
            last_page = Some(page.clone());
            if page_items.is_empty() && page_request_failed(&page) {
                // Most failures here are not exceptions — the direct
                // channel's HTTP errors and the bridge's non-Argus non-200
                // all fold to `{}`. Judge per page so the caller keeps its
                // strategy.
                tracing::warn!(cursor, "series/list page failed");
                return Ok((items, Some(page)));
            }
            if !page.has_more {
                return Ok((items, None));
            }
            // The raw `cursor` leads: series/list has no `max_cursor`,
            // but the normalize layer prefers it — a literal
            // `"max_cursor": 0` would read as “did not advance”.
            let next_cursor = match int_or_zero(page.raw.get("cursor")) {
                value if value != 0 => value,
                _ => page.max_cursor,
            };
            if next_cursor == cursor {
                tracing::warn!(cursor, "Series list cursor did not advance, stopping");
                let mut failed = page;
                failed.incomplete_reason = Some("合集列表分页游标未推进，列表不完整".to_owned());
                return Ok((items, Some(failed)));
            }
            cursor = next_cursor;
        }
        tracing::warn!(
            cap = SERIES_LIST_MAX_PAGES,
            sec_uid,
            "Series list hit the page cap, later pages dropped"
        );
        let mut failed = last_page.unwrap_or_else(|| PagedResponse::unavailable(&[]));
        failed.incomplete_reason = Some("合集列表达到扫描上限，列表不完整".to_owned());
        Ok((items, Some(failed)))
    }

    /// The following list — the reference's `get_following_page`: time-based
    /// cursoring (`min_time` from the response becomes the next request's
    /// `max_time`); the count is server-capped at 20 regardless. Response
    /// items live under `followings`/`follow_list`/`user_list`; the time
    /// cursors ride the normalized page (`min_time`/`max_time_resp`).
    pub async fn get_following_page(
        &self,
        sec_uid: &str,
        max_time: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("user_id".to_owned(), sec_uid.to_owned()),
                ("sec_user_id".to_owned(), sec_uid.to_owned()),
                ("offset".to_owned(), "0".to_owned()),
                ("count".to_owned(), count.to_string()),
                ("source_type".to_owned(), "1".to_owned()),
                ("gps_access".to_owned(), "0".to_owned()),
                ("address_book_access".to_owned(), "0".to_owned()),
                ("min_change".to_owned(), "0".to_owned()),
            ],
        );
        if max_time > 0 {
            params.push(("max_time".to_owned(), max_time.to_string()));
        }
        let outcome = self
            .request_json(
                "/aweme/v1/web/user/following/list/",
                params,
                RequestOptions::default(),
            )
            .await?;
        let mut normalized = PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["followings", "follow_list", "user_list"],
        );
        // Expose the time cursors for the sync loop.
        normalized.min_time = int_or_zero(outcome.payload.get("min_time"));
        normalized.max_time_resp = int_or_zero(outcome.payload.get("max_time"));
        Ok(normalized)
    }

    // -- Collections ---------------------------------------------------------

    /// The reference's `_build_collect_page_params` (the collect-endpoint
    /// version triplet: 170400 / 17.4.0).
    async fn build_collect_page_params(
        &self,
        max_cursor: i64,
        count: u32,
    ) -> Vec<(String, String)> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("cursor".to_owned(), max_cursor.to_string()),
                ("count".to_owned(), count.to_string()),
                ("version_code".to_owned(), "170400".to_owned()),
                ("version_name".to_owned(), "17.4.0".to_owned()),
            ],
        );
        params
    }

    /// One page of the logged-in account's collected works — the
    /// reference's `get_user_collection`: a **form-encoded POST** whose
    /// cursor lives in the request body (the account-level default
    /// collection feed, distinct from the custom folders and the likes).
    pub async fn get_user_collection(
        &self,
        sec_uid: &str,
        max_cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        if !sec_uid.is_empty() && sec_uid != "self" {
            tracing::warn!(
                sec_uid,
                "Account collection currently requires self sec_uid"
            );
            return Ok(PagedResponse::unavailable(&["aweme_list"]));
        }
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("publish_video_strategy_type".to_owned(), "2".to_owned()),
                ("version_code".to_owned(), "170400".to_owned()),
                ("version_name".to_owned(), "17.4.0".to_owned()),
            ],
        );
        let outcome = self
            .request_json_gated(
                "/aweme/v1/web/aweme/listcollection/",
                params,
                GatedOptions {
                    method: Some(Method::Post),
                    data: Some(vec![
                        ("count".to_owned(), count.to_string()),
                        ("cursor".to_owned(), max_cursor.to_string()),
                    ]),
                    request_headers: vec![
                        (
                            "Content-Type".to_owned(),
                            "application/x-www-form-urlencoded".to_owned(),
                        ),
                        (
                            "Referer".to_owned(),
                            "https://www.douyin.com/user/self?showTab=favorite_collection"
                                .to_owned(),
                        ),
                    ],
                    ..GatedOptions::default()
                },
            )
            .await?;
        Ok(PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["aweme_list"],
        ))
    }

    /// One page of the account's custom collect folders — the reference's
    /// `get_user_collects`.
    pub async fn get_user_collects(
        &self,
        sec_uid: &str,
        max_cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        if !sec_uid.is_empty() && sec_uid != "self" {
            tracing::warn!(sec_uid, "Collect folders currently require self sec_uid");
            return Ok(PagedResponse::unavailable(&["collects_list"]));
        }
        let params = self.build_collect_page_params(max_cursor, count).await;
        let outcome = self
            .request_json_gated(
                "/aweme/v1/web/collects/list/",
                params,
                GatedOptions::default(),
            )
            .await?;
        Ok(PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["collects_list"],
        ))
    }

    /// One page of one custom collect folder's works — the reference's
    /// `get_collect_aweme`.
    pub async fn get_collect_aweme(
        &self,
        collects_id: &str,
        max_cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let mut params = self.build_collect_page_params(max_cursor, count).await;
        upsert(
            &mut params,
            vec![("collects_id".to_owned(), collects_id.to_owned())],
        );
        let outcome = self
            .request_json_gated(
                "/aweme/v1/web/collects/video/list/",
                params,
                GatedOptions::default(),
            )
            .await?;
        Ok(PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["aweme_list"],
        ))
    }

    /// One page of the account's collected collections — the reference's
    /// `get_user_collect_mix`.
    pub async fn get_user_collect_mix(
        &self,
        sec_uid: &str,
        max_cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        if !sec_uid.is_empty() && sec_uid != "self" {
            tracing::warn!(sec_uid, "Collect mix currently requires self sec_uid");
            return Ok(PagedResponse::unavailable(&["mix_infos"]));
        }
        let params = self.build_collect_page_params(max_cursor, count).await;
        let outcome = self
            .request_json_gated(
                "/aweme/v1/web/mix/listcollection/",
                params,
                GatedOptions::default(),
            )
            .await?;
        Ok(PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["mix_infos"],
        ))
    }

    // -- Profiles --------------------------------------------------------

    /// A creator's profile — the reference's `get_user_info`
    /// (`profile/other`).
    pub async fn get_user_info(&self, sec_uid: &str) -> Result<Option<Value>, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![("sec_user_id".to_owned(), sec_uid.to_owned())],
        );
        let outcome = self
            .request_json(OTHER_PROFILE_PATH, params, RequestOptions::default())
            .await?;
        if outcome.is_empty() {
            return Ok(None);
        }
        Ok(outcome.payload.get("user").cloned())
    }

    /// The same profile via the login window — the reference's
    /// `get_user_info_via_page` (`None` without a page channel; kept out
    /// of `get_user_info` because the monitoring loop calls it per
    /// creator per minute).
    pub async fn get_user_info_via_page(
        &self,
        sec_uid: &str,
    ) -> Result<Option<Value>, ApiClientError> {
        if self.page_bridge.is_none() {
            return Ok(None);
        }
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![("sec_user_id".to_owned(), sec_uid.to_owned())],
        );
        let outcome = self
            .request_json_via_page(OTHER_PROFILE_PATH, params, Method::Get, None, false)
            .await?;
        if outcome.is_empty() {
            return Ok(None);
        }
        Ok(outcome.payload.get("user").cloned())
    }

    /// The logged-in account's own profile — the reference's
    /// `get_self_info` (`profile/self`, the user identified from the
    /// session cookies; no `sec_uid` parameter). The application-side
    /// `resolve_own_sec_uid` foundation of the my-content fix.
    pub async fn get_self_info(&self) -> Result<Option<Value>, ApiClientError> {
        let params = self.default_query().await;
        let outcome = self
            .request_json(SELF_PROFILE_PATH, params, RequestOptions::default())
            .await?;
        if outcome.is_empty() {
            return Ok(None);
        }
        Ok(outcome.payload.get("user").cloned())
    }

    // -- Collections of works (mix / music) ----------------------------------

    /// One collection's metadata — the reference's `get_mix_detail`.
    pub async fn get_mix_detail(&self, mix_id: &str) -> Result<Option<Value>, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(&mut params, vec![("mix_id".to_owned(), mix_id.to_owned())]);
        let outcome = self
            .request_json_gated("/aweme/v1/web/mix/detail/", params, GatedOptions::default())
            .await?;
        if outcome.is_empty() {
            return Ok(None);
        }
        Ok(or_else_json(&outcome.payload, &["mix_info", "mix_detail"]))
    }

    /// One page of a collection's works — the reference's `get_mix_aweme`
    /// (Argus-gated since 2026-09-10, like favorite/collects).
    pub async fn get_mix_aweme(
        &self,
        mix_id: &str,
        cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("mix_id".to_owned(), mix_id.to_owned()),
                ("cursor".to_owned(), cursor.to_string()),
                ("count".to_owned(), count.to_string()),
            ],
        );
        let outcome = self
            .request_json_gated("/aweme/v1/web/mix/aweme/", params, GatedOptions::default())
            .await?;
        Ok(PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["aweme_list"],
        ))
    }

    /// One music's metadata — the reference's `get_music_detail`.
    pub async fn get_music_detail(&self, music_id: &str) -> Result<Option<Value>, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![("music_id".to_owned(), music_id.to_owned())],
        );
        let outcome = self
            .request_json_gated(
                "/aweme/v1/web/music/detail/",
                params,
                GatedOptions::default(),
            )
            .await?;
        if outcome.is_empty() {
            return Ok(None);
        }
        Ok(or_else_json(
            &outcome.payload,
            &["music_info", "music_detail"],
        ))
    }

    /// One page of a music's works — the reference's `get_music_aweme`.
    pub async fn get_music_aweme(
        &self,
        music_id: &str,
        cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("music_id".to_owned(), music_id.to_owned()),
                ("cursor".to_owned(), cursor.to_string()),
                ("count".to_owned(), count.to_string()),
            ],
        );
        let outcome = self
            .request_json_gated(
                "/aweme/v1/web/music/aweme/",
                params,
                GatedOptions::default(),
            )
            .await?;
        Ok(PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["aweme_list"],
        ))
    }

    // -- Live ---------------------------------------------------------------

    /// Builds the live-room request shape — the reference's
    /// `_build_live_room_request`: an internal room id goes to the reflow
    /// endpoint; a web rid goes to the enter endpoint.
    async fn build_live_room_request(
        &self,
        room_id: &str,
        sec_user_id: &str,
        room_id_kind: &str,
    ) -> (String, Vec<(String, String)>, String) {
        let mut params = self.default_query().await;
        if room_id_kind == "room_id" {
            upsert(
                &mut params,
                vec![
                    ("room_id".to_owned(), room_id.to_owned()),
                    ("sec_user_id".to_owned(), sec_user_id.to_owned()),
                    ("type_id".to_owned(), "0".to_owned()),
                    ("live_id".to_owned(), "1".to_owned()),
                    ("app_id".to_owned(), "1128".to_owned()),
                    ("version_code".to_owned(), "99.99.99".to_owned()),
                ],
            );
            return (
                "/webcast/room/reflow/info/".to_owned(),
                params,
                self.live_reflow_base_url.clone(),
            );
        }
        upsert(
            &mut params,
            vec![
                ("web_rid".to_owned(), room_id.to_owned()),
                ("app_name".to_owned(), "douyin_web".to_owned()),
                ("live_id".to_owned(), "1".to_owned()),
                ("device_platform".to_owned(), "web".to_owned()),
                ("language".to_owned(), "zh-CN".to_owned()),
                ("enter_source".to_owned(), String::new()),
                ("is_need_double_stream".to_owned(), "false".to_owned()),
                ("cookie_enabled".to_owned(), "true".to_owned()),
            ],
        );
        (
            "/webcast/room/web/enter/".to_owned(),
            params,
            self.live_web_base_url.clone(),
        )
    }

    /// One live room's info by its web rid or internal room id — the
    /// reference's `get_live_room_info`: the API first, the room page's
    /// SSR data as the web-rid fallback.
    pub async fn get_live_room_info(
        &self,
        room_id: &str,
        sec_user_id: &str,
        room_id_kind: &str,
    ) -> Result<Option<LiveRoomInfo>, ApiClientError> {
        let (path, params, base_url) = self
            .build_live_room_request(room_id, sec_user_id, room_id_kind)
            .await;
        let is_room_id = room_id_kind == "room_id";
        let outcome = self
            .request_json(
                &path,
                params,
                RequestOptions {
                    suppress_error: !is_room_id,
                    max_retries: if is_room_id { 3 } else { 1 },
                    base_url: Some(base_url),
                    request_headers: vec![
                        ("Referer".to_owned(), "https://live.douyin.com/".to_owned()),
                        ("Origin".to_owned(), "https://live.douyin.com".to_owned()),
                    ],
                    ..RequestOptions::default()
                },
            )
            .await?;
        let info = normalize_live_room_response(&outcome.payload);
        if info.is_some() || is_room_id {
            return Ok(info);
        }
        tracing::info!(room_id, "Live API unavailable for web_rid; trying page SSR");
        Ok(self.fetch_live_room_from_page(room_id).await)
    }

    /// The live room page's SSR fallback — the reference's
    /// `_fetch_live_room_from_page` (the page's embedded flight data
    /// carries the room when the API is unavailable).
    async fn fetch_live_room_from_page(&self, web_rid: &str) -> Option<LiveRoomInfo> {
        let url = format!("{}/{web_rid}", self.live_web_base_url);
        let mut headers = self.headers.clone();
        upsert_header(&mut headers, "Referer", "https://live.douyin.com/");
        let mut request = self.http.get(&url);
        for (name, value) in &headers {
            request = request.header(name, value);
        }
        let cookie_header = self.cookies.header_value();
        if !cookie_header.is_empty() {
            request = request.header("Cookie", cookie_header);
        }
        let response = match request.send().await {
            Ok(response) => response,
            Err(err) => {
                // The raw error text can carry the full request URL — log
                // the redacted line.
                tracing::error!(
                    web_rid,
                    error = %safe_error_text(&err.to_string()),
                    "Live page fallback failed"
                );
                return None;
            }
        };
        if response.status().as_u16() != 200 {
            tracing::error!(
                web_rid,
                status = response.status().as_u16(),
                "Live page request failed"
            );
            return None;
        }
        let html = match response.text().await {
            Ok(text) => text,
            Err(err) => {
                tracing::error!(
                    web_rid,
                    error = %safe_error_text(&err.to_string()),
                    "Live page read failed"
                );
                return None;
            }
        };
        extract_live_room_from_html(&html, Some(web_rid))
    }

    /// The live-replay entry info (carrying the replay's `room_id`) — the
    /// reference's `get_live_replay_episode`.
    pub async fn get_live_replay_episode(
        &self,
        episode_id: &str,
    ) -> Result<Option<Value>, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("channel".to_owned(), String::new()),
                ("episode_id".to_owned(), episode_id.to_owned()),
            ],
        );
        let outcome = self
            .request_json(
                "/aweme/v1/web/show/episode/enter/",
                params,
                RequestOptions {
                    suppress_error: true,
                    ..RequestOptions::default()
                },
            )
            .await?;
        let raw = &outcome.payload;
        if let Some(data) = raw.get("data").filter(|value| value.is_object()) {
            for key in ["episode", "episode_info", "show_episode"] {
                if let Some(episode) = data.get(key).filter(|value| value.is_object()) {
                    return Ok(Some(episode.clone()));
                }
            }
        }
        Ok(raw
            .get("episode")
            .filter(|value| value.is_object())
            .cloned())
    }

    /// One live-replay entry (the playable video/audio URL list) — the
    /// reference's `get_live_replay_info`.
    pub async fn get_live_replay_info(
        &self,
        episode_id: &str,
        room_id: &str,
        replay_id: Option<&str>,
    ) -> Result<Option<Value>, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("channel".to_owned(), String::new()),
                ("episode_id".to_owned(), episode_id.to_owned()),
                ("room_id".to_owned(), room_id.to_owned()),
            ],
        );
        if let Some(replay_id) = replay_id {
            params.push(("replay_id".to_owned(), replay_id.to_owned()));
        }
        let outcome = self
            .request_json(
                "/aweme/v1/web/show/episode/replay_list/",
                params,
                RequestOptions {
                    suppress_error: true,
                    ..RequestOptions::default()
                },
            )
            .await?;
        let data = outcome.payload.get("data");
        let candidates = live_replay_candidates(data);
        if candidates.is_empty() {
            return Ok(None);
        }
        for item in &candidates {
            if live_replay_matches(item, episode_id, replay_id) {
                return Ok(Some(item.clone()));
            }
        }
        if replay_id.is_some() {
            return Ok(None);
        }
        if candidates.len() == 1 {
            return Ok(Some(candidates[0].clone()));
        }
        Ok(None)
    }

    // -- Hot search / search / comments ---------------------------------------

    /// The hot search board — the reference's `get_hot_search_board` (the
    /// word list rides `data.word_list` or the root).
    pub async fn get_hot_search_board(&self) -> Result<PagedResponse, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("detail_list".to_owned(), "1".to_owned()),
                ("source".to_owned(), "6".to_owned()),
            ],
        );
        let outcome = self
            .request_json(
                "/aweme/v1/web/hot/search/list/",
                params,
                RequestOptions {
                    suppress_error: true,
                    ..RequestOptions::default()
                },
            )
            .await?;
        let raw = outcome.payload;
        let data_root = raw
            .get("data")
            .filter(|value| value.is_object())
            .unwrap_or(&raw);
        let items = data_root
            .get("word_list")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let status_code = int_or_zero(raw.get("status_code"));
        if items.is_empty()
            && (status_code != 0 || raw.as_object().is_none_or(|map| map.is_empty()))
        {
            tracing::warn!(
                status_code,
                "Hot search board returned no items; the platform may be rejecting the request"
            );
        }
        Ok(PagedResponse::custom(items, false, 0, status_code, raw))
    }

    /// Searches works — the reference's `search_aweme`.
    ///
    /// `sort_type`: 0 综合 / 1 最多点赞 / 2 最新发布;
    /// `publish_time`: 0 不限 / 1 一天内 / 7 一周内 / 182 半年内.
    pub async fn search_aweme(
        &self,
        keyword: &str,
        offset: u32,
        count: u32,
        sort_type: u32,
        publish_time: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("keyword".to_owned(), keyword.to_owned()),
                ("search_channel".to_owned(), "aweme_video_web".to_owned()),
                ("sort_type".to_owned(), sort_type.to_string()),
                ("publish_time".to_owned(), publish_time.to_string()),
                ("search_source".to_owned(), "normal_search".to_owned()),
                ("query_correct_type".to_owned(), "1".to_owned()),
                (
                    "is_filter_search".to_owned(),
                    if sort_type != 0 || publish_time != 0 {
                        "1".to_owned()
                    } else {
                        "0".to_owned()
                    },
                ),
                ("offset".to_owned(), offset.to_string()),
                ("count".to_owned(), count.to_string()),
            ],
        );
        let outcome = self
            .request_json(
                "/aweme/v1/web/general/search/single/",
                params,
                RequestOptions {
                    suppress_error: true,
                    ..RequestOptions::default()
                },
            )
            .await?;
        let raw = &outcome.payload;
        // Each result row carries the work under `data[].aweme_info` —
        // flatten.
        let data_list = raw
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let items: Vec<Value> = data_list
            .iter()
            .filter(|entry| entry.as_object().is_some())
            .filter_map(|entry| {
                entry
                    .get("aweme_info")
                    .filter(|value| value.is_object())
                    .cloned()
            })
            .collect();

        let has_more = int_or_zero(raw.get("has_more")) != 0;
        let next_offset = raw
            .get("cursor")
            .filter(|value| json_truthy(value))
            .or_else(|| raw.get("offset"))
            .map_or(0, |value| int_or_zero(Some(value)));
        let status_code = int_or_zero(raw.get("status_code"));
        if items.is_empty()
            && (status_code != 0 || raw.as_object().is_none_or(|map| map.is_empty()))
        {
            tracing::warn!(
                keyword,
                status_code,
                offset,
                "Search returned no items; the platform may be rejecting the request"
            );
        }
        Ok(PagedResponse::custom(
            items,
            has_more,
            next_offset,
            status_code,
            raw.clone(),
        ))
    }

    /// One page of a work's comments — the reference's `get_aweme_comments`
    /// (optionally with each comment's second-level replies fetched as
    /// `_replies` — an extra request per comment that has replies).
    pub async fn get_aweme_comments(
        &self,
        aweme_id: &str,
        cursor: i64,
        count: u32,
        include_replies: bool,
    ) -> Result<PagedResponse, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("aweme_id".to_owned(), aweme_id.to_owned()),
                ("cursor".to_owned(), cursor.to_string()),
                ("count".to_owned(), count.to_string()),
                ("item_type".to_owned(), "0".to_owned()),
                ("insert_ids".to_owned(), String::new()),
                ("whale_cut_token".to_owned(), String::new()),
                ("cut_version".to_owned(), "1".to_owned()),
                ("rcFT".to_owned(), String::new()),
            ],
        );
        let outcome = self
            .request_json(
                "/aweme/v1/web/comment/list/",
                params,
                RequestOptions::default(),
            )
            .await?;
        let mut normalized =
            PagedResponse::normalize_with_failure(&outcome.payload, outcome.failure, &["comments"]);
        if include_replies {
            // Collect the reply targets first — the awaits below cannot
            // hold a borrow over `normalized.items`.
            let targets: Vec<(usize, String)> = normalized
                .items
                .iter()
                .enumerate()
                .filter_map(|(index, comment)| {
                    let comment_id = comment
                        .get("cid")
                        .or_else(|| comment.get("comment_id"))
                        .filter(|value| json_truthy(value));
                    let comment_id = comment_id?;
                    let total = int_or_zero(comment.get("reply_comment_total"));
                    if total <= 0 {
                        return None;
                    }
                    // The reference's `str(comment_id)`: a string passes
                    // through plain (a JSON-quote would break the
                    // sub-request), anything else serializes decimal.
                    let comment_id = match comment_id {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    };
                    Some((index, comment_id))
                })
                .collect();
            for (index, comment_id) in targets {
                match self
                    .get_aweme_comment_replies(aweme_id, &comment_id, 0, count)
                    .await
                {
                    Ok(reply_page) => {
                        normalized.items[index]["_replies"] = Value::Array(reply_page.items);
                    }
                    // The reference swallows reply failures at debug level —
                    // the comment list stays usable without them.
                    Err(_) => {
                        tracing::debug!(comment_id, "Fetch reply for comment failed");
                    }
                }
            }
        }
        Ok(normalized)
    }

    /// One page of a comment's second-level replies — the reference's
    /// `get_aweme_comment_replies`.
    pub async fn get_aweme_comment_replies(
        &self,
        aweme_id: &str,
        comment_id: &str,
        cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        let mut params = self.default_query().await;
        upsert(
            &mut params,
            vec![
                ("item_id".to_owned(), aweme_id.to_owned()),
                ("comment_id".to_owned(), comment_id.to_owned()),
                ("cursor".to_owned(), cursor.to_string()),
                ("count".to_owned(), count.to_string()),
            ],
        );
        let outcome = self
            .request_json(
                "/aweme/v1/web/comment/list/reply/",
                params,
                RequestOptions::default(),
            )
            .await?;
        Ok(PagedResponse::normalize_with_failure(
            &outcome.payload,
            outcome.failure,
            &["comments"],
        ))
    }

    // -- Short links -----------------------------------------------------------

    /// Resolves a `v.douyin.com` short link's 302 chain to its final URL —
    /// the reference's `resolve_short_url`. Redirects are followed hop by
    /// hop (reqwest refuses auto-following here so every hop is observable,
    /// like the application's URL parser), a `>= 400` terminal is a
    /// failure, and every failure answers `None` (a bad final URL must not
    /// feed the downstream parsers an error page).
    pub async fn resolve_short_url(&self, short_url: &str) -> Option<String> {
        let timeout = SHORT_URL_TIMEOUT;
        let mut current = short_url.to_owned();
        for _hop in 0..SHORT_URL_MAX_HOPS {
            let url = match Url::parse(&current) {
                Ok(url) => url,
                Err(err) => {
                    // The parse error's text can carry the URL — redact.
                    tracing::error!(
                        error = %safe_error_text(&err.to_string()),
                        "Failed to resolve short URL"
                    );
                    return None;
                }
            };
            let mut request = self.http_no_redirect.get(url.clone());
            request = request.timeout(timeout);
            for (name, value) in &self.headers {
                request = request.header(name, value);
            }
            let cookie_header = self.cookies.header_value();
            if !cookie_header.is_empty() {
                request = request.header("Cookie", cookie_header);
            }
            let response = match request.send().await {
                Ok(response) => response,
                Err(err) => {
                    // The raw error text can carry the URL with its
                    // query — log the redacted line.
                    tracing::error!(
                        error = %safe_error_text(&err.to_string()),
                        "Failed to resolve short URL"
                    );
                    return None;
                }
            };
            let status = response.status().as_u16();
            if (300..400).contains(&status) {
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|value| value.to_str().ok());
                if let Some(location) = location {
                    match url.join(location) {
                        Ok(next) => {
                            current = next.to_string();
                            continue;
                        }
                        Err(err) => {
                            tracing::error!(
                                error = %safe_error_text(&err.to_string()),
                                "Failed to resolve short URL redirect"
                            );
                            return None;
                        }
                    }
                }
                // A 3xx without a Location header ends the chain — the
                // response is the terminal one.
            }
            if status >= 400 {
                tracing::warn!(
                    status,
                    short_url = %safe_log_url(short_url),
                    final_url = %safe_log_url(&current),
                    "Short URL resolved with an HTTP failure status"
                );
                return None;
            }
            return Some(current);
        }
        tracing::error!(
            short_url = %safe_log_url(short_url),
            "Failed to resolve short URL: redirect budget exhausted"
        );
        None
    }
}

// ---------------------------------------------------------------------------
// Free helpers (the reference's module-level functions)
// ---------------------------------------------------------------------------

/// A salt must come from the caller — the application reads it from its
/// `sign_config.toml` `[douyin]` table and injects it. There is no
/// compiled-in fallback: an empty salt fails loudly at construction
/// instead of silently signing with a built-in value (a silent default
/// would keep signing after a salt rotation the operator missed).
fn require_injected_salt(name: &str, value: &str) -> Result<String, ApiClientError> {
    let salt = value.trim();
    if salt.is_empty() {
        return Err(ApiClientError::ClientBuild {
            reason: format!(
                "{name} 未注入：盐值必须由调用方注入，应用侧从 sign_config.toml 的 [douyin] 表读取"
            ),
        });
    }
    Ok(salt.to_owned())
}

/// The reference's `data.get("mix_info") or data.get("mix_detail") or data`
/// or-chain over candidate keys (truthy wins; the payload itself is the
/// last resort).
fn or_else_json(payload: &Value, keys: &[&str]) -> Option<Value> {
    for key in keys {
        let candidate = payload.get(*key);
        if candidate.is_some_and(json_truthy) {
            return Some(candidate.cloned().unwrap_or(Value::Null));
        }
    }
    Some(payload.clone())
}

/// The reference's `_detail_filter_reason` (`filter_detail.filter_reason`).
fn detail_filter_reason(data: &Value) -> String {
    data.get("filter_detail")
        .and_then(Value::as_object)
        .and_then(|filter| filter.get("filter_reason"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

/// Reshapes one `series_infos` entry into the `mix_infos` form — the
/// reference's `_series_entry_as_mix` (only the fields downstream reads).
fn series_entry_as_mix(entry: &Value) -> Value {
    let stringify = |key: &str| -> String {
        match entry.get(key) {
            Some(value) if json_truthy(value) => match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            },
            _ => String::new(),
        }
    };
    let object_or_empty = |key: &str| -> Value {
        entry
            .get(key)
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| Value::Object(serde_json::Map::new()))
    };
    serde_json::json!({
        "mix_id": stringify("series_id"),
        "mix_name": stringify("series_name"),
        "statis": object_or_empty("stats"),
        "author": object_or_empty("author"),
    })
}

/// The collection id of one merge-side entry — the reference's
/// `_mix_entry_id` (the `mix_info` sub-object when present, else the entry
/// itself).
fn mix_entry_id(item: &Value) -> String {
    let meta = item
        .get("mix_info")
        .filter(|value| value.is_object())
        .unwrap_or(item);
    match meta.get("mix_id") {
        Some(value) if json_truthy(value) => match value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        },
        _ => String::new(),
    }
}

/// Merges the series entries into the mix page, deduped by collection id —
/// the reference's `_merge_series_into_page` (a failed mix page with series
/// content still hands over what it got).
fn merge_series_into_page(mut page: PagedResponse, series_items: &[Value]) -> PagedResponse {
    if series_items.is_empty() {
        return page;
    }
    let existing: HashSet<String> = page.items.iter().map(mix_entry_id).collect();
    let mut merged = page.items.clone();
    for item in series_items {
        let id = item
            .get("mix_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if !existing.contains(&id) {
            merged.push(item.clone());
        }
    }
    if page.raw_is_empty() {
        // The mix page failed but series/list has content — hand over the
        // partial list instead of one failure emptying the whole page.
        tracing::warn!(
            merged = merged.len(),
            "mix/list page failed, returning series entries only"
        );
    }
    page.items = merged;
    page.items_missing = false;
    page
}

/// The reference's `_read_error_body_prefix`: up to 1 KiB of a non-200
/// body inside a 2 s budget — a partial read survives a timeout or a
/// broken stream (the Argus marker rides the body's head).
async fn read_error_body_prefix(mut response: reqwest::Response) -> String {
    let mut received: Vec<u8> = Vec::with_capacity(1024);
    let deadline = tokio::time::Instant::now() + ERROR_BODY_READ_TIMEOUT;
    while received.len() < ERROR_BODY_READ_BYTES {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline - now;
        match tokio::time::timeout(remaining, response.chunk()).await {
            Ok(Ok(Some(chunk))) => {
                let room = ERROR_BODY_READ_BYTES - received.len();
                let take = chunk.len().min(room);
                received.extend_from_slice(&chunk[..take]);
            }
            // End of stream, a read failure, or the budget — keep what
            // arrived (the diagnostic read never fails the request flow).
            Ok(Ok(None)) | Ok(Err(_)) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&received).into_owned()
}

/// The reference's `_log_api_response` + `_summarize_api_response`: a
/// response-shape summary without any item payload (the item counts and
/// cursors, never contents).
fn log_api_response(
    path: &str,
    attempt: u32,
    max_retries: u32,
    body: Option<&[u8]>,
    data: &Value,
    started: std::time::Instant,
) {
    let raw = data.as_object();
    // Every candidate key the paged responses read — one missing here and
    // “3 items” logs as 0.
    let mut item_key = "-";
    let mut item_count = "0".to_owned();
    for key in [
        "aweme_list",
        "items",
        "followings",
        "mix_infos",
        "mix_list",
        "series_infos",
        "music_list",
        "collects_list",
        "comments",
        "data",
    ] {
        let Some(value) = raw.and_then(|object| object.get(key)) else {
            continue;
        };
        if let Some(list) = value.as_array() {
            item_key = key;
            item_count = list.len().to_string();
            break;
        }
        if value.is_null() {
            // A `null` list must stay distinguishable from `[]` in the log.
            item_key = key;
            item_count = "null".to_owned();
            break;
        }
    }
    let status_msg: String = raw
        .and_then(|object| object.get("status_msg"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let status_msg: String = status_msg.chars().take(STATUS_MSG_LOG_CHARS).collect();
    let cursor = raw
        .and_then(|object| object.get("max_cursor"))
        .or_else(|| raw.and_then(|object| object.get("cursor")))
        .map_or(0, |value| int_or_zero(Some(value)));
    let login_tip = raw
        .and_then(|object| object.get("not_login_module"))
        .and_then(Value::as_object)
        .and_then(|module| module.get("guide_login_tip_exist"))
        .map(json_truthy)
        .unwrap_or(false);
    let verify_page = raw
        .and_then(|object| object.get("verify_ticket"))
        .map(json_truthy)
        .unwrap_or(false);
    let mut top_level: Vec<&str> = raw
        .map(|object| object.keys().map(String::as_str).collect::<Vec<_>>())
        .unwrap_or_default();
    top_level.sort_unstable();
    let top_level_keys: String = top_level.into_iter().take(30).collect::<Vec<_>>().join(",");
    let bytes = body.map_or("-".to_owned(), |body| body.len().to_string());
    tracing::info!(
        path,
        attempt = attempt + 1,
        max_retries,
        http = 200u16,
        duration_ms = started.elapsed().as_millis() as u64,
        bytes = %bytes,
        api_status = int_or_zero(raw.and_then(|object| object.get("status_code"))),
        status_msg = %status_msg,
        item_key = %item_key,
        item_count = %item_count,
        has_more = int_or_zero(raw.and_then(|object| object.get("has_more"))) != 0,
        cursor,
        login_tip,
        verify_page,
        top_level_keys = %top_level_keys,
        "Douyin API response"
    );
}

// ---------------------------------------------------------------------------
// Live-room normalization and the SSR fallback
// ---------------------------------------------------------------------------

/// One live room's normalized shape (the reference's `{room, user, raw}`).
#[derive(Debug, Clone)]
pub struct LiveRoomInfo {
    /// The room object.
    pub room: Value,
    /// The room owner (`data.user`, falling back to `room.owner`).
    pub user: Value,
    /// The raw response.
    pub raw: Value,
}

/// The reference's `_normalize_live_room_response`: the room sits under
/// `data.room`, a `data.data` list's first entry, or the root's own `room`.
fn normalize_live_room_response(raw: &Value) -> Option<LiveRoomInfo> {
    let data = raw
        .get("data")
        .filter(|value| value.is_object())
        .unwrap_or(raw)
        .as_object()?;
    let room = data
        .get("room")
        .filter(|value| value.is_object())
        .cloned()
        .or_else(|| {
            data.get("data")
                .and_then(Value::as_array)
                .and_then(|list| list.first())
                .filter(|value| value.is_object())
                .cloned()
        })
        .or_else(|| raw.get("room").filter(|value| value.is_object()).cloned())?;
    let user = data
        .get("user")
        .filter(|value| value.is_object())
        .cloned()
        .or_else(|| room.get("owner").filter(|value| value.is_object()).cloned())
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    Some(LiveRoomInfo {
        room,
        user,
        raw: raw.clone(),
    })
}

/// The reference's `_find_stream_room`: a work-list walk that only accepts
/// a room whose `owner.web_rid` (or its own, or its direct parent's)
/// matches — the recommendation slots must not false-positive.
fn find_stream_room(value: &Value, web_rid: Option<&str>) -> Option<Value> {
    let mut pending: Vec<(Value, String)> = vec![(value.clone(), String::new())];
    while let Some((current, parent_rid)) = pending.pop() {
        let Value::Object(map) = current else {
            if let Value::Array(list) = current.clone() {
                for child in list {
                    pending.push((child, String::new()));
                }
            }
            continue;
        };
        if map.get("stream_url").is_some_and(Value::is_object) {
            let owner_rid = map
                .get("owner")
                .and_then(Value::as_object)
                .and_then(|owner| owner.get("web_rid"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let own_rid = map
                .get("web_rid")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let identity = if !owner_rid.is_empty() {
                owner_rid.to_owned()
            } else if !own_rid.is_empty() {
                own_rid.to_owned()
            } else {
                parent_rid.clone()
            };
            if web_rid.is_none() || Some(identity.as_str()) == web_rid {
                return Some(Value::Object(map));
            }
        }
        let own_rid = map
            .get("web_rid")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        for (_, child) in map {
            pending.push((child, own_rid.clone()));
        }
    }
    None
}

/// The reference's `_extract_live_room_from_html`: the page's
/// `self.__pace_f.push(…)` flight payloads carry the room JSON; the text
/// pushes rehydrate `$<id>` stream references.
fn extract_live_room_from_html(html: &str, web_rid: Option<&str>) -> Option<LiveRoomInfo> {
    const PUSH: &str = "self.__pace_f.push(";
    // (kind, text) of every parseable push — the reference's regex
    // `<script…>\s*(self\.__pace_f\.push\(.*?\))\s*</script>` with the
    // non-greedy close, hand-rolled.
    let mut pushes: Vec<(Value, String)> = Vec::new();
    let mut scan_from = 0;
    while let Some(position) = html[scan_from..].find(PUSH) {
        let push_start = scan_from + position + PUSH.len();
        // The first `)` whose suffix up to `</script>` is only whitespace
        // — the non-greedy `.*?\)\s*</script>`.
        let mut cursor = push_start;
        let mut close = None;
        while let Some(offset) = html[cursor..].find(')') {
            let close_at = cursor + offset;
            let after = html[close_at + 1..].trim_start();
            if after.starts_with("</script>") {
                close = Some(close_at);
                break;
            }
            cursor = close_at + 1;
        }
        let Some(close) = close else {
            break;
        };
        let inner = &html[push_start..close];
        if let Ok(args) = serde_json::from_str::<Value>(inner) {
            if let Some(list) = args.as_array() {
                if list.len() > 1 {
                    if let Some(text) = list[1].as_str() {
                        pushes.push((list[0].clone(), text.to_owned()));
                    }
                }
            }
        }
        scan_from = close + 1;
    }
    for (_, flight) in &pushes {
        // The flight row shape: `<hex-id>:<json>`.
        let Some((prefix, rest)) = flight.split_once(':') else {
            continue;
        };
        if prefix.is_empty() || !prefix.chars().all(|ch| ch.is_ascii_hexdigit()) {
            continue;
        }
        let Ok(parsed) = serde_json::from_str::<Value>(rest) else {
            continue;
        };
        if let Some(mut room) = find_stream_room(&parsed, web_rid) {
            let stream: String = pushes
                .iter()
                .filter(|(kind, _)| kind.as_i64() == Some(1))
                .map(|(_, text)| text.as_str())
                .collect();
            let rows = flight_text_rows(&stream);
            inline_stream_data(&mut room, &rows);
            let user = room
                .get("owner")
                .filter(|value| value.is_object())
                .cloned()
                .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
            return Some(LiveRoomInfo {
                room,
                user,
                raw: serde_json::json!({"source": "live_page_ssr"}),
            });
        }
    }
    None
}

/// The RSC flight stream's text rows (`{id: body}`) — the reference's
/// `core/live_streams.py::flight_text_rows`: a text row is
/// `id:T<hex-byte-length>,<body>` followed directly by the next row;
/// everything else is skipped to the next newline. The reference slices
/// and advances over *characters* while truncating to *bytes* — the exact
/// quirk is preserved.
fn flight_text_rows(stream: &str) -> HashMap<String, String> {
    let chars: Vec<char> = stream.chars().collect();
    let mut rows: HashMap<String, String> = HashMap::new();
    let mut pos = 0usize;
    while pos < chars.len() {
        if let Some((row_id, Some(size), end)) = match_flight_row(&chars, pos) {
            let slice: String = chars[end..(end + size).min(chars.len())].iter().collect();
            let mut bytes = slice.into_bytes();
            bytes.truncate(size);
            let text = String::from_utf8_lossy(&bytes).into_owned();
            let advance = text.chars().count();
            rows.insert(row_id, text);
            pos = end + advance;
            continue;
        }
        let Some(newline) = (pos..chars.len()).find(|&index| chars[index] == '\n') else {
            break;
        };
        pos = newline + 1;
    }
    rows
}

/// Matches `([0-9a-fA-F]+):(?:T([0-9a-fA-F]+),)?` at `pos` — returns
/// `(id, Some(byte-length), end)` for a text row and `(id, None, end)`
/// for any other row prefix.
fn match_flight_row(chars: &[char], pos: usize) -> Option<(String, Option<usize>, usize)> {
    let mut index = pos;
    let mut id = String::new();
    while index < chars.len() && chars[index].is_ascii_hexdigit() {
        id.push(chars[index]);
        index += 1;
    }
    if id.is_empty() || index >= chars.len() || chars[index] != ':' {
        return None;
    }
    index += 1;
    let mut size = None;
    if index < chars.len() && chars[index] == 'T' {
        let mut cursor = index + 1;
        let mut size_hex = String::new();
        while cursor < chars.len() && chars[cursor].is_ascii_hexdigit() {
            size_hex.push(chars[cursor]);
            cursor += 1;
        }
        if !size_hex.is_empty() && cursor < chars.len() && chars[cursor] == ',' {
            size = Some(usize::from_str_radix(&size_hex, 16).ok()?);
            index = cursor + 1;
        }
    }
    Some((id, size, index))
}

/// Rehydrates a `$<id>` stream reference with the flight text rows — the
/// reference's `inline_stream_data` (the original-quality tier needs the
/// inlined stream data).
fn inline_stream_data(room: &mut Value, rows: &HashMap<String, String>) {
    let Some(stream) = room.get_mut("stream_url").filter(|value| value.is_object()) else {
        return;
    };
    let Some(sdk) = stream
        .get_mut("live_core_sdk_data")
        .filter(|value| value.is_object())
    else {
        return;
    };
    let Some(pull) = sdk.get_mut("pull_data").filter(|value| value.is_object()) else {
        return;
    };
    let reference = match pull.get("stream_data").and_then(Value::as_str) {
        Some(reference) => reference,
        None => return,
    };
    if let Some(id) = reference.strip_prefix('$') {
        if let Some(text) = rows.get(id) {
            pull["stream_data"] = Value::String(text.clone());
        }
    }
}

/// The replay-entry candidates — the reference's `_live_replay_candidates`
/// (every known nesting of the replay lists).
fn live_replay_candidates(data: Option<&Value>) -> Vec<Value> {
    fn add_item(candidates: &mut Vec<Value>, item: Option<&Value>) {
        if let Some(item) = item.filter(|item| item.is_object()) {
            candidates.push(item.clone());
        }
    }
    fn add_list(candidates: &mut Vec<Value>, items: Option<&Value>) {
        if let Some(list) = items.and_then(Value::as_array) {
            for item in list {
                add_item(candidates, Some(item));
            }
        }
    }
    let mut candidates: Vec<Value> = Vec::new();
    let Some(data) = data.filter(|data| data.is_object()) else {
        return candidates;
    };
    for key in ["replay", "replay_info", "current_replay"] {
        add_item(&mut candidates, data.get(key));
    }
    for key in ["info_list", "replay_list", "replays"] {
        add_list(&mut candidates, data.get(key));
    }
    if let Some(groups) = data.get("all_replay").and_then(Value::as_array) {
        for group in groups {
            let Some(group) = group.as_object() else {
                continue;
            };
            for key in ["info_list", "replay_list", "replays"] {
                add_list(&mut candidates, group.get(key));
            }
        }
    }
    if data.get("video_info").is_some() {
        add_item(&mut candidates, Some(data));
    }
    candidates
}

/// Whether one candidate matches the requested episode/replay — the
/// reference's `_live_replay_matches`.
fn live_replay_matches(item: &Value, episode_id: &str, replay_id: Option<&str>) -> bool {
    let text_of = |keys: &[&str]| -> String {
        for key in keys {
            match item.get(*key) {
                Some(value) if json_truthy(value) => {
                    return match value {
                        Value::String(text) => text.clone(),
                        other => other.to_string(),
                    }
                }
                _ => continue,
            }
        }
        String::new()
    };
    if replay_id.is_some() {
        return text_of(&["replay_id", "id", "replay_id_str"]) == replay_id.unwrap_or_default();
    }
    let matched = text_of(&["episode_id_str", "episode_id"]);
    matched == episode_id
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No compiled-in salt fallback: the default (empty) config must fail
    /// construction loudly — never silently sign with a built-in value.
    #[test]
    fn construction_fails_loudly_on_missing_salts() {
        let err = match DouyinApiClient::new(ClientConfig::default()) {
            Err(err) => err,
            Ok(_) => panic!("an empty abogus_salt must fail construction"),
        };
        let reason = match err {
            ApiClientError::ClientBuild { reason } => reason,
            other => panic!("expected ClientBuild, got {other:?}"),
        };
        assert!(
            reason.contains("abogus_salt"),
            "named the missing salt: {reason}"
        );
        assert!(
            reason.contains("sign_config.toml"),
            "points at the injection source: {reason}"
        );
        // The secsdk salt fails identically once the abogus salt is there.
        let config = ClientConfig {
            abogus_salt: "cus".to_owned(),
            ..ClientConfig::default()
        };
        let err = match DouyinApiClient::new(config) {
            Err(err) => err,
            Ok(_) => panic!("an empty secsdk_salt must fail construction"),
        };
        assert!(
            matches!(err, ApiClientError::ClientBuild { ref reason } if reason
                .contains("secsdk_salt")),
            "got {err:?}"
        );
    }

    // -- urlencode / upsert parity ------------------------------------------

    /// `quote_plus(safe="")`: alphanumerics and `_.-~` pass, space becomes
    /// `+`, everything else is uppercase `%XX` over UTF-8 bytes — the exact
    /// Python `urlencode` behavior the reference signs.
    #[test]
    fn urlencode_matches_pythons_quote_plus() {
        let pairs = vec![
            ("a".to_owned(), "b c".to_owned()),
            ("kw".to_owned(), "拾光".to_owned()),
            ("x".to_owned(), "a/b?c=d&e".to_owned()),
            ("t".to_owned(), "1~2*3".to_owned()),
        ];
        // Expected computed with Python 3.13:
        //   urlencode([("a","b c"),("kw","拾光"),("x","a/b?c=d&e"),("t","1~2*3")])
        // (`~` is in quote's always-safe set since Python 3.7 — never
        // percent-encoded, unlike `*`).
        assert_eq!(
            urlencode(&pairs),
            "a=b+c&kw=%E6%8B%BE%E5%85%89&x=a%2Fb%3Fc%3Dd%26e&t=1~2%2A3"
        );
        assert_eq!(urlencode(&[]), "");
    }

    /// `dict.update` semantics: an existing key keeps its position, a new
    /// key appends (the reference's param ordering is exactly this).
    #[test]
    fn upsert_keeps_position_for_existing_keys() {
        let mut params = vec![
            ("a".to_owned(), "1".to_owned()),
            ("b".to_owned(), "2".to_owned()),
        ];
        upsert(
            &mut params,
            vec![
                ("b".to_owned(), "B".to_owned()),
                ("c".to_owned(), "3".to_owned()),
            ],
        );
        assert_eq!(
            params,
            vec![
                ("a".to_owned(), "1".to_owned()),
                ("b".to_owned(), "B".to_owned()),
                ("c".to_owned(), "3".to_owned()),
            ]
        );
    }

    // -- Cookie jar -----------------------------------------------------------

    #[test]
    fn cookie_jar_sanitizes_names_and_trims_values() {
        let jar = CookieJar::default();
        jar.set("good", "  value  ");
        jar.set(" bad name ", "x"); // invalid name (space after trim)
        jar.set("a,b", "x"); // separator
        jar.set("", "x");
        jar.set("trailing", "");
        assert_eq!(jar.get("good").as_deref(), Some("value"));
        assert_eq!(jar.get(" bad name "), None);
        assert_eq!(jar.get("a,b"), None);
        assert_eq!(jar.get("trailing").as_deref(), Some(""));
        let header = jar.header_value();
        assert_eq!(header, "good=value; trailing=");
    }

    #[test]
    fn cookie_jar_last_write_wins() {
        let jar = CookieJar::default();
        jar.set("k", "first");
        jar.set("k", "second");
        assert_eq!(jar.get("k").as_deref(), Some("second"));
    }

    /// The reference's `parse_cookie_header`: split on `;`, keep valid
    /// name=value pairs, values trimmed.
    #[test]
    fn cookie_jar_parses_a_raw_header() {
        let jar =
            CookieJar::from_header("msToken=abc; s_v_web_id=verify_x; broken; UIFID_TEMP = u1 ");
        assert_eq!(jar.get("msToken").as_deref(), Some("abc"));
        assert_eq!(jar.get("s_v_web_id").as_deref(), Some("verify_x"));
        assert_eq!(jar.get("UIFID_TEMP").as_deref(), Some("u1"));
        assert_eq!(jar.get("broken"), None);
    }

    // -- JSON coercion helpers --------------------------------------------------

    #[test]
    fn json_truthy_matches_python() {
        assert!(json_truthy(&serde_json::json!(1)));
        assert!(json_truthy(&serde_json::json!(-1)));
        assert!(!json_truthy(&serde_json::json!(0)));
        assert!(json_truthy(&serde_json::json!("x")));
        assert!(!json_truthy(&serde_json::json!("")));
        assert!(json_truthy(&serde_json::json!([1])));
        assert!(!json_truthy(&serde_json::json!([])));
        assert!(json_truthy(&serde_json::json!({"a": 1})));
        assert!(!json_truthy(&serde_json::json!({})));
        assert!(!json_truthy(&Value::Null));
        assert!(json_truthy(&serde_json::json!(true)));
        assert!(!json_truthy(&serde_json::json!(false)));
        assert!(!json_truthy(&serde_json::json!(0.0)));
    }

    #[test]
    fn int_or_zero_coerces_like_the_reference() {
        assert_eq!(int_or_zero(Some(&serde_json::json!(42))), 42);
        assert_eq!(int_or_zero(Some(&serde_json::json!("42"))), 42);
        assert_eq!(int_or_zero(Some(&serde_json::json!(true))), 1);
        assert_eq!(int_or_zero(None), 0);
        assert_eq!(int_or_zero(Some(&Value::Null)), 0);
        assert_eq!(int_or_zero(Some(&serde_json::json!([]))), 0);
        assert_eq!(int_or_zero(Some(&serde_json::json!("not-a-number"))), 0);
    }

    // -- Login / Argus probes -------------------------------------------------

    #[test]
    fn login_required_matches_by_code_or_message() {
        assert!(is_login_required(&serde_json::json!({"status_code": 2483})));
        assert!(is_login_required(
            &serde_json::json!({"status_code": 8, "status_msg": "请先登录后再操作"})
        ));
        assert!(is_login_required(
            &serde_json::json!({"status_msg": "用户未登录"})
        ));
        // The bare code 8 without a login message is a generic error — not
        // a login rejection.
        assert!(!is_login_required(&serde_json::json!({"status_code": 8})));
        assert!(!is_login_required(&serde_json::json!({"status_code": 0})));
        assert!(!is_login_required(&serde_json::json!({})));
    }

    #[test]
    fn argus_rejection_needs_the_403_and_the_marker() {
        assert!(is_argus_rejection(
            403,
            "Blocked by ArgusSecurityPlugin Uifid Not Found"
        ));
        assert!(!is_argus_rejection(403, "rate limited"));
        assert!(!is_argus_rejection(429, "Blocked by ArgusSecurityPlugin"));
    }

    // -- Normalized pages ------------------------------------------------------

    #[test]
    fn normalize_picks_the_first_list_candidate() {
        let raw = serde_json::json!({"status_code": 0, "has_more": 1, "max_cursor": 99, "items": [{"id": 1}], "aweme_list": [{"id": 2}]});
        let page = PagedResponse::normalize(&raw, &[]);
        assert_eq!(page.items.len(), 1);
        assert_eq!(page.items[0]["id"], 1);
        assert!(page.has_more);
        assert_eq!(page.max_cursor, 99);
        assert!(!page.items_missing);
    }

    #[test]
    fn normalize_marks_null_candidates_as_items_missing() {
        let raw = serde_json::json!({"status_code": 0, "aweme_list": null});
        let page = PagedResponse::normalize(&raw, &["aweme_list"]);
        assert!(page.items_missing);
        assert!(page.items.is_empty());
        // An explicit null in one candidate with a later list present still
        // resolves to the list (the reference keeps scanning).
        let raw = serde_json::json!({"status_code": 0, "aweme_list": null, "mix_list": [{"m": 1}]});
        let page = PagedResponse::normalize(&raw, &["aweme_list"]);
        assert!(!page.items_missing);
        assert_eq!(page.items.len(), 1);
    }

    #[test]
    fn normalize_falls_back_to_the_cursor_key() {
        let raw = serde_json::json!({"cursor": 7, "has_more": 0});
        let page = PagedResponse::normalize(&raw, &[]);
        assert_eq!(page.max_cursor, 7);
        assert!(!page.has_more);
        // A string cursor coerces.
        let raw = serde_json::json!({"cursor": "7"});
        assert_eq!(PagedResponse::normalize(&raw, &[]).max_cursor, 7);
    }

    #[test]
    fn unavailable_pages_carry_a_non_empty_raw() {
        let page = PagedResponse::unavailable(&["aweme_list"]);
        assert!(!page_request_failed(&page), "unavailable is not a failure");
        assert!(!page.raw_is_empty(), "the raw probe must stay quiet");
        assert!(page.items.is_empty());
        assert!(!page.has_more);
    }

    #[test]
    fn page_request_failed_reads_empty_raw_and_status() {
        let empty_raw = serde_json::json!({});
        assert!(page_request_failed(&PagedResponse::normalize(
            &empty_raw,
            &[]
        )));
        let bad_status = serde_json::json!({"status_code": 8});
        assert!(page_request_failed(&PagedResponse::normalize(
            &bad_status,
            &[]
        )));
        let healthy = serde_json::json!({"status_code": 0, "aweme_list": []});
        assert!(!page_request_failed(&PagedResponse::normalize(
            &healthy,
            &["aweme_list"]
        )));
    }

    // -- Log hygiene -------------------------------------------------------------

    #[test]
    fn safe_log_url_keeps_routing_and_drops_values() {
        assert_eq!(
            safe_log_url(
                "https://www.douyin.com/aweme/v1/web/aweme/detail/?aid=6383&msToken=secret&b=2"
            ),
            "https://www.douyin.com/aweme/v1/web/aweme/detail/?[query_keys=aid,b,msToken]"
        );
        assert_eq!(
            safe_log_url("https://www.douyin.com/user/self?showTab=favorite_collection"),
            "https://www.douyin.com/user/self?[query_keys=showTab]"
        );
        assert_eq!(safe_log_url("not a url at all"), "not a url at all");
    }

    // -- Flight / live helpers -------------------------------------------------

    /// The reference's `flight_text_rows` with the exact byte-truncation
    /// quirk: `id:T<hex>,<body>` rows, everything else skipped to the next
    /// newline; the slice is char-counted but byte-truncated.
    #[test]
    fn flight_text_rows_extracts_text_rows() {
        let stream = "0001:T4,abcd\n0002:{\"json\":1}\n0003:T6,中文x\n";
        let rows = flight_text_rows(stream);
        assert_eq!(rows.get("0001").map(String::as_str), Some("abcd"));
        assert!(!rows.contains_key("0002"));
        // The 3-char CJK+ascii body is 7 UTF-8 bytes; size 6 truncates the
        // last byte and the lossy decode drops the partial character.
        assert_eq!(rows.get("0003").map(String::as_str), Some("中文"));
    }

    #[test]
    fn find_stream_room_matches_the_owner_identity() {
        let room = serde_json::json!({
            "stream_url": {"flv": "http://x/live"},
            "owner": {"web_rid": "rid-1"}
        });
        let value = serde_json::json!({"roomInfo": {"room": room, "web_rid": "rid-1"}});
        let found = find_stream_room(&value, Some("rid-1")).expect("identity matches");
        assert!(found.get("stream_url").is_some());
        assert!(find_stream_room(&value, Some("other")).is_none());
        assert!(find_stream_room(&value, None).is_some());
    }

    /// The SSR flight push extraction: `self.__pace_f.push([1,"…"])` calls
    /// inside script tags, non-matching pushes skipped, the room found from
    /// the flight JSON, and the `$<id>` stream reference rehydrated from the
    /// text pushes (the push argument embeds the row as a JSON string — its
    /// inner quotes arrive escaped, exactly like the real page).
    #[test]
    fn extract_live_room_from_html_walks_the_flight_pushes() {
        let flight = "0001:{\"room\":{\"stream_url\":{\"live_core_sdk_data\":{\"pull_data\":{\"stream_data\":\"$0002\"}}}}}";
        let body = "{\"origin\":{\"main\":{\"flv\":\"u1\"}}}";
        assert_eq!(body.len(), 32, "T20 hex = 32 bytes");
        let text_row = format!("0002:T20,{body}");
        let text_arg = serde_json::to_string(text_row.as_str()).expect("text row encodes");
        let flight_arg = serde_json::to_string(flight).expect("flight row encodes");
        let html = format!(
            "<html><script>self.__pace_f.push([0,\"0001:x\"])</script>\n\
             <script>self.__pace_f.push([1,{text_arg}])</script>\n\
             <script>self.__pace_f.push([1,{flight_arg}])</script></html>"
        );
        let info = extract_live_room_from_html(&html, None).expect("the room extracts");
        let stream_data = info
            .room
            .get("stream_url")
            .and_then(|s| s.get("live_core_sdk_data"))
            .and_then(|s| s.get("pull_data"))
            .and_then(|p| p.get("stream_data"))
            .and_then(Value::as_str)
            .expect("the reference rehydrated");
        assert_eq!(stream_data, body);
        assert_eq!(info.raw["source"], "live_page_ssr");
    }

    // -- Series/mix merge helpers ------------------------------------------------

    #[test]
    fn series_entries_reshape_into_mix_form() {
        let entry = serde_json::json!({
            "series_id": 1234567890123456789i64,
            "series_name": "合集名",
            "stats": {"episode_count": 3},
            "author": {"nickname": "作者"}
        });
        let mix = series_entry_as_mix(&entry);
        assert_eq!(mix["mix_id"], "1234567890123456789");
        assert_eq!(mix["mix_name"], "合集名");
        assert_eq!(mix["statis"]["episode_count"], 3);
        assert_eq!(mix["author"]["nickname"], "作者");
        // Missing fields fold to the reference's `or` defaults.
        let empty = series_entry_as_mix(&serde_json::json!({"series_id": "1"}));
        assert_eq!(empty["mix_name"], "");
        assert_eq!(empty["statis"], serde_json::json!({}));
    }

    #[test]
    fn merge_dedupes_by_mix_id_and_keeps_items_missing_false() {
        let mut page = PagedResponse::normalize(
            &serde_json::json!({"mix_infos": [{"mix_info": {"mix_id": "a"}}, {"mix_id": "b"}]}),
            &["mix_infos"],
        );
        let series = vec![
            serde_json::json!({"mix_id": "b", "x": 2}),
            serde_json::json!({"mix_id": "c"}),
        ];
        page = merge_series_into_page(page, &series);
        assert_eq!(page.items.len(), 3);
        assert!(!page.items_missing);
        assert!(page.items.iter().any(|item| item["mix_id"] == "c"));
        assert_eq!(
            page.items
                .iter()
                .filter(|item| item["mix_id"] == "b")
                .count(),
            1
        );
    }

    #[test]
    fn replay_candidates_collect_every_known_nesting() {
        let data = serde_json::json!({
            "replay": {"replay_id": "r1"},
            "info_list": [{"replay_id": "r2"}, "not-an-object"],
            "all_replay": [{"info_list": [{"replay_id": "r3"}]}],
            "video_info": {"replay_id": "r4"}
        });
        let candidates = live_replay_candidates(Some(&data));
        assert_eq!(candidates.len(), 4);
        assert!(live_replay_matches(&candidates[0], "e", Some("r1")));
        assert!(live_replay_matches(&candidates[2], "e", Some("r3")));
        let episode = serde_json::json!({"episode_id_str": "ep-9"});
        assert!(live_replay_matches(&episode, "ep-9", None));
    }

    /// The uifid cookie preference order (`UIFID_TEMP` before `UIFID`) is
    /// pinned by the sign module's own tests; the client routes its jar
    /// through the same lookup — pin the routing here.
    #[test]
    fn uifid_helper_routes_the_jar_through_the_sign_lookup() {
        let jar = CookieJar::from_header("UIFID=plain; UIFID_TEMP=temp; msToken=x");
        assert_eq!(jar.uifid(), "temp");
        let jar = CookieJar::from_header("UIFID=plain");
        assert_eq!(jar.uifid(), "plain");
        let jar = CookieJar::from_header("msToken=x");
        assert_eq!(jar.uifid(), "");
    }
}
