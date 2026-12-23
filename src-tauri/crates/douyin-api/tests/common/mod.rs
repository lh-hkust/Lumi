//! Shared support for the douyin-api integration suites: a hand-rolled
//! route-based loopback mock HTTP server and a client factory.
//!
//! # Why hand-rolled (and not a mock-server crate)
//!
//! The suites need byte-level control the crates make awkward: answering
//! signed GET/POST routes with exact bodies, injecting anti-bot empty 200s,
//! risk-control 403/429s, Argus rejection bodies, and multi-attempt
//! sequences (empty 200, then JSON). The HTTP subset a `reqwest` client
//! speaks to a plain listener is small (one request per connection,
//! `Connection: close`), so a ~200-line mock covers every behavior with
//! zero new dev-dependencies — fully offline and repeatable (the
//! repository's established mock-server pattern).
//!
//! # Hermeticity
//!
//! * The listener binds `127.0.0.1:0` (loopback). The repo's red line about
//!   "use localhost, not 127.0.0.1" is for *browser* tests, where a machine
//!   proxy can intercept; these Rust tests build proxy-less clients for
//!   exactly that reason — proxies never see the loopback traffic.
//! * Every client in these suites gets a cookie jar carrying a synthetic
//!   msToken, so `ensure_ms_token` short-circuits on the jar and no test
//!   ever touches the real mssdk/GitHub conf endpoints.
//! * The retry delays are shrunk to zero (the reference's 1/2/5 s schedule
//!   is a `ClientConfig` injection precisely so tests stay fast).
//! * Any `reqwest` client in this tree panics at build time until a rustls
//!   crypto provider is installed (`rustls-no-provider`), so every helper
//!   here routes through [`install_ring_provider`].

// Shared test-support toolkit, compiled once per test binary (the repo's
// `tests/common` pattern): each suite (`client_channels` / `client_endpoints`
// / `mobile_chain` / `ms_token_manager`) includes this module whole but
// exercises its own subset, so unused-in-this-binary helpers are expected,
// not defects — the module-level allow mirrors that (the main crate's
// `common` never needed it because its consumers happen to use every item).
#![allow(dead_code)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use douyin_api::client::{
    BridgeError, BridgeResult, ClientConfig, CookieSupply, DouyinApiClient, PageBridge,
};
use douyin_api::error::ApiClientError;
use douyin_api::mobile::MobileAppParams;
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// The synthetic msToken every test jar carries (a fabricated 164-char
/// token — no real value anywhere; carrying it keeps `ensure_ms_token` on
/// the jar fast path, away from any network).
pub const SYNTHETIC_MS_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789abc";

/// The synthetic Argus salt the tests pin (fabricated).
pub const SYNTHETIC_SECSDK_SALT: &str = "0123456789ABCDEF0123456789ABCDEF";

/// One recorded request — the assertions' raw material.
#[derive(Debug, Clone)]
pub struct RecordedRequest {
    /// The request method (`GET` / `POST`).
    pub method: String,
    /// The request target as sent (path + query).
    pub target: String,
    /// The header block as received (assertions use `contains`).
    pub headers: String,
    /// The request body (empty for GET).
    pub body: String,
}

impl RecordedRequest {
    /// The target's path part (before `?`).
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or(&self.target)
    }

    /// The target's query part as key/value pairs.
    pub fn query_pairs(&self) -> Vec<(String, String)> {
        self.target
            .split('?')
            .nth(1)
            .unwrap_or_default()
            .split('&')
            .filter(|pair| !pair.is_empty())
            .map(|pair| match pair.split_once('=') {
                Some((key, value)) => (key.to_owned(), value.to_owned()),
                None => (pair.to_owned(), String::new()),
            })
            .collect()
    }

    /// One query pair's value (last write wins, like a dict).
    pub fn query_value(&self, key: &str) -> Option<String> {
        self.query_pairs()
            .iter()
            .rev()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    }
}

