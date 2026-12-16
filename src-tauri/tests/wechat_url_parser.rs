//! WeChat Channels URL parser suite (T 5.6 / FR-DL-01-A1, FR-PL-01-A1).
//!
//! Three layers, mirroring the douyin/TikTok/Kuaishou suites' recipe
//! (`tests/kuaishou_url_parser.rs`):
//!
//! 1. `recognize` — the pure, zero-IO table: the link shapes (the
//!    `weixin.qq.com/sph/{id}` short link, the
//!    `channels.weixin.qq.com/finder-preview/pages/sph?id={id}` preview
//!    long link), plus 文案夹链接、大小写、冗余参数、尾随标点;
//! 2. `parse` through `PlatformAdapter` — targets plus the contract errors
//!    (the four named short-link failure reasons, unsupported shapes
//!    echoing the extracted link);
//! 3. short-link expansion over a local mock TLS server
//!    (`fixtures/wechat_sph_share.json`): the 302 chain, every failure
//!    mode, the redirect-loop threshold, and FR-DL-01-A1's ≤1s budget.
//!
//! Offline determinism, the two knobs: every test client maps the WeChat
//! Channels hosts onto `127.0.0.1` (where the mock listens) through
//! reqwest's DNS override, with `no_proxy()` so a system proxy cannot sit
//! in between. The mock speaks TLS (the adapter's endpoints are https
//! constants and the suite's resolve override therefore delivers real TLS
//! handshakes — `fixtures/wechat/tls/` is the mock's identity); mock URLs
//! carry the listener's port, which a URL's own port always wins over the
//! override's. Recognition is host-based, so neither changes what is being
//! tested.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lumicatch_lib::platform::wechat::{
    recognize, RecognizedLink, UrlParser, WeChatAdapter, PLATFORM,
};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, ParsedTarget, PlatformAdapter, ShortLinkFailure, TargetKind,
    TargetRef, WorkId,
};

// ---------------------------------------------------------------------------
// The mock backend's TLS identity (fixtures/wechat/tls/)
// ---------------------------------------------------------------------------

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
// The mock short-link resolver (std::net only — no new dev-dependencies)
// ---------------------------------------------------------------------------

/// What the mock answers for one (host, path) route.
enum MockRoute {
    /// A 302 carrying the given absolute `Location`.
    Redirect(String),
    /// A plain status with a reason phrase — a bare 302 here models a
    /// redirect WITHOUT a usable `Location`.
    Status(u16, &'static str),
}

/// A scripted local TLS HTTP/1.1 server on 127.0.0.1 — the
/// douyin/TikTok/Kuaishou URL suites' mock over a TLS stream (its note
/// applies: this listener is addressed by exact `SocketAddr` through the
/// client's DNS override plus `no_proxy()`, so no proxy can intercept).
struct MockServer {
    addr: SocketAddr,
    requests: Arc<AtomicUsize>,
}

impl MockServer {
    /// Binds `127.0.0.1:0`, builds the route table with the bound port in
    /// hand, then serves on a background thread.
    fn start(build_routes: impl FnOnce(u16) -> Vec<(String, MockRoute)>) -> Self {
        let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
            .expect("the mock binds an ephemeral port");
        let addr = listener.local_addr().expect("the mock reports its address");
        let routes: HashMap<String, MockRoute> = build_routes(addr.port()).into_iter().collect();
        let requests = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&requests);
        let routes = Arc::new(routes);
        let tls = tls_server_config();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let routes = Arc::clone(&routes);
                let counter = Arc::clone(&counter);
                let tls = Arc::clone(&tls);
                std::thread::spawn(move || serve(stream, &routes, &counter, &tls));
            }
        });
        Self { addr, requests }
    }

    /// Requests served so far.
    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

