//! The session validation probe (T 3.2 / FR-AC-02; ACC-01's detection
//! endpoint): a lightweight, login-gated platform request that answers
//! whether a cookie set still authenticates.
//!
//! Two consumers share this seam:
//!
//! * the **paste-Cookie flow** (`paste`) — validation *before* the
//!   first store (FR-AC-02: 验证失败不入库, the refusal carries the
//!   specific reason);
//! * the **maintenance lane** (T 3.3, ACC-01) — the same probe drives
//!   the before-use and daily-inspection checks that flip `active →
//!   expired`.
//!
//! # The douyin endpoint (ASSUMPTION)
//!
//! `https://www.douyin.com/aweme/v1/web/im/user/info/` — a light,
//! login-gated web API route. **ASSUMPTION**: the reference client has
//! no dedicated session-probe endpoint (its login state is the cookie
//! presence rule `cookies` mirrors), so this route is our choice; the
//! contract T 3.2 pins is only *how a verdict is classified* — a 200
//! JSON body the douyin web API's own login-required rule
//! (`platform::douyin::meta::is_login_required`: `status_code` 2483 or
//! the 请先登录 / 用户未登录 markers) reads as "invalid session", any
//! other 200 JSON body as "valid". Real-chain verification is the L5
//! smoke (the delivery workflow's rule: acceptance never depends on a
//! live platform answer).
//!
//! Debug builds honor `LUMICATCH_PROBE_URL` (the dev lane's loopback
//! mock — `cdp-t32-shot.mjs`'s paste-walk drives the dialog through
//! it); release builds always use the constant endpoint.
//!
//! INV-ACC-01 discipline: the cookie header is attached to the
//! request — the one sanctioned use of the values — and never logged;
//! the probe's log lines carry the verdict and the endpoint's host,
//! nothing else.

use async_trait::async_trait;
use url::Url;

use crate::account::cookies::KeyCookies;

/// The douyin probe endpoint (see the module docs' ASSUMPTION note).
const PROBE_ENDPOINT: &str = "https://www.douyin.com/aweme/v1/web/im/user/info/";

/// One probe's verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeOutcome {
    /// The cookie set authenticates: the platform answered as a
    /// logged-in caller.
    Valid,
    /// The platform answered "login required" — the session is
    /// invalid or expired (验证失败, the specific refusal).
    LoginRequired,
}

/// Why a probe could not classify the session — *unverifiable*, never
/// "invalid": an unreachable platform must not delete a login.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ProbeError {
    /// The transport failed (connect, timeout, read) — retryable.
    #[error("the session probe request failed: {0}")]
    Network(String),
    /// The answer could not be interpreted as a verdict (a non-200
    /// status, or a body that is not the web API's JSON) — the
    /// endpoint contract may have drifted (see the ASSUMPTION note);
    /// retryable, and worth surfacing distinctly from "invalid".
    #[error("the session probe answer was not a verdict (status {status}: {detail})")]
    Unverifiable {
        /// The HTTP status the endpoint answered.
        status: u16,
        /// Why the body could not be classified.
        detail: &'static str,
    },
}

/// The session validation seam (see the module docs): implementations
/// send one lightweight, login-gated request carrying the cookie set
/// and classify the answer.
#[async_trait]
pub trait SessionProbe: Send + Sync {
    /// Probes whether the cookie set still authenticates. The values
    /// ride the request and never a log line (INV-ACC-01).
    async fn probe(&self, cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError>;
}

/// The douyin probe (the production implementation over the constant
/// endpoint, or a dev/test-injected one).
pub struct DouyinSessionProbe {
    client: reqwest::Client,
    endpoint: Url,
}

impl DouyinSessionProbe {
    /// The production probe: the constant douyin endpoint.
    pub fn new() -> Self {
        // The dev lane's mock endpoint (debug builds only — release
        // probes never send cookies anywhere but douyin).
        #[cfg(debug_assertions)]
        if let Ok(url) = std::env::var("LUMICATCH_PROBE_URL") {
            if let Ok(endpoint) = Url::parse(&url) {
                return Self::with_endpoint(endpoint);
            }
        }
        let endpoint = Url::parse(PROBE_ENDPOINT).expect("the constant probe endpoint parses");
        Self {
            client: probe_client(false),
            endpoint,
        }
    }