/// What one route answers.
#[derive(Debug, Clone)]
pub enum MockResponse {
    /// 200 with a JSON body.
    Json(Value),
    /// A fixed status with a raw text body.
    Status(u16, String),
    /// 200 with an empty body — the anti-bot signal.
    Empty200,
    /// 200 with a non-JSON (challenge/HTML) body.
    Html(String),
    /// A 302 redirect to `Location` (the short-link routes).
    Redirect(String),
}

impl MockResponse {
    /// 200 with a JSON object merged over `{"status_code": 0}`.
    pub fn ok(payload: Value) -> Self {
        let mut base = json!({"status_code": 0});
        if let (Some(base), Some(extra)) = (base.as_object_mut(), payload.as_object()) {
            for (key, value) in extra {
                base.insert(key.clone(), value.clone());
            }
        }
        MockResponse::Json(base)
    }

    /// The deterministic Argus 403 rejection (`Blocked by
    /// ArgusSecurityPlugin …`, with or without the missing-uifid marker).
    pub fn argus(uifid_missing: bool) -> Self {
        if uifid_missing {
            MockResponse::Status(
                403,
                "Blocked by ArgusSecurityPlugin Uifid Not Found".to_owned(),
            )
        } else {
            MockResponse::Status(
                403,
                "Blocked by ArgusSecurityPlugin Signature Not Found".to_owned(),
            )
        }
    }
}

/// One route: the responses it answers, consumed in arrival order (the last
/// one repeats).
#[derive(Clone)]
pub struct MockRoute {
    matcher: (String, String),
    responses: Vec<MockResponse>,
}

impl MockRoute {
    /// Builds a route answering `responses` for `method path`.
    pub fn new(method: &str, path: &str, responses: Vec<MockResponse>) -> Self {
        MockRoute {
            matcher: (method.to_owned(), path.to_owned()),
            responses,
        }
    }
}

/// A running mock server with request recording.
pub struct MockServer {
    base: String,
    state: Arc<ServerState>,
}

/// The shared server state.
struct ServerState {
    routes: Vec<MockRoute>,
    requests: Mutex<Vec<RecordedRequest>>,
    hits: AtomicU64,
}

impl MockServer {
    /// `http://127.0.0.1:<port>`.
    pub fn base(&self) -> &str {
        &self.base
    }

    /// Every recorded request, in arrival order.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.state
            .requests
            .lock()
            .expect("request log lock")
            .clone()
    }

    /// Requests whose path equals `path`.
    pub fn requests_for(&self, path: &str) -> Vec<RecordedRequest> {
        self.requests()
            .into_iter()
            .filter(|request| request.path() == path)
            .collect()
    }

    /// The first recorded request for `path`.
    pub fn first_request_for(&self, path: &str) -> RecordedRequest {
        self.requests_for(path)
            .into_iter()
            .next()
            .unwrap_or_else(|| panic!("no request recorded for {path}"))
    }

    /// Total served request count.
    pub fn total_requests(&self) -> u64 {
        self.state.hits.load(Ordering::SeqCst)
    }
}

/// Spawns the mock on an ephemeral loopback port.
pub async fn spawn_mock(routes: Vec<MockRoute>) -> MockServer {
    install_ring_provider();
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral loopback port");
    let port = listener.local_addr().expect("local addr").port();
    let state = Arc::new(ServerState {
        routes,
        requests: Mutex::new(Vec::new()),
        hits: AtomicU64::new(0),
    });
    let server_state = Arc::clone(&state);
    tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let state = Arc::clone(&server_state);
            tokio::spawn(async move {
                serve_one(stream, state).await;
            });
        }
    });
    MockServer {
        base: format!("http://127.0.0.1:{port}"),
        state,
    }
}

