//! The `douyin-api` crate lane (T4, the own-listing fix's crate seam):
//! the factory that builds the crate's [`DouyinApiClient`] from the app's
//! own inputs, the bridge adapter that implements the crate's
//! [`PageBridge`] over the app's hidden-window port, and the
//! crate-error → [`AdapterError`] mapping table.
//!
//! # Why a factory (the injection boundary)
//!
//! The crate is **pure-algorithm and configuration-injected**: every
//! rotating value (the ABogus digest salt, the Argus secsdk salt, the
//! mobile App parameters) is a constructor argument, and the crate reads
//! no config file. The app owns the `sign_config.toml` loader
//! ([`super::sign::config`], the salt supplier — T4 §4.5 item 5 keeps it
//! app-side), so this factory is where the app's salts meet the crate's
//! client: [`ApiClientFactory`] carries the loaded [`SignConfig`], the
//! session's cookie header, the call's [`WebRoute`] routing context and
//! the adapter's [`ApiClientHooks`], and answers one configured client
//! per endpoint call.
//!
//! # The routing wiring (the design baseline's item 6)
//!
//! The crate's gated channel has one routing semantic of its own: **a
//! `page_bridge` in the config means the page channel** — the crate never
//! consults a verdict matrix. The app keeps the D1–D5 matrix and the
//! 14-path whitelist authoritative by deciding **whether the client gets
//! a `page_bridge` at all**: [`ApiClientFactory::client_for`] runs the
//! app's [`WebRoute::verdict`] for the endpoint's path first, and only a
//! `Bridge` verdict attaches [`CrateBridgeAdapter`] (the app port,
//! wrapped). Every other verdict — anonymous, owner mismatch, profile
//! logged out, bridge unavailable, and the D4 non-whitelisted paths —
//! constructs the client bridgeless, and the crate's direct websign lane
//! answers, exactly the reference's no-bridge shape.
//!
//! The mid-flight degrade rows (D6/D7 — the window dying or its ladder
//! exhausting mid-request) stay app-side too: the crate surfaces a
//! degrading bridge error as `ApiClientError::Bridge`, and
//! [`ApiClientFactory::call_paged`] catches exactly the degrade family
//! and retries the same call once on a bridgeless client (the direct
//! lane) — the app-bridge lane's own semantics, hoisted above the crate.
//!
//! # The error mapping table (the design baseline's item 7)
//!
//! | crate outcome | app translation |
//! |---|---|
//! | `Err(LoginRequired)` (status_code 2483 / a login-asking `status_msg` / the page channel's NOT_LOGGED_IN) | [`AdapterError::LoginExpired`] — ERR-04, stop the walk, ask for a re-login |
//! | `Err(Bridge { code })`, a degrade-family code (window gone / timeout / page-load failed / not whitelisted / request too large) | retried once on the bridgeless client ([`call_paged`]); a second degrade is the direct lane's own answer |
//! | `Err(Bridge { code })`, any other code | [`AdapterError::SignFailure`] — the bridge lane's terminal answer |
//! | `Err(Sign(..))` / `Err(ClientBuild { .. })` / `Err(UnsupportedMethod)` | [`AdapterError::SignFailure`] — the sign engine's own input failures, ERR-01's retryable bucket |
//! | `Ok(page)` with `page.failure` (the deterministic Argus rejection, 403 + the marker body) | [`AdapterError::SignFailure`] — the strongest signing was rejected; retrying cannot improve it |
//! | `Ok(page)` with a failed request (empty raw / `status_code != 0`) **and** the client's [`DouyinApiClient::last_risk_control_status`] is 429 | [`AdapterError::RateLimited`] — the risk-control exhaustion the crate's 1/2/5 s schedule burned through; the app's TSK-11 ladder and TSK-12 breaker see the same family the pre-fix web lane surfaced |
//! | `Ok(page)` with a failed request, any other shape | [`AdapterError::SignFailure`] — ERR-01's retryable bucket |
//!
//! The interplay with the app's own retry machinery (TSK-11/TSK-12): the
//! crate's schedule (3 attempts, 1/2/5 s) burns the transient tier
//! *inside* one adapter call; what surfaces to the engine is already the
//! post-schedule verdict — a `RateLimited` for a persistent 429 (the
//! engine's backoff/бreaker then treat it exactly like the pre-fix web
//! lane's 429), a `SignFailure` for the empty-payload family, and a
//! `LoginExpired` that never enters a retry loop at all.
//!
//! # The offline hooks ([`ApiClientHooks`])
//!
//! The crate client builds its **own** reqwest transport, so the
//! offline suites cannot reach it through the resolve-onto-mock trick
//! the app-side chains use ([`DouyinAdapter::with_client`]). The hooks
//! are the crate lane's counterpart of that test seam: a base-URL
//! override pointing the crate client at a loopback mock, and shrunk
//! retry delays (production keeps the reference's 1/2/5 s). Both default
//! to `None` — the production client is the reference's shape.

