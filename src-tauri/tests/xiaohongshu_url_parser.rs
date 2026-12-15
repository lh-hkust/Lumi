//! Xiaohongshu URL parser suite (T 5.4 / FR-DL-01-A1, FR-PL-02-A1).
//!
//! Three layers, mirroring the douyin/TikTok/Kuaishou suites' recipe
//! (`tests/kuaishou_url_parser.rs`):
//!
//! 1. `recognize` — the pure, zero-IO table: the link shapes (the
//!    `explore/{id}` 与 `discovery/item/{id}` note dual paths, the
//!    `user/profile/{userId}` homepage, the `xhslink.com/{code}` short
//!    links), plus 文案夹链接、大小写、冗余参数（`xsec_token` 等）、
//!    尾随标点 (and the ≤1s fast path, timed);
//! 2. `parse` through `PlatformAdapter` — targets plus the contract errors
//!    (short-link failure reasons, unsupported shapes echoing the input,
//!    the search-page family's 识别但不归类 caliber), and the honest
//!    **all-false** capability declaration of the wall-blocked face (the
//!    module-side declaration assertion; `tests/platform_contract.rs`
//!    owns the generic capability→UI-trimming coverage — zero offered
//!    kinds means zero mode entries, by the declaration, never by a UI
//!    special case);
//! 3. short-link expansion over a local mock HTTP server
//!    (`fixtures/xiaohongshu/short_link_share.json`): the 302 chain, every
//!    failure mode, the redirect-loop threshold, and FR-DL-01-A1's ≤1s
//!    budget.
//!
//! The URL table is the **verifiable half** of the wall-blocked T 5.4
//! landing: URL parsing needs no platform data face, so the identity half
//! ships whole while the metadata face is honestly walled off (the
//! stop-the-line caliber the work-meta suite pins).
//!
//! Offline determinism, the two knobs: every test client maps the
//! Xiaohongshu hosts onto `127.0.0.1` (where the mock listens) through
//! reqwest's DNS override, with `no_proxy()` so a system proxy cannot sit
//! in between. Real short links carry no port and speak https; mock URLs
//! carry the listener's port (a URL's own port always wins over the
//! override's) and speak plain http — recognition is host-based, so neither
//! changes what is being tested.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lumicatch_lib::platform::xiaohongshu::{
    recognize, RecognizedLink, UrlParser, XiaohongshuAdapter, PLATFORM,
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

/// A scripted local HTTP/1.1 server on 127.0.0.1 — the douyin/TikTok/Kuaishou
/// URL suites' mock, verbatim (the note applies: this listener is addressed
/// by exact `SocketAddr` through the client's DNS override plus `no_proxy()`,
/// so no proxy can intercept).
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
const MOCK_HOSTS: [&str; 3] = ["xhslink.com", "www.xiaohongshu.com", "m.xiaohongshu.com"];

