//! Xiaohongshu work-metadata collection suite (T 5.4 / FR-DL-01 采集,
//! FR-PL-02) — **the signature-wall pinning suite**.
//!
//! The contract tests of the wall-blocked face, the douyin/TikTok/Kuaishou
//! suites' methodology adapted to what T 5.4 ships: the web API family
//! (`edith.xiaohongshu.com`) is **sampled as gated behind the x-s/x-t
//! request-signature family** (the detail endpoint answers 406
//! `{"code":-1,"success":false}`, the listing endpoint a plain 404 —
//! fixtures `detail_wall_signature.json` / `listing_wall_not_found.txt`
//! carry the sampled shapes), so the suite pins that **the signature wall
//! answers an explicit standard error** — never a silent nothing, never a
//! wrong variant:
//!
//! | served answer (the sampled shapes) | Expected |
//! |---|---|
//! | feed 406 + the sampled body | `AdapterError::SignFailure` naming the wall, retryable (ERR-01 bucket), one request |
//! | feed 200 + any body | `SignFailure` — the wall-blocked face pins **no happy-path schema**, so no `WorkMeta` ever leaves the lane (no `Ok` path at all) |
//! | feed 429 (+`Retry-After`) | terminal-shaped `RateLimited` with the hint |
//! | transport (dead host) | `Network`, retryable |
//! | user_posted 404 + the sampled plain body | `SignFailure` — the sampled 404 rides the wall family's bucket, never `TargetNotFound` (the request never passed the gate, the listing's existence is unknown, not absent) |
//! | undeclared kinds | `UnsupportedLink` up front, zero requests |
//!
//! The request face is pinned too: the unsigned POST grammar (the feed
//! body's `source_note_id`, the listing query's `num`/`cursor`/`user_id`),
//! the anonymous `webId` device cookie from the repo's `[xiaohongshu]`
//! table, the web headers — and **the deliberate absence of the `x-s`/
//! `x-t` signature headers** (no Xiaohongshu signature code exists, by
//! the stop-and-report mandate; only the HTTP responses are mocked, the
//! wall's own sampled answers, so there is no signing to fake either).
//! Every test client resolves the Xiaohongshu API host onto `127.0.0.1`
//! through reqwest's DNS override, with `no_proxy()` so a system proxy
//! cannot sit in between; the mock routes by the request path (the REST
//! endpoints are distinct paths — the path is the route).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lumicatch_lib::platform::douyin::sign::error::SignError;
use lumicatch_lib::platform::xiaohongshu::{XiaohongshuAdapter, XiaohongshuSignConfig, PLATFORM};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AdapterSession, AuthorId, ListRequest, PlatformAdapter,
    TargetKind, TargetRef, WorkId, WorkMeta,
};

// ---------------------------------------------------------------------------
// Fixtures (compile-time embedded — a missing or malformed one fails the build)
// ---------------------------------------------------------------------------

/// The sampled 406 wall answer body (feed face) — fixture README's ledger.
const DETAIL_WALL: &str = include_str!("fixtures/xiaohongshu/detail_wall_signature.json");
/// The sampled 404 wall answer body (user_posted face) — plain text.
const LISTING_WALL: &str = include_str!("fixtures/xiaohongshu/listing_wall_not_found.txt");

// The mock backend serves TLS (the adapter's endpoints are https
// constants, so the resolve override delivers real TLS handshakes): a
// self-signed certificate for the mocked host, generated once and
// committed — synthetic, test-only, worthless outside this suite.
const MOCK_TLS_CERT: &str = include_str!("fixtures/xiaohongshu/tls/mock_cert.pem");
const MOCK_TLS_CA: &str = include_str!("fixtures/xiaohongshu/tls/ca_cert.pem");
const MOCK_TLS_KEY: &str = include_str!("fixtures/xiaohongshu/tls/mock_cert_key.pem");

/// Decodes the DER body of a one-block PEM fixture.
fn pem_bytes(pem: &str) -> Vec<u8> {
    use base64::Engine as _;
    let b64: String = pem
        .lines()
        .filter(|line| !line.starts_with("-----"))
        .collect();
    base64::engine::general_purpose::STANDARD
        .decode(b64.trim())
        .expect("the fixture PEM decodes")
}

