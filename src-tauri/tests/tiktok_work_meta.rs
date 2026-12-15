//! TikTok work-metadata collection suite (T 5.1 / FR-DL-01 采集, FR-DL-10,
//! FR-DL-11).
//!
//! The contract tests of the collection half, the douyin suite's
//! methodology verbatim (`tests/douyin_work_meta.rs` 的方法论): fixture
//! responses (in `tests/fixtures/tiktok/`, synthetic but field-faithful to
//! the TikTok web `itemStruct` family) served by a local mock TLS server,
//! driven through the real [`PlatformAdapter`] methods — signatures
//! computed by the real same-engine X-Bogus/msToken port (only the HTTP
//! responses are mocked). Every test client resolves the TikTok host onto
//! `127.0.0.1` through reqwest's DNS override, with `no_proxy()` so a
//! system proxy cannot sit in between.
//!
//! The decision table the suite pins (module doc of
//! `platform/tiktok/meta.rs` is the authority — every unverifiable
//! endpoint behavior is ASSUMPTION-flagged there):
//!
//! | Web answer | Expected |
//! |---|---|
//! | clean detail fixture | `WorkMeta` (watermark-first tiers, audit retained) |
//! | watermarked-only fixture | `WorkMeta` with `watermarked: true` (FR-DL-10-A2) |
//! | paid fixture | `AdapterError::PaidContent`, not retryable (FR-DL-11-A1) |
//! | restricted fixture | `AdapterError::DrmContent`, not retryable (FR-DL-11-A2) |
//! | photo fixture | image positions, hinted watermark, music |
//! | login required / rate limited | terminal `LoginExpired` / `RateLimited` |
//! | item-unavailable / answered-empty | `TargetNotFound`, one request, no retry |
//! | non-JSON / non-200 | `SignFailure`, retryable (ERR-01 — no App fallback in M5) |
//! | transport (dead host) | `Network`, retryable |
//!
//! The listing half walks the cursor chain to its end (the resolution, the
//! embedded-cursor grammar, the paid-entry stub, the private/unknown
//! author translations), and the registration lane pins the missing
//! `[tiktok]` section caliber (the loud skip, never a brick).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lumicatch_lib::platform::douyin::sign::error::SignError;
use lumicatch_lib::platform::tiktok::{TikTokAdapter, TiktokSignConfig, PLATFORM};
use lumicatch_lib::platform::{
    AdapterError, AdapterSession, AuthorId, ListRequest, MediaKind, PlatformAdapter, TargetKind,
    TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::platform::{AdapterRegistry, MediaResource};
use lumicatch_lib::utils::redact::redact;
use url::form_urlencoded;

// ---------------------------------------------------------------------------
// Fixtures (compile-time embedded — a missing or malformed one fails the build)
// ---------------------------------------------------------------------------

const DETAIL_VIDEO_CLEAN: &str = include_str!("fixtures/tiktok/detail_video_clean.json");
const DETAIL_VIDEO_WATERMARKED_ONLY: &str =
    include_str!("fixtures/tiktok/detail_video_watermarked_only.json");
const DETAIL_PHOTO: &str = include_str!("fixtures/tiktok/detail_photo.json");
const DETAIL_PAID: &str = include_str!("fixtures/tiktok/detail_paid.json");
const DETAIL_DRM: &str = include_str!("fixtures/tiktok/detail_drm.json");
const DETAIL_LOGIN_REQUIRED: &str = include_str!("fixtures/tiktok/detail_login_required.json");
const DETAIL_NOT_FOUND: &str = include_str!("fixtures/tiktok/detail_not_found.json");
const DETAIL_EMPTY: &str = include_str!("fixtures/tiktok/detail_empty.json");
const USER_DETAIL: &str = include_str!("fixtures/tiktok/user_detail.json");
const USER_DETAIL_PRIVATE: &str = include_str!("fixtures/tiktok/user_detail_private.json");
const USER_DETAIL_NOT_FOUND: &str = include_str!("fixtures/tiktok/user_detail_not_found.json");
const POSTS_PAGE1: &str = include_str!("fixtures/tiktok/posts_page1.json");
const POSTS_PAGE2: &str = include_str!("fixtures/tiktok/posts_page2.json");

// The mock backend serves TLS (the adapter's endpoints are https
// constants, so the resolve override delivers real TLS handshakes): a
// self-signed certificate for the mocked host, generated once and
// committed — synthetic, test-only, worthless outside this suite.
const MOCK_TLS_CERT: &str = include_str!("fixtures/tiktok/tls/mock_cert.pem");
const MOCK_TLS_CA: &str = include_str!("fixtures/tiktok/tls/ca_cert.pem");
const MOCK_TLS_KEY: &str = include_str!("fixtures/tiktok/tls/mock_cert_key.pem");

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
// The mock TikTok backend (std::net only — no new dev-dependencies)
// ---------------------------------------------------------------------------

/// A valid-shaped (164-char) session msToken — the shared engine's
/// `_is_valid_ms_token` rule, so the cookie value rides the requests
/// verbatim (a shorter value would be silently replaced by the composed
/// fallback — the composition gate).
const STALE_MS_TOKEN: &str = "mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm";

/// The endpoints the adapter contacts.
const WEB_HOST: &str = "www.tiktok.com";
const WEB_DETAIL_PATH: &str = "/api/item/detail/";
const USER_DETAIL_PATH: &str = "/api/user/detail/";
const POST_LIST_PATH: &str = "/api/post/item_list/";

/// One recorded request (the single-host mock records path, query, and
/// headers; the host is a constant of the rule table).
#[derive(Clone)]
struct Recorded {
    path: String,
    query: String,
    headers: Vec<(String, String)>,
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
}

/// One routing rule: (host, path) plus an optional query-parameter
/// condition (the resolution and pagination need key-aware answers),
/// first match wins.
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

    fn with_query_contains(mut self, key: &'static str, value: &'static str) -> Self {
        self.query_contains = Some((key, value));
        self
    }
}

