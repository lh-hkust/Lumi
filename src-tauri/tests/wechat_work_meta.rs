//! WeChat Channels work-metadata collection suite (T 5.6 / FR-DL-01 采集,
//! FR-DL-11) — the **A arm** (the direct-link arm).
//!
//! The contract tests of the collection half, the douyin/TikTok/Kuaishou
//! suites' methodology verbatim: fixture responses (in
//! `tests/fixtures/wechat/`, synthetic but field-faithful to the
//! finder-preview answer family) served by a local mock TLS server, driven
//! through the real [`PlatformAdapter`] methods — the request grammar rides
//! the real chain (which sends **no signature**, so there is no signing to
//! fake; only the HTTP responses are mocked). Every test client resolves
//! the WeChat Channels host onto `127.0.0.1` through reqwest's DNS
//! override, with `no_proxy()` so a system proxy cannot sit in between.
//!
//! The decision table the suite pins (the module doc of
//! `platform/wechat/meta.rs` is the authority — every unverifiable endpoint
//! behavior is ASSUMPTION-flagged there):
//!
//! | finder-preview answer | Expected |
//! |---|---|
//! | clean video fixture | `WorkMeta` (h264 → base → h265, 作者-描述 title, audit retained) |
//! | gallery fixture | image positions in `picInfo` order, the `bgmInfo` audio track |
//! | no session supplied | terminal `LoginExpired`, **zero requests** |
//! | no token lane | terminal `LoginExpired`, **zero requests** |
//! | degraded (author card + cover) answer | `LoginExpired` |
//! | token refusal / 401 | `LoginExpired` |
//! | 429 (+`Retry-After`) | `RateLimited` with the hint |
//! | item-unavailable | `TargetNotFound` |
//! | paid / DRM marker | `PaidContent` / `DrmContent`, never retried (FR-DL-11) |
//! | non-JSON / empty body / non-200 | `SignFailure`, retryable (ERR-01 — the answered-but-unusable bucket for this unsigned chain) |
//! | transport (dead host) | `Network`, retryable |
//!
//! The registration lane pins the missing `[wechat]` section caliber (the
//! loud skip, never a brick) and the loader's explicit missing-key /
//! wrong-type errors.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use lumicatch_lib::platform::douyin::sign::error::SignError;
use lumicatch_lib::platform::wechat::{
    GeneralToken, TokenError, TokenSource, WeChatAdapter, WechatConfig, PLATFORM,
};
use lumicatch_lib::platform::{
    AdapterError, AdapterSession, ListRequest, MediaKind, MediaResource, PlatformAdapter,
    TargetKind, TargetKindFlags, WorkId, WorkMeta, WorkType,
};
use lumicatch_lib::platform::{AdapterRegistry, AuthorId};

// ---------------------------------------------------------------------------
// Fixtures (compile-time embedded — a missing or malformed one fails the build)
// ---------------------------------------------------------------------------

const FEED_VIDEO_H264: &str = include_str!("fixtures/wechat/feed_video_h264.json");
const FEED_VIDEO_H265_ONLY: &str = include_str!("fixtures/wechat/feed_video_h265_only.json");
const FEED_GALLERY: &str = include_str!("fixtures/wechat/feed_gallery.json");
const FEED_ANONYMOUS_DEGRADED: &str = include_str!("fixtures/wechat/feed_anonymous_degraded.json");
const FEED_TOKEN_EXPIRED: &str = include_str!("fixtures/wechat/feed_token_expired.json");
const FEED_ERROR_RATE_LIMITED: &str = include_str!("fixtures/wechat/feed_error_rate_limited.json");
const FEED_ERROR_NOT_FOUND: &str = include_str!("fixtures/wechat/feed_error_not_found.json");
const FEED_PAID: &str = include_str!("fixtures/wechat/feed_paid.json");
const FEED_DRM: &str = include_str!("fixtures/wechat/feed_drm.json");