/// Serves exactly one request per connection.
async fn serve_one(mut stream: TcpStream, state: Arc<ServerState>) {
    let Some(request) = read_request(&mut stream).await else {
        return;
    };
    state.hits.fetch_add(1, Ordering::SeqCst);
    // Route match + hit ordinal, under the log lock (the log itself is the
    // per-route counter).
    let (route, ordinal) = {
        let mut log = state.requests.lock().expect("request log lock");
        let ordinal = log
            .iter()
            .filter(|prior| prior.method == request.method && prior.path() == request.path())
            .count();
        log.push(request.clone());
        let route = state
            .routes
            .iter()
            .find(|route| route.matcher.0 == request.method && route.matcher.1 == request.path());
        (route.cloned(), ordinal)
    };
    let Some(route) = route else {
        write_response(
            &mut stream,
            404,
            &[("Content-Type".to_owned(), "text/plain".to_owned())],
            b"not found",
        )
        .await;
        return;
    };
    // The ordinal-th response; the last one repeats.
    let response = route.responses[ordinal.min(route.responses.len() - 1)].clone();
    let (status, headers, body): (u16, Vec<(String, String)>, Vec<u8>) = match response {
        MockResponse::Json(value) => (
            200,
            vec![("Content-Type".to_owned(), "application/json".to_owned())],
            value.to_string().into_bytes(),
        ),
        MockResponse::Status(status, body) => (status, Vec::new(), body.into_bytes()),
        MockResponse::Empty200 => (200, Vec::new(), Vec::new()),
        MockResponse::Html(body) => (
            200,
            vec![("Content-Type".to_owned(), "text/html".to_owned())],
            body.into_bytes(),
        ),
        MockResponse::Redirect(location) => {
            (302, vec![("Location".to_owned(), location)], Vec::new())
        }
    };
    write_response(&mut stream, status, &headers, &body).await;
}

/// Reads one full request (headers + Content-Length body) with a bounded
/// wait.
async fn read_request(stream: &mut TcpStream) -> Option<RecordedRequest> {
    let mut buffer: Vec<u8> = Vec::with_capacity(8 * 1024);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    let mut chunk = [0u8; 8 * 1024];
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return None;
        }
        let Ok(Ok(read)) = tokio::time::timeout(deadline - now, stream.read(&mut chunk)).await
        else {
            return None;
        };
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&buffer);
        let Some(header_end) = text.find("\r\n\r\n") else {
            continue;
        };
        let content_length = text
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.trim().eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        if buffer.len() >= header_end + 4 + content_length {
            let request = text.to_string();
            let (head, body) = request.split_once("\r\n\r\n")?;
            let request_line = head.lines().next().unwrap_or_default().to_owned();
            let mut words = request_line.split_whitespace();
            let method = words.next().unwrap_or_default().to_owned();
            let target = words.next().unwrap_or_default().to_owned();
            return Some(RecordedRequest {
                method,
                target,
                headers: head.to_owned(),
                body: body.to_owned(),
            });
        }
    }
}