/// A scripted local TLS HTTP/1.1 server on 127.0.0.1 — the douyin suite's
/// mock, verbatim (its note applies: this listener is addressed by exact
/// `SocketAddr` through the client's DNS override plus `no_proxy()`, so no
/// proxy can intercept).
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

    /// The requests served for one path, in arrival order.
    fn requests_for(&self, path: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.path == path)
            .collect()
    }
}

/// Serves one TLS connection: reads the head, records the request, answers
/// by the first matching rule.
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
    // Read the head (every request the adapter sends is a bodyless GET).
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
            record_and_answer(&head, rules, log, &mut stream);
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
    rules: &[Rule],
    log: &Mutex<Vec<Recorded>>,
    stream: &mut impl Write,
) {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or_default();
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
    log.lock().expect("request log").push(Recorded {
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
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

/// A client that routes the TikTok host onto the mock server, trusts the
/// mock's self-signed certificate, and never consults a system proxy.
/// Redirects stay off (the short-link expansion walks them itself).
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
        .resolve(WEB_HOST, addr)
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

/// The web-detail rule table serving one detail fixture.
fn web_serves(body: &'static str) -> Vec<Rule> {
    vec![Rule::json(WEB_HOST, WEB_DETAIL_PATH, body)]
}

/// Fetches a work through the real adapter and client.
async fn fetch(
    client: reqwest::Client,
    work_id: &str,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    TikTokAdapter::with_client(client)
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
        "MS4wLjABAAAA_synthetic-sec-uid-0001"
    );
    assert_eq!(meta.author.nickname, "拾光示例作者");
    assert_eq!(
        meta.author.avatar_url.as_deref(),
        Some("https://p16-sign.example/aweme/avatar/synthetic-avatar-0001.jpeg")
    );
    assert_eq!(
        meta.author.bio.as_deref(),
        Some("示例简介：合成数据，非真实账号")
    );
    // originCover beats cover (the bytedance preference).
    assert_eq!(
        meta.cover_url.as_deref(),
        Some("https://p19-sign.example/aweme/video-cover/synthetic-origin-cover-0001.jpeg")
    );

    // The tier ladder: every bitrateInfo tier enters, quality-labeled,
    // watermark-first (the playwm mirror of the 720p tier is dropped
    // because the tier has a clean mirror).
    let video: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Video)
        .collect();
    assert_eq!(video.len(), 3, "two clean mirrors + one clean 720p");
    assert_eq!(
        video[0].url,
        "https://v16-webapp.example/video/tos/synthetic-1080-0001.mp4"
    );
    assert_eq!(
        video[1].url,
        "https://v19-webapp.example/video/tos/synthetic-1080-mirror-0001.mp4"
    );
    assert_eq!(video[0].quality.as_deref(), Some("1080p"));
    assert_eq!(video[1].quality.as_deref(), Some("1080p"));
    assert_eq!(
        video[2].url,
        "https://v19-webapp.example/video/tos/synthetic-720-0001.mp4"
    );
    assert_eq!(video[2].quality.as_deref(), Some("720p"));
    assert!(video.iter().all(|entry| !entry.watermarked));
    assert!(video.iter().all(|entry| entry.position.is_none()));

    // The music track, never watermarked (contract).
    let music: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Audio)
        .collect();
    assert_eq!(music.len(), 1);
    assert_eq!(
        music[0].url,
        "https://v16-webapp.example/aweme/music/synthetic-music-0001.mp3"
    );
    assert!(!music[0].watermarked);

    // Audit retention: the response body, scrubbed — the fixture's
    // synthetic msToken key must not survive, the rest must.
    let retained = meta.raw_json.as_ref().expect("audit payload").as_str();
    assert_eq!(retained, redact(DETAIL_VIDEO_CLEAN));
    assert!(!retained.contains("synthetic-fixture-msToken"));
    assert!(retained.contains(r#""id": "7350000000000000001""#));
    // Rendering shows only the redacted marker, never the body.
    let rendered = format!("{meta:?}");
    assert!(
        rendered.contains("AuditPayload([redacted])"),
        "got: {rendered}"
    );

    // Exactly one web request.
    assert_eq!(server.requests_for(WEB_DETAIL_PATH).len(), 1);
}

#[tokio::test]
async fn web_detail_without_session_sends_the_anonymous_shape() {
    let server = MockServer::start(web_serves(DETAIL_VIDEO_CLEAN));

    fetch(mock_client(server.addr), "7350000000000000001", None)
        .await
        .expect("the clean fixture collects anonymously");

    let request = &server.requests_for(WEB_DETAIL_PATH)[0];
    assert_eq!(request.path, WEB_DETAIL_PATH);
    let query = request.query_pairs();
    assert_eq!(
        query.get("itemId").map(String::as_str),
        Some("7350000000000000001")
    );
    // The platform parameters ride from sign_config.toml's [tiktok]
    // section (换参数改配置即可 — the shipped values are what the repo
    // config carries).
    let config = TiktokSignConfig::load_default().expect("the repo sign config loads");
    assert_eq!(
        query.get("aid").map(String::as_str),
        Some(config.web_aid.to_string().as_str())
    );
    assert_eq!(
        query.get("app_name").map(String::as_str),
        Some(config.app_name.as_str())
    );
    assert_eq!(query.get("channel").map(String::as_str), Some("tiktok_web"));
    assert_eq!(
        query.get("device_platform").map(String::as_str),
        Some("web_pc")
    );
    // The composed fallback msToken: 182 alphabet chars + `==` (184).
    let ms_token = query.get("msToken").expect("msToken param");
    assert_eq!(ms_token.len(), 184);
    assert!(ms_token.ends_with("=="));
    // The real sign engine's X-Bogus token rides the query (28 chars, the
    // engine's fixed shape).
    let x_bogus = query.get("X-Bogus").expect("the X-Bogus param");
    assert_eq!(x_bogus.len(), 28, "the engine's 28-char token shape");
    // No Cookie header without a session.
    assert!(request.header("cookie").is_none());
}

#[tokio::test]
async fn session_cookies_shape_the_web_request() {
    let server = MockServer::start(web_serves(DETAIL_VIDEO_CLEAN));
    // A cookie set a logged-in browser would export, synthetic values;
    // the msToken is valid-shaped so it rides the parameter verbatim.
    let session = AdapterSession::new(format!(
        "msToken={STALE_MS_TOKEN}; sessionid=synthetic-session-0001; ttwid=synthetic-ttwid-0001"
    ));

    fetch(
        mock_client(server.addr),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the clean fixture collects with a session");

    let request = &server.requests_for(WEB_DETAIL_PATH)[0];
    let query = request.query_pairs();
    // The session's msToken rides the parameter, not the fallback.
    assert_eq!(
        query.get("msToken").map(String::as_str),
        Some(STALE_MS_TOKEN)
    );
    // The Cookie header carries the session verbatim.
    let cookie = request.header("cookie").expect("Cookie header");
    assert!(cookie.contains(&format!("msToken={STALE_MS_TOKEN}")));
    assert!(cookie.contains("sessionid=synthetic-session-0001"));
    assert!(cookie.contains("ttwid=synthetic-ttwid-0001"));
    // The signature rides the query either way.
    assert!(request.query_pairs().contains_key("X-Bogus"));
}

/// The anti-bot soft refresh (the douyin ACC-03 caliber): a well-formed
/// cookie msToken whose request the mock answers with the empty-200
/// marker is silently replaced by a freshly composed fallback and the
/// same request retried once; the retry's answer lands the work. Exactly
/// two web requests.
#[tokio::test]
async fn an_expired_ms_token_is_silently_refreshed_and_the_retry_lands() {
    // The stale token's request answers the anti-bot marker; every other
    // request (the refreshed fallback token's) serves the clean detail —
    // first match wins, so the stale-specific rule fronts the generic
    // one.
    let server = MockServer::start(vec![
        Rule::json(WEB_HOST, WEB_DETAIL_PATH, "").with_query_contains("msToken", STALE_MS_TOKEN),
        Rule::json(WEB_HOST, WEB_DETAIL_PATH, DETAIL_VIDEO_CLEAN),
    ]);

    let session = AdapterSession::new(format!(
        "msToken={STALE_MS_TOKEN}; sessionid=refresh-a; ttwid=refresh-t"
    ));
    let meta = fetch(
        mock_client(server.addr),
        "7350000000000000001",
        Some(&session),
    )
    .await
    .expect("the soft-refreshed retry collects the work");

    assert_eq!(meta.work_id.as_str(), "7350000000000000001");
    let web = server.requests_for(WEB_DETAIL_PATH);
    assert_eq!(web.len(), 2, "the anti-bot marker cost exactly one retry");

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

/// A marker that **persists** past the one refresh-retry degrades to the
/// module doc's `SignFailure` row (ERR-01, retryable — the engine's
/// wait-retry loop's fuel; there is no App fallback in the M5 TikTok
/// chain).
#[tokio::test]
async fn a_persistent_anti_bot_marker_is_a_sign_failure() {
    let server = MockServer::start(web_serves(""));

    let error = fetch(mock_client(server.addr), "7350000000000000001", None)
        .await
        .expect_err("the persistent marker must surface");

    match &error {
        AdapterError::SignFailure { platform, detail } => {
            assert_eq!(*platform, PLATFORM);
            assert!(
                detail.contains("empty body"),
                "the failure must name the marker: {detail}"
            );
        }
        other => panic!("expected SignFailure, got {other:?}"),
    }
    assert_eq!(error.code(), "sign_failure");
    assert!(error.is_retryable(), "ERR-01: the sign family retries");
    assert_eq!(
        server.requests_for(WEB_DETAIL_PATH).len(),
        2,
        "one retry, then the degrade"
    );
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
    let video: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Video)
        .collect();
    assert_eq!(video.len(), 1, "only the first watermarked mirror is kept");
    assert_eq!(
        video[0].url,
        "https://v16-webapp.example/video/tos/watermark-synthetic-download-0002.mp4"
    );
    assert!(video[0].watermarked, "the watermark mark must be recorded");
    assert_eq!(video[0].quality.as_deref(), Some("540p"));
    // The mark is the metadata channel the pipeline records in the entry.
    assert!(meta.media.iter().any(|entry| entry.watermarked));
}

// ---------------------------------------------------------------------------
// 3. The photo (图集) work — positions, hinted watermark, music
// ---------------------------------------------------------------------------

#[tokio::test]
async fn photo_work_normalizes_positions_hinted_marks_and_music() {
    let server = MockServer::start(web_serves(DETAIL_PHOTO));

    let meta = fetch(mock_client(server.addr), "7350000000000000005", None)
        .await
        .expect("the photo fixture collects");

    assert_eq!(meta.work_type, WorkType::ImageGallery);
    assert_eq!(meta.title.as_deref(), Some("示例图集：三张合成图片"));

    let images: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Image)
        .collect();
    assert_eq!(images.len(), 3);
    // Positions 1..=3, in item order.
    for (index, image) in images.iter().enumerate() {
        assert_eq!(image.position, Some(index as u32 + 1));
    }
    // The hinted URL entry survives with its watermark mark (the per-entry
    // A2 shape).
    assert_eq!(
        images[1].url,
        "https://p16-sign.example/aweme/photo/watermark-synthetic-photo-2-0005.jpeg"
    );
    assert!(images[1].watermarked);
    assert!(!images[0].watermarked);
    assert!(!images[2].watermarked);

    // The music track last, never watermarked.
    let music: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Audio)
        .collect();
    assert_eq!(music.len(), 1);
    assert!(!music[0].watermarked);

    // No sensitive keys in this fixture → the audit payload is verbatim.
    let retained = meta.raw_json.as_ref().expect("audit payload").as_str();
    assert_eq!(retained, DETAIL_PHOTO);
}

// ---------------------------------------------------------------------------
// 4. Paid / DRM refusal (FR-DL-11)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn paid_work_is_rejected_without_retry() {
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
async fn drm_work_is_rejected_without_retry() {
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
// 5. Terminal and retryable web answers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rate_limited_answer_maps_to_rate_limited() {
    let server = MockServer::start(vec![Rule {
        host: WEB_HOST,
        path: WEB_DETAIL_PATH,
        query_contains: None,
        response: MockResponse::Status {
            status: 429,
            retry_after: Some(7),
        },
    }]);

    let error = fetch(mock_client(server.addr), "7350000000000000001", None)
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
    assert_eq!(server.requests_for(WEB_DETAIL_PATH).len(), 1);
}

#[tokio::test]
async fn login_required_answer_is_terminal() {
    let server = MockServer::start(web_serves(DETAIL_LOGIN_REQUIRED));

    let error = fetch(mock_client(server.addr), "7350000000000000001", None)
        .await
        .expect_err("login-required must be terminal (ERR-04)");

    assert!(
        matches!(error, AdapterError::LoginExpired { .. }),
        "expected LoginExpired, got {error:?}"
    );
    assert!(!error.is_retryable(), "never silently retried");
    assert_eq!(error.code(), "login_expired");
    assert_eq!(server.requests_for(WEB_DETAIL_PATH).len(), 1);
}

#[tokio::test]
async fn item_unavailable_answer_is_target_not_found() {
    let server = MockServer::start(web_serves(DETAIL_NOT_FOUND));

    let error = fetch(mock_client(server.addr), "7350000000000009999", None)
        .await
        .expect_err("the item-unavailable code is TargetNotFound");

    match &error {
        AdapterError::TargetNotFound { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "7350000000000009999");
        }
        other => panic!("expected TargetNotFound, got {other:?}"),
    }
    assert!(!error.is_retryable());
    assert_eq!(server.requests_for(WEB_DETAIL_PATH).len(), 1);
}