/// The mock's TLS server config: the leaf with its CA in the chain.
fn tls_server_config() -> Arc<rustls::ServerConfig> {
    let chain = vec![
        rustls::pki_types::CertificateDer::from(pem_bytes(MOCK_TLS_CERT)),
        rustls::pki_types::CertificateDer::from(pem_bytes(MOCK_TLS_CA)),
    ];
    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
        pem_bytes(MOCK_TLS_KEY),
    ));
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .expect("the mock TLS config builds");
    Arc::new(config)
}

// ---------------------------------------------------------------------------
// The mock Xiaohongshu API backend (std::net only — no new dev-dependencies)
// ---------------------------------------------------------------------------

/// The API host the adapter contacts.
const API_HOST: &str = "edith.xiaohongshu.com";
/// The note-detail endpoint path.
const FEED_PATH: &str = "/api/sns/web/v1/feed";
/// The author-posts endpoint path.
const POSTS_PATH: &str = "/api/sns/web/v1/user_posted";

/// One recorded request: the method, the path with its query, the
/// headers, and the raw body (the grammar assertions read them).
#[derive(Clone)]
struct Recorded {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: Vec<(String, String)>,
    body: String,
}

impl Recorded {
    /// The recorded value of a header (names case-insensitive, first wins).
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The recorded value of a query parameter (the listing grammar's own
    /// parameters; `""` is a valid recorded value, e.g. the first-page
    /// cursor).
    fn query_value(&self, name: &str) -> Option<&str> {
        self.query.get(name).map(String::as_str)
    }
}

/// What a rule answers.
enum MockResponse {
    /// A status with a JSON body (the fixture text).
    Json { status: u16, body: &'static str },
    /// A status with a plain-text body (the sampled Go-style 404).
    Plain { status: u16, body: &'static str },
    /// A bare status, optionally with a `Retry-After` header.
    Status {
        status: u16,
        retry_after: Option<u16>,
    },
}

/// One routing rule: the endpoint path (the REST route — the query never
/// decides the mock's answer), first match wins.
struct Rule {
    path: &'static str,
    response: MockResponse,
}

impl Rule {
    fn json(path: &'static str, status: u16, body: &'static str) -> Self {
        Self {
            path,
            response: MockResponse::Json { status, body },
        }
    }

    fn plain(path: &'static str, status: u16, body: &'static str) -> Self {
        Self {
            path,
            response: MockResponse::Plain { status, body },
        }
    }

    fn status(path: &'static str, status: u16, retry_after: Option<u16>) -> Self {
        Self {
            path,
            response: MockResponse::Status {
                status,
                retry_after,
            },
        }
    }
}

/// A scripted local TLS HTTP/1.1 server on 127.0.0.1 — the douyin/TikTok/
/// Kuaishou suites' mock, verbatim (its note applies: this listener is
/// addressed by exact `SocketAddr` through the client's DNS override plus
/// `no_proxy()`, so no proxy can intercept), adapted to the REST routing
/// face (path-with-query recording, path-keyed rules).
struct MockServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl MockServer {
    /// Binds `127.0.0.1:0` and serves the rule table on a background
    /// thread; requests are answered on their own connection threads.
    fn start(rules: Vec<Rule>) -> Self {
        let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .expect("the mock binds an ephemeral port");
        let addr = listener.local_addr().expect("the mock reports its address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let tls = tls_server_config();
        let listener_requests = Arc::clone(&requests);
        let rules = Arc::new(rules);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let rules = Arc::clone(&rules);
                let requests = Arc::clone(&listener_requests);
                let tls = Arc::clone(&tls);
                std::thread::spawn(move || serve(stream, &rules, &requests, &tls));
            }
        });
        Self { addr, requests }
    }

    /// A snapshot of the requests served so far.
    fn requests(&self) -> Vec<Recorded> {
        let snapshot = self.requests.lock().expect("request log");
        snapshot.clone()
    }

    /// The requests served for one endpoint path, in arrival order.
    fn requests_for(&self, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.path == path)
            .collect()
    }
}