// The mock backend serves TLS (the adapter's endpoint is an https
// constant, so the resolve override delivers real TLS handshakes): a
// self-signed certificate for the mocked hosts, generated once and
// committed — synthetic, test-only, worthless outside this suite.
const MOCK_TLS_CERT: &str = include_str!("fixtures/wechat/tls/mock_cert.pem");
const MOCK_TLS_CA: &str = include_str!("fixtures/wechat/tls/ca_cert.pem");
const MOCK_TLS_KEY: &str = include_str!("fixtures/wechat/tls/mock_cert_key.pem");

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
// The mock finder-preview backend (std::net only — no new dev-dependencies)
// ---------------------------------------------------------------------------

/// The endpoint the adapter contacts.
const FEED_HOST: &str = "channels.weixin.qq.com";
const FEED_PATH: &str = "/finder-preview/api/feed/get_feed_info";

/// The synthetic credential the test-double token lane hands the adapter.
const TEST_TOKEN: &str = "synthetic-general-token-0001";

/// One recorded request: the path, the raw query string, the headers, and
/// the raw body (the wire assertions read all four).
#[derive(Clone)]
struct Recorded {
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

    /// The recorded value of a query parameter.
    fn query_param(&self, name: &str) -> Option<String> {
        url::form_urlencoded::parse(self.query.as_bytes())
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
    }
}

/// What the mock answers.
enum MockResponse {
    /// A status with a body (the fixture text).
    Json {
        status: u16,
        body: &'static str,
        retry_after: Option<u16>,
    },
    /// A bare status, optionally with a `Retry-After` header.
    Status {
        status: u16,
        retry_after: Option<u16>,
    },
}

impl MockResponse {
    fn json(body: &'static str) -> Self {
        Self::Json {
            status: 200,
            body,
            retry_after: None,
        }
    }
}

/// A scripted local TLS HTTP/1.1 server on 127.0.0.1 — the
/// douyin/TikTok/Kuaishou suites' mock, verbatim (its note applies: this
/// listener is addressed by exact `SocketAddr` through the client's DNS
/// override plus `no_proxy()`, so no proxy can intercept), reading the
/// finder-preview POST body the wire assertions inspect.
struct MockServer {
    addr: SocketAddr,
    requests: Arc<Mutex<Vec<Recorded>>>,
}

impl MockServer {
    /// Binds `127.0.0.1:0` and serves one scripted answer on a background
    /// thread; requests are answered on their own connection threads.
    fn start(response: MockResponse) -> Self {
        let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .expect("the mock binds an ephemeral port");
        let addr = listener.local_addr().expect("the mock reports its address");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let tls = tls_server_config();
        let listener_requests = Arc::clone(&requests);
        let response = Arc::new(response);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let response = Arc::clone(&response);
                let requests = Arc::clone(&listener_requests);
                let tls = Arc::clone(&tls);
                std::thread::spawn(move || serve(stream, &response, &requests, &tls));
            }
        });
        Self { addr, requests }
    }

    /// A snapshot of the requests served so far.
    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().expect("request log").clone()
    }
}

/// Serves one TLS connection: reads the head plus the Content-Length body,
/// records the request, answers the scripted response.
fn serve(
    stream: std::net::TcpStream,
    response: &MockResponse,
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
    record_and_answer(&head, &body, response, log, &mut stream);
}

/// Finds the `\r\n\r\n` head terminator.
fn find_head_end(buffer: &[u8]) -> Option<usize> {
    buffer.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Records the parsed request and writes the scripted answer.
fn record_and_answer(
    head: &str,
    body: &[u8],
    response: &MockResponse,
    log: &Mutex<Vec<Recorded>>,
    stream: &mut impl Write,
) {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let _method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    let (path, query) = target
        .split_once('?')
        .map_or((target.to_owned(), String::new()), |(path, query)| {
            (path.to_owned(), query.to_owned())
        });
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
        path: path.clone(),
        query,
        headers,
        body: String::from_utf8_lossy(body).into_owned(),
    });

    if host != FEED_HOST || path != FEED_PATH {
        let response =
            "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned();
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
        return;
    }

    let answer = match response {
        MockResponse::Json {
            status,
            body,
            retry_after,
        } => {
            let retry = retry_after
                .map(|seconds| format!("Retry-After: {seconds}\r\n"))
                .unwrap_or_default();
            format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\n{retry}\
                 Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        }
        MockResponse::Status {
            status,
            retry_after,
        } => {
            let retry = retry_after
                .map(|seconds| format!("Retry-After: {seconds}\r\n"))
                .unwrap_or_default();
            format!(
                "HTTP/1.1 {status} Status\r\n{retry}Content-Length: 0\r\n\
                 Connection: close\r\n\r\n"
            )
        }
    };
    let _ = stream.write_all(answer.as_bytes());
    let _ = stream.flush();
}

