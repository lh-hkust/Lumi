//! Douyin work-metadata collection suite (T 1.4 / FR-DL-10, FR-DL-11).
//!
//! The contract tests of the collection half: fixture detail responses (in
//! `tests/fixtures/douyin/`, synthetic but field-faithful to the real
//! `aweme_detail` shapes the reference implementation parses) served by a
//! local mock HTTP server, driven through the real
//! [`PlatformAdapter::fetch_work_meta`] — signatures computed by the real
//! T 1.2 engine (only the HTTP responses are mocked), exactly like the
//! T 1.3 suite's offline determinism recipe: every test client resolves
//! the douyin/App hosts onto `127.0.0.1` through reqwest's DNS override,
//! with `no_proxy()` so a system proxy cannot sit in between.
//!
//! Signatures cover the **query string**, so the mock's port and host do
//! not change what is being verified: a_bogus/X-Bogus/websign/X-Gorgon all
//! sign the exact query bytes the client sends, and the request log lets
//! the tests recompute the websign digest from the recorded URL to prove
//! the engine really signed.
//!
//! The decision table the suite pins (module doc of
//! `platform/douyin/meta.rs` is the authority):
//!
//! | Web answer | Expected |
//! |---|---|
//! | clean detail fixture | `WorkMeta` (watermark-first tiers, audit retained) |
//! | watermarked-only fixture | `WorkMeta` with `watermarked: true` (FR-DL-10-A2) |
//! | paid fixture | `AdapterError::PaidContent`, not retryable (FR-DL-11-A1) |
//! | restricted fixture | `AdapterError::DrmContent`, not retryable (FR-DL-11-A2) |
//! | gallery fixture | image positions, live-photo video, music |
//! | 403 / story filter / dead web host | App-chain fallback succeeds (X-Gorgon) |
//! | non-story filter | next aid candidate, no fallback |
//! | login required / rate limited / empty | terminal, no fallback |
//! | both chains dead | `AdapterError::Network`, retryable |

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lumicatch_lib::platform::douyin::sign::config::SignConfig;
use lumicatch_lib::platform::douyin::sign::websign::web_signature;
use lumicatch_lib::platform::douyin::{DouyinAdapter, PLATFORM};
use lumicatch_lib::platform::{
    AdapterError, AdapterSession, MediaKind, PlatformAdapter, TargetKind, TargetRef, WorkId,
    WorkMeta, WorkType,
};
use lumicatch_lib::utils::redact::redact;
use url::form_urlencoded;

// ---------------------------------------------------------------------------
// Fixtures (compile-time embedded — a missing or malformed one fails the build)
// ---------------------------------------------------------------------------

const DETAIL_VIDEO_CLEAN: &str = include_str!("fixtures/douyin/detail_video_clean.json");
const DETAIL_VIDEO_WATERMARKED_ONLY: &str =
    include_str!("fixtures/douyin/detail_video_watermarked_only.json");
const DETAIL_PAID: &str = include_str!("fixtures/douyin/detail_paid.json");
const DETAIL_DRM: &str = include_str!("fixtures/douyin/detail_drm.json");
const DETAIL_GALLERY: &str = include_str!("fixtures/douyin/detail_gallery.json");
const DETAIL_STORY_FILTERED: &str = include_str!("fixtures/douyin/detail_story_filtered.json");
const DETAIL_FILTER_OTHER: &str = include_str!("fixtures/douyin/detail_filter_other.json");
const DETAIL_LOGIN_REQUIRED: &str = include_str!("fixtures/douyin/detail_login_required.json");
const DETAIL_EMPTY: &str = include_str!("fixtures/douyin/detail_empty.json");
const APP_DEVICE_REGISTER: &str = include_str!("fixtures/douyin/app_device_register.json");
const APP_DETAIL_STORY: &str = include_str!("fixtures/douyin/app_detail_story.json");

// The mock backend serves TLS (the adapter's endpoints are https
// constants, so the resolve override delivers real TLS handshakes): a
// self-signed certificate for the three mocked hosts, generated once
// and committed — synthetic, test-only, worthless outside this suite.
const MOCK_TLS_CERT: &str = include_str!("fixtures/douyin/tls/mock_cert.pem");
const MOCK_TLS_CA: &str = include_str!("fixtures/douyin/tls/ca_cert.pem");
const MOCK_TLS_KEY: &str = include_str!("fixtures/douyin/tls/mock_cert_key.pem");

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
// The mock douyin backend (std::net only — no new dev-dependencies)
// ---------------------------------------------------------------------------

/// A valid-shaped (164-char) session msToken — the length the
/// reference's `_is_valid_ms_token` rule (and ours) accepts, so the
/// cookie value rides the requests verbatim; the ACC-03 suite uses it
/// as the "stale but well-formed" token the anti-bot marker rejects.
const STALE_MS_TOKEN: &str = "mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm";

/// The endpoints the adapter contacts.
const WEB_DETAIL_HOST: &str = "www.douyin.com";
const WEB_DETAIL_PATH: &str = "/aweme/v1/web/aweme/detail/";
const APP_REGISTER_HOST: &str = "log.snssdk.com";
const APP_REGISTER_PATH: &str = "/service/2/device_register/";
const APP_DETAIL_HOST: &str = "api.amemv.com";
const APP_DETAIL_PATH: &str = "/aweme/v1/aweme/detail/";

/// One recorded request.
#[derive(Clone)]
struct Recorded {
    method: String,
    host: String,
    path: String,
    query: String,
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

    /// The query string parsed into pairs.
    fn query_pairs(&self) -> HashMap<String, String> {
        form_urlencoded::parse(self.query.as_bytes())
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect()
    }
}