/// Serves one TLS connection: reads the head plus the Content-Length body,
/// records the request, answers by the first matching rule.
fn serve(
    stream: std::net::TcpStream,
    rules: &[Rule],
    log: &Mutex<Vec<Recorded>>,
    tls: &Arc<rustls::ServerConfig>,
) {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("the mock sets a read timeout");
    let mut stream = rustls::StreamOwned::new(
        rustls::ServerConnection::new(Arc::clone(tls)).expect("the TLS connection initializes"),
        stream,
    );
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    // Read the head.
    let head_end = loop {
        let Ok(read) = stream.read(&mut chunk) else {
            return;
        };
        if read == 0 {
            return;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(head_end) = find_head_end(&buffer) {
            break head_end;
        }
        if buffer.len() > 64 * 1024 {
            return;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
    let content_length = head
        .split("\r\n")
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    // Read the body the head announced.
    while buffer.len() < head_end + 4 + content_length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return,
            Ok(read) => buffer.extend_from_slice(&chunk[..read]),
        }
    }
    let body = buffer[head_end + 4..head_end + 4 + content_length].to_vec();
    record_and_answer(&head, &body, rules, log, &mut stream);
}

/// Finds the `\r\n\r\n` head terminator.
fn find_head_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Records the parsed request and writes the matched rule's answer.
fn record_and_answer(
    head: &str,
    body: &[u8],
    rules: &[Rule],
    log: &Mutex<Vec<Recorded>>,
    stream: &mut impl Write,
) {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_owned(), parse_query(query)),
        None => (target, HashMap::new()),
    };
    let headers: Vec<(String, String)> = head
        .split("\r\n")
        .skip(1)
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect();
    let host = headers
        .iter()
        .find(|(name, _)| name == "host")
        .and_then(|(_, value)| {
            value
                .split_once(':')
                .map(|(host, _)| host.to_owned())
                .or(Some(value.clone()))
        })
        .unwrap_or_default();

    log.lock().expect("request log").push(Recorded {
        method,
        path: path.clone(),
        query,
        headers,
        body: String::from_utf8_lossy(body).into_owned(),
    });

    if host != API_HOST {
        let response =
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned();
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        return;
    }

    let matched = rules.iter().find(|rule| rule.path == path);

    let response = match matched.map(|rule| &rule.response) {
        Some(MockResponse::Json { status, body }) => format!(
            "HTTP/1.1 {status} Status\r\nContent-Type: application/json\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
        Some(MockResponse::Plain { status, body }) => format!(
            "HTTP/1.1 {status} Status\r\nContent-Type: text/plain; charset=utf-8\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
        Some(MockResponse::Status {
            status,
            retry_after,
        }) => {
            let retry = retry_after
                .map(|seconds| format!("Retry-After: {seconds}\r\n"))
                .unwrap_or_default();
            format!(
                "HTTP/1.1 {status} Status\r\n{retry}Content-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            )
        }
        None => {
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
        }
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// Parses a query string into a map (last pair wins, dict semantics).
fn parse_query(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

// ---------------------------------------------------------------------------
// Clients
// ---------------------------------------------------------------------------

/// A client that routes the Xiaohongshu API host onto the mock server,
/// trusts the mock's self-signed certificate, and never consults a system
/// proxy. Redirects stay off (no expansion rides this suite's chains).
fn mock_client(addr: SocketAddr) -> reqwest::Client {
    // reqwest resolves with rustls-no-provider (shared with the updater
    // plugin, see Cargo.toml): install the same ring provider the
    // production parser installs, or the builder panics on TLS init.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(Some(
            reqwest::tls::Certificate::from_pem(MOCK_TLS_CA.as_bytes())
                .expect("the mock certificate parses"),
        ))
        .no_proxy()
        .resolve(API_HOST, addr)
        .build()
        .expect("the mock client builds")
}

/// Binds a listener, notes its port, and drops it — the port answers
/// `connection refused` afterwards (the offline transport-failure
/// stand-in).
fn dead_port() -> SocketAddr {
    let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .expect("the dead-port listener binds");
    let addr = listener.local_addr().expect("the dead-port address");
    drop(listener);
    addr
}

/// The wall rule: the feed face's sampled 406 answer.
fn feed_serves_the_wall() -> Vec<Rule> {
    vec![Rule::json(FEED_PATH, 406, DETAIL_WALL)]
}

/// Fetches a work through the real adapter and client.
async fn fetch(
    client: reqwest::Client,
    work_id: &str,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    XiaohongshuAdapter::with_client(client)
        .fetch_work_meta(&WorkId::new(work_id), session)
        .await
}

// ---------------------------------------------------------------------------
// 1. The detail face's wall — the sampled 406 family
// ---------------------------------------------------------------------------

/// The suite's core pin: the sampled 406 wall answer surfaces as the
/// explicit standard error — `SignFailure` naming the wall (the ERR-01
/// bucket's semantics; the real fix is the Lead's signature ruling, not a
/// retry), never a silent nothing, never a wrong variant, never an `Ok`.
#[tokio::test]
async fn the_sampled_wall_answer_surfaces_as_explicit_sign_failure() {
    let server = MockServer::start(feed_serves_the_wall());

    let error = fetch(mock_client(server.addr), "65711e54000000000b01d3c3", None)
        .await
        .expect_err("the wall must answer the explicit standard error");

    match &error {
        AdapterError::SignFailure { platform, detail } => {
            assert_eq!(*platform, PLATFORM);
            assert!(
                detail.contains("signature wall"),
                "the failure must name the wall: {detail}"
            );
            assert!(
                detail.contains("406"),
                "the failure must name the sampled status: {detail}"
            );
        }
        other => panic!("expected SignFailure, got {other:?}"),
    }
    assert_eq!(
        error.code(),
        "sign_failure",
        "the i18n key errors.sign_failure"
    );
    assert!(error.is_retryable(), "the ERR-01 bucket's semantics");
    // Exactly one unsigned request — the wall answers on the first hop.
    let requests = server.requests_for(FEED_PATH);
    assert_eq!(requests.len(), 1);
}

/// The anonymous request shape: the POST grammar, the `webId` device
/// cookie from the repo's `[xiaohongshu]` table (换参改配置即可 — the
/// shipped values are what the repo config carries), the shared web
/// headers — and the **deliberate absence of the `x-s`/`x-t` signature
/// headers** (the never-implemented lane; the wall answers them missing).
#[tokio::test]
async fn the_unsigned_request_face_is_the_documented_grammar() {
    let server = MockServer::start(feed_serves_the_wall());

    fetch(mock_client(server.addr), "65711e54000000000b01d3c3", None)
        .await
        .expect_err("the wall answers regardless of the grammar assertions");

    let request = &server.requests_for(FEED_PATH)[0];
    // The endpoint: the note-detail POST path, no query.
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, FEED_PATH);
    assert!(
        request.query.is_empty(),
        "the feed request carries no query"
    );
    // The POST body: the documented reference grammar.
    let body: serde_json::Value =
        serde_json::from_str(&request.body).expect("the request body parses");
    assert_eq!(body["source_note_id"], "65711e54000000000b01d3c3");
    assert_eq!(body["image_formats"][0], "jpg");
    assert_eq!(body["extra"]["note_body"], true);
    // The device cookie rides from sign_config.toml's [xiaohongshu] section.
    let config = XiaohongshuSignConfig::load_default().expect("the repo sign config loads");
    assert_eq!(
        request.header("cookie"),
        Some(format!("webId={}", config.web_id).as_str()),
        "the config webId rides the anonymous request"
    );
    // The shared web headers.
    assert_eq!(
        request.header("content-type"),
        Some("application/json;charset=UTF-8"),
        "the POST body's content type"
    );
    assert_eq!(
        request.header("origin"),
        Some("https://www.xiaohongshu.com")
    );
    assert_eq!(
        request.header("referer"),
        Some("https://www.xiaohongshu.com/")
    );
    let user_agent = request.header("user-agent").expect("the UA header");
    assert!(
        user_agent.contains("Mozilla/5.0"),
        "a desktop UA: {user_agent}"
    );
    // The never-implemented lane: no signature headers exist on the wire.
    assert!(
        request.header("x-s").is_none() && request.header("x-t").is_none(),
        "no x-s/x-t signature header may ever be sent (the stop-the-line mandate)"
    );
}

/// The session shape: a session-supplied `webId` wins (the logged-in
/// device identity); a session without one rides behind the config
/// `webId`; the session cookies travel verbatim either way. The wall
/// rejects every face the same way — the lane carries the face honestly.
#[tokio::test]
async fn session_cookies_shape_the_unsigned_request() {
    // A session carrying its own webId: the session's value wins, verbatim.
    let server = MockServer::start(feed_serves_the_wall());
    let session = AdapterSession::new(
        "webId=websessionid0000000000000000; web_session=synthetic; a1=synthetic-a1".to_owned(),
    );
    fetch(
        mock_client(server.addr),
        "65711e54000000000b01d3c3",
        Some(&session),
    )
    .await
    .expect_err("the wall answers the sessioned request the same way");
    let request = &server.requests_for(FEED_PATH)[0];
    let cookie = request.header("cookie").expect("the Cookie header");
    assert!(cookie.starts_with("webId=websessionid0000000000000000"));
    assert!(cookie.contains("web_session=synthetic"));
    assert!(cookie.contains("a1=synthetic-a1"));

    // A session without a webId: the config webId fronts the session
    // verbatim.
    let server = MockServer::start(feed_serves_the_wall());
    let config = XiaohongshuSignConfig::load_default().expect("the repo sign config loads");
    let session = AdapterSession::new("web_session=synthetic; a1=synthetic-a1".to_owned());
    fetch(
        mock_client(server.addr),
        "65711e54000000000b01d3c3",
        Some(&session),
    )
    .await
    .expect_err("the wall answers the did-less session the same way");
    let request = &server.requests_for(FEED_PATH)[0];
    assert_eq!(
        request.header("cookie"),
        Some(
            format!(
                "webId={}; web_session=synthetic; a1=synthetic-a1",
                config.web_id
            )
            .as_str()
        ),
        "the config webId fronts the session cookies"
    );
}

/// The wall-blocked face pins **no happy-path schema**: a 200 answer (a
/// shape the unsigned chain never sampled) stays in the wall family's
/// bucket — no `WorkMeta` ever leaves the lane, so no invented
/// normalization can drift.
#[tokio::test]
async fn a_200_answer_stays_in_the_wall_family_bucket() {
    // A 200 with the wall's own JSON body: answered-but-unusable.
    let server = MockServer::start(vec![Rule::json(FEED_PATH, 200, DETAIL_WALL)]);
    let error = fetch(mock_client(server.addr), "65711e54000000000b01d3c3", None)
        .await
        .expect_err("a 200 answer never collects on the walled lane");
    match &error {
        AdapterError::SignFailure { platform, detail } => {
            assert_eq!(*platform, PLATFORM);
            assert!(
                detail.contains("no verified happy-path schema"),
                "the failure must name the bucket: {detail}"
            );
        }
        other => panic!("expected SignFailure, got {other:?}"),
    }
    assert!(error.is_retryable(), "the ERR-01 bucket's semantics");
    assert_eq!(error.code(), "sign_failure");

    // Any other answered status is the same bucket — the family ladder has
    // no other exits (403, 404, 500 …).
    for status in [403u16, 404, 500] {
        let server = MockServer::start(vec![Rule::status(FEED_PATH, status, None)]);
        let error = fetch(mock_client(server.addr), "65711e54000000000b01d3c3", None)
            .await
            .expect_err("an answered outcome never collects");
        assert!(
            matches!(error, AdapterError::SignFailure { .. }),
            "status {status} must be SignFailure, got {error:?}"
        );
        assert_eq!(error.code(), "sign_failure");
    }
}

#[tokio::test]
async fn rate_limited_answer_maps_to_rate_limited() {
    let server = MockServer::start(vec![Rule::status(FEED_PATH, 429, Some(7))]);

    let error = fetch(mock_client(server.addr), "65711e54000000000b01d3c3", None)
        .await
        .expect_err("rate limiting must surface");

    match &error {
        AdapterError::RateLimited {
            platform,
            retry_after,
        } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(*retry_after, Some(Duration::from_secs(7)));
        }
        other => panic!("expected RateLimited, got {other:?}"),
    }
    assert!(error.is_retryable(), "ERR-01: backoff applies");
    assert_eq!(error.code(), "rate_limited");
    assert_eq!(server.requests_for(FEED_PATH).len(), 1);
}

#[tokio::test]
async fn a_dead_host_is_a_network_error() {
    // The host resolves onto a dead port — the transport failure mode.
    let error = fetch(mock_client(dead_port()), "65711e54000000000b01d3c3", None)
        .await
        .expect_err("a dead host must surface a Network error");

    assert!(
        matches!(error, AdapterError::Network { .. }),
        "expected Network, got {error:?}"
    );
    assert!(error.is_retryable(), "ERR-01: network is auto-retryable");
    assert_eq!(error.code(), "network");
}

// ---------------------------------------------------------------------------
// 2. The listing face's wall — the sampled 404 shape
// ---------------------------------------------------------------------------

/// The listing face's own wall pin: the sampled plain-404 answer rides the
/// wall family's bucket — never `TargetNotFound` (the request never passed
/// the gate, the listing's existence is unknown, not absent). The request
/// grammar (the reference web client's query parameters) is pinned on the
/// wire.
#[tokio::test]
async fn the_listing_face_hits_its_sampled_wall_shape() {
    let server = MockServer::start(vec![Rule::plain(POSTS_PATH, 404, LISTING_WALL)]);
    let adapter = XiaohongshuAdapter::with_client(mock_client(server.addr));
    let request = ListRequest::author(
        TargetKind::AuthorPosts,
        AuthorId::new("5ff0e6410000000001008400"),
    );

    let error = adapter
        .list_page(&request, None, None)
        .await
        .expect_err("the listing face's wall must answer the explicit error");

    match &error {
        AdapterError::SignFailure { platform, detail } => {
            assert_eq!(*platform, PLATFORM);
            assert!(
                detail.contains("404"),
                "the failure must name the sampled status: {detail}"
            );
        }
        other => panic!("expected SignFailure, got {other:?}"),
    }
    assert_eq!(error.code(), "sign_failure");
    assert!(error.is_retryable(), "the ERR-01 bucket's semantics");
    assert!(
        !matches!(error, AdapterError::TargetNotFound { .. }),
        "a request that never passed the gate cannot speak to the listing's existence"
    );

    // The request shape: the listing path plus the reference query grammar,
    // the platform's own cursor verbatim ("" on the first page).
    let requests = server.requests_for(POSTS_PATH);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, POSTS_PATH);
    assert_eq!(requests[0].query_value("num"), Some("30"));
    assert_eq!(requests[0].query_value("cursor"), Some(""));
    assert_eq!(
        requests[0].query_value("user_id"),
        Some("5ff0e6410000000001008400")
    );
    assert_eq!(
        requests[0].query_value("image_formats"),
        Some("jpg,webp,avif")
    );
    assert!(
        requests[0].header("x-s").is_none() && requests[0].header("x-t").is_none(),
        "no x-s/x-t signature header may ever be sent (the stop-the-line mandate)"
    );
}