// ---------------------------------------------------------------------------
// Clients and the test-double token lane
// ---------------------------------------------------------------------------

/// A client that routes the finder-preview host onto the mock server,
/// trusts the mock's self-signed certificate, and never consults a system
/// proxy. Redirects stay off (the short-link expansion walks them itself).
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
        .resolve(FEED_HOST, addr)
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

/// The **test double** for the TokenSource seam (never a lane: the
/// production registration path carries `NoLaneTokenSource`) — it hands the
/// adapter the synthetic credential so the real request face can be
/// exercised end to end against the mock.
struct FixedTokenSource(&'static str);

#[async_trait]
impl TokenSource for FixedTokenSource {
    async fn general_token(
        &self,
        _session: Option<&AdapterSession>,
    ) -> Result<GeneralToken, TokenError> {
        Ok(GeneralToken::new(self.0))
    }
}

/// The adapter under test: the mock client plus the test-double token
/// source.
fn adapter(addr: SocketAddr) -> WeChatAdapter {
    WeChatAdapter::with_client_and_token_source(
        mock_client(addr),
        Arc::new(FixedTokenSource(TEST_TOKEN)),
    )
}

/// A synthetic engine-supplied session (UL #4 — the adapter never holds
/// one; the request face sends **no Cookie** regardless).
fn session() -> AdapterSession {
    AdapterSession::new("synthetic-session-cookie=1".to_owned())
}

/// Fetches a work through the real adapter and client.
async fn fetch(
    adapter: &WeChatAdapter,
    work_id: &str,
    session: Option<&AdapterSession>,
) -> Result<WorkMeta, AdapterError> {
    adapter
        .fetch_work_meta(&WorkId::new(work_id), session)
        .await
}

// ---------------------------------------------------------------------------
// 1. The clean video work — normalization, preference order, audit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn single_work_video_prefers_h264_then_base_then_h265() {
    // The full ladder: h264 wins over the base videoUrl and the h265 tier.
    let server = MockServer::start(MockResponse::json(FEED_VIDEO_H264));
    let meta = fetch(&adapter(server.addr), "synthetic0001", Some(&session()))
        .await
        .expect("the clean fixture collects");

    assert_eq!(meta.platform, PLATFORM);
    assert_eq!(meta.work_id.as_str(), "synthetic0001");
    assert_eq!(meta.work_type, WorkType::Video);
    assert_eq!(
        meta.title.as_deref(),
        Some("拾光示例作者-示例视频：城市夜景延时摄影")
    );
    assert_eq!(
        meta.description.as_deref(),
        Some("示例视频：城市夜景延时摄影")
    );
    assert_eq!(meta.published_at, Some(1730200000));
    assert_eq!(meta.author.author_id.as_str(), "syntheticauthor0001");
    assert_eq!(meta.author.nickname, "拾光示例作者");
    assert_eq!(
        meta.author.avatar_url.as_deref(),
        Some("https://p-wechat.example/avatar/synthetic-avatar-0001.jpeg")
    );
    assert_eq!(meta.author.bio.as_deref(), Some("示例作者简介"));
    assert_eq!(
        meta.cover_url.as_deref(),
        Some("https://p-wechat.example/cover/synthetic-cover-0001.jpeg")
    );

    let video: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Video)
        .collect();
    assert_eq!(video.len(), 1, "one preferred video address");
    assert_eq!(
        video[0].url, "https://v-wechat.example/h264/synthetic-0001.mp4",
        "h264 is the first preference"
    );
    assert!(!video[0].watermarked);

    // The fallback arm: an answer with only the h265 tier collects its
    // h265 address.
    let server = MockServer::start(MockResponse::json(FEED_VIDEO_H265_ONLY));
    let meta = fetch(&adapter(server.addr), "synthetic0002", Some(&session()))
        .await
        .expect("the h265-only fixture collects");
    let video: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Video)
        .collect();
    assert_eq!(video.len(), 1);
    assert_eq!(
        video[0].url, "https://v-wechat.example/h265/synthetic-0002.mp4",
        "the h265 tier is the last preference"
    );

    // The base videoUrl is the middle preference: an answer carrying h264
    // missing and a base address plus an h265 tier picks the base one.
    let base_answer = r#"{"errCode":0,"data":{"feedInfo":{"videoUrl":"https://v-wechat.example/base/synthetic-0009.mp4","h265VideoInfo":{"videoUrl":"https://v-wechat.example/h265/synthetic-0009.mp4"}},"authorInfo":{"nickname":"拾光示例作者"}}}"#;
    let server = MockServer::start(MockResponse::json(base_answer));
    let meta = fetch(&adapter(server.addr), "synthetic0009", Some(&session()))
        .await
        .expect("the base-address fixture collects");
    assert_eq!(
        meta.media[0].url, "https://v-wechat.example/base/synthetic-0009.mp4",
        "the base videoUrl sits between h264 and h265"
    );
}