/// What a rule answers.
enum MockResponse {
    /// A status with a body (the fixture text).
    Json { status: u16, body: &'static str },
    /// A bare status, optionally with a `Retry-After` header.
    Status {
        status: u16,
        retry_after: Option<u16>,
    },
    /// A 200 that announces a `Content-Length` it never delivers: the
    /// client's body read breaks mid-stream (the transport-failure
    /// stand-in for `BodyRead::Transport`).
    Truncated { declared: usize },
}

/// One routing rule: (host, path) plus an optional query-parameter
/// condition (the aid cycle needs aid-aware answers), first match wins.
struct Rule {
    host: &'static str,
    path: &'static str,
    query_contains: Option<(&'static str, &'static str)>,
    response: MockResponse,
}

impl Rule {
    fn json(host: &'static str, path: &'static str, body: &'static str) -> Self {
        Self {
            host,
            path,
            query_contains: None,
            response: MockResponse::Json { status: 200, body },
        }
    }

    fn status(host: &'static str, path: &'static str, status: u16) -> Self {
        Self {
            host,
            path,
            query_contains: None,
            response: MockResponse::Status {
                status,
                retry_after: None,
            },
        }
    }

    fn with_query_contains(mut self, key: &'static str, value: &'static str) -> Self {
        self.query_contains = Some((key, value));
        self
    }
}

/// A scripted local TLS HTTP/1.1 server on 127.0.0.1 — the offline
/// stand-in for the douyin web/App endpoints (https constants, hence TLS),
/// recording every request it serves. (The AGENTS.md `localhost` rule is
/// about browser tests behind system proxies; this listener is addressed
/// by exact `SocketAddr` through the client's DNS override plus
/// `no_proxy()`, so no proxy can intercept.)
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

    /// The requests served for one host, in arrival order.
    fn requests_for(&self, host: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.host == host)
            .collect()
    }
}

/// Serves one TLS connection: reads the head and body, records the
/// request, answers by the first matching rule. The TLS handshake is
/// driven by the first read (rustls `Stream` semantics).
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
    loop {
        let Ok(read) = stream.read(&mut chunk) else {
            return;
        };
        if read == 0 {
            return;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(head_end) = find_head_end(&buffer) {
            let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
            let content_length = head
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    if !name.trim().eq_ignore_ascii_case("content-length") {
                        return None;
                    }
                    value.trim().parse::<usize>().ok()
                })
                .unwrap_or(0);
            // The head terminator is 4 bytes; the body follows it whole.
            let total = head_end + 4 + content_length;
            while buffer.len() < total {
                let Ok(read) = stream.read(&mut chunk) else {
                    break;
                };
                if read == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            record_and_answer(&head, &buffer, head_end, rules, log, &mut stream);
            return;
        }
        if buffer.len() > 256 * 1024 {
            return;
        }
    }
}

/// Finds the `\r\n\r\n` head terminator.
fn find_head_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Records the parsed request and writes the matched rule's answer.
fn record_and_answer(
    head: &str,
    buffer: &[u8],
    head_end: usize,
    rules: &[Rule],
    log: &Mutex<Vec<Recorded>>,
    stream: &mut impl Write,
) {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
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
    let body = buffer
        .get(head_end + 4..)
        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        .unwrap_or_default();
    log.lock().expect("request log").push(Recorded {
        method,
        host: host.clone(),
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
        body,
    });

    let matched = rules.iter().find(|rule| {
        rule.host == host
            && rule.path == path
            && rule.query_contains.map_or(true, |(key, value)| {
                form_urlencoded::parse(query.as_bytes())
                    .any(|(name, param)| name == key && param == value)
            })
    });

    let response = match matched.map(|rule| &rule.response) {
        Some(MockResponse::Json { status, body }) => format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n\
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
        Some(MockResponse::Truncated { declared }) => format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
             Content-Length: {declared}\r\nConnection: close\r\n\r\npartial",
        ),
        None => {
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned()
        }
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

// ---------------------------------------------------------------------------
// Clients
// ---------------------------------------------------------------------------

/// The hosts every test client maps onto the mock server.
const MOCK_HOSTS: [&str; 3] = [WEB_DETAIL_HOST, APP_REGISTER_HOST, APP_DETAIL_HOST];

/// A client that routes the douyin hosts onto the mock server, trusts the
/// mock's self-signed certificate, and never consults a system proxy.
/// Redirects stay off — the adapter's App chain relies on the client
/// refusing them.
fn mock_client(addr: SocketAddr) -> reqwest::Client {
    // reqwest resolves with rustls-no-provider (shared with the updater
    // plugin, see Cargo.toml): install the same ring provider the
    // production parser installs, or the builder panics on TLS init.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Deprecated in rustls 0.23.48 for missing post-quantum support;
        // ring stays the choice (rationale at the Cargo.toml rustls pin).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(Some(
            reqwest::tls::Certificate::from_pem(MOCK_TLS_CA.as_bytes())
                .expect("the mock certificate parses"),
        ))
        .no_proxy();
    for host in MOCK_HOSTS {
        builder = builder.resolve(host, addr);
    }
    builder.build().expect("the mock client builds")
}