/// Writes one response with `Connection: close`.
async fn write_response(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(String, String)],
    body: &[u8],
) {
    let mut head = format!("HTTP/1.1 {status} X\r\n");
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!(
        "Connection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    ));
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.shutdown().await;
}

// ---------------------------------------------------------------------------
// Client factory
// ---------------------------------------------------------------------------

/// The synthetic cookie jar: a valid-length msToken (keeping
/// `ensure_ms_token` off the network) and an optional uifid for the
/// gated-channel tests.
pub fn cookie_header(uifid: bool) -> String {
    let mut header = format!("msToken={SYNTHETIC_MS_TOKEN}; s_v_web_id=verify_x");
    if uifid {
        header.push_str("; UIFID_TEMP=synthetic-uifid");
    }
    header
}

/// The fixed UA the test clients pin.
pub const TEST_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36";

/// Builds a client pointed at the mock with zero retry delays, the fixed
/// UA and synthetic salts.
pub fn test_client(base: &str, uifid: bool) -> Result<DouyinApiClient, ApiClientError> {
    DouyinApiClient::new(ClientConfig {
        cookies: CookieSupply::Header(cookie_header(uifid)),
        abogus_salt: "cus".to_owned(),
        secsdk_salt: SYNTHETIC_SECSDK_SALT.to_owned(),
        user_agent: Some(TEST_UA.to_owned()),
        base_url: Some(base.to_owned()),
        live_web_base_url: Some(base.to_owned()),
        live_reflow_base_url: Some(base.to_owned()),
        retry_delays: Some((Duration::ZERO, Duration::ZERO, Duration::ZERO)),
        ..ClientConfig::default()
    })
}

/// Builds a client with the mobile chain also pointed at the mock.
pub fn test_client_mobile(
    base: &str,
    register_path: &str,
    detail_path: &str,
) -> Result<DouyinApiClient, ApiClientError> {
    let mut config = ClientConfig {
        cookies: CookieSupply::Header(cookie_header(false)),
        abogus_salt: "cus".to_owned(),
        secsdk_salt: SYNTHETIC_SECSDK_SALT.to_owned(),
        user_agent: Some(TEST_UA.to_owned()),
        base_url: Some(base.to_owned()),
        retry_delays: Some((Duration::ZERO, Duration::ZERO, Duration::ZERO)),
        ..ClientConfig::default()
    };
    config.mobile_params = MobileAppParams {
        register_url: format!("{base}{register_path}"),
        detail_url: format!("{base}{detail_path}"),
        ..MobileAppParams::default()
    };
    DouyinApiClient::new(config)
}

/// Builds a client whose page bridge is the scripted mock — every gated
/// endpoint then travels the desktop (bridge) channel and the mock server
/// stays untouched.
pub fn bridge_client(
    base: &str,
    results: Vec<Result<BridgeResult, BridgeError>>,
) -> Result<DouyinApiClient, ApiClientError> {
    client_with_bridge(base, MockBridge::new(results))
}

/// Builds a client wired to the given page bridge (the caller keeps the
/// concrete [`MockBridge`] handle for its own fetch assertions).
pub fn client_with_bridge(
    base: &str,
    page_bridge: Arc<dyn PageBridge>,
) -> Result<DouyinApiClient, ApiClientError> {
    install_ring_provider();
    DouyinApiClient::new(ClientConfig {
        cookies: CookieSupply::Header(cookie_header(false)),
        abogus_salt: "cus".to_owned(),
        secsdk_salt: SYNTHETIC_SECSDK_SALT.to_owned(),
        user_agent: Some(TEST_UA.to_owned()),
        base_url: Some(base.to_owned()),
        retry_delays: Some((Duration::ZERO, Duration::ZERO, Duration::ZERO)),
        page_bridge: Some(page_bridge),
        ..ClientConfig::default()
    })
}

/// One recorded bridge fetch: `(method, path, params, data)`.
pub type BridgeFetch = (String, String, String, Option<String>);

/// A scripted page bridge — records every fetch and answers a fixed
/// result sequence (the desktop channel's stand-in).
#[derive(Clone, Default)]
pub struct MockBridge {
    /// The results answered per fetch, in order (the last repeats).
    pub results: Vec<Result<BridgeResult, BridgeError>>,
    fetches: Arc<Mutex<Vec<BridgeFetch>>>,
}

impl MockBridge {
    /// One scripted bridge.
    pub fn new(results: Vec<Result<BridgeResult, BridgeError>>) -> Arc<Self> {
        Arc::new(MockBridge {
            results,
            fetches: Arc::new(Mutex::new(Vec::new())),
        })
    }

    /// The recorded fetches: `(method, path, params, data)`.
    pub fn fetches(&self) -> Vec<BridgeFetch> {
        self.fetches.lock().expect("bridge log lock").clone()
    }
}

#[async_trait]
impl PageBridge for MockBridge {
    async fn fetch(
        &self,
        path: &str,
        params: &[(String, String)],
        method: &str,
        data: Option<&Value>,
    ) -> Result<BridgeResult, BridgeError> {
        let index = {
            let mut log = self.fetches.lock().expect("bridge log lock");
            log.push((
                method.to_owned(),
                path.to_owned(),
                params
                    .iter()
                    .map(|(key, value)| format!("{key}={value}"))
                    .collect::<Vec<_>>()
                    .join("&"),
                data.map(|data| data.to_string()),
            ));
            log.len() - 1
        };
        match self.results.len() {
            0 => Err(BridgeError {
                code: "TIMEOUT".to_owned(),
                message: "scripted empty bridge".to_owned(),
            }),
            len => self.results[index.min(len - 1)].clone(),
        }
    }
}

/// Installs the ring provider as the process default when none is set
/// (idempotent; every installer in this process installs the same one).
pub fn install_ring_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
}