#[tokio::test]
async fn audit_scrubs_general_token_from_raw_json() {
    let server = MockServer::start(MockResponse::json(FEED_VIDEO_H264));
    let meta = fetch(&adapter(server.addr), "synthetic0001", Some(&session()))
        .await
        .expect("the clean fixture collects");

    let retained = meta.raw_json.as_ref().expect("audit payload").as_str();
    assert!(
        !retained.contains(TEST_TOKEN),
        "the generalToken must not survive: {retained}"
    );
    assert!(
        retained.contains("[REDACTED]"),
        "the scrub marker must be there: {retained}"
    );
    // Everything else survives verbatim — the audit payload is the answer,
    // not a summary.
    assert!(retained.contains(r#""shortUri": "synthetic0001""#));
    assert!(retained.contains("示例视频：城市夜景延时摄影"));
    assert!(retained.contains("https://v-wechat.example/h264/synthetic-0001.mp4"));
    // The *CountFmt statistics are audit-only: they ride the payload and
    // never become contract fields.
    assert!(retained.contains(r#""likeCountFmt": "1.2万""#));

    // Rendering shows only the redacted marker, never the body.
    let rendered = format!("{meta:?}");
    assert!(
        rendered.contains("AuditPayload([redacted])"),
        "got: {rendered}"
    );
    assert!(!rendered.contains(TEST_TOKEN));
}

// ---------------------------------------------------------------------------
// 2. The gallery (图集) work — positions + the original-sound track
// ---------------------------------------------------------------------------

#[tokio::test]
async fn gallery_normalizes_picinfo_positions_and_bgm_audio() {
    let server = MockServer::start(MockResponse::json(FEED_GALLERY));
    let meta = fetch(&adapter(server.addr), "synthetic0005", Some(&session()))
        .await
        .expect("the gallery fixture collects");

    assert_eq!(meta.work_type, WorkType::ImageGallery);
    assert_eq!(
        meta.title.as_deref(),
        Some("拾光示例作者-示例图集：三张合成图片")
    );

    // The picInfo array order IS the work order (mediaType 2 answers an
    // empty videoUrl — no video entry).
    let images: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Image)
        .collect();
    assert_eq!(images.len(), 3);
    for (index, image) in images.iter().enumerate() {
        assert_eq!(image.position, Some(index as u32 + 1));
    }
    assert_eq!(
        images[0].url,
        "https://p-wechat.example/gallery/synthetic-1-0005.jpeg"
    );
    assert_eq!(
        images[2].url,
        "https://p-wechat.example/gallery/synthetic-3-0005.jpeg"
    );
    assert!(
        meta.media
            .iter()
            .all(|entry| entry.kind != MediaKind::Video),
        "a gallery carries no video address"
    );

    // The original-sound track normalizes as audio.
    let audio: Vec<&MediaResource> = meta
        .media
        .iter()
        .filter(|entry| entry.kind == MediaKind::Audio)
        .collect();
    assert_eq!(audio.len(), 1);
    assert_eq!(
        audio[0].url,
        "https://a-wechat.example/bgm/synthetic-0005.mp3"
    );
}

// ---------------------------------------------------------------------------
// 3. The two up-front refusals (zero HTTP)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn missing_session_refuses_up_front_with_login_expired() {
    let server = MockServer::start(MockResponse::json(FEED_VIDEO_H264));
    let adapter = adapter(server.addr);

    // The adapter's own pre-flight gate (the capability declaration is the
    // all-false gated face): a session-less call can never reach a token
    // lane, so it refuses before any request leaves the adapter.
    let error = fetch(&adapter, "synthetic0001", None)
        .await
        .expect_err("a session-less collection must refuse");
    assert!(
        matches!(error, AdapterError::LoginExpired { .. }),
        "expected LoginExpired, got {error:?}"
    );
    assert!(!error.is_retryable(), "never silently retried");
    assert_eq!(error.code(), "login_expired");
    assert!(
        server.requests().is_empty(),
        "the refusal is up front — no request may leave the adapter"
    );
}

#[tokio::test]
async fn no_lane_refuses_without_touching_the_network() {
    let server = MockServer::start(MockResponse::json(FEED_VIDEO_H264));
    // The production constructor's source: no lane implemented.
    let adapter = WeChatAdapter::with_client(mock_client(server.addr));

    let error = fetch(&adapter, "synthetic0001", Some(&session()))
        .await
        .expect_err("with no token lane there is no credential");
    assert!(
        matches!(error, AdapterError::LoginExpired { .. }),
        "expected LoginExpired, got {error:?}"
    );
    assert_eq!(error.code(), "login_expired");
    assert!(!error.is_retryable(), "ERR-04: stop and ask for a re-login");
    assert!(
        server.requests().is_empty(),
        "zero HTTP: the seam refuses before the request face is built — never a silent anonymous request"
    );
}

// ---------------------------------------------------------------------------
// 4. The request face (wire assertions)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn request_face_carries_the_general_token_and_no_cookie() {
    let server = MockServer::start(MockResponse::json(FEED_VIDEO_H264));
    fetch(&adapter(server.addr), "synthetic0001", Some(&session()))
        .await
        .expect("the clean fixture collects");

    let requests = server.requests();
    assert_eq!(requests.len(), 1, "one finder-preview request");
    let request = &requests[0];
    assert_eq!(request.path, FEED_PATH);

    // The body: {"baseReq":{"generalToken":…},"shortUri":<sph id>} — the
    // shortUri face only.
    let body: serde_json::Value =
        serde_json::from_str(&request.body).expect("the request body parses");
    assert_eq!(body["baseReq"]["generalToken"], TEST_TOKEN);
    assert_eq!(body["shortUri"], "synthetic0001");
    assert!(
        body.get("exportId").is_none(),
        "the exportId face is not implemented in this milestone"
    );

    // No Cookie header — the credential is the generalToken, not a cookie.
    assert_eq!(
        request.header("cookie"),
        None,
        "channels.weixin.qq.com never receives a Cookie"
    );

    // The query parameters: `_rid` = {hex unix seconds}-{8 random hex}
    // (no digest input) and `_pageUrl` = the [wechat] page context.
    let rid = request.query_param("_rid").expect("the _rid parameter");
    let (seconds, random) = rid.split_once('-').expect("the _rid carries one dash");
    assert!(
        !seconds.is_empty() && seconds.chars().all(|c| c.is_ascii_hexdigit()),
        "the unix-seconds half is hex: {rid}"
    );
    assert_eq!(random.len(), 8, "eight random hex chars: {rid}");
    assert!(random.chars().all(|c| c.is_ascii_hexdigit()), "{rid}");
    let config = WechatConfig::load_default().expect("the repo sign config loads");
    assert_eq!(
        request.query_param("_pageUrl").as_deref(),
        Some(config.feed_page_url.as_str()),
        "the [wechat] page context rides _pageUrl"
    );

    // The headers: content type, origin, the Referer carrying the [wechat]
    // scene parameters, and a desktop UA.
    assert_eq!(request.header("content-type"), Some("application/json"));
    assert_eq!(
        request.header("origin"),
        Some("https://channels.weixin.qq.com")
    );
    let referer = request.header("referer").expect("the Referer header");
    assert!(referer.starts_with(&config.feed_page_url));
    assert!(referer.contains(&format!("entry_card_type={}", config.entry_card_type)));
    assert!(referer.contains(&format!("comment_scene={}", config.comment_scene)));
    assert!(referer.contains(&format!("appid={}", config.appid)));
    assert!(referer.contains(&format!("entry_scene={}", config.entry_scene)));
    let user_agent = request.header("user-agent").expect("the UA header");
    assert!(
        user_agent.contains("Mozilla/5.0"),
        "a desktop UA: {user_agent}"
    );
}

// ---------------------------------------------------------------------------
// 5. Terminal and retryable answers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn anonymous_degraded_answer_maps_to_login_expired() {
    let server = MockServer::start(MockResponse::json(FEED_ANONYMOUS_DEGRADED));

    let error = fetch(&adapter(server.addr), "synthetic0007", Some(&session()))
        .await
        .expect_err("a degraded answer is the gate signal, not a work");

    assert!(
        matches!(error, AdapterError::LoginExpired { .. }),
        "expected LoginExpired, got {error:?}"
    );
    assert!(!error.is_retryable(), "ERR-04: terminal");
    assert_eq!(error.code(), "login_expired");
    assert_eq!(server.requests().len(), 1, "one definitive answer");
}