/// The undeclared kinds refuse up front (the honest all-false declaration's
/// execution half): every like/collection/own/following kind has no lane,
/// so none of them ever reaches the network at all.
#[tokio::test]
async fn undeclared_kinds_refuse_without_a_request() {
    let server = MockServer::start(Vec::new());
    let adapter = XiaohongshuAdapter::with_client(mock_client(server.addr));

    let undeclared = [
        ListRequest::author(
            TargetKind::AuthorLikes,
            AuthorId::new("5ff0e6410000000001008400"),
        ),
        ListRequest::author(
            TargetKind::AuthorCollections,
            AuthorId::new("5ff0e6410000000001008400"),
        ),
        ListRequest::account(TargetKind::MyLikes),
        ListRequest::account(TargetKind::MyCollections),
        ListRequest::account(TargetKind::FollowingSelection),
    ];
    for request in undeclared {
        let error = adapter
            .list_page(&request, None, None)
            .await
            .expect_err("the undeclared kind must refuse");
        assert!(
            matches!(error, AdapterError::UnsupportedLink { .. }),
            "got {error:?}"
        );
        assert_eq!(error.code(), "unsupported_link");
    }
    assert!(
        server.requests().is_empty(),
        "no request left the adapter for an undeclared kind"
    );
}

// ---------------------------------------------------------------------------
// 3. The registry route — end to end and per platform
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_registry_route_parses_and_hits_the_wall() {
    let server = MockServer::start(feed_serves_the_wall());
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(XiaohongshuAdapter::with_client(mock_client(
        server.addr,
    ))));

    // The URL table's verifiable half, end to end: the note dual paths
    // parse through the registry, the single-work target holds the id.
    let target = registry
        .parse_url("https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/")
        .await
        .expect("the registry routes the work link");
    assert_eq!(target.platform, PLATFORM);
    assert_eq!(target.kind, TargetKind::SingleWork);
    assert!(
        matches!(target.reference, TargetRef::Work { ref work_id } if work_id.as_str() == "65711e54000000000b01d3c3")
    );
    let dual = registry
        .parse_url("https://www.xiaohongshu.com/discovery/item/65711e54000000000b01d3c3/")
        .await
        .expect("the dual path parses too");
    assert_eq!(dual.reference, target.reference, "同作品双路径归一");

    // The fetched half: the wall's explicit standard error through the
    // registry's own adapter lookup — the honest J1 preview answer.
    let adapter = registry.get(PLATFORM).expect("the xiaohongshu adapter");
    let error = adapter
        .fetch_work_meta(&WorkId::new("65711e54000000000b01d3c3"), None)
        .await
        .expect_err("the wall answers the registry route the same way");
    assert_eq!(error.code(), "sign_failure");

    // The profile URL parses onto the listing request shape the pipeline
    // pages (its own wall lane pinned above).
    let profile = registry
        .parse_url("https://www.xiaohongshu.com/user/profile/5ff0e6410000000001008400")
        .await
        .expect("the profile URL parses");
    assert_eq!(profile.platform, PLATFORM);
    assert_eq!(profile.kind, TargetKind::AuthorPosts);
}