/// A client with per-host address overrides (the transport-failure tests
/// point the web — or every host — at a dead port instead).
fn mock_client_for(hosts: &[(&'static str, SocketAddr)]) -> reqwest::Client {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        // Deprecated in rustls 0.23.48 for missing post-quantum support;
        // ring stays the choice (rationale at the Cargo.toml rustls pin).
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .tls_certs_only(Some(
            reqwest::tls::Certificate::from_pem(MOCK_TLS_CA.as_bytes())
                .expect("the mock certificate parses"),
        ))
        .no_proxy();
    for (host, addr) in hosts {
        builder = builder.resolve(host, *addr);
    }
    builder.build().expect("the mock client builds")
}

/// Binds a listener, notes its port, and drops it — the port answers
/// `connection refused` afterwards (the offline transport-failure
/// stand-in; ephemeral-port reuse within the test window is not a real
/// hazard on loopback).
fn dead_port() -> SocketAddr {
    let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
        .expect("the dead-port listener binds");
    let addr = listener.local_addr().expect("the dead-port address");
    drop(listener);
    addr
}

/// The web-detail rule table serving one detail fixture.
fn web_serves(body: &'static str) -> Vec<Rule> {
    vec![Rule::json(WEB_DETAIL_HOST, WEB_DETAIL_PATH, body)]
}

/// Fetches a work through the real adapter and client.
async fn fetch(
    client: reqwest::Client,
    work_id: &str,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    DouyinAdapter::with_client(client)
        .fetch_work_meta(&WorkId::new(work_id), session)
        .await
}

// ---------------------------------------------------------------------------
// 1. The clean video work — normalization + tiers + audit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn web_detail_normalizes_a_clean_video_work() {
    let server = MockServer::start(web_serves(DETAIL_VIDEO_CLEAN));

    let meta = fetch(mock_client(server.addr), "7350000000000000001", None)
        .await
        .expect("the clean fixture collects");

    assert_eq!(meta.platform, PLATFORM);
    assert_eq!(meta.work_id.as_str(), "7350000000000000001");
    assert_eq!(meta.work_type, WorkType::Video);
    assert_eq!(meta.title.as_deref(), Some("示例视频：城市夜景延时摄影"));
    assert_eq!(
        meta.description.as_deref(),
        Some("示例视频：城市夜景延时摄影")
    );
    assert_eq!(meta.published_at, Some(1730200000));
    assert_eq!(
        meta.author.author_id.as_str(),
        "MS4wLjABAAAASyntheticSecUid00000001"
    );
    assert_eq!(meta.author.nickname, "拾光示例作者");
    assert_eq!(
        meta.author.avatar_url.as_deref(),
        Some("https://p3.douyinpic.example/aweme-avatar/mosaic-synthetic-avatar-0001.jpeg")
    );
    // origin_cover beats cover (the reference's preference).
    assert_eq!(
        meta.cover_url.as_deref(),
        Some("https://p9.douyinpic.example/img/tos-cn-i-0000/synthetic-origin-cover-0001.jpeg")
    );

    // The tier ladder: every bit_rate tier enters, quality-labeled,
    // watermark-first (the playwm mirror of the 720p tier is dropped
    // because the tier has a clean mirror).
    let video: Vec<&lumicatch_lib::platform::MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Video)
        .collect();
    assert_eq!(video.len(), 3, "two clean mirrors + one clean 720p");
    assert_eq!(
        video[0].url,
        "https://v26-web.douyinvod.example/video/tos/cn/tos-cn-ve-0000/synthetic-1080-0001.mp4"
    );
    assert_eq!(
        video[1].url,
        "https://v3-web.douyinvod.example/video/tos/cn/tos-cn-ve-0000/synthetic-1080-mirror-0001.mp4"
    );
    assert_eq!(video[0].quality.as_deref(), Some("1080p"));
    assert_eq!(video[1].quality.as_deref(), Some("1080p"));
    assert_eq!(
        video[2].url,
        "https://v3-web.douyinvod.example/video/tos/cn/tos-cn-ve-0000/synthetic-720-0001.mp4"
    );
    assert_eq!(video[2].quality.as_deref(), Some("720p"));
    assert!(video.iter().all(|entry| !entry.watermarked));
    assert!(video.iter().all(|entry| entry.position.is_none()));

    // The music track, never watermarked (contract).
    let music: Vec<&lumicatch_lib::platform::MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Audio)
        .collect();
    assert_eq!(music.len(), 1);
    assert_eq!(
        music[0].url,
        "https://v3-web.douyinvod.example/aweme/v1/music/synthetic-music-0001.mp3"
    );
    assert!(!music[0].watermarked);

    // Audit retention: the response body, scrubbed — the fixture's
    // synthetic msToken key must not survive, the rest must.
    let retained = meta.raw_json.as_ref().expect("audit payload").as_str();
    assert_eq!(retained, redact(DETAIL_VIDEO_CLEAN));
    assert!(!retained.contains("synthetic-fixture-msToken"));
    assert!(retained.contains("\"aweme_id\": \"7350000000000000001\""));

    // Exactly one web request, no App-chain requests.
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 1);
    assert!(server.requests_for(APP_REGISTER_HOST).is_empty());
    assert!(server.requests_for(APP_DETAIL_HOST).is_empty());
}

#[tokio::test]
async fn web_detail_without_session_sends_the_anonymous_shape() {
    let server = MockServer::start(web_serves(DETAIL_VIDEO_CLEAN));

    fetch(mock_client(server.addr), "7350000000000000001", None)
        .await
        .expect("the clean fixture collects anonymously");

    let request = &server.requests_for(WEB_DETAIL_HOST)[0];
    assert_eq!(request.method, "GET");
    assert_eq!(request.path, WEB_DETAIL_PATH);
    let query = request.query_pairs();
    // The a_bogus signature of the real engine rides the query.
    let a_bogus = query.get("a_bogus").expect("a_bogus param");
    assert!(!a_bogus.is_empty(), "the real sign engine must have run");
    // The fallback msToken: 182 alphabet chars + `==` (T 1.2 shape).
    let ms_token = query.get("msToken").expect("msToken param");
    assert_eq!(ms_token.len(), 184);
    assert!(ms_token.ends_with("=="));
    // The default query carries uifid as an empty value (reference shape).
    assert_eq!(query.get("uifid").map(String::as_str), Some(""));
    // No gate signature without a uifid cookie.
    assert!(!query.contains_key("x-secsdk-web-signature"));
    assert!(!query.contains_key("verifyFp"));
    assert!(!query.contains_key("fp"));
    assert!(!query.contains_key("timestamp"));
    assert_eq!(
        query.get("aweme_id").map(String::as_str),
        Some("7350000000000000001")
    );
    assert_eq!(query.get("aid").map(String::as_str), Some("6383"));
    // No Cookie header without a session.
    assert!(request.header("cookie").is_none());
}