    /// The probe over an explicit endpoint — the automated suites'
    /// loopback mock and the dev lane's `LUMICATCH_PROBE_URL` route.
    /// The client is loopback-shaped (`no_proxy()`): this lane points
    /// at a local listener, and a machine proxy must never sit between
    /// the app and its own loopback (the tests/common rule).
    pub fn with_endpoint(endpoint: Url) -> Self {
        Self {
            client: probe_client(true),
            endpoint,
        }
    }
}

impl Default for DouyinSessionProbe {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl SessionProbe for DouyinSessionProbe {
    async fn probe(&self, cookies: &KeyCookies) -> Result<ProbeOutcome, ProbeError> {
        // The web chain's headers (the reference client's defaults —
        // the same bytes the signed requests carry) plus the cookie
        // header: the only place the values leave the account context.
        let mut request = self.client.get(self.endpoint.clone());
        for (name, value) in crate::platform::douyin::meta::WEB_HEADERS {
            request = request.header(name, value);
        }
        // The single sanctioned value egress (KeyCookies' own doc):
        // attached to the platform request, never logged.
        request = request.header("Cookie", cookies.to_cookie_header());
        let response = request.send().await.map_err(|error| {
            // The reqwest error string carries the URL and the
            // transport cause — never the request headers.
            ProbeError::Network(error.to_string())
        })?;
        let status = response.status().as_u16();
        if status != 200 {
            // Host only — the endpoint string is fixed and public, but
            // keep the log line minimal by habit.
            tracing::warn!(
                status,
                host = %self.endpoint.host_str().unwrap_or(""),
                "session probe answered a non-200 status"
            );
            return Err(ProbeError::Unverifiable {
                status,
                detail: "the endpoint answered a non-200 status",
            });
        }
        let body: serde_json::Value =
            response
                .json()
                .await
                .map_err(|_| ProbeError::Unverifiable {
                    status: 200,
                    detail: "the 200 body is not the web API's JSON",
                })?;
        // The douyin web API's own login-required rule (single source:
        // the meta module's classifier, the reference's
        // `_is_login_required`).
        let outcome = if crate::platform::douyin::meta::is_login_required(&body) {
            ProbeOutcome::LoginRequired
        } else {
            ProbeOutcome::Valid
        };
        // The verdict only — no body echo (it could carry the user's
        // identity), no cookie material.
        tracing::debug!(?outcome, "session probe classified");
        Ok(outcome)
    }
}

/// The probe's HTTP client: same TLS-provider bootstrap and budgets as
/// the short-link expansion client, but redirects are **followed** —
/// a login-gated API route answering a redirect must land on the
/// classifiable final response, not an opaque 302.
///
/// `pub(crate)`: the nickname resolver (`profile`, T U.10) shares this
/// builder — its user-info round-trip is the same probe-shaped lane
/// (one light login-gated request, probe budgets), so one client
/// bootstrap serves both (the budget alignment is deliberate: the
/// resolver's own 10s total timeout is the nickname budget's first
/// cap).
///
/// `loopback` selects the injected-endpoint lane's client shape
/// (`no_proxy()` — a machine proxy must never sit between the app and
/// its own loopback listener, the tests/common rule); the production
/// client keeps the system proxy settings the platform traffic
/// expects.
pub(crate) fn probe_client(loopback: bool) -> reqwest::Client {
    // reqwest resolves with `rustls-no-provider` here (shared with
    // tauri-plugin-updater — see Cargo.toml), so a process-default
    // crypto provider must exist before the TLS connector builds
    // (the same idempotent bootstrap `expansion_client` performs).
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // rustls 0.23.48 deprecates the ring provider constructor only for
        // lacking post-quantum key exchange; ring itself stays supported.
        // The PQ-capable aws-lc-rs provider would pull aws-lc-sys (cmake)
        // into the build — the exact cost the rustls-no-provider + ring
        // architecture in Cargo.toml exists to avoid (see the rustls pin).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let builder = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(5))
        .timeout(std::time::Duration::from_secs(10));
    let builder = if loopback {
        builder.no_proxy()
    } else {
        builder
    };
    builder.build().expect("the probe client builds")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The production endpoint is the douyin web API route the
    /// ASSUMPTION note documents.
    #[test]
    fn the_production_endpoint_is_the_douyin_route() {
        assert_eq!(
            PROBE_ENDPOINT,
            "https://www.douyin.com/aweme/v1/web/im/user/info/"
        );
        // The constant parses (the constructor's invariant).
        let probe = DouyinSessionProbe::new();
        assert_eq!(probe.endpoint.as_str(), PROBE_ENDPOINT);
    }
}