#[tokio::test]
async fn answered_empty_without_item_struct_is_target_not_found() {
    let server = MockServer::start(web_serves(DETAIL_EMPTY));

    let error = fetch(mock_client(server.addr), "7350000000000008888", None)
        .await
        .expect_err("an answered-but-empty detail is TargetNotFound");

    assert!(
        matches!(error, AdapterError::TargetNotFound { .. }),
        "expected TargetNotFound, got {error:?}"
    );
    assert!(!error.is_retryable());
    assert_eq!(
        server.requests_for(WEB_DETAIL_PATH).len(),
        1,
        "one definitive answer, no soft-refresh detour for a JSON body"
    );
}

#[tokio::test]
async fn a_non_json_answer_is_a_sign_failure() {
    // A 200 with a non-JSON body: answered-but-unusable — the retryable
    // sign family (no App fallback in the M5 TikTok chain).
    let server = MockServer::start(vec![Rule {
        host: WEB_HOST,
        path: WEB_DETAIL_PATH,
        query_contains: None,
        response: MockResponse::Json {
            status: 200,
            body: "not json at all",
        },
    }]);

    let error = fetch(mock_client(server.addr), "7350000000000000001", None)
        .await
        .expect_err("a non-JSON answer must surface");

    match &error {
        AdapterError::SignFailure { platform, detail } => {
            assert_eq!(*platform, PLATFORM);
            assert!(
                detail.contains("non-JSON"),
                "the failure must name the shape: {detail}"
            );
        }
        other => panic!("expected SignFailure, got {other:?}"),
    }
    assert!(error.is_retryable(), "ERR-01: the sign family retries");
    assert_eq!(error.code(), "sign_failure");
}