#[tokio::test]
async fn session_cookies_shape_the_web_request() {
    let server = MockServer::start(web_serves(DETAIL_VIDEO_CLEAN));
    // A cookie set a logged-in browser would export, synthetic values.
    // The msToken is a valid-shaped (164-char) value — ACC-03's
    // composition gate rides cookie tokens verbatim only while their
    // shape is valid, so the fixture pins the riding with the shape the
    // reference's own rule accepts (a shorter value would now be
    // silently replaced by the composed fallback).
    let session = AdapterSession::new(format!(
        "msToken={STALE_MS_TOKEN}; UIFID_TEMP=synthetic-uifid-0001; s_v_web_id=verify_synthetic_0001"
    ));

    fetch(
        mock_client(server.addr),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the clean fixture collects with a session");

    let request = &server.requests_for(WEB_DETAIL_HOST)[0];
    // The session's msToken rides the parameter, not the fallback.
    let query = request.query_pairs();
    let ms_token = query.get("msToken").expect("msToken param");
    assert_eq!(ms_token, STALE_MS_TOKEN);
    assert_eq!(
        query.get("uifid").map(String::as_str),
        Some("synthetic-uifid-0001")
    );
    // The gate signature chain: verifyFp/fp from s_v_web_id, timestamp,
    // and the signature appended last (the reference's field order).
    assert_eq!(
        query.get("verifyFp").map(String::as_str),
        Some("verify_synthetic_0001")
    );
    assert_eq!(
        query.get("fp").map(String::as_str),
        Some("verify_synthetic_0001")
    );
    let timestamp = query.get("timestamp").expect("timestamp param");
    let signature = query.get("x-secsdk-web-signature").expect("gate signature");
    // uifid also rides the headers (reference field note).
    assert_eq!(
        request.header("uifid"),
        Some("synthetic-uifid-0001"),
        "the uifid header must ride the websigned request"
    );
    // The Cookie header carries the session verbatim.
    let cookie = request.header("cookie").expect("Cookie header");
    assert!(cookie.contains(&format!("msToken={STALE_MS_TOKEN}")));
    assert!(cookie.contains("UIFID_TEMP=synthetic-uifid-0001"));
    assert!(cookie.contains("s_v_web_id=verify_synthetic_0001"));

    // The recorded query proves the real engine signed it: recompute the
    // gate digest over the exact query the signature covers (everything
    // before the signature parameter).
    let config = SignConfig::load_default().expect("the repo sign config loads");
    let signed_query = request
        .query
        .split_once("&x-secsdk-web-signature=")
        .expect("the signature rides last")
        .0;
    assert_eq!(
        signature,
        &web_signature(
            "synthetic-uifid-0001",
            timestamp,
            signed_query,
            &config.douyin.secsdk_salt,
        ),
        "the recorded websign must recompute from the recorded query"
    );
}

// ---------------------------------------------------------------------------
// ACC-03 (T 3.3) — the msToken soft refresh
// ---------------------------------------------------------------------------

/// FR-AC-05-A2: the short-lived token expires and the adapter
/// **silently refreshes and retries** — a well-formed (164-char) cookie
/// msToken whose request the mock answers with the anti-bot marker (a
/// 200 with an empty body) is replaced by a freshly composed fallback
/// and the same request is retried once; the retry's answer (the clean
/// detail) lands the work. The session's own state is never consulted
/// — the adapter holds no store, so `active` cannot move (ACC-03: 不改
/// active，不需用户感知). Two web requests total, no App-chain detour.
#[tokio::test]
async fn an_expired_ms_token_is_silently_refreshed_and_the_retry_lands() {
    // The stale token's request answers the anti-bot marker; every
    // other request (the refreshed fallback token's) serves the clean
    // detail — first match wins, so the stale-specific rule fronts the
    // generic one.
    let server = MockServer::start(vec![
        Rule::json(WEB_DETAIL_HOST, WEB_DETAIL_PATH, "")
            .with_query_contains("msToken", STALE_MS_TOKEN),
        Rule::json(WEB_DETAIL_HOST, WEB_DETAIL_PATH, DETAIL_VIDEO_CLEAN),
    ]);

    let session = AdapterSession::new(format!(
        "msToken={STALE_MS_TOKEN}; sessionid=acc-03-a; ttwid=acc-03-t"
    ));
    let meta = fetch(
        mock_client(server.addr),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the soft-refreshed retry collects the work");

    // The work landed through the web chain (the clean fixture's
    // facts) — no App detour.
    assert_eq!(meta.work_id.as_str(), "7350000000000000001");
    assert_eq!(meta.title.as_deref(), Some("示例视频：城市夜景延时摄影"));
    let web = server.requests_for(WEB_DETAIL_HOST);
    assert_eq!(web.len(), 2, "the anti-bot marker cost exactly one retry");
    assert!(server.requests_for(APP_REGISTER_HOST).is_empty());
    assert!(server.requests_for(APP_DETAIL_HOST).is_empty());

    // The first request rode the stale token; the retry rode a fresh
    // fallback (a different, valid, 184-char composition) — the refresh
    // was silent and in place.
    let first = web[0].query_pairs();
    assert_eq!(
        first.get("msToken").map(String::as_str),
        Some(STALE_MS_TOKEN),
        "the stale cookie token rode the first request"
    );
    let retry = web[1].query_pairs();
    let refreshed = retry.get("msToken").expect("the retry carries an msToken");
    assert_ne!(refreshed.as_str(), STALE_MS_TOKEN);
    assert_eq!(refreshed.len(), 184, "the composed fallback shape");
    assert!(refreshed.ends_with("=="));
}

/// The degrade half (ACC-03: 失败降级): an anti-bot marker that
/// **persists** past the one refresh-retry keeps the original
/// semantics — the detail chain fails over to the App chain exactly as
/// an empty 200 did before the refresh existed. Two web requests (the
/// original plus the one retry), then the App chain serves the work.
#[tokio::test]
async fn a_persistent_anti_bot_marker_degrades_to_the_app_chain() {
    let server = MockServer::start(vec![
        // Both web answers are the empty-200 marker: the refresh retry
        // fires once and the second marker degrades.
        Rule::json(WEB_DETAIL_HOST, WEB_DETAIL_PATH, ""),
        Rule::json(APP_REGISTER_HOST, APP_REGISTER_PATH, APP_DEVICE_REGISTER),
        Rule::json(APP_DETAIL_HOST, APP_DETAIL_PATH, APP_DETAIL_STORY),
    ]);

    let session = AdapterSession::new(format!(
        "msToken={STALE_MS_TOKEN}; sessionid=acc-03-b; ttwid=acc-03-t"
    ));
    let meta = fetch(
        mock_client(server.addr),
        "7350000000000000006",
        Some(&session),
    )
    .await
    .expect("the App chain serves what the web chain could not");

    assert_eq!(meta.work_id.as_str(), "7350000000000000006");
    assert_eq!(
        meta.title.as_deref(),
        Some("示例日常作品：仅 App 接口返回详情")
    );
    // Exactly one soft-refresh retry happened before the degrade.
    assert_eq!(
        server.requests_for(WEB_DETAIL_HOST).len(),
        2,
        "the marker retried once, then degraded"
    );
    assert_eq!(server.requests_for(APP_DETAIL_HOST).len(), 1);
}

// ---------------------------------------------------------------------------
// 2. Watermark fallback (FR-DL-10-A2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn watermarked_only_work_collects_with_watermark_mark() {
    let server = MockServer::start(web_serves(DETAIL_VIDEO_WATERMARKED_ONLY));

    let meta = fetch(mock_client(server.addr), "7350000000000000002", None)
        .await
        .expect("a watermarked-only work still collects (FR-DL-10-A2)");

    assert_eq!(meta.work_type, WorkType::Video);
    let video: Vec<&lumicatch_lib::platform::MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Video)
        .collect();
    assert_eq!(video.len(), 1, "only the first watermarked mirror is kept");
    assert_eq!(
        video[0].url,
        "https://v26-web.douyinvod.example/video/tos/cn/playwm-synthetic-watermarked-only-0002.mp4"
    );
    assert!(video[0].watermarked, "the watermark mark must be recorded");
    assert_eq!(video[0].quality.as_deref(), Some("540p"));
    // The mark is the metadata channel the pipeline records in the entry.
    assert!(meta.media.iter().any(|entry| entry.watermarked));
}