use std::sync::Arc;
use std::time::Duration;

use douyin_api::client::{
    BridgeResult, ClientConfig, CookieSupply, DouyinApiClient, PageBridge as CratePageBridge,
    PagedResponse,
};
use douyin_api::error::ApiClientError;

use super::bridge::{self, BridgeError, BridgeMethod, BridgeRequest};
use super::meta::{WebRoute, WebSendSpec};
use super::sign::config::SignConfig;
use super::url::DESKTOP_USER_AGENT;
use super::PLATFORM;
use crate::platform::contract::AdapterError;

/// The crate-lane hooks the adapter carries (the offline suite's
/// injection point — the `with_client` counterpart for the crate-backed
/// lanes, because the crate client builds its own transport): a base-URL
/// override and shrunk retry delays. Production keeps the defaults
/// (`None`) — the crate's own base URL and the reference's 1/2/5 s
/// schedule.
#[derive(Debug, Clone, Default)]
pub struct ApiClientHooks {
    /// The crate client's web-API base override (loopback mocks in the
    /// offline suites; `None` — the reference's `https://www.douyin.com`).
    pub base_url: Option<String>,
    /// The crate client's retry delays (`None` — the reference's
    /// 1/2/5 s; the offline suites inject a near-zero schedule so the
    /// retry-lane assertions stay fast).
    pub retry_delays: Option<(Duration, Duration, Duration)>,
}

/// The page size every crate-lane listing requests (the reference's
/// following/listcollection count; the server caps it at 20).
pub(super) const PAGE_COUNT: u32 = 20;

/// The app's bridge-port error spelled as the crate's duck-typed bridge
/// code (the crate carries `BridgeError { code, message }`; the app's
/// port is unit-shaped — the code strings are this adapter's own stable
/// spelling, mirroring the engine-side states' upper-case form).
fn crate_bridge_code(error: BridgeError) -> String {
    match error {
        BridgeError::NotLoggedIn => "NOT_LOGGED_IN",
        BridgeError::PageLoadFailed => "PAGE_LOAD_FAILED",
        BridgeError::Timeout => "TIMEOUT",
        BridgeError::RendererGone => "RENDERER_GONE",
        BridgeError::NotWhitelisted => "NOT_WHITELISTED",
        BridgeError::RequestTooLarge => "REQUEST_TOO_LARGE",
        BridgeError::BadResponse => "BAD_RESPONSE",
    }
    .to_owned()
}

/// Whether a crate bridge error is in the app's degrade family (the
/// availability/refusal states whose app-bridge semantics are "walk the
/// direct chain", hoisted above the crate by [`ApiClientFactory::call_paged`]).
fn is_degrading_bridge_error(error: &ApiClientError) -> bool {
    match error {
        ApiClientError::Bridge { code } => matches!(
            code.as_str(),
            "PAGE_LOAD_FAILED"
                | "TIMEOUT"
                | "RENDERER_GONE"
                | "NOT_WHITELISTED"
                | "REQUEST_TOO_LARGE"
        ),
        _ => false,
    }
}

/// The crate-error → adapter-error mapping table (the module doc's
/// table; the deterministic answers only — the degrade family is
/// handled by the caller).
pub(super) fn map_api_client_error(error: ApiClientError) -> AdapterError {
    match &error {
        ApiClientError::LoginRequired(_) => AdapterError::LoginExpired { platform: PLATFORM },
        ApiClientError::Bridge { code } if code == "NOT_LOGGED_IN" => {
            AdapterError::LoginExpired { platform: PLATFORM }
        }
        _ => AdapterError::SignFailure {
            platform: PLATFORM,
            detail: format!("the douyin-api client failed: {error}"),
        },
    }
}