#[tokio::test]
async fn a_dead_host_is_a_network_error() {
    // The host resolves onto a dead port — the transport failure mode.
    let error = fetch(mock_client(dead_port()), "7350000000000000001", None)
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
// 6. The posts listing — resolution, cursor chain, stubs, visibility
// ---------------------------------------------------------------------------

/// The rule table walking the standard author's listing: the resolution
/// plus both pages.
fn author_serves() -> Vec<Rule> {
    vec![
        Rule::json(WEB_HOST, USER_DETAIL_PATH, USER_DETAIL)
            .with_query_contains("uniqueId", "synthetic.user.01"),
        Rule::json(WEB_HOST, POST_LIST_PATH, POSTS_PAGE1).with_query_contains("cursor", "0"),
        Rule::json(WEB_HOST, POST_LIST_PATH, POSTS_PAGE2).with_query_contains("cursor", "20"),
    ]
}

#[tokio::test]
async fn posts_listing_walks_the_cursor_chain_to_its_end() {
    let server = MockServer::start(author_serves());
    let adapter = TikTokAdapter::with_client(mock_client(server.addr));
    let request = ListRequest::author(TargetKind::AuthorPosts, AuthorId::new("synthetic.user.01"));

    // Page 1: the resolution round-trip plus the first listing page.
    let first = adapter
        .list_page(&request, None, None)
        .await
        .expect("the first page collects");
    assert_eq!(
        first
            .items
            .iter()
            .map(|meta| meta.work_id.as_str())
            .collect::<Vec<_>>(),
        ["7350000000000000101", "7350000000000000102"]
    );
    // The paid entry degrades to an identity-only stub — the page itself
    // never fails because one of its works is paid (the item's own fetch
    // owns the refusal, FR-DL-11).
    let stub = &first.items[1];
    assert!(stub.media.is_empty());
    assert_eq!(
        stub.author.author_id.as_str(),
        "MS4wLjABAAAA_synthetic-sec-uid-0001"
    );
    assert!(stub.raw_json.is_none(), "the stub retains no audit body");
    // The clean entry retains its own JSON as the audit payload.
    assert!(first.items[0].raw_json.is_some());

    // The continuation cursor embeds the resolved secUid (the walk's
    // grammar: the next page skips the resolution).
    let cursor = first.next_cursor.expect("page 1 announces page 2");
    assert_eq!(
        cursor.as_str(),
        "sec:MS4wLjABAAAA_synthetic-sec-uid-0001:20"
    );

    // Page 2: no resolution round-trip, the embedded id keys the page.
    let second = adapter
        .list_page(&request, Some(cursor), None)
        .await
        .expect("the second page collects");
    assert_eq!(
        second
            .items
            .iter()
            .map(|meta| meta.work_id.as_str())
            .collect::<Vec<_>>(),
        ["7350000000000000201"]
    );
    assert!(
        second.next_cursor.is_none(),
        "an empty next_cursor ends the listing"
    );

    // The request ledger: one resolution, then one listing request per
    // page — page 2 carried the embedded secUid and the cursor.
    let resolutions = server.requests_for(USER_DETAIL_PATH);
    assert_eq!(resolutions.len(), 1, "the resolution ran exactly once");
    assert_eq!(
        resolutions[0]
            .query_pairs()
            .get("uniqueId")
            .map(String::as_str),
        Some("synthetic.user.01")
    );
    let pages = server.requests_for(POST_LIST_PATH);
    assert_eq!(pages.len(), 2);
    let second_page = pages[1].query_pairs();
    assert_eq!(
        second_page.get("secUid").map(String::as_str),
        Some("MS4wLjABAAAA_synthetic-sec-uid-0001"),
        "the embedded id keyed the second page"
    );
    assert_eq!(second_page.get("cursor").map(String::as_str), Some("20"));
    assert!(second_page.contains_key("X-Bogus"));
}

#[tokio::test]
async fn a_private_author_refuses_as_target_not_public() {
    let server = MockServer::start(vec![Rule::json(
        WEB_HOST,
        USER_DETAIL_PATH,
        USER_DETAIL_PRIVATE,
    )
    .with_query_contains("uniqueId", "synthetic.user.private")]);
    let adapter = TikTokAdapter::with_client(mock_client(server.addr));
    let request = ListRequest::author(
        TargetKind::AuthorPosts,
        AuthorId::new("synthetic.user.private"),
    );

    // The J2-E2 visibility signal: a private account's posts listing is
    // not public — intercepted before any listing page.
    let error = adapter
        .list_page(&request, None, None)
        .await
        .expect_err("the private author must refuse");
    match &error {
        AdapterError::TargetNotPublic { platform, kind } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(*kind, TargetKind::AuthorPosts);
        }
        other => panic!("expected TargetNotPublic, got {other:?}"),
    }
    assert!(!error.is_retryable());
    assert_eq!(error.code(), "target_not_public");
    assert!(
        server.requests_for(POST_LIST_PATH).is_empty(),
        "the refusal lands before any listing page"
    );

    // The default probe_visibility rides the same translation.
    let probe = adapter.probe_visibility(&request, None).await;
    assert!(
        matches!(
            probe,
            Err(AdapterError::TargetNotPublic {
                kind: TargetKind::AuthorPosts,
                ..
            })
        ),
        "the default probe surfaces the same signal, got {probe:?}"
    );
}

