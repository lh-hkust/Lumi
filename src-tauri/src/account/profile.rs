//! The account nickname resolution lane (T U.10 / trial feedback #4):
//! the landed login's one-shot profile read — the account's default
//! label comes from the platform nickname instead of a bare
//! `"douyin"`.
//!
//! # The endpoint (the probe lane's, mirrored)
//!
//! `https://www.douyin.com/aweme/v1/web/im/user/info/` — the probe
//! lane's own route (`account::probe`), mirrored here. The request
//! shape is **copied from that lane**, not invented: one unsigned GET
//! carrying the web chain's [`WEB_HEADERS`] block plus the session's
//! cookie header, answered by the shared login-required rule
//! (`meta::is_login_required`, single source). The listing walks'
//! own-identity resolution used to be this route's third consumer —
//! T4 (commit 8aa5e90) migrated it onto the `douyin-api` crate's
//! `profile/self` lane (the reference's signed route, whose answer
//! actually carries the `sec_uid`), so this module and the probe are
//! the route's two remaining consumers.
//!
//! Why a sibling module here and not a call into `list.rs`: that
//! resolver now walks the crate lane (engine-side, signed), while the
//! landing lane holds the account-side [`KeyCookies`]; the account
//! context's own precedent for calling this endpoint with key cookies
//! is `account::probe` (the paste and maintenance lanes'
//! `SessionProbe`). So this module mirrors the probe lane's *request
//! shape* exactly — endpoint, headers, cookie injection, unsigned
//! send, classification — and keeps the legacy dual-path field parse
//! (`data.user.<field>` then `data.<field>`) the route's three
//! consumers once shared.
//!
//! # The answer's contract
//!
//! [`NicknameResolver::nickname`] answers `Option<String>`:
//! `Some(trimmed non-empty nickname)` on a 200 JSON body that carries
//! one, `None` on everything else (non-200, non-JSON, a
//! login-required body, a missing or empty nickname — the shape
//! drifts are the caller's degrade signal, never an error to
//! propagate). **ASSUMPTION** (this module's own ledger, the probe
//! lane's caliber): the route answers the logged-in user's
//! nickname at `data.user.nickname` (fallback `data.nickname`); the
//! live route is the L5 smoke's to verify. A nickname that fails to
//! resolve is never
//! a login failure: the landing degrades the label to the platform
//! default and the login lands regardless (the task's hard rule).
//!
//! # The follow-up (the route's residual, tracked)
//!
//! The probe and nickname lanes remain on `im/user/info` with the
//! probe caliber (a 200 JSON non-login answer is enough — the body's
//! fields are whatever they are), while the listing walks now resolve
//! through the crate's `profile/self` lane. Migrating these two
//! account-side consumers onto the same `profile/self` shape (one
//! route, one caliber, signed) is follow-up work, registered here the
//! same way `list.rs` registers its author/variant-lane follow-ups.
//!
//! # The budget
//!
//! The production client is probe-shaped (connect 5s / total 10s —
//! see [`probe::DouyinSessionProbe`]); the landing lane additionally
//! wraps the call in a short `tokio::time::timeout` so even a
//! pathologically slow answer cannot stall the landing (see
//! `login::NICKNAME_BUDGET`). A resolution that misses the budget
//! logs key names only and degrades — INV-ACC-01: the cookie values
//! ride the request (the one sanctioned egress) and never a log
//! line.
//!
//! # The dev/test lanes
//!
//! [`DouyinNicknameResolver::with_endpoint`] points the resolver at
//! an explicit URL — the automated suites' loopback mock (the
//! `account_paste` probe-harness pattern) and the dev lane's mock
//! user-info route (`LUMICATCH_PROFILE_URL`, honored in debug builds
//! the way the probe honors `LUMICATCH_PROBE_URL` — `LUMICATCH_
//! MOCK_LOGIN=1` wires it to the mock login page's sibling route;
//! see `mock_login`).

use async_trait::async_trait;
use url::Url;

use crate::account::cookies::KeyCookies;
use crate::platform::douyin::meta::WEB_HEADERS;

/// The user-info route the nickname read rides — the probe lane's own
/// endpoint constant (`probe.rs`'s `PROBE_ENDPOINT`), mirrored: one
/// route, two remaining consumers, one request shape (the listing
/// walks' resolve lane moved to the crate's `profile/self`, T4).
const PROFILE_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/im/user/info/";

/// The nickname resolution seam (T U.10): one user-info round-trip
/// carrying the landed session's key cookies, answering the account's
/// display nickname — the default label a fresh landing stores.
#[async_trait]
pub trait NicknameResolver: Send + Sync {
    /// Resolves the platform nickname for a just-landed cookie set.
    /// `None` on any miss (the degrade path — never an error).
    async fn nickname(&self, cookies: &KeyCookies) -> Option<String>;
}

/// The douyin nickname resolver: the production implementation over
/// the constant user-info route (or a dev/test-injected one).
pub struct DouyinNicknameResolver {
    client: reqwest::Client,
    endpoint: Url,
}

impl DouyinNicknameResolver {
    /// The production resolver: the constant douyin user-info route.
    ///
    /// Debug builds honor `LUMICATCH_PROFILE_URL` (the dev lane's
    /// loopback mock — `LUMICATCH_MOCK_LOGIN=1` serves a mock
    /// user-info answer there); release builds always use the constant
    /// endpoint.
    pub fn new() -> Self {
        #[cfg(debug_assertions)]
        if let Ok(url) = std::env::var("LUMICATCH_PROFILE_URL") {
            if let Ok(endpoint) = Url::parse(&url) {
                return Self::with_endpoint(endpoint);
            }
        }
        let endpoint = Url::parse(PROFILE_ENDPOINT).expect("the constant profile endpoint parses");
        Self {
            client: crate::account::probe::probe_client(false),
            endpoint,
        }
    }