/// The app's bridge port as the crate's [`PageBridge`] (the design
/// baseline's item 6): the request travels the app protocol's own
/// construction point — [`BridgeRequest::new`] strips the SDK-managed
/// params (P6) and [`BridgeRequest::validate`] checks the 14-path
/// whitelist (P4) and the 64 KiB cap (P8) — then drives the hidden
/// window through the app port's `fetch`, and the answer's body text
/// becomes the crate's duck-typed [`BridgeResult`] (a parsed JSON
/// object when the text parses as one, else the raw text — the crate's
/// own ladder then classifies both).
struct CrateBridgeAdapter {
    /// The app's page-bridge port (the hidden-window client).
    port: Arc<dyn bridge::PageBridge>,
}

#[async_trait::async_trait]
impl CratePageBridge for CrateBridgeAdapter {
    async fn fetch(
        &self,
        path: &str,
        params: &[(String, String)],
        method: &str,
        data: Option<&serde_json::Value>,
    ) -> Result<BridgeResult, douyin_api::client::BridgeError> {
        let query: Vec<(&str, &str)> = params
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let form: Vec<(String, String)> = data
            .and_then(serde_json::Value::as_object)
            .map(|object| {
                object
                    .iter()
                    .map(|(key, value)| {
                        (
                            key.clone(),
                            value
                                .as_str()
                                .map(str::to_owned)
                                .unwrap_or_else(|| value.to_string()),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        let form_refs: Vec<(&str, &str)> = form
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let wire_method = if method.eq_ignore_ascii_case("POST") {
            BridgeMethod::Post
        } else {
            BridgeMethod::Get
        };
        let request = BridgeRequest::new(path, wire_method, &query, &form_refs);
        if let Err(refusal) = request.validate() {
            // A refusal here is a routing bug (the verdict matrix only
            // bridges whitelisted paths, and the verdict was checked
            // before this adapter was attached) — surfaced as a bridge
            // error in the degrade family, so the caller's direct retry
            // answers instead of wedging the request.
            let code = crate_bridge_code(refusal);
            return Err(douyin_api::client::BridgeError {
                code,
                message: "the app bridge refused the request".to_owned(),
            });
        }
        match self.port.fetch(request).await {
            Ok(answer) => {
                let body = serde_json::from_str::<serde_json::Value>(&answer.body)
                    .ok()
                    .filter(|value| value.is_object());
                let text = if body.is_some() {
                    String::new()
                } else {
                    answer.body.clone()
                };
                Ok(BridgeResult {
                    http_status: answer.status,
                    body,
                    text,
                })
            }
            Err(error) => Err(douyin_api::client::BridgeError {
                code: crate_bridge_code(error),
                message: "the app bridge port failed the fetch".to_owned(),
            }),
        }
    }
}

/// One paged crate lane the own-listing walks call (which endpoint
/// method the call drives — the call site's own caliber).
pub(super) enum PagedLane<'a> {
    /// `get_user_like` — the own likes (the favorite family keyed by
    /// the account's own sec_uid).
    Likes {
        /// The account's own sec_uid (resolved once per walk).
        sec_uid: &'a str,
    },
    /// `get_user_collection` — the own collections (the form-POST
    /// lane; the account is the session itself, no key).
    Collection,
    /// `get_following_page` — the following walk (time cursor).
    Following {
        /// The account's own sec_uid (resolved once per walk).
        sec_uid: &'a str,
    },
}

impl PagedLane<'_> {
    /// Drives the lane's crate method (the cursor semantics differ per
    /// lane: `max_cursor` for the works lanes, the time cursor
    /// `max_time` for the following walk — the reference's own split).
    async fn call(
        &self,
        client: &DouyinApiClient,
        cursor: i64,
        count: u32,
    ) -> Result<PagedResponse, ApiClientError> {
        match self {
            PagedLane::Likes { sec_uid } => client.get_user_like(sec_uid, cursor, count).await,
            PagedLane::Collection => client.get_user_collection("self", cursor, count).await,
            PagedLane::Following { sec_uid } => {
                client.get_following_page(sec_uid, cursor, count).await
            }
        }
    }
}

/// The per-call factory: the app's inputs (salts, cookies, routing
/// context, hooks) → the crate's configured client. One factory per
/// adapter call; [`Self::client_for`] answers one client per endpoint
/// request (the per-request construction is what keeps
/// [`DouyinApiClient::last_risk_control_status`] a per-request fact).
pub(super) struct ApiClientFactory<'a> {
    config: &'a SignConfig,
    cookie_header: Option<&'a str>,
    route: &'a WebRoute,
    hooks: &'a ApiClientHooks,
}

impl<'a> ApiClientFactory<'a> {
    /// The factory for one adapter call.
    pub(super) fn new(
        config: &'a SignConfig,
        cookie_header: Option<&'a str>,
        route: &'a WebRoute,
        hooks: &'a ApiClientHooks,
    ) -> Self {
        Self {
            config,
            cookie_header,
            route,
            hooks,
        }
    }

    /// Whether the app's routing matrix bridges this endpoint's path
    /// (the verdict face carries the endpoint only — the matrix reads
    /// the path and the session facts, never the query).
    fn verdict_is_bridge(&self, endpoint: &'static str) -> bool {
        self.route.verdict(&WebSendSpec::get(endpoint, Vec::new()))
            == super::bridge::BridgeRoute::Bridge
    }

    /// One configured client for an endpoint call: the app's bridge
    /// port rides along **iff** the app's routing verdict is `Bridge`
    /// for the path (the module doc's wiring — the crate's
    /// "page_bridge present ⇒ page channel" semantic is fed by this
    /// verdict, never consulted on its own; every other verdict keeps
    /// the client bridgeless and the crate's direct websign lane
    /// answers). `bridged` is the verdict's answer — computed by
    /// [`Self::verdict_is_bridge`] for gated lanes, `false` for plain
    /// lanes (`profile/self`, the following walk — paths the 14-path
    /// whitelist never carries, so the page channel never applies).
    pub(super) fn client_for(&self, bridged: bool) -> Result<DouyinApiClient, AdapterError> {
        let page_bridge = if bridged {
            let adapter = CrateBridgeAdapter {
                port: self.route.port().clone(),
            };
            Some(Arc::new(adapter) as Arc<dyn CratePageBridge>)
        } else {
            None
        };
        DouyinApiClient::new(ClientConfig {
            cookies: self
                .cookie_header
                .map(|header| CookieSupply::Header(header.to_owned()))
                .unwrap_or_default(),
            abogus_salt: self.config.douyin.abogus_salt.clone(),
            secsdk_salt: self.config.douyin.secsdk_salt.clone(),
            page_bridge,
            user_agent: Some(DESKTOP_USER_AGENT.to_owned()),
            base_url: self.hooks.base_url.clone(),
            retry_delays: self.hooks.retry_delays,
            ..ClientConfig::default()
        })
        .map_err(|error| AdapterError::SignFailure {
            platform: PLATFORM,
            detail: format!("the douyin-api client failed to build: {error}"),
        })
    }

    /// Runs one paged lane call under the app's routing matrix and
    /// degrade semantics: the client is bridge-attached iff the verdict
    /// is `Bridge`; a bridged call that fails with a degrade-family
    /// bridge error (the window died mid-request) retries the same
    /// lane once on the bridgeless client — the app-bridge lane's own
    /// D6/D7 semantics, hoisted above the crate. Answers the page plus
    /// the client's risk-control exhaustion status (the 429 hint the
    /// caller's RateLimited mapping reads).
    pub(super) async fn call_paged(
        &self,
        endpoint: &'static str,
        lane: PagedLane<'_>,
        cursor: i64,
    ) -> Result<(PagedResponse, Option<u16>), AdapterError> {
        let bridged = self.verdict_is_bridge(endpoint);
        let client = self.client_for(bridged)?;
        match lane.call(&client, cursor, PAGE_COUNT).await {
            Ok(page) => Ok((page, client.last_risk_control_status())),
            Err(error) => {
                if bridged && is_degrading_bridge_error(&error) {
                    tracing::debug!(
                        endpoint,
                        "the douyin-api bridge lane degraded; the request walks the direct lane"
                    );
                    let direct = self.client_for(false)?;
                    let page = lane
                        .call(&direct, cursor, PAGE_COUNT)
                        .await
                        .map_err(map_api_client_error)?;
                    Ok((page, direct.last_risk_control_status()))
                } else {
                    Err(map_api_client_error(error))
                }
            }
        }
    }
}