#[tokio::test]
async fn an_unknown_author_refuses_as_target_not_found() {
    let server = MockServer::start(vec![Rule::json(
        WEB_HOST,
        USER_DETAIL_PATH,
        USER_DETAIL_NOT_FOUND,
    )
    .with_query_contains("uniqueId", "synthetic.user.gone")]);
    let adapter = TikTokAdapter::with_client(mock_client(server.addr));
    let request = ListRequest::author(
        TargetKind::AuthorPosts,
        AuthorId::new("synthetic.user.gone"),
    );

    let error = adapter
        .list_page(&request, None, None)
        .await
        .expect_err("the unknown author must refuse");
    match &error {
        AdapterError::TargetNotFound { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(
                work_id.as_str(),
                "synthetic.user.gone",
                "the handle rides the work_id slot (the named-thing shape)"
            );
        }
        other => panic!("expected TargetNotFound, got {other:?}"),
    }
    assert!(!error.is_retryable());
}

#[tokio::test]
async fn a_login_required_resolution_is_terminal() {
    let server = MockServer::start(vec![Rule::json(
        WEB_HOST,
        USER_DETAIL_PATH,
        DETAIL_LOGIN_REQUIRED,
    )
    .with_query_contains("uniqueId", "synthetic.user.locked")]);
    let adapter = TikTokAdapter::with_client(mock_client(server.addr));
    let request = ListRequest::author(
        TargetKind::AuthorPosts,
        AuthorId::new("synthetic.user.locked"),
    );

    let error = adapter
        .list_page(&request, None, None)
        .await
        .expect_err("the login-required resolution must be terminal");
    assert!(
        matches!(error, AdapterError::LoginExpired { .. }),
        "expected LoginExpired, got {error:?}"
    );
    assert!(!error.is_retryable());
    assert_eq!(error.code(), "login_expired");
}