/// The registered platforms route their own URLs to their own adapters —
/// the registry is the only router, and the claim domains are disjoint.
#[tokio::test]
async fn the_registered_platforms_route_to_their_own_adapters() {
    let server = MockServer::start(Vec::new());
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(
        lumicatch_lib::platform::douyin::DouyinAdapter::with_client(mock_client(server.addr)),
    ));
    registry.register(Box::new(
        lumicatch_lib::platform::tiktok::TikTokAdapter::with_client(mock_client(server.addr)),
    ));
    registry.register(Box::new(
        lumicatch_lib::platform::kuaishou::KuaishouAdapter::with_client(mock_client(server.addr)),
    ));
    registry.register(Box::new(XiaohongshuAdapter::with_client(mock_client(
        server.addr,
    ))));

    let table = [
        (
            "https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/",
            Some(PLATFORM),
        ),
        (
            "https://www.xiaohongshu.com/discovery/item/65711e54000000000b01d3c3/",
            Some(PLATFORM),
        ),
        (
            "https://www.xiaohongshu.com/user/profile/5ff0e6410000000001008400",
            Some(PLATFORM),
        ),
        ("https://xhslink.com/a/SynCode01/", Some(PLATFORM)),
        (
            "https://www.kuaishou.com/short-video/3xsynthetic0001/",
            Some(lumicatch_lib::platform::kuaishou::PLATFORM),
        ),
        (
            "https://www.tiktok.com/@user/video/7301929012345678901/",
            Some(lumicatch_lib::platform::tiktok::PLATFORM),
        ),
        (
            "https://www.douyin.com/video/7301929012345678901/",
            Some(lumicatch_lib::platform::douyin::PLATFORM),
        ),
    ];
    for (url, expected) in table {
        assert_eq!(
            registry.find_by_url(url).map(|adapter| adapter.platform()),
            expected,
            "URL {url}"
        );
    }
    // All four platforms are registered, in wiring order.
    assert_eq!(
        registry.platforms().collect::<Vec<_>>(),
        [
            lumicatch_lib::platform::douyin::PLATFORM,
            lumicatch_lib::platform::tiktok::PLATFORM,
            lumicatch_lib::platform::kuaishou::PLATFORM,
            PLATFORM
        ]
    );
}