#[tokio::test]
async fn expired_token_maps_to_login_expired() {
    let server = MockServer::start(MockResponse::json(FEED_TOKEN_EXPIRED));

    let error = fetch(&adapter(server.addr), "synthetic0001", Some(&session()))
        .await
        .expect_err("a token refusal must surface");

    assert!(
        matches!(error, AdapterError::LoginExpired { .. }),
        "expected LoginExpired, got {error:?}"
    );
    assert!(!error.is_retryable(), "never silently retried");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn rate_limited_maps_with_retry_after() {
    let server = MockServer::start(MockResponse::Json {
        status: 429,
        body: FEED_ERROR_RATE_LIMITED,
        retry_after: Some(7),
    });

    let error = fetch(&adapter(server.addr), "synthetic0001", Some(&session()))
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
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn dead_link_maps_to_target_not_found() {
    let server = MockServer::start(MockResponse::json(FEED_ERROR_NOT_FOUND));

    let error = fetch(&adapter(server.addr), "synthetic9999", Some(&session()))
        .await
        .expect_err("a dead link names nothing");

    match &error {
        AdapterError::TargetNotFound { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "synthetic9999");
        }
        other => panic!("expected TargetNotFound, got {other:?}"),
    }
    assert!(!error.is_retryable());
    assert_eq!(server.requests().len(), 1);
}

// ---------------------------------------------------------------------------
// 6. Paid / DRM refusal (FR-DL-11 — the compliance red line outranks all)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn paid_and_drm_answers_are_refused() {
    // Paid content.
    let server = MockServer::start(MockResponse::json(FEED_PAID));
    let error = fetch(&adapter(server.addr), "synthetic0003", Some(&session()))
        .await
        .expect_err("paid content must be refused (FR-DL-11-A1)");
    match &error {
        AdapterError::PaidContent { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "synthetic0003");
        }
        other => panic!("expected PaidContent, got {other:?}"),
    }
    assert_eq!(error.code(), "paid_content");
    assert!(!error.is_retryable(), "ERR-02: no retry for paid content");
    assert_eq!(server.requests().len(), 1);

    // DRM / restricted content.
    let server = MockServer::start(MockResponse::json(FEED_DRM));
    let error = fetch(&adapter(server.addr), "synthetic0004", Some(&session()))
        .await
        .expect_err("restricted content must be refused (FR-DL-11-A2)");
    match &error {
        AdapterError::DrmContent { platform, work_id } => {
            assert_eq!(*platform, PLATFORM);
            assert_eq!(work_id.as_str(), "synthetic0004");
        }
        other => panic!("expected DrmContent, got {other:?}"),
    }
    assert_eq!(error.code(), "drm_content");
    assert!(
        !error.is_retryable(),
        "ERR-02: no retry for restricted content"
    );
}