    /// The resolver over an explicit endpoint — the automated suites'
    /// loopback mock and the dev lane's `LUMICATCH_PROFILE_URL` route.
    /// The client is loopback-shaped (`no_proxy()`): this lane points
    /// at a local listener, and a machine proxy must never sit between
    /// the app and its own loopback (the tests/common rule).
    pub fn with_endpoint(endpoint: Url) -> Self {
        Self {
            client: crate::account::probe::probe_client(true),
            endpoint,
        }
    }
}

impl Default for DouyinNicknameResolver {
    fn default() -> Self {
        Self::new()
    }
}

/// The nickname read off one user-info answer body — the legacy
/// dual-path parse the route's three consumers once shared, one field
/// over the probe's: the nested `data.user.nickname` first, the flat
/// `data.nickname` fallback second; trimmed, and only a non-empty
/// answer counts (a whitespace-only nickname is a miss, not a label).
fn parse_nickname(body: &serde_json::Value) -> Option<String> {
    body["data"]["user"]["nickname"]
        .as_str()
        .or_else(|| body["data"]["nickname"].as_str())
        .map(str::trim)
        .filter(|nickname| !nickname.is_empty())
        .map(str::to_owned)
}

#[async_trait]
impl NicknameResolver for DouyinNicknameResolver {
    async fn nickname(&self, cookies: &KeyCookies) -> Option<String> {
        // The probe lane's request shape, mirrored: WEB_HEADERS, the
        // cookie header, unsigned. The cookie values' single
        // sanctioned egress is this request — never a log line
        // (INV-ACC-01).
        let mut request = self.client.get(self.endpoint.clone());
        for (name, value) in WEB_HEADERS {
            request = request.header(name, value);
        }
        request = request.header("Cookie", cookies.to_cookie_header());
        // A transport failure is a miss (the degrade path), logged as
        // the reqwest cause — which carries the URL and the transport
        // reason, never the request headers (INV-ACC-01).
        let response = match request.send().await {
            Ok(response) => response,
            Err(error) => {
                tracing::debug!("the nickname resolution transport failed: {error}");
                return None;
            }
        };
        if response.status().as_u16() != 200 {
            tracing::debug!(
                status = response.status().as_u16(),
                host = %self.endpoint.host_str().unwrap_or(""),
                "the nickname resolution answered a non-200 status"
            );
            return None;
        }
        let body: serde_json::Value = match response.json().await {
            Ok(body) => body,
            Err(_) => {
                tracing::debug!("the nickname resolution answer was not JSON");
                return None;
            }
        };
        if crate::platform::douyin::meta::is_login_required(&body) {
            // The login-gated rule the whole user-info lane shares: a
            // login-required answer is a session verdict, not a
            // nickname — degrade.
            tracing::debug!("the nickname resolution answered login-required");
            return None;
        }
        // The legacy dual-path parse, one field over: the nested user
        // object first, the flat fallback second (the ASSUMPTION the
        // module docs flag — L5 verifies the live route).
        let nickname = parse_nickname(&body);
        if nickname.is_none() {
            tracing::debug!("the nickname resolution answer carried no nickname");
        }
        // The verdict only — no body echo (it carries the user's
        // identity), no cookie material.
        tracing::debug!(
            resolved = nickname.is_some(),
            "nickname resolution classified"
        );
        nickname
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The production endpoint is the probe lane's user-info route,
    /// mirrored — one route, not a new request face (the `my_*` walks
    /// moved to the crate's `profile/self` lane, T4).
    #[test]
    fn the_production_endpoint_is_the_shared_user_info_route() {
        assert_eq!(
            PROFILE_ENDPOINT,
            "https://www.douyin.com/aweme/v1/web/im/user/info/"
        );
        let resolver = DouyinNicknameResolver::new();
        assert_eq!(resolver.endpoint.as_str(), PROFILE_ENDPOINT);
    }

    /// The dual-path nickname parse, table-driven over the answer
    /// shapes the lane can meet — the legacy dual-path parse, one
    /// field over the probe's (the fallback path `data.nickname`
    /// included).
    #[test]
    fn the_nickname_parse_reads_both_documented_paths() {
        let parse = |body: serde_json::Value| parse_nickname(&body);
        // The nested user object (the shape the legacy parse keys on).
        assert_eq!(
            parse(serde_json::json!({
                "status_code": 0,
                "data": {"user": {"sec_uid": "MS4wLjAB", "nickname": "拾光用户"}}
            })),
            Some("拾光用户".to_owned())
        );
        // The flat fallback path.
        assert_eq!(
            parse(serde_json::json!({
                "status_code": 0,
                "data": {"nickname": "扁平用户"}
            })),
            Some("扁平用户".to_owned())
        );
        // Whitespace trims; empty degrades.
        assert_eq!(
            parse(serde_json::json!({"data": {"user": {"nickname": "  边角  "}}})),
            Some("边角".to_owned())
        );
        assert_eq!(
            parse(serde_json::json!({"data": {"user": {"nickname": "   "}}})),
            None
        );
        // Missing field / null / wrong type: degrade, never panic.
        assert_eq!(parse(serde_json::json!({"data": {"user": {}}})), None);
        assert_eq!(
            parse(serde_json::json!({"data": {"user": {"nickname": 42}}})),
            None
        );
    }
}
