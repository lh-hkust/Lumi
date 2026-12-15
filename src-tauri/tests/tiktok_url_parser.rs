//! TikTok URL parser suite (T 5.1 / FR-DL-01-A1, FR-PL-01-A1).
//!
//! Three layers, mirroring the douyin suite's recipe
//! (`tests/douyin_url_parser.rs`):
//!
//! 1. `recognize` — the pure, zero-IO table: the link shapes (video,
//!    photo 图集, @handle profile, vm/vt short links), plus 文案夹链接、
//!    大小写、冗余参数、尾随标点 (and the ≤1s fast path, timed);
//! 2. `parse` through `PlatformAdapter` — targets plus the contract errors
//!    (short-link failure reasons, unsupported shapes echoing the input),
//!    and the capability declaration's honest trimming;
//! 3. short-link expansion over a local mock HTTP server
//!    (`fixtures/tiktok/short_link_share.json`): the 302 chain, every
//!    failure mode, the redirect-loop threshold, and FR-DL-01-A1's ≤1s
//!    budget.
//!
//! Offline determinism, the two knobs: every test client maps the TikTok
//! hosts onto `127.0.0.1` (where the mock listens) through reqwest's DNS
//! override, with `no_proxy()` so a system proxy cannot sit in between.
//! Real short links carry no port and speak https; mock URLs carry the
//! listener's port (a URL's own port always wins over the override's)
//! and speak plain http — recognition is host-based, so neither changes
//! what is being tested.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lumicatch_lib::platform::tiktok::{
    recognize, RecognizedLink, TikTokAdapter, UrlParser, PLATFORM,
};
use lumicatch_lib::platform::{
    AdapterError, AdapterRegistry, AuthorId, ListRequest, ParsedTarget, PlatformAdapter,
    ShortLinkFailure, TargetKind, TargetKindFlags, TargetRef, WorkId,
};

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

/// A scripted local HTTP/1.1 server on 127.0.0.1 — the douyin URL suite's
/// mock, verbatim (the douyin suite's own note applies: this listener is
/// addressed by exact `SocketAddr` through the client's DNS override plus
/// `no_proxy()`, so no proxy can intercept).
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
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let routes = Arc::clone(&routes);
                let counter = Arc::clone(&counter);
                std::thread::spawn(move || serve(stream, &routes, &counter));
            }
        });
        Self { addr, requests }
    }

    /// Requests served so far.
    fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

/// Serves one connection: reads the request head (every request the parser
/// sends is a bodyless GET) and answers by (host, path).
fn serve(
    mut stream: std::net::TcpStream,
    routes: &HashMap<String, MockRoute>,
    counter: &AtomicUsize,
) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("the mock sets a read timeout");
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
const MOCK_HOSTS: [&str; 4] = [
    "vm.tiktok.com",
    "vt.tiktok.com",
    "www.tiktok.com",
    "m.tiktok.com",
];

/// A client that routes the TikTok hosts onto the mock server and never
/// consults a system proxy — the two knobs that keep this suite offline
/// and deterministic (no DNS, no proxy, no real platform).
fn mock_client(addr: SocketAddr) -> reqwest::Client {
    mock_client_for(addr, &[])
}