// ---------------------------------------------------------------------------
// 7. The answered-but-unusable and transport buckets
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_non_json_answer_is_a_sign_failure() {
    let server = MockServer::start(MockResponse::json("not json at all"));

    let error = fetch(&adapter(server.addr), "synthetic0001", Some(&session()))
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
}

#[tokio::test]
async fn an_empty_200_body_is_a_sign_failure() {
    let server = MockServer::start(MockResponse::json(""));

    let error = fetch(&adapter(server.addr), "synthetic0001", Some(&session()))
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
}

#[tokio::test]
async fn a_non_200_answer_is_a_sign_failure() {
    let server = MockServer::start(MockResponse::Status {
        status: 503,
        retry_after: None,
    });

    let error = fetch(&adapter(server.addr), "synthetic0001", Some(&session()))
        .await
        .expect_err("a 5xx answer must surface");
    assert!(
        matches!(error, AdapterError::SignFailure { .. }),
        "expected SignFailure, got {error:?}"
    );
    assert!(error.is_retryable());
}

#[tokio::test]
async fn a_dead_host_is_a_network_error() {
    // The host resolves onto a dead port — the transport failure mode.
    let error = fetch(&adapter(dead_port()), "synthetic0001", Some(&session()))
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
// 8. The capability declaration (能力声明不夸大 — the all-false gated face)
// ---------------------------------------------------------------------------

/// The capability declaration is exactly the all-false default (the user's
/// 2026-12-16 ruling): the URL table parses, the collection cannot be
/// delivered — no token lane exists and the account context has no WeChat
/// Channels login face — so nothing is offered, `single_work` included, and
/// no kind carries a login requirement.
#[tokio::test]
async fn capability_declaration_is_honest_about_the_gated_face() {
    let server = MockServer::start(MockResponse::json(FEED_VIDEO_H264));
    let adapter = adapter(server.addr);
    let caps = *adapter.capabilities();

    // The offered set is empty — every kind, single_work included.
    for kind in TargetKind::ALL {
        assert!(
            !caps.supports(kind),
            "{kind} must not be offered while no token lane and no WeChat Channels account face exist"
        );
    }
    assert_eq!(
        caps,
        lumicatch_lib::platform::CapabilityFlags {
            requires_login_for: TargetKindFlags::EMPTY,
            ..lumicatch_lib::platform::CapabilityFlags::default()
        },
        "the declaration is exactly the all-false default with no login requirement"
    );
    for kind in TargetKind::ALL {
        assert!(!caps.requires_login(kind), "{kind}");
    }

    // The undeclared kinds refuse up front (the declaration's execution
    // half): no request ever leaves the adapter for one of them.
    for request in [
        ListRequest::author(
            TargetKind::AuthorPosts,
            AuthorId::new("syntheticauthor0001"),
        ),
        ListRequest::author(
            TargetKind::AuthorLikes,
            AuthorId::new("syntheticauthor0001"),
        ),
        ListRequest::author(
            TargetKind::AuthorCollections,
            AuthorId::new("syntheticauthor0001"),
        ),
        ListRequest::account(TargetKind::MyLikes),
        ListRequest::account(TargetKind::MyCollections),
        ListRequest::account(TargetKind::FollowingSelection),
    ] {
        let error = adapter
            .list_page(&request, None, None)
            .await
            .expect_err("an undeclared kind must refuse");
        assert!(
            matches!(error, AdapterError::UnsupportedLink { .. }),
            "got {error:?}"
        );
    }
    assert!(
        server.requests().is_empty(),
        "no request left the adapter for an undeclared kind"
    );
}

// ---------------------------------------------------------------------------
// 9. The missing-[wechat]-section caliber (缺段行为) and the loader's errors
// ---------------------------------------------------------------------------

/// The missing-section caliber (module docs of `platform/wechat/config`):
/// an older config without `[wechat]` is a **loud skip, never a brick** —
/// the adapter is not registered, so WeChat Channels links answer
/// `unsupported_link` through the registry's own unclaimed-link path while
/// the rest of the registry is untouched.
#[test]
fn missing_section_is_a_loud_skip_not_a_brick() {
    // The exact error shape an old config produces (the config.rs suite
    // pins the loader itself against temp files; here the decision seam
    // consumes the outcome).
    let old_config_error = SignError::ConfigMissing {
        path: std::path::PathBuf::from("sign_config.toml"),
        key: "wechat",
        expected: "a table",
    };

    let mut registry = AdapterRegistry::new();
    // A sibling platform rides along (never fetched — the point is the
    // registry's health around the skip).
    let sibling = MockServer::start(MockResponse::json(FEED_VIDEO_H264));
    registry.register(Box::new(
        lumicatch_lib::platform::douyin::DouyinAdapter::with_client(mock_client(sibling.addr)),
    ));
    lumicatch_lib::platform::wechat::register_with(&mut registry, Err(old_config_error));

    // The skip: no wechat adapter — WeChat Channels links are unclaimed
    // (the registry's standard unclaimed-link path answers them), while
    // the sibling is untouched.
    assert!(registry.get(PLATFORM).is_none());
    assert!(
        registry
            .find_by_url("https://weixin.qq.com/sph/synthetic0001")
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
fn a_present_wechat_section_registers_and_claims() {
    let server = MockServer::start(MockResponse::json(FEED_VIDEO_H264));
    let mut registry = AdapterRegistry::new();
    lumicatch_lib::platform::wechat::register_with(
        &mut registry,
        Ok(WeChatAdapter::with_client(mock_client(server.addr))),
    );

    assert_eq!(
        registry.get(PLATFORM).map(|adapter| adapter.platform()),
        Some(PLATFORM)
    );
    assert!(registry
        .find_by_url("https://weixin.qq.com/sph/synthetic0001")
        .is_some());
}

/// The loader's explicit errors (module docs of `platform/wechat/config`):
/// a missing key and a wrong type both name `wechat.<key>` — never a silent
/// default.
#[test]
fn missing_key_and_wrong_type_are_explicit_errors() {
    let dir = std::env::temp_dir().join(format!(
        "lumicatch-wechat-config-integration-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");

    // 缺键 — the section exists, one key is gone.
    let missing_key = dir.join("missing-key.toml");
    std::fs::write(
        &missing_key,
        "[wechat]\nentry_card_type = 48\ncomment_scene = 39\nappid = 0\nentry_scene = 0\n",
    )
    .expect("write");
    match WechatConfig::load_from(&missing_key).expect_err("a missing key must error") {
        SignError::ConfigMissing { key, .. } => assert_eq!(key, "wechat.feed_page_url"),
        other => panic!("expected ConfigMissing, got {other:?}"),
    }

    // 类型错 — a string where the table declares an integer.
    let wrong_type = dir.join("wrong-type.toml");
    std::fs::write(
        &wrong_type,
        "[wechat]\nfeed_page_url = \"https://channels.weixin.qq.com/finder-preview/pages/feed\"\n\
         entry_card_type = 48\ncomment_scene = \"thirty-nine\"\nappid = 0\nentry_scene = 0\n",
    )
    .expect("write");
    match WechatConfig::load_from(&wrong_type).expect_err("a wrong type must error") {
        SignError::ConfigMissing { key, expected, .. } => {
            assert_eq!(key, "wechat.comment_scene");
            assert_eq!(expected, "an integer");
        }
        other => panic!("expected ConfigMissing, got {other:?}"),
    }

    // 缺段 — an older config without the section names the section itself.
    let missing_section = dir.join("douyin-only.toml");
    std::fs::write(
        &missing_section,
        "[douyin]\nsecsdk_salt = \"a\"\nabogus_salt = \"cus\"\napp_id = 1128\n\
         app_version = \"39.5.0\"\ndevice_model = \"Pixel 6\"\n",
    )
    .expect("write");
    match WechatConfig::load_from(&missing_section).expect_err("a missing section must error") {
        SignError::ConfigMissing { key, expected, .. } => {
            assert_eq!(key, "wechat");
            assert_eq!(expected, "a table");
        }
        other => panic!("expected ConfigMissing, got {other:?}"),
    }
}