// ---------------------------------------------------------------------------
// 4. The missing-[xiaohongshu]-section caliber (缺段行为)
// ---------------------------------------------------------------------------

/// The missing-section caliber (module docs of `platform/xiaohongshu/sign`):
/// an older config without `[xiaohongshu]` is a **loud skip, never a brick**
/// — the adapter is not registered, so xiaohongshu links answer
/// `unsupported_link` through the registry's own unclaimed-link path while
/// the rest of the registry is untouched.
#[test]
fn a_missing_xiaohongshu_section_skips_registration_loudly() {
    // The exact error shape an old config produces (the sign.rs suite pins
    // the loader itself against temp files; here the decision seam
    // consumes the outcome).
    let old_config_error = SignError::ConfigMissing {
        path: std::path::PathBuf::from("sign_config.toml"),
        key: "xiaohongshu",
        expected: "a table",
    };

    let mut registry = AdapterRegistry::new();
    // Sibling platforms ride along (the mock clients, never fetched — the
    // point is the registry's health around the skip).
    let sibling = MockServer::start(Vec::new());
    registry.register(Box::new(
        lumicatch_lib::platform::douyin::DouyinAdapter::with_client(mock_client(sibling.addr)),
    ));
    lumicatch_lib::platform::xiaohongshu::register_with(&mut registry, Err(old_config_error));

    // The skip: no xiaohongshu adapter — xiaohongshu links are unclaimed
    // (the registry's standard unclaimed-link path answers them), while
    // the siblings are untouched.
    assert!(registry.get(PLATFORM).is_none());
    assert!(
        registry
            .find_by_url("https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3")
            .is_none(),
        "the unregistered platform claims no URL"
    );
    assert!(
        registry
            .find_by_url("https://xhslink.com/a/SynCode01/")
            .is_none(),
        "the unregistered platform claims no short host either"
    );
    assert!(
        registry
            .find_by_url("https://www.douyin.com/video/7301929012345678901/")
            .is_some(),
        "the sibling platform survives the loud skip"
    );
}