// ---------------------------------------------------------------------------
// 3. Paid / DRM refusal (FR-DL-11)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn paid_work_is_rejected_without_fallback_or_retry() {
    let server = MockServer::start(web_serves(DETAIL_PAID));

    let error = fetch(mock_client(server.addr), "7350000000000000003", None)
        .await
        .expect_err("paid content must be refused (FR-DL-11-A1)");

    match &error {
        AdapterError::PaidContent { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "7350000000000000003");
        }
        other => panic!("expected PaidContent, got {other:?}"),
    }
    assert_eq!(
        error.code(),
        "paid_content",
        "the i18n key errors.paid_content"
    );
    assert!(!error.is_retryable(), "ERR-02: no retry for paid content");
}

#[tokio::test]
async fn drm_work_is_rejected_without_fallback_or_retry() {
    let server = MockServer::start(web_serves(DETAIL_DRM));

    let error = fetch(mock_client(server.addr), "7350000000000000004", None)
        .await
        .expect_err("restricted content must be refused (FR-DL-11-A2)");

    match &error {
        AdapterError::DrmContent { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "7350000000000000004");
        }
        other => panic!("expected DrmContent, got {other:?}"),
    }
    assert_eq!(
        error.code(),
        "drm_content",
        "the i18n key errors.drm_content"
    );
    assert!(
        !error.is_retryable(),
        "ERR-02: no retry for restricted content"
    );
}

