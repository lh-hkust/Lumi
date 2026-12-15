//! Kuaishou work-metadata collection suite (T 5.3 / FR-DL-01 采集, FR-DL-10,
//! FR-DL-11).
//!
//! The contract tests of the collection half, the douyin/TikTok suites'
//! methodology verbatim (`tests/tiktok_work_meta.rs` 的方法论): fixture
//! responses (in `tests/fixtures/kuaishou/`, synthetic but field-faithful to
//! the Kuaishou web GraphQL answer family) served by a local mock TLS
//! server, driven through the real [`PlatformAdapter`] methods — the
//! GraphQL request grammar rides the real chain (which sends no signature,
//! so there is no signing to fake; only the HTTP responses are mocked).
//! Every test client resolves the Kuaishou host onto `127.0.0.1` through
//! reqwest's DNS override, with `no_proxy()` so a system proxy cannot sit
//! in between. The mock routes by the POST body's operation name and
//! variables (the GraphQL endpoint is one path — the operation is the
//! route).
//!
//! The decision table the suite pins (module doc of
//! `platform/kuaishou/meta.rs` is the authority — every unverifiable
//! endpoint behavior is ASSUMPTION-flagged there):
//!
//! | GraphQL answer | Expected |
//! |---|---|
//! | clean detail fixture | `WorkMeta` (watermark-first tiers, audit retained) |
//! | watermarked-only fixture | `WorkMeta` with `watermarked: true` (FR-DL-10-A2) |
//! | paid fixture | `AdapterError::PaidContent`, not retryable (FR-DL-11-A1) |
//! | restricted fixture | `AdapterError::DrmContent`, not retryable (FR-DL-11-A2) |
//! | gallery fixture | image positions, hinted watermark |
//! | login required / rate limited | terminal `LoginExpired` / `RateLimited` |
//! | item-unavailable / answered-empty | `TargetNotFound`, one request, no retry |
//! | non-JSON / non-200 / empty body | `SignFailure`, retryable (ERR-01 — the answered-but-unusable bucket for this unsigned chain, module doc) |
//! | transport (dead host) | `Network`, retryable |
//!
//! The listing half walks the pcursor chain to its end (the paid-entry
//! stub, the private-profile refusal, the empty-profile trait defaults),
//! and the registration lane pins the missing `[kuaishou]` section caliber
//! (the loud skip, never a brick).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lumicatch_lib::platform::douyin::sign::error::SignError;
use lumicatch_lib::platform::kuaishou::{KuaishouAdapter, KuaishouSignConfig, PLATFORM};
use lumicatch_lib::platform::{
    AdapterError, AdapterSession, AuthorId, ListRequest, MediaKind, PlatformAdapter, TargetKind,
    TargetRef, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::platform::{AdapterRegistry, MediaResource};
use lumicatch_lib::utils::redact::redact;

// ---------------------------------------------------------------------------
// Fixtures (compile-time embedded — a missing or malformed one fails the build)
// ---------------------------------------------------------------------------

const DETAIL_VIDEO_CLEAN: &str = include_str!("fixtures/kuaishou/detail_video_clean.json");
const DETAIL_VIDEO_WATERMARKED_ONLY: &str =
    include_str!("fixtures/kuaishou/detail_video_watermarked_only.json");
const DETAIL_GALLERY: &str = include_str!("fixtures/kuaishou/detail_gallery.json");
const DETAIL_PAID: &str = include_str!("fixtures/kuaishou/detail_paid.json");
const DETAIL_DRM: &str = include_str!("fixtures/kuaishou/detail_drm.json");
const DETAIL_LOGIN_REQUIRED: &str = include_str!("fixtures/kuaishou/detail_login_required.json");
const DETAIL_NOT_FOUND: &str = include_str!("fixtures/kuaishou/detail_not_found.json");
const DETAIL_EMPTY: &str = include_str!("fixtures/kuaishou/detail_empty.json");
const PROFILE_PAGE1: &str = include_str!("fixtures/kuaishou/profile_page1.json");
const PROFILE_PAGE2: &str = include_str!("fixtures/kuaishou/profile_page2.json");
const PROFILE_NOT_PUBLIC: &str = include_str!("fixtures/kuaishou/profile_not_public.json");
const PROFILE_EMPTY: &str = include_str!("fixtures/kuaishou/profile_empty.json");

// The mock backend serves TLS (the adapter's endpoint is an https
// constant, so the resolve override delivers real TLS handshakes): a
// self-signed certificate for the mocked host, generated once and
// committed — synthetic, test-only, worthless outside this suite.
const MOCK_TLS_CERT: &str = include_str!("fixtures/kuaishou/tls/mock_cert.pem");
const MOCK_TLS_CA: &str = include_str!("fixtures/kuaishou/tls/ca_cert.pem");
const MOCK_TLS_KEY: &str = include_str!("fixtures/kuaishou/tls/mock_cert_key.pem");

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
// The mock Kuaishou GraphQL backend (std::net only — no new dev-dependencies)
// ---------------------------------------------------------------------------

/// The endpoints the adapter contacts.
const WEB_HOST: &str = "www.kuaishou.com";
const GRAPHQL_PATH: &str = "/graphql";

/// One recorded request: the endpoint path, the GraphQL operation plus its
/// variables, the headers, and the raw body (the query-text assertions read
/// it).
#[derive(Clone)]
struct Recorded {
    path: String,
    operation: String,
    variables: HashMap<String, String>,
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

    /// The recorded value of a GraphQL variable.
    fn variable(&self, name: &str) -> Option<&str> {
        self.variables.get(name).map(String::as_str)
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

/// One routing rule: the GraphQL operation plus an optional
/// variable-value condition (the detail and the pagination need
/// variable-aware answers), first match wins.
struct Rule {
    operation: &'static str,
    variable: Option<(&'static str, &'static str)>,
    response: MockResponse,
}

impl Rule {
    fn json(operation: &'static str, body: &'static str) -> Self {
        Self {
            operation,
            variable: None,
            response: MockResponse::Json { status: 200, body },
        }
    }

    fn with_variable(mut self, key: &'static str, value: &'static str) -> Self {
        self.variable = Some((key, value));
        self
    }

    fn status(operation: &'static str, status: u16, retry_after: Option<u16>) -> Self {
        Self {
            operation,
            variable: None,
            response: MockResponse::Status {
                status,
                retry_after,
            },
        }
    }
}

/// A scripted local TLS HTTP/1.1 server on 127.0.0.1 — the douyin/TikTok
/// suites' mock, verbatim (its note applies: this listener is addressed by
/// exact `SocketAddr` through the client's DNS override plus `no_proxy()`,
/// so no proxy can intercept), extended to read the GraphQL POST body the
/// routing keys on.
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

    /// The requests served for one GraphQL operation, in arrival order.
    fn requests_for(&self, operation: &str) -> Vec<Recorded> {
        self.requests()
            .into_iter()
            .filter(|request| request.operation == operation)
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
    let _method = parts.next().unwrap_or_default();
    let path = parts
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default()
        .to_owned();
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

    // The GraphQL route: the POST body carries the operation name and the
    // variables the rules key on.
    let body_json: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
    let operation = body_json["operationName"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let variables: HashMap<String, String> = body_json["variables"]
        .as_object()
        .map(|object| {
            object
                .iter()
                .filter_map(|(name, value)| {
                    value.as_str().map(|value| (name.clone(), value.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default();
    log.lock().expect("request log").push(Recorded {
        path,
        operation: operation.clone(),
        variables: variables.clone(),
        headers,
        body: String::from_utf8_lossy(body).into_owned(),
    });

    if host != WEB_HOST {
        let response =
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned();
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        return;
    }

    let matched = rules.iter().find(|rule| {
        rule.operation == operation
            && rule.variable.map_or(true, |(key, value)| {
                variables.get(key).is_some_and(|recorded| recorded == value)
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

/// A client that routes the Kuaishou host onto the mock server, trusts the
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

/// The GraphQL detail rule table serving one detail fixture.
fn detail_serves(body: &'static str) -> Vec<Rule> {
    vec![Rule::json("visionVideoDetail", body)]
}

/// Fetches a work through the real adapter and client.
async fn fetch(
    client: reqwest::Client,
    work_id: &str,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    KuaishouAdapter::with_client(client)
        .fetch_work_meta(&WorkId::new(work_id), session)
        .await
}

// ---------------------------------------------------------------------------
// 1. The clean video work — normalization + tiers + audit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn graphql_detail_normalizes_a_clean_video_work() {
    let server = MockServer::start(detail_serves(DETAIL_VIDEO_CLEAN));

    let meta = fetch(mock_client(server.addr), "3xsynthetic0001", None)
        .await
        .expect("the clean fixture collects");

    assert_eq!(meta.platform, PLATFORM);
    assert_eq!(meta.work_id.as_str(), "3xsynthetic0001");
    assert_eq!(meta.work_type, WorkType::Video);
    assert_eq!(meta.title.as_deref(), Some("示例视频：城市夜景延时摄影"));
    assert_eq!(
        meta.description.as_deref(),
        Some("示例视频：城市夜景延时摄影")
    );
    assert_eq!(meta.published_at, Some(1730200000));
    assert_eq!(meta.author.author_id.as_str(), "3xsyntheticuser0001");
    assert_eq!(meta.author.nickname, "拾光示例作者");
    assert_eq!(
        meta.author.avatar_url.as_deref(),
        Some("https://p16-sign.example/aweme/avatar/synthetic-avatar-0001.jpeg")
    );
    assert!(
        meta.author.bio.is_none(),
        "the kuaishou photo author block carries no bio"
    );
    assert_eq!(
        meta.cover_url.as_deref(),
        Some("https://p16-sign.example/aweme/video-cover/synthetic-cover-0001.jpeg")
    );

    // The tier ladder: every manifest representation tier enters,
    // quality-labeled, watermark-first (the playwm mirror of the 720p tier
    // is dropped because the tier has a clean backupUrl).
    let video: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Video)
        .collect();
    assert_eq!(video.len(), 3, "two clean 1080 mirrors + one clean 720p");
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

    // Audit retention: the response body, scrubbed — the fixture's
    // synthetic token key must not survive, the rest must.
    let retained = meta.raw_json.as_ref().expect("audit payload").as_str();
    assert_eq!(retained, redact(DETAIL_VIDEO_CLEAN));
    assert!(!retained.contains("synthetic-fixture-token"));
    assert!(retained.contains(r#""id": "3xsynthetic0001""#));
    // Rendering shows only the redacted marker, never the body.
    let rendered = format!("{meta:?}");
    assert!(
        rendered.contains("AuditPayload([redacted])"),
        "got: {rendered}"
    );

    // Exactly one GraphQL request.
    assert_eq!(server.requests_for("visionVideoDetail").len(), 1);
}

/// The anonymous request shape: the POST grammar, the `did` device cookie
/// from the repo's `[kuaishou]` table (换参改配置即可 — the shipped values
/// are what the repo config carries), and the shared web headers.
#[tokio::test]
async fn graphql_detail_without_session_sends_the_anonymous_shape() {
    let server = MockServer::start(detail_serves(DETAIL_VIDEO_CLEAN));

    fetch(mock_client(server.addr), "3xsynthetic0001", None)
        .await
        .expect("the clean fixture collects anonymously");

    let request = &server.requests_for("visionVideoDetail")[0];
    // The endpoint: every GraphQL operation rides the one POST path.
    assert_eq!(request.path, GRAPHQL_PATH);
    // The POST body: the operation name, the variables, and the document.
    let body: serde_json::Value =
        serde_json::from_str(&request.body).expect("the request body parses");
    assert_eq!(body["operationName"], "visionVideoDetail");
    assert_eq!(body["variables"]["photoId"], "3xsynthetic0001");
    assert!(
        body["query"]
            .as_str()
            .expect("the query field")
            .starts_with("query visionVideoDetail("),
        "the document rides the body"
    );
    // The device cookie rides from sign_config.toml's [kuaishou] section.
    let config = KuaishouSignConfig::load_default().expect("the repo sign config loads");
    assert_eq!(
        request.header("cookie"),
        Some(format!("did={}", config.web_did).as_str()),
        "the config did rides the anonymous request"
    );
    // The shared web headers.
    assert_eq!(
        request.header("content-type"),
        Some("application/json"),
        "the POST body's content type"
    );
    assert_eq!(request.header("origin"), Some("https://www.kuaishou.com"));
    assert_eq!(request.header("referer"), Some("https://www.kuaishou.com/"));
    let user_agent = request.header("user-agent").expect("the UA header");
    assert!(
        user_agent.contains("Mozilla/5.0"),
        "a desktop UA: {user_agent}"
    );
}

/// The session shape: a session-supplied `did` wins (the logged-in device
/// identity); a session without one rides behind the config `did`; the
/// session cookies travel verbatim either way.
#[tokio::test]
async fn session_cookies_shape_the_graphql_request() {
    // A session carrying its own did: the session's value wins, verbatim.
    let server = MockServer::start(detail_serves(DETAIL_VIDEO_CLEAN));
    let session = AdapterSession::new(
        "did=web_sessiondid0000000000000000000000; kuaishou.server.st=synthetic-st; userId=3xsyntheticuser0001".to_owned(),
    );
    fetch(mock_client(server.addr), "3xsynthetic0001", Some(&session))
        .await
        .expect("the clean fixture collects with a session");
    let request = &server.requests_for("visionVideoDetail")[0];
    let cookie = request.header("cookie").expect("the Cookie header");
    assert!(cookie.starts_with("did=web_sessiondid0000000000000000000000"));
    assert!(cookie.contains("kuaishou.server.st=synthetic-st"));
    assert!(cookie.contains("userId=3xsyntheticuser0001"));

    // A session without a did: the config did fronts the session verbatim.
    let server = MockServer::start(detail_serves(DETAIL_VIDEO_CLEAN));
    let config = KuaishouSignConfig::load_default().expect("the repo sign config loads");
    let session = AdapterSession::new(
        "kuaishou.server.st=synthetic-st; userId=3xsyntheticuser0001".to_owned(),
    );
    fetch(mock_client(server.addr), "3xsynthetic0001", Some(&session))
        .await
        .expect("the clean fixture collects with a did-less session");
    let request = &server.requests_for("visionVideoDetail")[0];
    assert_eq!(
        request.header("cookie"),
        Some(
            format!(
                "did={}; kuaishou.server.st=synthetic-st; userId=3xsyntheticuser0001",
                config.web_did
            )
            .as_str()
        ),
        "the config did fronts the session cookies"
    );
}

// ---------------------------------------------------------------------------
// 2. Watermark fallback (FR-DL-10-A2)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn watermarked_only_work_collects_with_watermark_mark() {
    let server = MockServer::start(detail_serves(DETAIL_VIDEO_WATERMARKED_ONLY));

    let meta = fetch(mock_client(server.addr), "3xsynthetic0002", None)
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
        "https://v16-webapp.example/video/tos/watermark-synthetic-540-0002.mp4"
    );
    assert!(video[0].watermarked, "the watermark mark must be recorded");
    assert_eq!(video[0].quality.as_deref(), Some("540p"));
    // The mark is the metadata channel the pipeline records in the entry.
    assert!(meta.media.iter().any(|entry| entry.watermarked));
}

// ---------------------------------------------------------------------------
// 3. The gallery (图集) work — positions + hinted watermark
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gallery_work_normalizes_positions_and_hinted_marks() {
    let server = MockServer::start(detail_serves(DETAIL_GALLERY));

    let meta = fetch(mock_client(server.addr), "3xsynthetic0005", None)
        .await
        .expect("the gallery fixture collects");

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

    // No sensitive keys in this fixture → the audit payload is verbatim.
    let retained = meta.raw_json.as_ref().expect("audit payload").as_str();
    assert_eq!(retained, DETAIL_GALLERY);
}

// ---------------------------------------------------------------------------
// 4. Paid / DRM refusal (FR-DL-11)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn paid_work_is_rejected_without_retry() {
    let server = MockServer::start(detail_serves(DETAIL_PAID));

    let error = fetch(mock_client(server.addr), "3xsynthetic0003", None)
        .await
        .expect_err("paid content must be refused (FR-DL-11-A1)");

    match &error {
        AdapterError::PaidContent { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "3xsynthetic0003");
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
    let server = MockServer::start(detail_serves(DETAIL_DRM));

    let error = fetch(mock_client(server.addr), "3xsynthetic0004", None)
        .await
        .expect_err("restricted content must be refused (FR-DL-11-A2)");

    match &error {
        AdapterError::DrmContent { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "3xsynthetic0004");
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
// 5. Terminal and retryable GraphQL answers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn rate_limited_answer_maps_to_rate_limited() {
    let server = MockServer::start(vec![Rule::status("visionVideoDetail", 429, Some(7))]);

    let error = fetch(mock_client(server.addr), "3xsynthetic0001", None)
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
    assert_eq!(server.requests_for("visionVideoDetail").len(), 1);
}

#[tokio::test]
async fn login_required_answer_is_terminal() {
    let server = MockServer::start(detail_serves(DETAIL_LOGIN_REQUIRED));

    let error = fetch(mock_client(server.addr), "3xsynthetic0001", None)
        .await
        .expect_err("login-required must be terminal (ERR-04)");

    assert!(
        matches!(error, AdapterError::LoginExpired { .. }),
        "expected LoginExpired, got {error:?}"
    );
    assert!(!error.is_retryable(), "never silently retried");
    assert_eq!(error.code(), "login_expired");
    assert_eq!(server.requests_for("visionVideoDetail").len(), 1);
}

#[tokio::test]
async fn item_unavailable_answer_is_target_not_found() {
    let server = MockServer::start(detail_serves(DETAIL_NOT_FOUND));

    let error = fetch(mock_client(server.addr), "3xsynthetic9999", None)
        .await
        .expect_err("the item-unavailable status is TargetNotFound");

    match &error {
        AdapterError::TargetNotFound { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "3xsynthetic9999");
        }
        other => panic!("expected TargetNotFound, got {other:?}"),
    }
    assert!(!error.is_retryable());
    assert_eq!(server.requests_for("visionVideoDetail").len(), 1);
}

#[tokio::test]
async fn answered_empty_without_photo_is_target_not_found() {
    let server = MockServer::start(detail_serves(DETAIL_EMPTY));

    let error = fetch(mock_client(server.addr), "3xsynthetic8888", None)
        .await
        .expect_err("an answered-but-empty detail is TargetNotFound");

    assert!(
        matches!(error, AdapterError::TargetNotFound { .. }),
        "expected TargetNotFound, got {error:?}"
    );
    assert!(!error.is_retryable());
    assert_eq!(
        server.requests_for("visionVideoDetail").len(),
        1,
        "one definitive answer, no detour for a JSON body"
    );
}

#[tokio::test]
async fn a_non_json_answer_is_a_sign_failure() {
    // A 200 with a non-JSON body: answered-but-unusable — the retryable
    // ERR-01 family for this unsigned chain (module doc of
    // platform/kuaishou/meta.rs owns the bucket's meaning).
    let server = MockServer::start(vec![Rule {
        operation: "visionVideoDetail",
        variable: None,
        response: MockResponse::Json {
            status: 200,
            body: "not json at all",
        },
    }]);

    let error = fetch(mock_client(server.addr), "3xsynthetic0001", None)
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
    assert!(error.is_retryable(), "ERR-01: the family retries");
    assert_eq!(error.code(), "sign_failure");
}

#[tokio::test]
async fn an_empty_200_body_is_a_sign_failure() {
    // A 200 with an empty body: the answered-but-unusable bucket — no
    // token-refresh detour exists in this unsigned chain, so the empty
    // body degrades straight to the retryable family.
    let server = MockServer::start(vec![Rule {
        operation: "visionVideoDetail",
        variable: None,
        response: MockResponse::Json {
            status: 200,
            body: "",
        },
    }]);

    let error = fetch(mock_client(server.addr), "3xsynthetic0001", None)
        .await
        .expect_err("an empty body must surface");

    match &error {
        AdapterError::SignFailure { platform, detail } => {
            assert_eq!(*platform, PLATFORM);
            assert!(
                detail.contains("empty body"),
                "the failure must name the shape: {detail}"
            );
        }
        other => panic!("expected SignFailure, got {other:?}"),
    }
    assert!(error.is_retryable(), "ERR-01: the family retries");
    assert_eq!(
        server.requests_for("visionVideoDetail").len(),
        1,
        "no refresh detour in the unsigned chain"
    );
}

#[tokio::test]
async fn a_dead_host_is_a_network_error() {
    // The host resolves onto a dead port — the transport failure mode.
    let error = fetch(mock_client(dead_port()), "3xsynthetic0001", None)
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
// 6. The posts listing — pcursor chain, stubs, visibility
// ---------------------------------------------------------------------------

/// The rule table walking the standard author's listing: both pages,
/// keyed on the pcursor the requests carry.
fn author_serves() -> Vec<Rule> {
    vec![
        Rule::json("visionProfilePhotoList", PROFILE_PAGE1)
            .with_variable("principalId", "3xsyntheticuser0001")
            .with_variable("pcursor", ""),
        Rule::json("visionProfilePhotoList", PROFILE_PAGE2).with_variable("pcursor", "1_2"),
    ]
}

#[tokio::test]
async fn posts_listing_walks_the_pcursor_chain_to_its_end() {
    let server = MockServer::start(author_serves());
    let adapter = KuaishouAdapter::with_client(mock_client(server.addr));
    let request = ListRequest::author(
        TargetKind::AuthorPosts,
        AuthorId::new("3xsyntheticuser0001"),
    );

    // Page 1.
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
        ["3xsynthetic0101", "3xsynthetic0102"]
    );
    // The paid entry degrades to an identity-only stub — the page itself
    // never fails because one of its works is paid (the item's own fetch
    // owns the refusal, FR-DL-11).
    let stub = &first.items[1];
    assert!(stub.media.is_empty());
    assert_eq!(stub.author.author_id.as_str(), "3xsyntheticuser0001");
    assert!(stub.raw_json.is_none(), "the stub retains no audit body");
    // The clean entry retains its own JSON as the audit payload.
    assert!(first.items[0].raw_json.is_some());

    // The continuation cursor is the platform's own pcursor, verbatim.
    let cursor = first.next_cursor.expect("page 1 announces page 2");
    assert_eq!(cursor.as_str(), "1_2");

    // Page 2: the platform's end-marker pcursor ends the walk.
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
        ["3xsynthetic0201"]
    );
    assert!(
        second.next_cursor.is_none(),
        "the no_more pcursor ends the listing"
    );

    // The request ledger: one listing request per page, the principalId
    // riding verbatim (the URL's userId IS the listing key — no resolution
    // round-trip to assert, unlike the TikTok walk).
    let pages = server.requests_for("visionProfilePhotoList");
    assert_eq!(pages.len(), 2);
    assert_eq!(
        pages[0].variable("principalId"),
        Some("3xsyntheticuser0001"),
        "the URL's userId keys the listing directly"
    );
    assert_eq!(pages[0].variable("pcursor"), Some(""));
    assert_eq!(pages[1].variable("pcursor"), Some("1_2"));
    let body: serde_json::Value =
        serde_json::from_str(&pages[0].body).expect("the request body parses");
    assert_eq!(body["operationName"], "visionProfilePhotoList");
    assert!(
        body["query"]
            .as_str()
            .expect("the query field")
            .starts_with("query visionProfilePhotoList("),
        "the document rides the body"
    );
    assert_eq!(
        pages[0].header("cookie"),
        Some(
            format!(
                "did={}",
                KuaishouSignConfig::load_default()
                    .expect("the repo sign config loads")
                    .web_did
            )
            .as_str()
        ),
        "the config did rides the anonymous listing request"
    );
}

#[tokio::test]
async fn a_private_author_refuses_as_target_not_public() {
    let server = MockServer::start(vec![Rule::json(
        "visionProfilePhotoList",
        PROFILE_NOT_PUBLIC,
    )
    .with_variable("principalId", "3xsyntheticprivate")]);
    let adapter = KuaishouAdapter::with_client(mock_client(server.addr));
    let request = ListRequest::author(TargetKind::AuthorPosts, AuthorId::new("3xsyntheticprivate"));

    // The J2-E2 visibility signal: a private profile's posts listing is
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

/// An author with no public works answers an empty page — visible (the
/// probe's Ok), and the trait's default profile derivation answers
/// `TargetNotFound` (the "no profile" shape the probe path maps).
#[tokio::test]
async fn an_empty_profile_answers_an_empty_page_and_no_profile() {
    let server = MockServer::start(vec![Rule::json("visionProfilePhotoList", PROFILE_EMPTY)
        .with_variable("principalId", "3xsyntheticempty")]);
    let adapter = KuaishouAdapter::with_client(mock_client(server.addr));
    let request = ListRequest::author(TargetKind::AuthorPosts, AuthorId::new("3xsyntheticempty"));

    // The empty page: visible, empty, ended.
    let page = adapter
        .list_page(&request, None, None)
        .await
        .expect("the empty profile answers a page");
    assert!(page.items.is_empty());
    assert!(page.next_cursor.is_none());

    // The default probe rides the same answer: Ok — an empty listing is
    // still a visible one.
    adapter
        .probe_visibility(&request, None)
        .await
        .expect("an empty profile is visible");

    // The trait's default profile derivation: no first item, no profile.
    let error = adapter
        .fetch_author_profile(&AuthorId::new("3xsyntheticempty"), None)
        .await
        .expect_err("no works, no profile");
    match &error {
        AdapterError::TargetNotFound { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(
                work_id.as_str(),
                "3xsyntheticempty",
                "the userId rides the work_id slot (the named-thing shape)"
            );
        }
        other => panic!("expected TargetNotFound, got {other:?}"),
    }
    assert!(!error.is_retryable());
}

/// The undeclared kinds refuse up front (the honest declaration's
/// execution half): every like/collection/own/following kind has no M5
/// lane, so none of them ever reaches the network at all.
#[tokio::test]
async fn undeclared_kinds_refuse_without_a_request() {
    let server = MockServer::start(Vec::new());
    let adapter = KuaishouAdapter::with_client(mock_client(server.addr));

    let undeclared = [
        ListRequest::author(
            TargetKind::AuthorLikes,
            AuthorId::new("3xsyntheticuser0001"),
        ),
        ListRequest::author(
            TargetKind::AuthorCollections,
            AuthorId::new("3xsyntheticuser0001"),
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
    let server = MockServer::start(detail_serves(DETAIL_VIDEO_CLEAN));
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(KuaishouAdapter::with_client(mock_client(
        server.addr,
    ))));

    let target = registry
        .parse_url("https://www.kuaishou.com/short-video/3xsynthetic0001/")
        .await
        .expect("the registry routes the work link");
    assert_eq!(target.platform, PLATFORM);
    assert_eq!(target.kind, TargetKind::SingleWork);
    assert!(
        matches!(target.reference, TargetRef::Work { ref work_id } if work_id.as_str() == "3xsynthetic0001")
    );

    let adapter = registry.get(PLATFORM).expect("the kuaishou adapter");
    let meta = adapter
        .fetch_work_meta(&WorkId::new("3xsynthetic0001"), None)
        .await
        .expect("the registry-collected work normalizes");
    assert_eq!(meta.work_id.as_str(), "3xsynthetic0001");
    assert_eq!(meta.work_type, WorkType::Video);
    // The parsed profile target maps onto the listing request the
    // pipeline pages.
    let profile = registry
        .parse_url("https://www.kuaishou.com/profile/3xsyntheticuser0001")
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
    registry.register(Box::new(KuaishouAdapter::with_client(mock_client(
        server.addr,
    ))));

    let table = [
        (
            "https://www.kuaishou.com/short-video/3xsynthetic0001/",
            Some(PLATFORM),
        ),
        (
            "https://www.kuaishou.com/profile/3xsyntheticuser0001",
            Some(PLATFORM),
        ),
        ("https://v.kuaishou.com/ZMhkSkSksk/", Some(PLATFORM)),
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
    // All three platforms are registered, in wiring order.
    assert_eq!(
        registry.platforms().collect::<Vec<_>>(),
        [
            lumicatch_lib::platform::douyin::PLATFORM,
            lumicatch_lib::platform::tiktok::PLATFORM,
            PLATFORM
        ]
    );
}

// ---------------------------------------------------------------------------
// 8. The missing-[kuaishou]-section caliber (缺段行为)
// ---------------------------------------------------------------------------

/// The missing-section caliber (module docs of `platform/kuaishou/sign`):
/// an older config without `[kuaishou]` is a **loud skip, never a brick** —
/// the adapter is not registered, so kuaishou links answer
/// `unsupported_link` through the registry's own unclaimed-link path while
/// the rest of the registry is untouched.
#[test]
fn a_missing_kuaishou_section_skips_registration_loudly() {
    // The exact error shape an old config produces (the sign.rs suite pins
    // the loader itself against temp files; here the decision seam
    // consumes the outcome).
    let old_config_error = SignError::ConfigMissing {
        path: std::path::PathBuf::from("sign_config.toml"),
        key: "kuaishou",
        expected: "a table",
    };

    let mut registry = AdapterRegistry::new();
    // Sibling platforms ride along (the mock clients, never fetched — the
    // point is the registry's health around the skip).
    let sibling = MockServer::start(Vec::new());
    registry.register(Box::new(
        lumicatch_lib::platform::douyin::DouyinAdapter::with_client(mock_client(sibling.addr)),
    ));
    lumicatch_lib::platform::kuaishou::register_with(&mut registry, Err(old_config_error));

    // The skip: no kuaishou adapter — kuaishou links are unclaimed (the
    // registry's standard unclaimed-link path answers them), while the
    // siblings are untouched.
    assert!(registry.get(PLATFORM).is_none());
    assert!(
        registry
            .find_by_url("https://www.kuaishou.com/short-video/3xsynthetic0001")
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
fn a_present_kuaishou_section_registers_and_claims() {
    let server = MockServer::start(Vec::new());
    let mut registry = AdapterRegistry::new();
    lumicatch_lib::platform::kuaishou::register_with(
        &mut registry,
        Ok(KuaishouAdapter::with_client(mock_client(server.addr))),
    );

    assert_eq!(
        registry.get(PLATFORM).map(|adapter| adapter.platform()),
        Some(PLATFORM)
    );
    assert!(registry
        .find_by_url("https://www.kuaishou.com/short-video/3xsynthetic0001/")
        .is_some());
}