/// Serves one TLS connection: reads the request head (every request the
/// parser sends is a bodyless GET) and answers by (host, path).
fn serve(
    stream: std::net::TcpStream,
    routes: &HashMap<String, MockRoute>,
    counter: &AtomicUsize,
    tls: &Arc<rustls::ServerConfig>,
) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("the mock sets a read timeout");
    let mut stream = rustls::StreamOwned::new(
        rustls::ServerConnection::new(Arc::clone(tls)).expect("the TLS connection initializes"),
        stream,
    );
    let mut head = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let Ok(read) = stream.read(&mut chunk) else {
            return;
        };
        if read == 0 {
            return; // closed before the head completed
        }
        head.extend_from_slice(&chunk[..read]);
        if head.windows(4).any(|window| window == b"\r\n\r\n") {
            break;
        }
        if head.len() > 64 * 1024 {
            return; // not a request head the parser would send
        }
    }
    counter.fetch_add(1, Ordering::SeqCst);

    let head = String::from_utf8_lossy(&head);
    let mut request_line = head
        .split("\r\n")
        .next()
        .unwrap_or_default()
        .split_whitespace();
    let _method = request_line.next();
    let path = request_line
        .next()
        .unwrap_or_default()
        .split('?')
        .next()
        .unwrap_or_default()
        .trim_end_matches('/');
    let host = head.split("\r\n").find_map(|line| {
        let (name, value) = line.split_once(':')?;
        if !name.trim().eq_ignore_ascii_case("host") {
            return None;
        }
        let value = value.trim();
        // Strip the port the mock URLs necessarily carry.
        Some(
            value
                .split_once(':')
                .map_or(value, |(host, _)| host)
                .to_ascii_lowercase(),
        )
    });
    let Some(host) = host else { return };

    let response = match routes.get(&format!("{host}{path}")) {
        Some(MockRoute::Redirect(location)) => format!(
            "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        Some(MockRoute::Status(code, reason)) => format!(
            "HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ),
        None => "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_owned(),
    };
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

/// The hosts every test client maps onto the mock server.
const MOCK_HOSTS: [&str; 2] = ["weixin.qq.com", "channels.weixin.qq.com"];

/// A client that routes the WeChat Channels hosts onto the mock server,
/// trusts the mock's self-signed certificate, and never consults a system
/// proxy — the knobs that keep this suite offline and deterministic (no
/// DNS, no proxy, no real platform).
fn mock_client(addr: SocketAddr) -> reqwest::Client {
    mock_client_for(addr, &[])
}

/// [`mock_client`] plus extra hosts a test's redirect chain lands on.
fn mock_client_for(addr: SocketAddr, extra_hosts: &[&str]) -> reqwest::Client {
    // reqwest resolves with rustls-no-provider (shared with the updater
    // plugin, see Cargo.toml): install the same ring provider the
    // production parser installs, or the builder panics on TLS init.
    if rustls::crypto::CryptoProvider::get_default().is_none() {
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
    for host in MOCK_HOSTS.into_iter().chain(extra_hosts.iter().copied()) {
        builder = builder.resolve(host, addr);
    }
    builder.build().expect("the mock client builds")
}

/// The mock's route key for a URL: host + path with trailing slashes
/// trimmed (`serve` trims the request path the same way).
fn route_key(url: &str) -> String {
    let parsed = url::Url::parse(url).expect("route URLs parse");
    let path = parsed.path().trim_end_matches('/');
    format!(
        "{}{}",
        parsed.host_str().expect("route URLs carry a host"),
        path
    )
}

// ---------------------------------------------------------------------------
// 1. Recognition — the pure table
// ---------------------------------------------------------------------------

/// The expectation one recognition-table row pins.
#[derive(Debug)]
enum Expected {
    /// A `single_work` target with this sph short code.
    Work(&'static str),
    /// A short link expanding to this normalized URL.
    Short(&'static str),
    /// A WeChat Channels link no shape covers; the echo is the normalized
    /// link.
    Unrecognized(&'static str),
    /// No WeChat Channels link in the input.
    NoLink,
}

/// The recognition table (the douyin/TikTok/Kuaishou suites' 表驱动
/// discipline): link samples → expected kind/id.
fn recognition_table() -> Vec<(&'static str, Expected)> {
    const SPH_ID: &str = "synthetic0001";

    vec![
        // 1. 短链 — the share host, a scheme-less paste (normalized to
        //    https), and a ported host (offline-mock form).
        (
            "https://weixin.qq.com/sph/synthetic0001",
            Expected::Short("https://weixin.qq.com/sph/synthetic0001"),
        ),
        (
            "weixin.qq.com/sph/synthetic0001",
            Expected::Short("https://weixin.qq.com/sph/synthetic0001"),
        ),
        (
            "http://weixin.qq.com:8080/sph/synthetic0001",
            Expected::Short("http://weixin.qq.com:8080/sph/synthetic0001"),
        ),
        // 2. 预览长链 — the finder-preview page with the `id` parameter,
        //    with a trailing slash and with redundant share parameters
        //    (queries other than `id` never decide).
        (
            "https://channels.weixin.qq.com/finder-preview/pages/sph?id=synthetic0001",
            Expected::Work(SPH_ID),
        ),
        (
            "https://channels.weixin.qq.com/finder-preview/pages/sph/?id=synthetic0001",
            Expected::Work(SPH_ID),
        ),
        (
            "https://channels.weixin.qq.com/finder-preview/pages/sph?id=synthetic0001&token=synthetic&eid=synthetic",
            Expected::Work(SPH_ID),
        ),
        // 文案夹链接 — share text around the link; the first WeChat
        // Channels link wins.
        (
            "看看这个视频 https://weixin.qq.com/sph/synthetic0001 复制此链接打开视频号",
            Expected::Short("https://weixin.qq.com/sph/synthetic0001"),
        ),
        (
            "看看这个 https://channels.weixin.qq.com/finder-preview/pages/sph?id=synthetic0001 真不错",
            Expected::Work(SPH_ID),
        ),
        // 大小写 — the url crate normalizes scheme and host; the path
        // keywords match case-insensitively, the id keeps its spelling.
        (
            "HTTPS://CHANNELS.WEIXIN.QQ.COM/Finder-Preview/Pages/SPH?id=synthetic0001",
            Expected::Work(SPH_ID),
        ),
        (
            "HTTPS://WEIXIN.QQ.COM/sph/Synthetic0001",
            Expected::Short("https://weixin.qq.com/sph/Synthetic0001"),
        ),
        // 尾随标点 — CJK punctuation, a trailing full stop, and an
        // unbalanced closing paren from a parenthesized paste.
        (
            "看看这个视频 https://weixin.qq.com/sph/synthetic0001，复制链接。",
            Expected::Short("https://weixin.qq.com/sph/synthetic0001"),
        ),
        (
            "https://channels.weixin.qq.com/finder-preview/pages/sph?id=synthetic0001.",
            Expected::Work(SPH_ID),
        ),
        (
            "(https://weixin.qq.com/sph/synthetic0001)",
            Expected::Short("https://weixin.qq.com/sph/synthetic0001"),
        ),
        // Unsupported WeChat Channels shapes — the feed page itself, the
        // preview path without an id, a non-id segment, bare hosts: the
        // douyin M1 识别但不归类 caliber (recognized, never classified,
        // waits for the L5 sampling).
        (
            "https://channels.weixin.qq.com/finder-preview/pages/feed",
            Expected::Unrecognized("https://channels.weixin.qq.com/finder-preview/pages/feed"),
        ),
        (
            "https://channels.weixin.qq.com/finder-preview/pages/sph",
            Expected::Unrecognized("https://channels.weixin.qq.com/finder-preview/pages/sph"),
        ),
        (
            "https://weixin.qq.com/sph/not.an.id",
            Expected::Unrecognized("https://weixin.qq.com/sph/not.an.id"),
        ),
        (
            "https://channels.weixin.qq.com/",
            Expected::Unrecognized("https://channels.weixin.qq.com/"),
        ),
        (
            "https://weixin.qq.com/",
            Expected::Unrecognized("https://weixin.qq.com/"),
        ),
        // Not WeChat Channels at all — skipped by the scan (a douyin,
        // tiktok, kuaishou, or xiaohongshu link never routes here) — and
        // no link at all.
        (
            "https://www.douyin.com/video/7301929012345678901",
            Expected::NoLink,
        ),
        (
            "https://www.tiktok.com/@user/video/7301929012345678901",
            Expected::NoLink,
        ),
        (
            "https://www.kuaishou.com/short-video/3xsynthetic0001",
            Expected::NoLink,
        ),
        (
            "https://www.xiaohongshu.com/explore/synthetic0001",
            Expected::NoLink,
        ),
        ("看看这个视频真不错", Expected::NoLink),
    ]
}

#[test]
fn recognition_table_covers_the_link_shapes() {
    for (input, expected) in recognition_table() {
        assert_recognized(input, expected);
    }
}

fn assert_recognized(input: &str, expected: Expected) {
    match (expected, recognize(input)) {
        (Expected::Work(work_id), RecognizedLink::Target(target)) => {
            assert_eq!(
                target,
                ParsedTarget {
                    platform: PLATFORM,
                    kind: TargetKind::SingleWork,
                    reference: TargetRef::Work {
                        work_id: WorkId::new(work_id),
                    },
                },
                "input: {input}"
            );
        }
        (Expected::Short(url), RecognizedLink::ShortLink { url: hit }) => {
            assert_eq!(hit, url, "input: {input}");
        }
        (Expected::Unrecognized(url), RecognizedLink::Unrecognized { url: hit }) => {
            assert_eq!(hit, url, "input: {input}");
        }
        (Expected::NoLink, RecognizedLink::NoLink) => {}
        (expected, hit) => panic!("recognition mismatch for {input:?}: {expected:?} vs {hit:?}"),
    }
}

/// FR-DL-01-A1's ≤1s budget is asserted end-to-end on the fixture below;
/// this pins the fast path itself: the whole recognition table × 100
/// passes stays far under a second — zero IO on every shape.
#[test]
fn recognition_stays_on_the_synchronous_fast_path() {
    let inputs: Vec<&str> = recognition_table()
        .iter()
        .map(|(input, _)| *input)
        .collect();
    let started = Instant::now();
    for _ in 0..100 {
        for input in inputs.iter().copied() {
            std::hint::black_box(recognize(input));
        }
    }
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "100 passes over the recognition table took {:?}",
        started.elapsed()
    );
}

/// The adapter claims the WeChat Channels host family and nothing else —
/// the claim domains of the four sibling adapters are disjoint.
#[test]
fn adapter_claims_the_weixin_family_only() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = WeChatAdapter::with_client(mock_client(server.addr));

    for input in [
        "https://weixin.qq.com/sph/synthetic0001",
        "https://channels.weixin.qq.com/finder-preview/pages/sph?id=synthetic0001",
        "看看 https://channels.weixin.qq.com/finder-preview/pages/feed 这个页面",
    ] {
        assert!(adapter.can_parse(input), "claims {input}");
    }
    for input in [
        "https://www.douyin.com/video/7301929012345678901/",
        "https://www.tiktok.com/@user/video/7301929012345678901/",
        "https://www.kuaishou.com/short-video/3xsynthetic0001/",
        "https://www.xiaohongshu.com/explore/synthetic0001",
        "https://example.com/x",
        "看看这个视频真不错",
    ] {
        assert!(!adapter.can_parse(input), "does not claim {input}");
    }
}

/// A WeChat Channels link no shape covers echoes the extracted link (the
/// J1-E1 inline hint names it, not the whole paste); text with no link at
/// all echoes the raw input.
#[tokio::test]
async fn unsupported_input_carries_the_extracted_link_or_the_raw_text() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = WeChatAdapter::with_client(mock_client(server.addr));

    let err = adapter
        .parse_url("看看 https://channels.weixin.qq.com/finder-preview/pages/feed 这个页面")
        .await
        .expect_err("the feed page is no supported target");
    assert_eq!(err.code(), "unsupported_link");
    assert!(!err.is_retryable());
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(
        url,
        "https://channels.weixin.qq.com/finder-preview/pages/feed"
    );

    let err = adapter
        .parse_url("看看这个视频真不错")
        .await
        .expect_err("no link, no target");
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(url, "看看这个视频真不错");
}

// ---------------------------------------------------------------------------
// 2. Short-link expansion over the mock resolver
// ---------------------------------------------------------------------------

#[tokio::test]
async fn sph_short_link_fixture_expands_to_target_within_one_second() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/wechat_sph_share.json"))
            .expect("the fixture parses");
    let server = MockServer::start(|port| {
        let chain: Vec<String> = fixture["redirect_chain"]
            .as_array()
            .expect("redirect_chain")
            .iter()
            .map(|url| {
                url.as_str()
                    .expect("chain URLs are strings")
                    .replace("{{port}}", &port.to_string())
            })
            .collect();
        // The short link redirects to the first chain URL; each chain URL
        // redirects to the next, the last one answers 200.
        let mut routes = vec![(
            format!(
                "{}{}",
                fixture["short_host"].as_str().expect("short_host"),
                fixture["short_path"]
                    .as_str()
                    .expect("short_path")
                    .trim_end_matches('/')
            ),
            MockRoute::Redirect(chain[0].clone()),
        )];
        for (index, url) in chain.iter().enumerate() {
            let route = match chain.get(index + 1) {
                Some(next) => MockRoute::Redirect(next.clone()),
                None => MockRoute::Status(200, "OK"),
            };
            routes.push((route_key(url), route));
        }
        routes
    });
    let share_text = fixture["share_text"]
        .as_str()
        .expect("share_text")
        .replace("{{port}}", &server.addr.port().to_string());
    let parser = UrlParser::with_client(mock_client(server.addr));

    let started = Instant::now();
    let target = parser
        .parse(&share_text)
        .await
        .expect("the fixture short link expands to its target");
    let elapsed = started.elapsed();

    // FR-DL-01-A1: within 1s, the kind and the id.
    assert_eq!(target.platform, PLATFORM);
    assert_eq!(target.kind, TargetKind::SingleWork);
    assert_eq!(
        target.reference,
        TargetRef::Work {
            work_id: WorkId::new(fixture["expected"]["work_id"].as_str().expect("work_id")),
        }
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "FR-DL-01-A1: parse must stay under 1s, took {elapsed:?}"
    );
    assert_eq!(server.requests(), 2, "one redirect plus the landing page");
}

#[tokio::test]
async fn short_link_error_modes_are_named_errors() {
    let server = MockServer::start(|_| {
        vec![
            (
                "weixin.qq.com/sph/answers-200".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
            (
                "weixin.qq.com/sph/answers-404".to_owned(),
                MockRoute::Status(404, "Not Found"),
            ),
            (
                "weixin.qq.com/sph/no-location".to_owned(),
                MockRoute::Status(302, "Found"),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client(server.addr));

    // 非 302 — a 200 or a 404 first answer is a dead or non-share link.
    for code in ["answers-200", "answers-404"] {
        let short_link = format!("https://weixin.qq.com:{}/sph/{code}/", server.addr.port());
        let err = parser
            .parse(&short_link)
            .await
            .expect_err("a non-redirect first answer fails");
        assert!(!err.is_retryable(), "a dead link never silently retries");
        let AdapterError::ShortLinkUnresolved {
            platform,
            url,
            reason,
        } = err
        else {
            panic!("expected ShortLinkUnresolved for {code}, got {err:?}")
        };
        assert_eq!(platform, PLATFORM);
        assert_eq!(url, short_link, "the error echoes the short link: {code}");
        assert_eq!(reason, ShortLinkFailure::NotARedirect, "code: {code}");
    }

    // 无 Location — a redirect without a usable Location header.
    let short_link = format!(
        "https://weixin.qq.com:{}/sph/no-location/",
        server.addr.port()
    );
    let err = parser
        .parse(&short_link)
        .await
        .expect_err("a location-less redirect fails");
    assert_eq!(err.code(), "short_link_unresolved");
    assert!(!err.is_retryable());
    let AdapterError::ShortLinkUnresolved { reason, .. } = err else {
        panic!("expected ShortLinkUnresolved, got {err:?}")
    };
    assert_eq!(reason, ShortLinkFailure::MissingLocation);
}

#[tokio::test]
async fn short_link_redirect_loops_are_capped_with_a_named_error() {
    let server = MockServer::start(|port| {
        vec![
            (
                "weixin.qq.com/sph/loop-a".to_owned(),
                MockRoute::Redirect(format!("https://weixin.qq.com:{port}/sph/loop-b/")),
            ),
            (
                "weixin.qq.com/sph/loop-b".to_owned(),
                MockRoute::Redirect(format!("https://weixin.qq.com:{port}/sph/loop-a/")),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client(server.addr));

    let err = parser
        .parse(&format!(
            "https://weixin.qq.com:{}/sph/loop-a/",
            server.addr.port()
        ))
        .await
        .expect_err("the redirect loop is capped");
    assert_eq!(err.code(), "short_link_unresolved");
    assert!(!err.is_retryable());
    let AdapterError::ShortLinkUnresolved { reason, .. } = err else {
        panic!("a redirect loop must be ShortLinkUnresolved, got {err:?}")
    };
    assert_eq!(reason, ShortLinkFailure::RedirectLoop);
    // The threshold pinned behaviorally (the douyin/TikTok/Kuaishou
    // parsers' budget): 5 redirects are followed, the 6th is refused — 6
    // requests total (MAX_SHORT_LINK_HOPS + 1). If the threshold changes,
    // this count changes with it.
    assert_eq!(server.requests(), 6);
}

#[tokio::test]
async fn short_link_transport_failures_are_retryable_network_errors() {
    // A port with no listener: bound and dropped so the number is real,
    // then refused — the transport failure mode.
    let listener = TcpListener::bind((IpAddr::V4(Ipv4Addr::LOCALHOST), 0)).expect("bind");
    let dead = listener.local_addr().expect("addr");
    drop(listener);
    let parser = UrlParser::with_client(mock_client(dead));

    let short_link = format!("https://weixin.qq.com:{}/sph/synthetic0001/", dead.port());
    let err = parser
        .parse(&short_link)
        .await
        .expect_err("connection refused fails");
    assert_eq!(err.code(), "short_link_unresolved");
    let AdapterError::ShortLinkUnresolved { reason, .. } = err else {
        panic!("a transport failure must be ShortLinkUnresolved, got {err:?}")
    };
    assert_eq!(reason, ShortLinkFailure::Network);
    assert!(
        err.is_retryable(),
        "ERR-01: transport failures retry with backoff"
    );
}

/// A short link whose landing page no shape covers produces no target —
/// the expanded URL is the more actionable echo.
#[tokio::test]
async fn short_links_landing_off_target_stay_unsupported() {
    let server = MockServer::start(|port| {
        vec![
            (
                "weixin.qq.com/sph/off-shape".to_owned(),
                MockRoute::Redirect(format!(
                    "https://channels.weixin.qq.com:{port}/finder-preview/pages/feed"
                )),
            ),
            (
                "channels.weixin.qq.com/finder-preview/pages/feed".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client(server.addr));

    let err = parser
        .parse(&format!(
            "https://weixin.qq.com:{}/sph/off-shape/",
            server.addr.port()
        ))
        .await
        .expect_err("an unshaped landing is no target");
    assert_eq!(err.code(), "unsupported_link");
    assert!(!err.is_retryable());
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(
        url,
        format!(
            "https://channels.weixin.qq.com:{}/finder-preview/pages/feed",
            server.addr.port()
        )
    );
}

// ---------------------------------------------------------------------------
// 3. The registry route
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registry_routes_wrapped_share_text_to_the_wechat_adapter() {
    let server = MockServer::start(|port| {
        vec![
            (
                "weixin.qq.com/sph/synthetic0001".to_owned(),
                MockRoute::Redirect(format!(
                    "https://channels.weixin.qq.com:{port}/finder-preview/pages/sph?id=synthetic0001"
                )),
            ),
            (
                "channels.weixin.qq.com/finder-preview/pages/sph".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(WeChatAdapter::with_client(mock_client(
        server.addr,
    ))));

    // The smart-bar entry: raw paste text routes through can_parse to the
    // WeChat Channels adapter, the wrapped short link expands, the target
    // returns.
    let target = registry
        .parse_url(&format!(
            "看看这个视频 https://weixin.qq.com:{}/sph/synthetic0001 复制此链接打开视频号",
            server.addr.port()
        ))
        .await
        .expect("the wrapped share text routes and parses");
    assert_eq!(target.platform, PLATFORM);
    assert_eq!(target.kind, TargetKind::SingleWork);
    assert_eq!(
        target.reference,
        TargetRef::Work {
            work_id: WorkId::new("synthetic0001"),
        }
    );

    // Links no registered adapter claims still carry the input.
    let err = registry
        .parse_url("https://example.com/not-a-platform")
        .await
        .expect_err("unclaimed links are input errors");
    assert_eq!(err.code(), "unsupported_link");
}