// ---------------------------------------------------------------------------
// 4. Galleries — positions, source preference, live photo, music
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gallery_work_normalizes_positions_sources_live_and_music() {
    let server = MockServer::start(web_serves(DETAIL_GALLERY));

    let meta = fetch(mock_client(server.addr), "7350000000000000005", None)
        .await
        .expect("the gallery fixture collects");

    assert_eq!(meta.work_type, WorkType::ImageGallery);

    let images: Vec<&lumicatch_lib::platform::MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Image)
        .collect();
    assert_eq!(images.len(), 4);
    // Item 1: watermark_free_download_url_list wins over display_image.
    assert_eq!(
        images[0].url,
        "https://p3.douyinpic.example/img/tos-cn-i-0000/synthetic-gallery-1-free.jpeg"
    );
    assert!(!images[0].watermarked);
    // Item 2: origin_image.
    assert_eq!(
        images[1].url,
        "https://p3.douyinpic.example/img/tos-cn-i-0000/synthetic-gallery-2-origin.heic"
    );
    assert!(!images[1].watermarked);
    // Item 3: only download fields — the watermarked fallback (A2).
    assert_eq!(
        images[2].url,
        "https://p3.douyinpic.example/img/tos-cn-i-0000/synthetic-gallery-3-download.jpeg"
    );
    assert!(images[2].watermarked);
    // Item 4: display_image.
    assert_eq!(
        images[3].url,
        "https://p3.douyinpic.example/img/tos-cn-i-0000/synthetic-gallery-4-display.jpeg"
    );
    assert!(!images[3].watermarked);
    // Positions 1..=4, in item order.
    for (index, image) in images.iter().enumerate() {
        assert_eq!(image.position, Some(index as u32 + 1));
    }

    // Item 4's live-photo video (实况), carried at the image's position.
    let live: Vec<&lumicatch_lib::platform::MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Video)
        .collect();
    assert_eq!(live.len(), 1);
    assert_eq!(
        live[0].url,
        "https://v26-web.douyinvod.example/video/tos/cn/tos-cn-ve-0000/synthetic-live-4.mp4"
    );
    assert_eq!(live[0].position, Some(4), "paired with image no. 4");
    assert_eq!(live[0].quality.as_deref(), Some("720p"));

    // The music track last, never watermarked.
    let music: Vec<&lumicatch_lib::platform::MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Audio)
        .collect();
    assert_eq!(music.len(), 1);
    assert!(!music[0].watermarked);

    // No sensitive keys in this fixture → the audit payload is verbatim.
    let retained = meta.raw_json.as_ref().expect("audit payload").as_str();
    assert_eq!(retained, DETAIL_GALLERY);
}

// ---------------------------------------------------------------------------
// 5. The Web → App fallback paths
// ---------------------------------------------------------------------------

#[tokio::test]
async fn web_403_falls_back_to_the_app_chain() {
    let server = MockServer::start(vec![
        Rule::status(WEB_DETAIL_HOST, WEB_DETAIL_PATH, 403),
        Rule::json(APP_REGISTER_HOST, APP_REGISTER_PATH, APP_DEVICE_REGISTER),
        Rule::json(APP_DETAIL_HOST, APP_DETAIL_PATH, APP_DETAIL_STORY),
    ]);

    let meta = fetch(mock_client(server.addr), "7350000000000000006", None)
        .await
        .expect("the app chain serves the work the web chain was refused");

    assert_eq!(meta.work_id.as_str(), "7350000000000000006");
    assert_eq!(
        meta.title.as_deref(),
        Some("示例日常作品：仅 App 接口返回详情")
    );

    // The full fallback path ran: web → register → app detail, in order.
    let web = server.requests_for(WEB_DETAIL_HOST);
    assert_eq!(web.len(), 1, "the web chain is tried first");
    let register = server.requests_for(APP_REGISTER_HOST);
    assert_eq!(register.len(), 1, "one anonymous device registered");
    let app_detail = server.requests_for(APP_DETAIL_HOST);
    assert_eq!(app_detail.len(), 1);

    // The register request: X-Gorgon signed, the stub hashing its body.
    let register = &register[0];
    assert_eq!(register.method, "POST");
    let gorgon = register.header("x-gorgon").expect("X-Gorgon header");
    assert!(
        gorgon.starts_with("0404d0e40001"),
        "the X-Gorgon 0404 shape"
    );
    assert_eq!(gorgon.len(), 52);
    assert_eq!(
        register.header("x-khronos"),
        Some(
            register
                .query_pairs()
                .get("ts")
                .expect("the ts param")
                .as_str()
        ),
        "X-Khronos must equal the signed query's ts"
    );
    let expected_stub = format!("{:X}", md5::compute(register.body.as_bytes()));
    assert_eq!(
        register.header("x-ss-stub"),
        Some(expected_stub.as_str()),
        "X-SS-STUB must be the MD5 of the exact body bytes"
    );
    // The register query carries the app table and generated identifiers.
    let register_query = register.query_pairs();
    assert_eq!(register_query.get("aid").map(String::as_str), Some("1128"));
    assert_eq!(
        register_query.get("app_name").map(String::as_str),
        Some("aweme")
    );
    assert_eq!(
        register_query.get("device_type").map(String::as_str),
        Some("Pixel 6")
    );
    assert!(register_query.contains_key("cdid"));
    assert!(register_query.contains_key("openudid"));
    assert_eq!(
        register_query.get("cpu_support64").map(String::as_str),
        Some("true")
    );
    assert!(register_query.contains_key("ts") && register_query.contains_key("_rticket"));
    // The register body is the app-log declaration.
    let body: serde_json::Value = serde_json::from_str(&register.body).expect("register JSON");
    assert_eq!(body["magic_tag"], "ss_app_log");
    assert_eq!(body["header"]["aid"], 1128);
    assert_eq!(body["header"]["device_model"], "Pixel 6");
    assert_eq!(body["header"]["channel"], "wandoujia_aweme");

    // The app detail request: the registered device's ids ride the query,
    // the same X-Gorgon shape signs it, and the App UA heads the request.
    let app_detail = &app_detail[0];
    assert_eq!(app_detail.method, "GET");
    assert_eq!(
        app_detail
            .header("user-agent")
            .map(|ua| ua.starts_with("com.ss.android.ugc.aweme/390500")),
        Some(true),
        "the App user agent is assembled from sign_config.toml"
    );
    assert!(app_detail.header("x-gorgon").is_some());
    let query = app_detail.query_pairs();
    assert_eq!(
        query.get("aweme_id").map(String::as_str),
        Some("7350000000000000006")
    );
    assert_eq!(
        query.get("device_id").map(String::as_str),
        Some("5123456789012345001")
    );
    assert_eq!(
        query.get("iid").map(String::as_str),
        Some("1823456789012345002")
    );
    assert!(query.contains_key("cdid") && query.contains_key("openudid"));
    assert_eq!(query.get("is_guest_mode").map(String::as_str), Some("0"));
}