/// The undeclared kinds refuse up front (the honest declaration's
/// execution half): every like/collection/own/following kind has no M5
/// lane, so none of them ever reaches the network at all.
#[tokio::test]
async fn undeclared_kinds_refuse_without_a_session() {
    let server = MockServer::start(Vec::new());
    let adapter = TikTokAdapter::with_client(mock_client(server.addr));

    let undeclared = [
        ListRequest::author(TargetKind::AuthorLikes, AuthorId::new("synthetic.user.01")),
        ListRequest::author(
            TargetKind::AuthorCollections,
            AuthorId::new("synthetic.user.01"),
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
// 7. The registry route — end to end and per platform
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_registry_route_collects_the_parsed_single_work() {
    let server = MockServer::start(web_serves(DETAIL_VIDEO_CLEAN));
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(TikTokAdapter::with_client(mock_client(
        server.addr,
    ))));

    let target = registry
        .parse_url("https://www.tiktok.com/@synthetic.user.01/video/7350000000000000001/")
        .await
        .expect("the registry routes the work link");
    assert_eq!(target.platform, PLATFORM);
    assert_eq!(target.kind, TargetKind::SingleWork);
    assert!(
        matches!(target.reference, TargetRef::Work { ref work_id } if work_id.as_str() == "7350000000000000001")
    );

    let adapter = registry.get(PLATFORM).expect("the TikTok adapter");
    let meta = adapter
        .fetch_work_meta(&WorkId::new("7350000000000000001"), None)
        .await
        .expect("the registry-collected work normalizes");
    assert_eq!(meta.work_id.as_str(), "7350000000000000001");
    assert_eq!(meta.work_type, WorkType::Video);
    // The parsed profile target maps onto the listing request the
    // pipeline pages.
    let profile = registry
        .parse_url("https://www.tiktok.com/@synthetic.user.01")
        .await
        .expect("the profile URL parses");
    assert_eq!(profile.platform, PLATFORM);
    assert_eq!(profile.kind, TargetKind::AuthorPosts);
}

/// Two registered platforms route their own URLs to their own adapters —
/// the registry is the only router, and the claim domains are disjoint.
#[tokio::test]
async fn two_platforms_route_to_their_own_adapters() {
    let server = MockServer::start(Vec::new());
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(
        lumicatch_lib::platform::douyin::DouyinAdapter::with_client(mock_client(server.addr)),
    ));
    registry.register(Box::new(TikTokAdapter::with_client(mock_client(
        server.addr,
    ))));

    let table = [
        (
            "https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/",
            Some(PLATFORM),
        ),
        ("https://www.tiktok.com/@synthetic.user.01", Some(PLATFORM)),
        (
            "https://www.douyin.com/video/7301929012345678901/",
            Some(lumicatch_lib::platform::douyin::PLATFORM),
        ),
        (
            "https://v.douyin.com/iR2ABCD/",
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
    // Both platforms are registered, in wiring order.
    assert_eq!(
        registry.platforms().collect::<Vec<_>>(),
        [lumicatch_lib::platform::douyin::PLATFORM, PLATFORM]
    );
}

// ---------------------------------------------------------------------------
// 8. The missing-[tiktok]-section caliber (缺段行为)
// ---------------------------------------------------------------------------

/// The missing-section caliber (module docs of `platform/tiktok/sign`):
/// an older config without `[tiktok]` is a **loud skip, never a brick** —
/// the adapter is not registered, so TikTok links answer `unsupported_link`
/// through the registry's own unclaimed-link path while the rest of the
/// registry is untouched.
#[test]
fn a_missing_tiktok_section_skips_registration_loudly() {
    // The exact error shape an old config produces (the sign.rs suite pins
    // the loader itself against temp files; here the decision seam
    // consumes the outcome).
    let old_config_error = SignError::ConfigMissing {
        path: std::path::PathBuf::from("sign_config.toml"),
        key: "tiktok",
        expected: "a table",
    };

    let mut registry = AdapterRegistry::new();
    // A sibling platform rides along (the mock client, never fetched —
    // the point is the registry's health around the skip).
    let sibling = MockServer::start(Vec::new());
    registry.register(Box::new(
        lumicatch_lib::platform::douyin::DouyinAdapter::with_client(mock_client(sibling.addr)),
    ));
    lumicatch_lib::platform::tiktok::register_with(&mut registry, Err(old_config_error));

    // The skip: no TikTok adapter — TikTok links are unclaimed (the
    // registry's standard unclaimed-link path answers them), while
    // douyin is untouched.
    assert!(registry.get(PLATFORM).is_none());
    assert!(
        registry
            .find_by_url("https://www.tiktok.com/@user/video/1")
            .is_none(),
        "the unregistered platform claims no URL"
    );
    assert!(
        registry
            .find_by_url("https://www.douyin.com/video/7301929012345678901/")
            .is_some(),
        "the sibling platform survives the loud skip"
    );
}

/// The restored section registers and claims (the other half of the
/// decision seam).
#[test]
fn a_present_tiktok_section_registers_and_claims() {
    let server = MockServer::start(Vec::new());
    let mut registry = AdapterRegistry::new();
    lumicatch_lib::platform::tiktok::register_with(
        &mut registry,
        Ok(TikTokAdapter::with_client(mock_client(server.addr))),
    );

    assert_eq!(
        registry.get(PLATFORM).map(|adapter| adapter.platform()),
        Some(PLATFORM)
    );
    assert!(registry
        .find_by_url("https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/")
        .is_some());
}