/// [`mock_client`] plus extra hosts a test's redirect chain lands on
/// (e.g. an off-platform landing page).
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
    /// A `single_work` target with this work id — both video and photo
    /// (图集) URLs: the work-type distinction arrives with metadata,
    /// never from the URL.
    Work(&'static str),
    /// An `author_posts` target keyed by this @handle (the URL's
    /// identity; the secUid resolution is the listing walk's business).
    Author(&'static str),
    /// A short link expanding to this normalized URL.
    Short(&'static str),
    /// A TikTok link no shape covers; the echo is the normalized link.
    Unrecognized(&'static str),
    /// No TikTok link in the input.
    NoLink,
}

/// The recognition table (the douyin suite's 表驱动 discipline): link
/// samples → expected kind/id, shared by the correctness walk and the
/// fast-path timing walk.
fn recognition_table() -> Vec<(&'static str, Expected)> {
    const VIDEO_ID: &str = "7301929012345678901";
    const HANDLE: &str = "synthetic.user.01";

    vec![
        // 1. 短链 — both short hosts, a scheme-less paste (normalized to
        //    https), and a ported host (offline-mock form).
        (
            "https://vm.tiktok.com/ZMhkr2ABCD/",
            Expected::Short("https://vm.tiktok.com/ZMhkr2ABCD/"),
        ),
        (
            "https://vt.tiktok.com/ZMhkr2ABCD/",
            Expected::Short("https://vt.tiktok.com/ZMhkr2ABCD/"),
        ),
        (
            "vm.tiktok.com/ZMhkr2ABCD/",
            Expected::Short("https://vm.tiktok.com/ZMhkr2ABCD/"),
        ),
        (
            "http://vt.tiktok.com:8080/ZMhkr2ABCD/",
            Expected::Short("http://vt.tiktok.com:8080/ZMhkr2ABCD/"),
        ),
        // 2. 视频 — the @handle form, with trailing slash and redundant
        //    query parameters (TikTok URLs never decide on a query).
        (
            "https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/?is_from_webapp=1&sender_device=pc",
            Expected::Work(VIDEO_ID),
        ),
        // 3. 图集 — the photo form carries the same work-id slot.
        (
            "https://www.tiktok.com/@synthetic.user.01/photo/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://m.tiktok.com/@synthetic.user.01/photo/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        // 4. 用户主页 — the @handle (the URL's identity; UL #2's
        //    platform-side id resolves at listing time).
        (
            "https://www.tiktok.com/@synthetic.user.01",
            Expected::Author(HANDLE),
        ),
        (
            "https://www.tiktok.com/@synthetic.user.01/",
            Expected::Author(HANDLE),
        ),
        (
            "https://www.tiktok.com/@synthetic.user.01?lang=en",
            Expected::Author(HANDLE),
        ),
        // 文案夹链接 — share text around the link; the first TikTok
        // link wins.
        (
            "Check this out https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/ so good",
            Expected::Work(VIDEO_ID),
        ),
        (
            "看看 https://vm.tiktok.com/ZMhkr2ABCD/ 真棒",
            Expected::Short("https://vm.tiktok.com/ZMhkr2ABCD/"),
        ),
        // 大小写 — the url crate normalizes scheme and host; the path
        // keyword matches case-insensitively, the id keeps its spelling.
        (
            "HTTPS://WWW.TIKTOK.COM/@synthetic.user.01/Video/7301929012345678901/",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://TikTok.com/@Synthetic.User.01",
            Expected::Author("Synthetic.User.01"),
        ),
        (
            "HTTPS://VM.TIKTOK.COM/ZMhkr2ABCD/",
            Expected::Short("https://vm.tiktok.com/ZMhkr2ABCD/"),
        ),
        // 尾随标点 — CJK punctuation, a trailing full stop, and an
        // unbalanced closing paren from a parenthesized paste.
        (
            "看看这个 https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/，真不错。",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/.",
            Expected::Work(VIDEO_ID),
        ),
        (
            "(https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/)",
            Expected::Work(VIDEO_ID),
        ),
        // Unsupported TikTok shapes — a live room, the explore and music
        // pages (the Listing-variant lane waits for L5 sampling), the
        // mobile share form, a non-digit work id, garbage handles, and
        // bare hosts.
        (
            "https://www.tiktok.com/@synthetic.user.01/live",
            Expected::Unrecognized("https://www.tiktok.com/@synthetic.user.01/live"),
        ),
        (
            "https://www.tiktok.com/explore",
            Expected::Unrecognized("https://www.tiktok.com/explore"),
        ),
        (
            "https://www.tiktok.com/music/synthetic-song-7299123456789012345",
            Expected::Unrecognized(
                "https://www.tiktok.com/music/synthetic-song-7299123456789012345",
            ),
        ),
        (
            "https://m.tiktok.com/v/ZMhkr2ABC.html",
            Expected::Unrecognized("https://m.tiktok.com/v/ZMhkr2ABC.html"),
        ),
        (
            "https://www.tiktok.com/@synthetic.user.01/video/not-digits",
            Expected::Unrecognized("https://www.tiktok.com/@synthetic.user.01/video/not-digits"),
        ),
        // The lenient keyword+id scan (the douyin family's shape) accepts
        // the handle-less forms too — the embed URL is a real one.
        (
            "https://www.tiktok.com/embed/v2/video/7301929012345678901",
            Expected::Work(VIDEO_ID),
        ),
        (
            "https://www.tiktok.com/@bad!handle",
            Expected::Unrecognized("https://www.tiktok.com/@bad!handle"),
        ),
        (
            "https://www.tiktok.com/",
            Expected::Unrecognized("https://www.tiktok.com/"),
        ),
        (
            "https://vm.tiktok.com/",
            Expected::Unrecognized("https://vm.tiktok.com/"),
        ),
        // Not TikTok at all — skipped by the scan (a douyin link never
        // routes to the TikTok adapter) — and no link at all.
        (
            "https://www.douyin.com/video/7301929012345678901",
            Expected::NoLink,
        ),
        (
            "https://example.com/@user/video/1234567890123456789",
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
        (Expected::Author(handle), RecognizedLink::Target(target)) => {
            assert_eq!(
                target,
                ParsedTarget {
                    platform: PLATFORM,
                    kind: TargetKind::AuthorPosts,
                    reference: TargetRef::Author {
                        author_id: AuthorId::new(handle),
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

#[test]
fn recognition_stays_on_the_synchronous_fast_path() {
    // FR-DL-01-A1's ≤1s budget is asserted end-to-end on the fixture
    // below; this pins the fast path itself: the whole recognition table
    // × 100 passes stays far under a second — zero IO on every shape but
    // short links, and none of those reach a network here either.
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

// ---------------------------------------------------------------------------
// 2. parse() through the adapter trait
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fr_pl_01_a1_adapter_parses_the_url_set_through_the_trait() {
    let server = MockServer::start(|port| {
        vec![
            (
                "vm.tiktok.com/ZMhkr2ABCD".to_owned(),
                MockRoute::Redirect(format!(
                    "http://www.tiktok.com:{port}/@synthetic.user.01/video/7301929012345678901/"
                )),
            ),
            (
                "www.tiktok.com/@synthetic.user.01/video/7301929012345678901".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let adapter = TikTokAdapter::with_client(mock_client(server.addr));
    const HANDLE: &str = "synthetic.user.01";

    // (input, expected kind, expected reference). The short link speaks
    // plain http to the mock (the fixture README documents the
    // accommodation) — recognition is scheme-agnostic.
    let cases = [
        (
            format!("http://vm.tiktok.com:{}/ZMhkr2ABCD/", server.addr.port()),
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("7301929012345678901"),
            },
        ),
        (
            "https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/".to_owned(),
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("7301929012345678901"),
            },
        ),
        (
            "https://www.tiktok.com/@synthetic.user.01/photo/7301929012345678901/?is_from_webapp=1"
                .to_owned(),
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("7301929012345678901"),
            },
        ),
        (
            format!("https://www.tiktok.com/@{HANDLE}"),
            TargetKind::AuthorPosts,
            TargetRef::Author {
                author_id: AuthorId::new(HANDLE),
            },
        ),
    ];
    for (input, kind, reference) in cases {
        let target = adapter
            .parse_url(&input)
            .await
            .unwrap_or_else(|err| panic!("input {input} failed: {err}"));
        assert_eq!(target.platform, PLATFORM, "input: {input}");
        assert_eq!(target.kind, kind, "input: {input}");
        assert_eq!(target.reference, reference, "input: {input}");
    }

    // The profile target maps onto the listing request shape the pipeline
    // pages; the single-work one does not.
    let author = adapter
        .parse_url(&format!("https://www.tiktok.com/@{HANDLE}"))
        .await
        .expect("the profile URL parses");
    assert_eq!(
        author.as_list_request(),
        Some(ListRequest::author(
            TargetKind::AuthorPosts,
            AuthorId::new(HANDLE)
        ))
    );
    let single = adapter
        .parse_url("https://www.tiktok.com/@synthetic.user.01/video/7301929012345678901/")
        .await
        .expect("the work URL parses");
    assert_eq!(single.as_list_request(), None);
}

#[test]
fn adapter_claims_tiktok_hosts_only() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = TikTokAdapter::with_client(mock_client(server.addr));

    // can_parse sees raw paste text — a TikTok link inside share text
    // must route to this adapter through the registry.
    for input in [
        "https://www.tiktok.com/@someone/video/7301929012345678901/",
        "https://vt.tiktok.com/ZMhkr2ABCD/",
        "vm.tiktok.com/ZMhkr2ABCD/",
        "Check this https://m.tiktok.com/@someone/photo/7301929012345678901/ out",
    ] {
        assert!(adapter.can_parse(input), "claims {input}");
    }
    // The douyin adapter's claim domain is disjoint — a douyin link (or
    // any other host, or plain text) never routes here.
    for input in [
        "https://www.douyin.com/video/7301929012345678901/",
        "https://example.com/x",
        "看看这个视频真不错",
    ] {
        assert!(!adapter.can_parse(input), "does not claim {input}");
    }
}

/// The honest capability declaration (T 5.1 能力声明不夸大): only the M5
/// chain's two kinds are declared — the single-work link and the
/// author-posts listing. Every like/collection/own/following kind stays
/// undeclared until a verified lane exists (L5 sampling), and no kind
/// requires a login on the declared surface.
#[test]
fn capability_declaration_is_honest_about_the_m5_surface() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = TikTokAdapter::with_client(mock_client(server.addr));
    let caps = *adapter.capabilities();

    let offered = [TargetKind::SingleWork, TargetKind::AuthorPosts];
    for kind in TargetKind::ALL {
        assert_eq!(
            caps.supports(kind),
            offered.contains(&kind),
            "{kind} must be offered exactly when the M5 chain implements it"
        );
    }
    // The two declared kinds both work anonymously; the undeclared kinds
    // carry no login requirement either (they are not offered at all).
    for kind in TargetKind::ALL {
        assert!(!caps.requires_login(kind), "{kind}");
    }
    assert_eq!(caps.requires_login_for, TargetKindFlags::EMPTY);
}

#[tokio::test]
async fn unsupported_input_carries_the_extracted_link_or_the_raw_text() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = TikTokAdapter::with_client(mock_client(server.addr));

    // A TikTok link no shape covers echoes the extracted link (J1-E1's
    // inline hint names it, not the whole paste).
    let err = adapter
        .parse_url("看看 https://www.tiktok.com/@someone/live 直播间")
        .await
        .expect_err("a live link is no supported target");
    assert_eq!(err.code(), "unsupported_link");
    assert!(!err.is_retryable());
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(url, "https://www.tiktok.com/@someone/live");

    // Text with no TikTok link at all echoes the raw input.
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
// 3. Short-link expansion over the mock resolver
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fr_dl_01_a1_short_link_fixture_expands_to_target_within_one_second() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/tiktok/short_link_share.json"))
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
    assert_eq!(server.requests(), 3, "two redirects plus the landing page");
}

#[tokio::test]
async fn short_link_error_modes_are_named_errors() {
    let server = MockServer::start(|_| {
        vec![
            (
                "vm.tiktok.com/answers-200".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
            (
                "vm.tiktok.com/answers-404".to_owned(),
                MockRoute::Status(404, "Not Found"),
            ),
            (
                "vm.tiktok.com/no-location".to_owned(),
                MockRoute::Status(302, "Found"),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client(server.addr));

    // 非 302 — a 200 or a 404 first answer is a dead or non-share link.
    for code in ["answers-200", "answers-404"] {
        let short_link = format!("http://vm.tiktok.com:{}/{code}/", server.addr.port());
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
    let short_link = format!("http://vm.tiktok.com:{}/no-location/", server.addr.port());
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
                "vm.tiktok.com/loop-a".to_owned(),
                MockRoute::Redirect(format!("http://vt.tiktok.com:{port}/loop-b/")),
            ),
            (
                "vt.tiktok.com/loop-b".to_owned(),
                MockRoute::Redirect(format!("http://vm.tiktok.com:{port}/loop-a/")),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client(server.addr));

    let err = parser
        .parse(&format!(
            "http://vm.tiktok.com:{}/loop-a/",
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
    // The threshold pinned behaviorally (the douyin parser's budget):
    // 5 redirects are followed, the 6th is refused — 6 requests total
    // (MAX_SHORT_LINK_HOPS + 1). If the threshold changes, this count
    // changes with it.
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

    let short_link = format!("https://vt.tiktok.com:{}/ZMhkr2ABCD/", dead.port());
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

#[tokio::test]
async fn short_links_landing_off_target_stay_unsupported() {
    let server = MockServer::start(|port| {
        vec![
            (
                "vm.tiktok.com/off-platform".to_owned(),
                MockRoute::Redirect(format!("http://example.com:{port}/landing")),
            ),
            (
                "example.com/landing".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
            (
                "vm.tiktok.com/off-shape".to_owned(),
                MockRoute::Redirect(format!("http://www.tiktok.com:{port}/garbage/path/")),
            ),
            (
                "www.tiktok.com/garbage/path".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client_for(server.addr, &["example.com"]));

    // A share link whose landing page is off-platform.
    let err = parser
        .parse(&format!(
            "http://vm.tiktok.com:{}/off-platform/",
            server.addr.port()
        ))
        .await
        .expect_err("an off-platform landing is no target");
    assert_eq!(err.code(), "unsupported_link");
    assert!(!err.is_retryable());
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(
        url,
        format!("http://example.com:{}/landing", server.addr.port())
    );

    // An on-platform landing page no shape covers — the expanded URL is
    // the more actionable echo.
    let err = parser
        .parse(&format!(
            "http://vm.tiktok.com:{}/off-shape/",
            server.addr.port()
        ))
        .await
        .expect_err("an unshaped landing is no target");
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(
        url,
        format!("http://www.tiktok.com:{}/garbage/path/", server.addr.port())
    );
}

// ---------------------------------------------------------------------------
// Registry and contract shape
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registry_routes_wrapped_share_text_to_the_tiktok_adapter() {
    let server = MockServer::start(|port| {
        vec![
            (
                "vt.tiktok.com/ZMhkr2ABCD".to_owned(),
                MockRoute::Redirect(format!(
                    "http://www.tiktok.com:{port}/@synthetic.user.01/video/7301929012345678901/"
                )),
            ),
            (
                "www.tiktok.com/@synthetic.user.01/video/7301929012345678901".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(TikTokAdapter::with_client(mock_client(
        server.addr,
    ))));

    // The smart-bar entry: raw paste text routes through can_parse to the
    // TikTok adapter, the wrapped short link expands, the target returns.
    // (The short link speaks plain http to the mock — the douyin suite's
    // documented offline accommodation.)
    let target = registry
        .parse_url(&format!(
            "Check this out http://vt.tiktok.com:{}/ZMhkr2ABCD/ so good",
            server.addr.port()
        ))
        .await
        .expect("the wrapped share text routes and parses");
    assert_eq!(target.platform, PLATFORM);
    assert_eq!(target.kind, TargetKind::SingleWork);
    assert_eq!(
        target.reference,
        TargetRef::Work {
            work_id: WorkId::new("7301929012345678901"),
        }
    );

    // Links no registered adapter claims still carry the input.
    let err = registry
        .parse_url("https://example.com/not-a-platform")
        .await
        .expect_err("unclaimed links are input errors");
    assert_eq!(err.code(), "unsupported_link");
}