#[tokio::test]
async fn story_filtered_web_falls_back_to_the_app_chain() {
    let server = MockServer::start(vec![
        Rule::json(WEB_DETAIL_HOST, WEB_DETAIL_PATH, DETAIL_STORY_FILTERED),
        Rule::json(APP_REGISTER_HOST, APP_REGISTER_PATH, APP_DEVICE_REGISTER),
        Rule::json(APP_DETAIL_HOST, APP_DETAIL_PATH, APP_DETAIL_STORY),
    ]);

    let meta = fetch(mock_client(server.addr), "7350000000000000006", None)
        .await
        .expect("the story filter hands over to the app chain");

    assert_eq!(meta.work_id.as_str(), "7350000000000000006");
    // Only the first aid candidate is spent before the fallback (the
    // reference hands over to the app immediately on story_25_filter).
    assert_eq!(server.requests_for(WEB_DETAIL_HOST).len(), 1);
    assert_eq!(server.requests_for(APP_DETAIL_HOST).len(), 1);
}

#[tokio::test]
async fn web_transport_failure_falls_back_to_the_app_chain() {
    // The web host resolves onto a dead port; the App hosts onto the mock.
    let server = MockServer::start(vec![
        Rule::json(APP_REGISTER_HOST, APP_REGISTER_PATH, APP_DEVICE_REGISTER),
        Rule::json(APP_DETAIL_HOST, APP_DETAIL_PATH, APP_DETAIL_STORY),
    ]);
    let client = mock_client_for(&[
        (WEB_DETAIL_HOST, dead_port()),
        (APP_REGISTER_HOST, server.addr),
        (APP_DETAIL_HOST, server.addr),
    ]);

    let meta = fetch(client, "7350000000000000006", None)
        .await
        .expect("a dead web host fails over to the app chain");

    assert_eq!(meta.work_id.as_str(), "7350000000000000006");
    assert_eq!(server.requests_for(APP_DETAIL_HOST).len(), 1);
}

#[tokio::test]
async fn both_chains_failing_is_a_network_error() {
    // Every host resolves onto a dead port.
    let dead = dead_port();
    let client = mock_client_for(&[
        (WEB_DETAIL_HOST, dead),
        (APP_REGISTER_HOST, dead),
        (APP_DETAIL_HOST, dead),
    ]);

    let error = fetch(client, "7350000000000000006", None)
        .await
        .expect_err("both chains dead must surface a Network error");

    assert!(
        matches!(error, AdapterError::Network { .. }),
        "expected Network, got {error:?}"
    );
    assert!(error.is_retryable(), "ERR-01: network is auto-retryable");
    assert_eq!(error.code(), "network");
}

#[tokio::test]
async fn app_device_rejection_retries_once_with_a_fresh_device() {
    // Web 403 → the App chain; the app detail keeps answering 200 with an
    // empty body, so the chain registers a fresh device and retries once
    // (MAX_APP_DEVICE_ATTEMPTS = 2), then gives up as SignFailure.
    let server = MockServer::start(vec![
        Rule::status(WEB_DETAIL_HOST, WEB_DETAIL_PATH, 403),
        Rule::json(APP_REGISTER_HOST, APP_REGISTER_PATH, APP_DEVICE_REGISTER),
        Rule::json(APP_DETAIL_HOST, APP_DETAIL_PATH, ""),
    ]);

    let error = fetch(mock_client(server.addr), "7350000000000000006", None)
        .await
        .expect_err("persistent device rejection must surface");

    match &error {
        AdapterError::SignFailure { platform, detail } => {
            assert_eq!(*platform, PLATFORM);
            assert!(
                detail.contains("kept answering 200 with no body"),
                "the failure must name the device-rejection loop: {detail}"
            );
        }
        other => panic!("expected SignFailure, got {other:?}"),
    }
    assert_eq!(error.code(), "sign_failure");
    assert!(
        error.is_retryable(),
        "ERR-01: sign failure is auto-retryable"
    );

    // The retry loop ran exactly twice, with a fresh device each round
    // (different cdid), matching the reference's evict-and-retry.
    let registers = server.requests_for(APP_REGISTER_HOST);
    assert_eq!(registers.len(), 2, "one register per device attempt");
    let details = server.requests_for(APP_DETAIL_HOST);
    assert_eq!(details.len(), 2, "one detail request per device attempt");
    let first_cdid = registers[0].query_pairs().get("cdid").cloned();
    let second_cdid = registers[1].query_pairs().get("cdid").cloned();
    assert_ne!(first_cdid, second_cdid, "the retry must use a fresh device");
    // Both detail requests went out with the device their round registered.
    assert_eq!(
        details[0]
            .query_pairs()
            .get("device_id")
            .map(String::as_str),
        Some("5123456789012345001")
    );
    assert_eq!(
        details[1]
            .query_pairs()
            .get("device_id")
            .map(String::as_str),
        Some("5123456789012345001"),
        "the mock's register answer serves the same ids — what differs is the cdid"
    );
}