/// A client that routes the Xiaohongshu hosts onto the mock server and never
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
    /// A `single_work` target with this note id — the `explore` and
    /// `discovery/item` dual paths, video and 图集 alike (the work-type
    /// distinction arrives with metadata, never from the URL).
    Work(&'static str),
    /// An `author_posts` target keyed by this userId (the URL's identity IS
    /// the platform-side user id — no resolution step).
    Author(&'static str),
    /// A short link expanding to this normalized URL.
    Short(&'static str),
    /// A Xiaohongshu link no shape covers; the echo is the normalized link.
    Unrecognized(&'static str),
    /// No Xiaohongshu link in the input.
    NoLink,
}

/// The recognition table (the douyin/TikTok/Kuaishou suites' 表驱动
/// discipline): link samples → expected kind/id, shared by the correctness
/// walk and the fast-path timing walk.
fn recognition_table() -> Vec<(&'static str, Expected)> {
    const NOTE_ID: &str = "65711e54000000000b01d3c3";
    const USER_ID: &str = "5ff0e6410000000001008400";

    vec![
        // 1. 短链 — the short host (the `/a/{code}` share family), a
        //    scheme-less paste (normalized to https), and a ported host
        //    (offline-mock form).
        (
            "https://xhslink.com/a/SynCode01/",
            Expected::Short("https://xhslink.com/a/SynCode01/"),
        ),
        (
            "xhslink.com/a/SynCode01/",
            Expected::Short("https://xhslink.com/a/SynCode01/"),
        ),
        (
            "http://xhslink.com:8080/a/SynCode01/",
            Expected::Short("http://xhslink.com:8080/a/SynCode01/"),
        ),
        // 2. 笔记双路径 — the `explore` form and the `discovery/item`
        //    form normalize onto ONE work id (同作品双路径), with trailing
        //    slash, redundant share parameters (`xsec_token` /
        //    `xsec_source` — queries never decide), and the m. host.
        (
            "https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3?xsec_token=SYNTHETIC-TOKEN&xsec_source=pc_feed",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://m.xiaohongshu.com/explore/65711e54000000000b01d3c3/",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://www.xiaohongshu.com/discovery/item/65711e54000000000b01d3c3",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://www.xiaohongshu.com/discovery/item/65711e54000000000b01d3c3/",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://www.xiaohongshu.com/discovery/item/65711e54000000000b01d3c3?xsec_token=SYNTHETIC-TOKEN",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://m.xiaohongshu.com/discovery/item/65711e54000000000b01d3c3/",
            Expected::Work(NOTE_ID),
        ),
        // 3. 用户主页 — the `user/profile/{userId}` form; the URL's
        //    userId IS the platform-side identity (no resolution step).
        (
            "https://www.xiaohongshu.com/user/profile/5ff0e6410000000001008400",
            Expected::Author(USER_ID),
        ),
        (
            "https://www.xiaohongshu.com/user/profile/5ff0e6410000000001008400/",
            Expected::Author(USER_ID),
        ),
        (
            "https://www.xiaohongshu.com/user/profile/5ff0e6410000000001008400?xsec_token=SYNTHETIC-TOKEN&xsec_source=pc_user",
            Expected::Author(USER_ID),
        ),
        // 文案夹链接 — share text around the link; the first Xiaohongshu
        // link wins.
        (
            "看看这篇 https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/ 真不错",
            Expected::Work(NOTE_ID),
        ),
        (
            "快看 https://xhslink.com/a/SynCode01/ 超实用",
            Expected::Short("https://xhslink.com/a/SynCode01/"),
        ),
        // 大小写 — the url crate normalizes scheme and host; the path
        // keywords match case-insensitively, the ids keep their spelling.
        (
            "HTTPS://WWW.XIAOHONGSHU.COM/Explore/65711e54000000000b01d3c3/",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://Xiaohongshu.com/discovery/Item/65711e54000000000b01d3c3",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://xiaohongshu.com/user/Profile/5FF0E6410000000001008400",
            Expected::Author("5FF0E6410000000001008400"),
        ),
        (
            "HTTPS://XHSLINK.COM/a/SynCode01/",
            Expected::Short("https://xhslink.com/a/SynCode01/"),
        ),
        // 尾随标点 — CJK punctuation, a trailing full stop, and an
        // unbalanced closing paren from a parenthesized paste.
        (
            "看看这篇 https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/，真不错。",
            Expected::Work(NOTE_ID),
        ),
        (
            "https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/.",
            Expected::Work(NOTE_ID),
        ),
        (
            "(https://www.xiaohongshu.com/discovery/item/65711e54000000000b01d3c3/)",
            Expected::Work(NOTE_ID),
        ),
        // Unsupported Xiaohongshu shapes — the search page (douyin M1's
        // 识别但不归类 caliber: recognized, never classified, waits for
        // the L5 sampling), a deeper profile path, a non-id note segment,
        // garbage ids, and bare hosts.
        (
            "https://www.xiaohongshu.com/search_result?keyword=%E6%97%85%E8%A1%8C",
            Expected::Unrecognized(
                "https://www.xiaohongshu.com/search_result?keyword=%E6%97%85%E8%A1%8C",
            ),
        ),
        (
            "https://www.xiaohongshu.com/user/profile/5ff0e6410000000001008400/notes",
            Expected::Unrecognized(
                "https://www.xiaohongshu.com/user/profile/5ff0e6410000000001008400/notes",
            ),
        ),
        (
            "https://www.xiaohongshu.com/explore/not-an-id",
            Expected::Unrecognized("https://www.xiaohongshu.com/explore/not-an-id"),
        ),
        (
            "https://www.xiaohongshu.com/discovery/item/not-an-id",
            Expected::Unrecognized("https://www.xiaohongshu.com/discovery/item/not-an-id"),
        ),
        (
            "https://www.xiaohongshu.com/",
            Expected::Unrecognized("https://www.xiaohongshu.com/"),
        ),
        (
            "https://xhslink.com/",
            Expected::Unrecognized("https://xhslink.com/"),
        ),
        // Not Xiaohongshu at all — skipped by the scan (a douyin, tiktok,
        // or kuaishou link never routes to the xiaohongshu adapter) — and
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
            "https://example.com/explore/65711e54000000000b01d3c3",
            Expected::NoLink,
        ),
        ("看看这篇笔记真不错", Expected::NoLink),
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
        (Expected::Author(user_id), RecognizedLink::Target(target)) => {
            assert_eq!(
                target,
                ParsedTarget {
                    platform: PLATFORM,
                    kind: TargetKind::AuthorPosts,
                    reference: TargetRef::Author {
                        author_id: AuthorId::new(user_id),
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
                "xhslink.com/a/SynCode01".to_owned(),
                MockRoute::Redirect(format!(
                    "http://www.xiaohongshu.com:{port}/explore/65711e54000000000b01d3c3/"
                )),
            ),
            (
                "www.xiaohongshu.com/explore/65711e54000000000b01d3c3".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let adapter = XiaohongshuAdapter::with_client(mock_client(server.addr));
    const USER_ID: &str = "5ff0e6410000000001008400";

    // (input, expected kind, expected reference). The short link speaks
    // plain http to the mock (the fixture README documents the
    // accommodation) — recognition is scheme-agnostic.
    let cases = [
        (
            format!("http://xhslink.com:{}/a/SynCode01/", server.addr.port()),
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("65711e54000000000b01d3c3"),
            },
        ),
        (
            "https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/".to_owned(),
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("65711e54000000000b01d3c3"),
            },
        ),
        (
            "https://www.xiaohongshu.com/discovery/item/65711e54000000000b01d3c3/\
             ?xsec_token=SYNTHETIC-TOKEN&xsec_source=pc_feed"
                .to_owned(),
            TargetKind::SingleWork,
            TargetRef::Work {
                work_id: WorkId::new("65711e54000000000b01d3c3"),
            },
        ),
        (
            format!("https://www.xiaohongshu.com/user/profile/{USER_ID}"),
            TargetKind::AuthorPosts,
            TargetRef::Author {
                author_id: AuthorId::new(USER_ID),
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
        .parse_url(&format!(
            "https://www.xiaohongshu.com/user/profile/{USER_ID}"
        ))
        .await
        .expect("the profile URL parses");
    assert_eq!(
        author.as_list_request(),
        Some(ListRequest::author(
            TargetKind::AuthorPosts,
            AuthorId::new(USER_ID)
        ))
    );
    let single = adapter
        .parse_url("https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/")
        .await
        .expect("the work URL parses");
    assert_eq!(single.as_list_request(), None);
}

#[test]
fn adapter_claims_xiaohongshu_hosts_only() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = XiaohongshuAdapter::with_client(mock_client(server.addr));

    // can_parse sees raw paste text — a Xiaohongshu link inside share text
    // must route to this adapter through the registry.
    for input in [
        "https://www.xiaohongshu.com/explore/65711e54000000000b01d3c3/",
        "https://xhslink.com/a/SynCode01/",
        "xhslink.com/a/SynCode01/",
        "看看 https://m.xiaohongshu.com/discovery/item/65711e54000000000b01d3c3/ 这篇",
        "Check https://www.xiaohongshu.com/user/profile/5ff0e6410000000001008400 out",
    ] {
        assert!(adapter.can_parse(input), "claims {input}");
    }
    // The douyin/TikTok/Kuaishou adapters' claim domains are disjoint — a
    // douyin, tiktok, or kuaishou link (or any other host, or plain text)
    // never routes here.
    for input in [
        "https://www.douyin.com/video/7301929012345678901/",
        "https://www.tiktok.com/@user/video/7301929012345678901/",
        "https://www.kuaishou.com/short-video/3xsynthetic0001/",
        "https://example.com/x",
        "看看这篇笔记真不错",
    ] {
        assert!(!adapter.can_parse(input), "does not claim {input}");
    }
}

/// The honest capability declaration (T 5.4 能力声明不夸大 — the
/// wall-blocked all-false face): the URL table parses both the note dual
/// paths and the profile form, but the metadata face is behind the sampled
/// x-s/x-t signature wall, so **every** kind stays undeclared — the J1
/// preview honestly answers the wall's `sign_failure` when a parsed link is
/// fetched, and the J2 mode entries trim to zero against exactly these
/// flags (FR-PL-02-A2: the missing options vanish because the declaration
/// says so — `tests/platform_contract.rs`'s
/// `capability_declaration_drives_option_trimming` owns the generic
/// coverage — never because UI code special-cases the platform away). No
/// kind requires a login: none is offered at all.
#[test]
fn capability_declaration_is_honest_about_the_wall_blocked_face() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = XiaohongshuAdapter::with_client(mock_client(server.addr));
    let caps = *adapter.capabilities();

    // The URL table parses, the collection cannot be delivered: the offered
    // set is empty — every kind, single_work included.
    for kind in TargetKind::ALL {
        assert!(
            !caps.supports(kind),
            "{kind} must not be offered while the wall blocks the metadata face"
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
}

#[tokio::test]
async fn unsupported_input_carries_the_extracted_link_or_the_raw_text() {
    let server = MockServer::start(|_| Vec::new());
    let adapter = XiaohongshuAdapter::with_client(mock_client(server.addr));

    // A Xiaohongshu link no shape covers echoes the extracted link (J1-E1's
    // inline hint names it, not the whole paste) — the search-page family
    // carries its own link, 识别但不归类.
    let err = adapter
        .parse_url("看看 https://www.xiaohongshu.com/search_result?keyword=trip 这个搜索页")
        .await
        .expect_err("a search link is no supported target");
    assert_eq!(err.code(), "unsupported_link");
    assert!(!err.is_retryable());
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(
        url,
        "https://www.xiaohongshu.com/search_result?keyword=trip"
    );

    // Text with no Xiaohongshu link at all echoes the raw input.
    let err = adapter
        .parse_url("看看这篇笔记真不错")
        .await
        .expect_err("no link, no target");
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(url, "看看这篇笔记真不错");
}

// ---------------------------------------------------------------------------
// 3. Short-link expansion over the mock resolver
// ---------------------------------------------------------------------------

#[tokio::test]
async fn fr_dl_01_a1_short_link_fixture_expands_to_target_within_one_second() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/xiaohongshu/short_link_share.json"))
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

    // FR-DL-01-A1: within 1s, the kind and the id. The landing page is the
    // discovery/item dual path with redundant share parameters — the
    // recognition table decides on host+path, queries never.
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
                "xhslink.com/answers-200".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
            (
                "xhslink.com/answers-404".to_owned(),
                MockRoute::Status(404, "Not Found"),
            ),
            (
                "xhslink.com/no-location".to_owned(),
                MockRoute::Status(302, "Found"),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client(server.addr));

    // 非 302 — a 200 or a 404 first answer is a dead or non-share link.
    for code in ["answers-200", "answers-404"] {
        let short_link = format!("http://xhslink.com:{}/{code}/", server.addr.port());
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
    let short_link = format!("http://xhslink.com:{}/no-location/", server.addr.port());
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
                "xhslink.com/loop-a".to_owned(),
                MockRoute::Redirect(format!("http://xhslink.com:{port}/loop-b/")),
            ),
            (
                "xhslink.com/loop-b".to_owned(),
                MockRoute::Redirect(format!("http://xhslink.com:{port}/loop-a/")),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client(server.addr));

    let err = parser
        .parse(&format!(
            "http://xhslink.com:{}/loop-a/",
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

    let short_link = format!("https://xhslink.com:{}/a/SynCode01/", dead.port());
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
                "xhslink.com/off-platform".to_owned(),
                MockRoute::Redirect(format!("http://example.com:{port}/landing")),
            ),
            (
                "example.com/landing".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
            (
                "xhslink.com/off-shape".to_owned(),
                MockRoute::Redirect(format!(
                    "http://www.xiaohongshu.com:{port}/search_result?keyword=trip"
                )),
            ),
            (
                "www.xiaohongshu.com/search_result".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let parser = UrlParser::with_client(mock_client_for(server.addr, &["example.com"]));

    // A share link whose landing page is off-platform.
    let err = parser
        .parse(&format!(
            "http://xhslink.com:{}/off-platform/",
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
    // the more actionable echo (the search page's 识别但不归类 caliber).
    let err = parser
        .parse(&format!(
            "http://xhslink.com:{}/off-shape/",
            server.addr.port()
        ))
        .await
        .expect_err("an unshaped landing is no target");
    let AdapterError::UnsupportedLink { url } = err else {
        panic!("expected UnsupportedLink");
    };
    assert_eq!(
        url,
        format!(
            "http://www.xiaohongshu.com:{}/search_result?keyword=trip",
            server.addr.port()
        )
    );
}

// ---------------------------------------------------------------------------
// Registry and contract shape
// ---------------------------------------------------------------------------

#[tokio::test]
async fn registry_routes_wrapped_share_text_to_the_xiaohongshu_adapter() {
    let server = MockServer::start(|port| {
        vec![
            (
                "xhslink.com/a/SynCode01".to_owned(),
                MockRoute::Redirect(format!(
                    "http://www.xiaohongshu.com:{port}/explore/65711e54000000000b01d3c3/"
                )),
            ),
            (
                "www.xiaohongshu.com/explore/65711e54000000000b01d3c3".to_owned(),
                MockRoute::Status(200, "OK"),
            ),
        ]
    });
    let mut registry = AdapterRegistry::new();
    registry.register(Box::new(XiaohongshuAdapter::with_client(mock_client(
        server.addr,
    ))));

    // The smart-bar entry: raw paste text routes through can_parse to the
    // xiaohongshu adapter, the wrapped short link expands, the target
    // returns. (The short link speaks plain http to the mock — the
    // douyin suite's documented offline accommodation.)
    let target = registry
        .parse_url(&format!(
            "快看这篇 http://xhslink.com:{}/a/SynCode01/ 超实用",
            server.addr.port()
        ))
        .await
        .expect("the wrapped share text routes and parses");
    assert_eq!(target.platform, PLATFORM);
    assert_eq!(target.kind, TargetKind::SingleWork);
    assert_eq!(
        target.reference,
        TargetRef::Work {
            work_id: WorkId::new("65711e54000000000b01d3c3"),
        }
    );

    // Links no registered adapter claims still carry the input.
    let err = registry
        .parse_url("https://example.com/not-a-platform")
        .await
        .expect_err("unclaimed links are input errors");
    assert_eq!(err.code(), "unsupported_link");
}