/// T 6.3 / FR-MD-03-A5 — the hostile states at the registration seam:
/// every construction error kind (an unreachable file, a corrupted file)
/// takes the same loud-skip lane the missing-section error does — no
/// panic, the registry holds no xiaohongshu adapter, the siblings keep
/// running. The wiring's unified registration (app/mod.rs N-1: every
/// shell's construction outcome flows through `register_with`) leans on
/// exactly this seam, so a missing or damaged config can never abort the
/// app's startup on either shell.
#[test]
fn a_missing_or_corrupted_config_file_never_panics_the_registration() {
    let unreachable = SignError::ConfigNotFound {
        searched: vec![
            std::path::PathBuf::from("/native-lib/sign_config.toml"),
            std::path::PathBuf::from("/native-lib/_up_/sign_config.toml"),
        ],
    };
    let mut registry = AdapterRegistry::new();
    let sibling = MockServer::start(Vec::new());
    registry.register(Box::new(
        lumicatch_lib::platform::douyin::DouyinAdapter::with_client(mock_client(sibling.addr)),
    ));
    lumicatch_lib::platform::xiaohongshu::register_with(&mut registry, Err(unreachable));
    assert!(
        registry.get(PLATFORM).is_none(),
        "the unreachable file skips loudly"
    );
    assert!(
        registry
            .find_by_url("https://www.douyin.com/video/7301929012345678901/")
            .is_some(),
        "the sibling platform survives the unreachable-config skip"
    );

    let corrupted = SignError::ConfigParse {
        path: std::path::PathBuf::from("sign_config.toml"),
        message: "stream did not contain valid UTF-8".to_owned(),
    };
    let mut registry = AdapterRegistry::new();
    lumicatch_lib::platform::xiaohongshu::register_with(&mut registry, Err(corrupted));
    assert!(
        registry.get(PLATFORM).is_none(),
        "the corrupted file skips loudly"
    );
}

/// The restored section registers and claims (the other half of the
/// decision seam).
#[test]
fn a_present_xiaohongshu_section_registers_and_claims() {
    let server = MockServer::start(Vec::new());
    let mut registry = AdapterRegistry::new();
    lumicatch_lib::platform::xiaohongshu::register_with(
        &mut registry,
        Ok(XiaohongshuAdapter::with_client(mock_client(server.addr))),
    );

    assert_eq!(
        registry.get(PLATFORM).map(|adapter| adapter.platform()),
        Some(PLATFORM)
    );
    assert!(registry
        .find_by_url("https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/")
        .is_some());
    assert!(registry
        .find_by_url("https://xhslink.com/a/SynCode01/")
        .is_some());
}