#[tokio::test]
async fn app_detail_broken_stream_maps_to_a_network_error() {
    // A stream that breaks mid-body is transport, not a request-shape
    // refusal: the app detail announces a Content-Length it never
    // delivers, and the broken read must surface Network (ERR-01).
    let server = MockServer::start(vec![
        Rule::status(WEB_DETAIL_HOST, WEB_DETAIL_PATH, 403),
        Rule::json(APP_REGISTER_HOST, APP_REGISTER_PATH, APP_DEVICE_REGISTER),
        Rule {
            host: APP_DETAIL_HOST,
            path: APP_DETAIL_PATH,
            query_contains: None,
            response: MockResponse::Truncated { declared: 8192 },
        },
    ]);

    let error = fetch(mock_client(server.addr), "7350000000000000006", None)
        .await
        .expect_err("a broken app-detail stream must surface");

    assert!(
        matches!(error, AdapterError::Network { .. }),
        "expected Network, got {error:?}"
    );
    assert!(error.is_retryable());
    assert_eq!(server.requests_for(APP_DETAIL_HOST).len(), 1);
}

// ---------------------------------------------------------------------------
// 6. Terminal web answers — no fallback
// ---------------------------------------------------------------------------

#[tokio::test]
async fn non_story_filter_asks_the_next_aid_before_anything_else() {
    let server = MockServer::start(vec![
        Rule::json(WEB_DETAIL_HOST, WEB_DETAIL_PATH, DETAIL_FILTER_OTHER)
            .with_query_contains("aid", "6383"),
        Rule::json(WEB_DETAIL_HOST, WEB_DETAIL_PATH, DETAIL_VIDEO_CLEAN)
            .with_query_contains("aid", "1128"),
    ]);

    let meta = fetch(mock_client(server.addr), "7350000000000000001", None)
        .await
        .expect("the second aid serves the filtered content");

    // The aid cycle, in the reference's order.
    let requests = server.requests_for(WEB_DETAIL_HOST);
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[0].query_pairs().get("aid").map(String::as_str),
        Some("6383")
    );
    assert_eq!(
        requests[1].query_pairs().get("aid").map(String::as_str),
        Some("1128")
    );
    // No App fallback for a non-story filter.
    assert!(server.requests_for(APP_DETAIL_HOST).is_empty());
    assert_eq!(meta.work_id.as_str(), "7350000000000000001");
}

#[tokio::test]
async fn login_required_is_terminal_without_fallback() {
    let server = MockServer::start(vec![
        Rule::json(WEB_DETAIL_HOST, WEB_DETAIL_PATH, DETAIL_LOGIN_REQUIRED),
        Rule::json(APP_REGISTER_HOST, APP_REGISTER_PATH, APP_DEVICE_REGISTER),
        Rule::json(APP_DETAIL_HOST, APP_DETAIL_PATH, APP_DETAIL_STORY),
    ]);

    let error = fetch(mock_client(server.addr), "7350000000000000006", None)
        .await
        .expect_err("login-required must be terminal (ERR-04)");

    assert!(
        matches!(error, AdapterError::LoginExpired { .. }),
        "expected LoginExpired, got {error:?}"
    );
    assert!(!error.is_retryable(), "never silently retried");
    // The App chain must NOT be consulted for a session problem.
    assert!(server.requests_for(APP_REGISTER_HOST).is_empty());
    assert!(server.requests_for(APP_DETAIL_HOST).is_empty());
}

#[tokio::test]
async fn rate_limited_is_returned_without_fallback() {
    let server = MockServer::start(vec![
        Rule {
            host: WEB_DETAIL_HOST,
            path: WEB_DETAIL_PATH,
            query_contains: None,
            response: MockResponse::Status {
                status: 429,
                retry_after: Some(7),
            },
        },
        Rule::json(APP_REGISTER_HOST, APP_REGISTER_PATH, APP_DEVICE_REGISTER),
        Rule::json(APP_DETAIL_HOST, APP_DETAIL_PATH, APP_DETAIL_STORY),
    ]);

    let error = fetch(mock_client(server.addr), "7350000000000000006", None)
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
    assert!(server.requests_for(APP_DETAIL_HOST).is_empty());
}

#[tokio::test]
async fn answered_empty_without_filter_is_target_not_found() {
    let server = MockServer::start(web_serves(DETAIL_EMPTY));

    let error = fetch(mock_client(server.addr), "7350000000000009999", None)
        .await
        .expect_err("an answered-but-empty detail is TargetNotFound");

    match &error {
        AdapterError::TargetNotFound { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "7350000000000009999");
        }
        other => panic!("expected TargetNotFound, got {other:?}"),
    }
    assert!(!error.is_retryable());
    // The reference breaks the aid cycle on the first answered-but-empty
    // response (no filter reason): one definitive answer, no second aid,
    // no App fallback.
    let requests = server.requests_for(WEB_DETAIL_HOST);
    assert_eq!(requests.len(), 1);
    assert!(server.requests_for(APP_DETAIL_HOST).is_empty());
}

// ---------------------------------------------------------------------------
// 7. The registry route — single_work target → fetch_work_meta
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_registry_route_collects_the_parsed_single_work() {
    use lumicatch_lib::platform::AdapterRegistry;

    let server = MockServer::start(web_serves(DETAIL_VIDEO_CLEAN));
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(DouyinAdapter::with_client(mock_client(
        server.addr,
    ))));

    let target = registry
        .parse_url("https://www.douyin.com/video/7350000000000000001/")
        .await
        .expect("the registry routes the work link");
    assert_eq!(target.kind, TargetKind::SingleWork);
    assert!(
        matches!(target.reference, TargetRef::Work { ref work_id } if work_id.as_str() == "7350000000000000001")
    );
    assert_eq!(target.platform, PLATFORM);

    let adapter = registry.get(PLATFORM).expect("the douyin adapter");
    let meta = adapter
        .fetch_work_meta(&WorkId::new("7350000000000000001"), None)
        .await
        .expect("the registry-collected work normalizes");
    assert_eq!(meta.work_id.as_str(), "7350000000000000001");
    assert_eq!(meta.work_type, WorkType::Video);
}
